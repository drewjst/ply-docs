//! The Rust adapter.
//!
//! A symbol's name is the crate name from the nearest `Cargo.toml`, the module
//! path from the file path and any inline `mod` blocks, and the enclosing type
//! for methods: `ply_core::graph::KnowledgeGraph::compile_context`. A test is a
//! function with a `#[test]`-style attribute.

use std::path::Path;

use tree_sitter::Node;

use super::{Collector, Emitter, Item, Language, Manifests, Normalization};

pub struct Rust;

static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["line_comment", "block_comment"],
    // Inside a macro the tuple `(a,)` and the value `(a)` cannot be told
    // apart, so a lone comma in a token tree is kept too.
    tuple_kinds: &[
        "tuple_expression",
        "tuple_type",
        "tuple_pattern",
        "token_tree",
    ],
    // rustfmt ends a wrapped `where` clause with a comma.
    open_list_kinds: &["where_clause"],
    function_kinds: &["function_item"],
    function_value_kinds: &[],
    binding_kinds: &[],
    structure: None,
    rewrite: Some(rewrite),
};

impl Language for Rust {
    fn name(&self) -> &'static str {
        "Rust"
    }

    fn hash_rules(&self) -> u32 {
        1
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rs"]
    }

    fn grammar(&self, _ext: &str) -> tree_sitter::Language {
        tree_sitter_rust::LANGUAGE.into()
    }

    fn normalization(&self) -> &'static Normalization {
        &NORMALIZATION
    }

    /// The crate name from the nearest `Cargo.toml`, followed by the module
    /// path derived from the file path.
    fn module_scope(&self, rel: &Path, manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        let found = manifests.and_then(|m| m.nearest(rel, "Cargo.toml", read_crate_name));
        match found {
            Some((crate_dir, name)) => {
                let inner = rel.strip_prefix(&crate_dir).unwrap_or(rel);
                let mut scope = vec![name.replace('-', "_")];
                scope.extend(module_segments_from_path(inner));
                scope
            }
            None => module_segments_from_path(rel),
        }
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let mut context = cfg_inner_attributes(root, cx);
        collect_items(root, cx, scope, &mut context);
    }
}

fn read_crate_name(raw: &str) -> Option<String> {
    let value: toml::Value = toml::from_str(raw).ok()?;
    value
        .get("package")?
        .get("name")?
        .as_str()
        .map(str::to_string)
}

/// Maps `src/a/b.rs` to `[a, b]`, and `src/lib.rs`, `src/main.rs`, and `src/a/mod.rs` to their parent module.
fn module_segments_from_path(rel: &Path) -> Vec<String> {
    let mut parts: Vec<String> = rel
        .with_extension("")
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    if parts.first().map(String::as_str) == Some("src") {
        parts.remove(0);
    }
    if matches!(
        parts.last().map(String::as_str),
        Some("lib" | "main" | "mod")
    ) {
        parts.pop();
    }
    parts
}

