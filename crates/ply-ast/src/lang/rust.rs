//! The Rust adapter.
//!
//! A symbol's name is the crate name from the nearest `Cargo.toml`, the module
//! path from the file path and any inline `mod` blocks, and the enclosing type
//! for methods: `ply_core::graph::KnowledgeGraph::compile_context`. A test is a
//! function with a `#[test]`-style attribute.

use std::path::Path;

use tree_sitter::Node;

use super::{Collector, Item, Language, Manifests, Normalization};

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
};

impl Language for Rust {
    fn name(&self) -> &'static str {
        "Rust"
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
        collect_items(root, cx, scope);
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

fn collect_items(node: Node, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).collect();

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
                scope.push(ty);
                collect_items(body, cx, scope);
                scope.pop();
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
                scope.push(name);
                collect_items(body, cx, scope);
                scope.pop();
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
        });

        // Trait methods are anchorable as `Trait::method`.
        if kind == "trait" {
            if let Some(body) = body_node {
                scope.push(name);
                collect_items(body, cx, scope);
                scope.pop();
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
        let text = cx.text(*n);
        let inner = text.trim_start_matches("#[").trim_end_matches(']');
        let path = inner.split('(').next().unwrap_or(inner).trim();
        path.rsplit("::").next().map(str::trim) == Some("test")
    })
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