/// Collects the items under `node`. `context` holds what each item's
/// declaration hash covers from the scopes around it: the attributes and
/// header of an enclosing `impl` or `trait`, and the `cfg` attributes of
/// enclosing modules, which decide whether the item is compiled at all.
fn collect_items<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &mut Vec<Node<'t>>,
) {
    let mut cursor = node.walk();
    let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();

    for (idx, child) in children.iter().enumerate() {
        let kind = match child.kind() {
            "function_item" | "function_signature_item" => "fn",
            "struct_item" => "struct",
            "enum_item" => "enum",
            "union_item" => "union",
            "trait_item" => "trait",
            "type_item" => "type",
            "const_item" => "const",
            "static_item" => "static",
            "mod_item" => "mod",
            "impl_item" => "impl",
            _ => continue,
        };

        if kind == "impl" {
            // An impl block is a scope, not a symbol: its methods are named `Type::method`.
            let Some(ty) = child
                .child_by_field_name("type")
                .and_then(|t| impl_type_name(cx.text(t)))
            else {
                continue;
            };
            if let Some(body) = child.child_by_field_name("body") {
                let depth = context.len();
                context.extend(outer_attributes(&children[..idx]));
                context.push(*child);
                scope.push(ty);
                collect_items(body, cx, scope, context);
                scope.pop();
                context.truncate(depth);
            }
            continue;
        }

        let Some(name) = child
            .child_by_field_name("name")
            .map(|n| cx.text(n).to_string())
        else {
            continue;
        };

        if kind == "mod" {
            if let Some(body) = child.child_by_field_name("body") {
                let depth = context.len();
                context.extend(
                    outer_attributes(&children[..idx])
                        .into_iter()
                        .filter(|a| attribute_path(cx.text(*a)) == "cfg"),
                );
                context.extend(cfg_inner_attributes(body, cx));
                scope.push(name);
                collect_items(body, cx, scope, context);
                scope.pop();
                context.truncate(depth);
            }
            continue;
        }

        let mut segments = scope.clone();
        segments.push(name.clone());

        let body_node = child.child_by_field_name("body");
        // Outer attributes are siblings of the item in the grammar. They change
        // what the item is (`#[derive]`, `#[serde(...)]`, `#[cfg]`, `#[ignore]`),
        // so they belong to its declaration.
        let attributes = outer_attributes(&children[..idx]);
        let is_test = kind == "fn" && has_test_attribute(&attributes, cx);
        let mut declaration = attributes;
        declaration.push(*child);
        let body = match body_node {
            Some(body) => vec![body],
            None if kind == "fn" => Vec::new(),
            // An item without a body, such as a tuple struct, is its own body.
            None => vec![*child],
        };

        cx.emit(Item {
            segments,
            kind,
            is_test,
            node: *child,
            declaration,
            body,
            context: context.clone(),
        });

        // Trait methods are anchorable as `Trait::method`.
        if kind == "trait" {
            if let Some(body) = body_node {
                let depth = context.len();
                context.extend(outer_attributes(&children[..idx]));
                context.push(*child);
                scope.push(name);
                collect_items(body, cx, scope, context);
                scope.pop();
                context.truncate(depth);
            }
        }
    }
}

/// Reduces an impl target such as `fmt::Wrapper<'a, T>` or `&mut Foo` to `Wrapper` or `Foo`.
fn impl_type_name(text: &str) -> Option<String> {
    let mut s = text.trim();
    loop {
        if let Some(rest) = s.strip_prefix('&') {
            s = rest.trim_start();
        } else if let Some(rest) = s.strip_prefix('\'') {
            let ident_len: usize = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .map(char::len_utf8)
                .sum();
            if ident_len == 0 {
                break;
            }
            s = rest[ident_len..].trim_start();
        } else if let Some(rest) = strip_keyword_prefix(s, "*const")
            .or_else(|| strip_keyword_prefix(s, "*mut"))
            .or_else(|| strip_keyword_prefix(s, "mut"))
            .or_else(|| strip_keyword_prefix(s, "dyn"))
            .or_else(|| strip_keyword_prefix(s, "impl"))
        {
            s = rest.trim_start();
        } else {
            break;
        }
    }

    if s.starts_with('(')
        || s.starts_with('[')
        || s.strip_prefix("fn")
            .is_some_and(|r| r.starts_with('(') || r.starts_with(char::is_whitespace))
    {
        return None;
    }

    let head = s.split(['<', '+']).next().unwrap_or(s);
    let last = head.rsplit("::").next().unwrap_or(head).trim();
    let ident: String = last
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!ident.is_empty()).then_some(ident)
}

fn strip_keyword_prefix<'a>(s: &'a str, kw: &str) -> Option<&'a str> {
    let rest = s.strip_prefix(kw)?;
    let valid = if kw.starts_with('*') {
        rest.chars()
            .next()
            .is_some_and(|c| !c.is_alphanumeric() && c != '_')
    } else {
        rest.chars().next().is_some_and(char::is_whitespace)
    };
    valid.then_some(rest)
}

/// The attributes directly above an item, in source order. Comments between
/// them are skipped.
fn outer_attributes<'t>(preceding: &[Node<'t>]) -> Vec<Node<'t>> {
    let mut attributes: Vec<Node<'t>> = preceding
        .iter()
        .rev()
        .take_while(|n| {
            matches!(
                n.kind(),
                "attribute_item" | "line_comment" | "block_comment"
            )
        })
        .filter(|n| n.kind() == "attribute_item")
        .copied()
        .collect();
    attributes.reverse();
    attributes
}

/// True when an item's attributes include `#[test]` or a path attribute that
/// ends in `test`, such as `#[tokio::test]`.
fn has_test_attribute(attributes: &[Node], cx: &Collector<'_>) -> bool {
    attributes.iter().any(|n| {
        attribute_path(cx.text(*n))
            .rsplit("::")
            .next()
            .map(str::trim)
            == Some("test")
    })
}

/// The path of an attribute: `cfg` for `#[cfg(test)]` and `#![cfg(unix)]`.
fn attribute_path(text: &str) -> &str {
    let inner = text
        .trim_start_matches('#')
        .trim_start_matches('!')
        .trim_start()
        .trim_start_matches('[')
        .trim_end_matches(']');
    inner.split(['(', '=']).next().unwrap_or(inner).trim()
}

/// The `#![cfg(...)]` attributes among the direct children of a file or a
/// module body: they decide whether the module's items are compiled.
fn cfg_inner_attributes<'t>(node: Node<'t>, cx: &Collector<'_>) -> Vec<Node<'t>> {
    let mut cursor = node.walk();
    node.named_children(&mut cursor)
        .filter(|n| n.kind() == "inner_attribute_item" && attribute_path(cx.text(*n)) == "cfg")
        .collect()
}

/// rustfmt's rewrites that change tokens but not meaning:
///
/// - The braces around a closure body or a match arm that hold one
///   expression, which rustfmt adds when it wraps the expression and removes
///   when it fits on one line.
/// - The comma after a match arm, which rustfmt adds or drops with the braces.
/// - A leading `|` in a pattern, which `match_arm_leading_pipes` controls.
/// - `x: x` in a struct expression, which `use_field_init_shorthand` writes
///   as `x`.
/// - The `;` after a `return`, `break`, or `continue` that ends a block.
/// - A trailing comma in a macro's argument list.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    match node.kind() {
        "block" => {
            // A closure with a return type, `|x| -> T { x }`, needs its
            // braces, so nothing hashes as it does without them.
            let unbraced = node.parent().is_some_and(|parent| match parent.kind() {
                "match_arm" => field == Some("value"),
                "closure_expression" => field == Some("body"),
                _ => false,
            });
            match lone_expression(node).filter(|_| unbraced) {
                Some(expression) => {
                    e.node_in_field(expression, None);
                    true
                }
                None => false,
            }
        }
        "," => node.parent().is_some_and(|p| p.kind() == "match_arm"),
        // `{ return x }` is `{ return x; }`, which rustfmt writes.
        ";" => node.parent().is_some_and(ends_block_with_jump),
        "|" => {
            node.parent().is_some_and(|p| p.kind() == "or_pattern") && node.prev_sibling().is_none()
        }
        // `Foo { x: x }` is `Foo { x }`, which `use_field_init_shorthand`
        // writes. An attribute on the field stays: `#[cfg(a)] x: x` is
        // `#[cfg(a)] x`.
        "field_initializer" => {
            let (Some(name), Some(value)) = (
                node.child_by_field_name("field"),
                node.child_by_field_name("value"),
            ) else {
                return false;
            };
            if e.text(name) != e.text(value) {
                return false;
            }
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                if child.id() != name.id() && child.kind() != ":" {
                    e.node_in_field(child, None);
                }
            }
            true
        }
        // A token tree's lone comma before `)` is kept, because in a macro
        // `(a,)` may be a tuple. In an argument list it is formatting, as in
        // any list: rustfmt adds it when it wraps `f(x)` in a macro call.
        "token_tree" if !holds_tuple(node, e) => {
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                e.node_in_field(child, None);
            }
            true
        }
        _ => false,
    }
}

/// True when `statement` is a `return`, `break`, or `continue` statement
/// that ends its block, so its `;` is optional.
fn ends_block_with_jump(statement: Node<'_>) -> bool {
    let jump = statement.kind() == "expression_statement"
        && statement.named_child(0).is_some_and(|e| {
            matches!(
                e.kind(),
                "return_expression" | "break_expression" | "continue_expression"
            )
        });
    let mut next = statement.next_named_sibling();
    while let Some(n) = next.filter(|n| NORMALIZATION.comment_kinds.contains(&n.kind())) {
        next = n.next_named_sibling();
    }
    jump && next.is_none()
}

/// True when a token tree may be a tuple, so that a lone comma in it is
/// syntax. A tree that follows a callee is not: a name, the `>` that closes
/// a turbofish, `!`, `?`, or another `(...)` or `[...]`, as in `f(x,)`,
/// `f::<T>(x,)`, `m!(x,)`, `f()?(x,)`, and `f()(x,)`. In a token tree the
/// grammar reads some keywords as names, so `in (x,)` is a tuple, as is
/// `t > (x,)`. The emitter keeps a lone comma only before `)`, so a tree in
/// `[...]` or `{...}` needs no rule, and rustfmt leaves the bodies of
/// `macro_rules!` as they are, so a metavariable such as `$f` needs none
/// either.
fn holds_tuple(tree: Node<'_>, e: &Emitter<'_, '_>) -> bool {
    let prev = previous_token(tree);
    let callee = prev.is_some_and(|p| match p.kind() {
        "identifier" => !KEYWORDS.contains(&e.text(p)),
        ">" => closes_turbofish(p, 1),
        ">>" => closes_turbofish(p, 2),
        "!" | "?" => true,
        "token_tree" => p.child(0).is_some_and(|c| matches!(c.kind(), "(" | "[")),
        _ => false,
    });
    !callee
}

/// The sibling before `node`, past comments.
fn previous_token(node: Node<'_>) -> Option<Node<'_>> {
    let mut prev = node.prev_sibling();
    while let Some(p) = prev.filter(|p| NORMALIZATION.comment_kinds.contains(&p.kind())) {
        prev = p.prev_sibling();
    }
    prev
}

/// True when `close`, a `>` or `>>` token that closes `depth` angle
/// brackets, ends generic arguments that `::<` opens, as in `f::<T>` or
/// `f::<Vec<T>>`.
fn closes_turbofish(close: Node<'_>, mut depth: usize) -> bool {
    let mut prev = previous_token(close);
    while let Some(p) = prev {
        match p.kind() {
            ">" => depth += 1,
            ">>" => depth += 2,
            "<" => {
                depth -= 1;
                if depth == 0 {
                    return previous_token(p).is_some_and(|q| q.kind() == "::");
                }
            }
            _ => {}
        }
        prev = previous_token(p);
    }
    false
}

/// The keywords of Rust that the grammar reads as an `identifier` in a token
/// tree. None of them is a callee. It reads the others, such as `return`, as
/// themselves, and `Self` can be called, as a tuple struct's constructor.
const KEYWORDS: &[&str] = &[
    "abstract", "become", "box", "do", "dyn", "else", "extern", "final", "in", "macro", "move",
    "override", "priv", "ref", "try", "typeof", "unsized", "virtual", "yield",
];

/// The one node that `block` holds, unless it is a statement that ends with
/// `;`, whose block's value is `()`. A block that holds one `let` or one
/// item, which no code writes without the braces, is unbraced as well:
/// nothing hashes as it does.
fn lone_expression(block: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = block.walk();
    let mut inner = block
        .named_children(&mut cursor)
        .filter(|n| !NORMALIZATION.comment_kinds.contains(&n.kind()));
    let only = inner.next()?;
    if inner.next().is_some() {
        return None;
    }
    let mut cursor = only.walk();
    let ends_with_semicolon = only.kind() == "expression_statement"
        && only.children(&mut cursor).any(|c| c.kind() == ";");
    (!ends_with_semicolon).then_some(only)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn impl_targets_reduce_to_the_type_name() {
        assert_eq!(
            impl_type_name("fmt::Wrapper<'a, T>").as_deref(),
            Some("Wrapper")
        );
        assert_eq!(impl_type_name("&mut Foo").as_deref(), Some("Foo"));
        assert_eq!(impl_type_name("dyn Handler").as_deref(), Some("Handler"));
    }

    #[test]
    fn impl_type_name_handles_dyn_lifetimes_and_rejects_tuples_slices() {
        assert_eq!(
            impl_type_name("dyn fmt::Handler<'a> + Send + 'static").as_deref(),
            Some("Handler")
        );
        assert_eq!(
            impl_type_name("&'a mut Wrapper<T>").as_deref(),
            Some("Wrapper")
        );
        assert_eq!(impl_type_name("dyn_foo").as_deref(), Some("dyn_foo"));
        assert_eq!(impl_type_name("(A, B)"), None);
        assert_eq!(impl_type_name("[u8]"), None);
        assert_eq!(impl_type_name("fn(u8) -> u8"), None);
    }
}
