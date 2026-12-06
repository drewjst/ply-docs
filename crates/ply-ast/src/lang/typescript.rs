//! The TypeScript adapter, for `.ts`, `.tsx`, `.mts`, and `.cts` files.
//!
//! A symbol's name is the file's path without its extension, followed by any
//! enclosing namespaces and classes: `src::billing::service::BillingService::charge`.
//! A file named `index` takes its directory's name.
//!
//! The adapter indexes these declarations, at the top level and inside
//! namespaces, with or without `export`, `export default`, or `declare`:
//!
//! - Functions, function overloads, and `const`, `let`, and `var` bindings.
//!   A binding whose value is an arrow function or a function expression is a
//!   function.
//! - Classes and their methods, accessors, and fields, and the method
//!   signatures of interfaces.
//! - Interfaces, type aliases, and enums.
//! - Tests: calls to `it`, `test`, and `specify`, nested in calls to
//!   `describe`, `context`, and `suite`. See `test_call`.
//!
//! TypeScript lets one name have several declarations in a scope: function
//! and method overloads, a getter and a setter, and declaration merging, such
//! as an interface and a class with the same name. Each name in a scope is one
//! symbol, whose hashes cover every declaration of that name.
//!
//! Prettier changes tokens that carry no meaning: it adds and removes
//! parentheses and semicolons, swaps quote styles, rewrites number literals,
//! wraps a lone arrow parameter in parentheses, and adds a leading `|` to a
//! wrapped union. The normalization hashes the tree's shape and rewrites each
//! of those tokens to one form.

use std::borrow::Cow;
use std::path::Path;

use tree_sitter::Node;

use super::{Collector, Emitter, Item, Language, Manifests, Normalization, Structure};

pub struct TypeScript;

static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["comment", "html_comment"],
    tuple_kinds: &[],
    open_list_kinds: &[],
    function_kinds: &[
        "function_declaration",
        "generator_function_declaration",
        "method_definition",
    ],
    function_value_kinds: &[
        "arrow_function",
        "function_expression",
        "generator_function",
    ],
    // `export default () => {}` binds the function to the name `default`.
    binding_kinds: &[
        "variable_declarator",
        "public_field_definition",
        "export_statement",
    ],
    structure: Some(Structure {
        transparent_kinds: &["parenthesized_expression", "parenthesized_type"],
        dropped_leaf_kinds: &[";"],
        separator_kinds: &["object_type", "interface_body"],
        rewrite,
    }),
};

impl Language for TypeScript {
    fn name(&self) -> &'static str {
        "TypeScript"
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["ts", "tsx", "mts", "cts"]
    }

    fn grammar(&self, ext: &str) -> tree_sitter::Language {
        if ext == "tsx" {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        }
    }

    fn normalization(&self) -> &'static Normalization {
        &NORMALIZATION
    }

    /// The file's path without its extension, so `src/billing/service.ts` is
    /// `src::billing::service`. A file named `index` is its directory.
    fn module_scope(&self, rel: &Path, _manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        let mut parts: Vec<String> = rel
            .with_extension("")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect();
        if parts.last().map(String::as_str) == Some("index") {
            parts.pop();
        }
        parts
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let mut pending = Vec::new();
        statements(root, cx, scope, &mut pending);
        flush(cx, pending);
    }
}

/// A symbol whose declarations are not all seen yet.
struct Pending<'t> {
    segments: Vec<String>,
    kinds: Vec<&'static str>,
    is_test: bool,
    node: Node<'t>,
    declaration: Vec<Node<'t>>,
    body: Vec<Node<'t>>,
}

/// Adds a declaration. A declaration whose name is already in the scope joins
/// that symbol, so overloads, accessor pairs, and merged declarations are one
/// symbol. Tests never join: two tests with one name are ambiguous.
fn add<'t>(pending: &mut Vec<Pending<'t>>, item: Pending<'t>) {
    if !item.is_test {
        if let Some(existing) = pending
            .iter_mut()
            .find(|p| !p.is_test && p.segments == item.segments)
        {
            for kind in item.kinds {
                if !existing.kinds.contains(&kind) {
                    existing.kinds.push(kind);
                }
            }
            existing.declaration.extend(item.declaration);
            existing.body.extend(item.body);
            return;
        }
    }
    pending.push(item);
}

fn flush(cx: &mut Collector<'_>, pending: Vec<Pending<'_>>) {
    for p in pending {
        let kind = match p.kinds.as_slice() {
            [one] => *one,
            _ => "merged",
        };
        cx.emit(Item {
            segments: p.segments,
            kind,
            is_test: p.is_test,
            node: p.node,
            declaration: p.declaration,
            body: p.body,
        });
    }
}

fn named(scope: &[String], name: String) -> Vec<String> {
    let mut segments = scope.to_vec();
    segments.push(name);
    segments
}

/// Walks a list of statements: a file, or the body of a namespace.
fn statements<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    pending: &mut Vec<Pending<'t>>,
) {
    let mut cursor = node.walk();
    let children: Vec<Node<'t>> = node.named_children(&mut cursor).collect();
    for child in children {
        declaration(child, Vec::new(), cx, scope, pending);
    }
}

/// Handles one statement. `prefix` holds the nodes of enclosing `export` and
/// `declare` wrappers that belong to the declaration hash: the keywords and
/// any decorators.
fn declaration<'t>(
    node: Node<'t>,
    mut prefix: Vec<Node<'t>>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    pending: &mut Vec<Pending<'t>>,
) {
    match node.kind() {
        "export_statement" | "ambient_declaration" => {
            let inner = node
                .child_by_field_name("declaration")
                .or_else(|| node.child_by_field_name("value"))
                .or_else(|| {
                    // `declare` wraps its declaration without a field name.
                    let mut cursor = node.walk();
                    let last = node.named_children(&mut cursor).last();
                    last
                });
            let Some(inner) = inner else {
                return;
            };
            let mut cursor = node.walk();
            prefix.extend(
                node.children(&mut cursor)
                    .filter(|c| c.id() != inner.id() && c.kind() != "comment"),
            );
            // `export default function () {}` has no name of its own.
            let fallback = (node.kind() == "export_statement"
                && node.child_by_field_name("value").is_some())
            .then_some("default");
            declaration_with_line(inner, node, prefix, fallback, cx, scope, pending);
        }
        "expression_statement" => {
            let Some(inner) = node.named_child(0) else {
                return;
            };
            match inner.kind() {
                "internal_module" | "module" => {
                    declaration_with_line(inner, node, prefix, None, cx, scope, pending)
                }
                "call_expression" => test_calls(inner, &[], cx, scope, pending),
                _ => {}
            }
        }
        _ => declaration_with_line(node, node, prefix, None, cx, scope, pending),
    }
}

/// Handles a declaration whose first line is the first line of `line_node`.
/// A declaration without a name of its own takes `fallback`, if any.
fn declaration_with_line<'t>(
    node: Node<'t>,
    line_node: Node<'t>,
    prefix: Vec<Node<'t>>,
    fallback: Option<&str>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    pending: &mut Vec<Pending<'t>>,
) {
    let name = |n: Node<'_>| {
        n.child_by_field_name("name")
            .map(|n| unquote(cx.text(n)))
            .or_else(|| fallback.map(str::to_string))
    };
    let kind = match node.kind() {
        "function_declaration" | "generator_function_declaration" | "function_signature" => "fn",
        // Reached only through `export default`.
        "function_expression" | "generator_function" | "arrow_function" => "fn",
        "class_declaration" | "abstract_class_declaration" | "class" => "class",
        "interface_declaration" => "interface",
        "type_alias_declaration" => "type",
        "enum_declaration" => "enum",
        "lexical_declaration" | "variable_declaration" => {
            bindings(node, line_node, prefix, cx, scope, pending);
            return;
        }
        "internal_module" | "module" => {
            // `namespace A.B {}` nests two scopes.
            let Some(name) = name(node) else {
                return;
            };
            let Some(body) = node.child_by_field_name("body") else {
                return;
            };
            let depth = scope.len();
            scope.extend(name.split('.').map(str::to_string));
            statements(body, cx, scope, pending);
            scope.truncate(depth);
            return;
        }
        "statement_block" if prefix.iter().any(|p| p.kind() == "global") => {
            // `declare global { ... }`
            scope.push("global".to_string());
            statements(node, cx, scope, pending);
            scope.pop();
            return;
        }
        _ => return,
    };
    let Some(symbol) = name(node) else {
        return;
    };
    let segments = named(scope, symbol.clone());
    let body_node = node.child_by_field_name("body");
    let body = match kind {
        // A type alias has no body: its definition is its declaration.
        "type" => vec![node],
        _ => body_node.into_iter().collect(),
    };
    let mut declaration = prefix;
    declaration.push(node);
    add(
        pending,
        Pending {
            segments,
            kinds: vec![kind],
            is_test: false,
            node: line_node,
            declaration,
            body,
        },
    );

    // Class members are anchorable as `Class::member`, and interface method
    // signatures as `Interface::method`.
    if matches!(kind, "class" | "interface") {
        if let Some(body) = body_node {
            scope.push(symbol);
            members(body, cx, scope, pending);
            scope.pop();
        }
    }
}

/// Handles `const`, `let`, and `var`. Each binding to a plain name is a
/// symbol; destructuring patterns are not.
fn bindings<'t>(
    node: Node<'t>,
    line_node: Node<'t>,
    prefix: Vec<Node<'t>>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let mut cursor = node.walk();
    let children: Vec<Node<'t>> = node.children(&mut cursor).collect();
    // The `const`, `let`, or `var` keyword.
    let keyword = children.first().copied();
    for declarator in children
        .iter()
        .filter(|c| c.kind() == "variable_declarator")
    {
        let Some(name) = declarator.child_by_field_name("name") else {
            continue;
        };
        if name.kind() != "identifier" {
            continue;
        }
        let function = function_value(declarator.child_by_field_name("value"));
        let kind = if function.is_some() {
            "fn"
        } else {
            match keyword.map(|k| k.kind()) {
                Some("let") => "let",
                Some("var") => "var",
                _ => "const",
            }
        };
        let mut declaration = prefix.clone();
        declaration.extend(keyword);
        declaration.push(*declarator);
        // A function's body is its body. A value has no body apart from its
        // declaration, as for a Rust `const`.
        let body = match function {
            Some(f) => f.child_by_field_name("body").into_iter().collect(),
            None => vec![*declarator],
        };
        add(
            pending,
            Pending {
                segments: named(scope, cx.text(name).to_string()),
                kinds: vec![kind],
                is_test: false,
                node: line_node,
                declaration,
                body,
            },
        );
    }
}

fn is_function(kind: &str) -> bool {
    matches!(
        kind,
        "arrow_function" | "function_expression" | "generator_function" | "function"
    )
}

/// The function that `value` is, looking through parentheses, which a
/// formatter adds and removes: `(<T>(x: T) => x)` is a function.
fn function_value(value: Option<Node<'_>>) -> Option<Node<'_>> {
    let mut value = value?;
    while value.kind() == "parenthesized_expression" {
        value = value.named_child(0)?;
    }
    is_function(value.kind()).then_some(value)
}

/// Walks the body of a class or an interface. Decorators are siblings of the
/// member that they decorate, and belong to its declaration.
fn members<'t>(
    body: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let mut cursor = body.walk();
    let children: Vec<Node<'t>> = body.named_children(&mut cursor).collect();
    let mut decorators: Vec<Node<'t>> = Vec::new();
    for child in children {
        match child.kind() {
            "decorator" => {
                decorators.push(child);
                continue;
            }
            "comment" => continue,
            _ => {}
        }
        let attached = std::mem::take(&mut decorators);
        let kind = match child.kind() {
            "method_definition" | "method_signature" | "abstract_method_signature" => "method",
            "public_field_definition" => "field",
            _ => continue,
        };
        let Some(name_node) = child
            .child_by_field_name("name")
            .or_else(|| child.child_by_field_name("property"))
        else {
            continue;
        };
        // A computed name such as `[Symbol.iterator]` cannot be written in an anchor.
        if name_node.kind() == "computed_property_name" {
            continue;
        }
        let value = child.child_by_field_name("value");
        let function = function_value(value);
        let (kind, body) = match (kind, function) {
            ("field", Some(f)) => (
                "method",
                f.child_by_field_name("body").into_iter().collect(),
            ),
            ("field", None) => ("field", value.into_iter().collect()),
            _ => (
                kind,
                child.child_by_field_name("body").into_iter().collect(),
            ),
        };
        let mut declaration = attached;
        let line_node = declaration.first().copied().unwrap_or(child);
        declaration.push(child);
        add(
            pending,
            Pending {
                segments: named(scope, unquote(cx.text(name_node))),
                kinds: vec![kind],
                is_test: false,
                node: line_node,
                declaration,
                body,
            },
        );
    }
}

/// Test framework calls that group tests: `describe`, `context`, `suite`, and
/// Jasmine's `fdescribe` and `xdescribe`. Playwright groups tests with
/// `test.describe`.
const GROUPS: &[&str] = &["describe", "context", "suite", "fdescribe", "xdescribe"];
/// Test framework calls that declare a test.
const TESTS: &[&str] = &["it", "test", "specify", "fit", "xit", "xtest"];
/// Properties that modify a group or a test without changing what it is, as
/// in `it.skip` or `test.describe.serial`. A modifier is part of the test's
/// declaration, so `it` to `it.skip` is a signature change.
const MODIFIERS: &[&str] = &[
    "only",
    "skip",
    "todo",
    "concurrent",
    "sequential",
    "serial",
    "parallel",
    "shuffle",
    "each",
    "failing",
    "fails",
    "fixme",
    "skipIf",
    "runIf",
    "for",
];

/// What a call to a test framework declares.
#[derive(Debug, PartialEq, Eq)]
enum Role {
    Group,
    Test,
}

/// Classifies a call such as `it("charges once", async () => {})`.
///
/// Tests in TypeScript are calls, not declarations, so this is the hard case
/// of the adapter. A test's name is its first argument: a string, a template
/// without substitutions, or, for any other expression such as
/// `BillingService.name`, the expression's source text. Its body is its first
/// function argument. A parameterized call such as `it.each(table)("adds %i", fn)`
/// is a test whose name is the pattern. A call that is not at the top level
/// of a file, a namespace, or a group callback is not a test.
fn test_call<'t>(call: Node<'t>, cx: &Collector<'_>) -> Option<(Role, String, Option<Node<'t>>)> {
    let mut callee = call.child_by_field_name("function")?;
    // `it.each(table)(...)` and `it.skipIf(cond)(...)`
    if callee.kind() == "call_expression" {
        callee = callee.child_by_field_name("function")?;
    }
    let mut properties = Vec::new();
    while callee.kind() == "member_expression" {
        properties.push(cx.text(callee.child_by_field_name("property")?));
        callee = callee.child_by_field_name("object")?;
    }
    if callee.kind() != "identifier" {
        return None;
    }
    let root = cx.text(callee);
    let describes = properties.iter().filter(|p| **p == "describe").count();
    let others_are_modifiers = properties
        .iter()
        .all(|p| *p == "describe" || MODIFIERS.contains(p));
    if !others_are_modifiers {
        return None;
    }
    let role = if (GROUPS.contains(&root) && describes == 0) || (root == "test" && describes == 1) {
        Role::Group
    } else if TESTS.contains(&root) && describes == 0 {
        Role::Test
    } else {
        return None;
    };

    let arguments = call.child_by_field_name("arguments")?;
    let mut cursor = arguments.walk();
    let args: Vec<Node<'t>> = arguments
        .named_children(&mut cursor)
        .filter(|a| a.kind() != "comment")
        .collect();
    let first = args.first()?;
    let name = match first.kind() {
        "string" | "template_string" => {
            let text = cx.text(*first);
            text.get(1..text.len().saturating_sub(1))
                .unwrap_or("")
                .to_string()
        }
        _ => cx.text(*first).to_string(),
    };
    // An anchor is one line, so a name that spans lines is read with each
    // run of whitespace as one space.
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.contains("::") {
        return None;
    }
    let callback = args[1..].iter().copied().find(|a| is_function(a.kind()));
    Some((role, name, callback))
}

/// Handles a call statement that might be a test or a group of tests.
/// `groups` holds the callee nodes of the enclosing groups: `describe.skip`
/// switches off every test inside it, so it belongs to each test's declaration.
fn test_calls<'t>(
    call: Node<'t>,
    groups: &[Node<'t>],
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some((role, name, callback)) = test_call(call, cx) else {
        return;
    };
    let Some(callee) = call.child_by_field_name("function") else {
        return;
    };
    match role {
        Role::Test => {
            // The declaration is the call without the callback's body: the
            // callee with its modifiers and table, every other argument, such
            // as the name and a timeout, and the callback's parameters.
            let mut declaration = groups.to_vec();
            declaration.push(callee);
            if let Some(arguments) = call.child_by_field_name("arguments") {
                let mut cursor = arguments.walk();
                for arg in arguments.named_children(&mut cursor) {
                    if Some(arg.id()) == callback.map(|c| c.id()) {
                        declaration
                            .extend(callback.and_then(|c| c.child_by_field_name("parameters")));
                        declaration
                            .extend(callback.and_then(|c| c.child_by_field_name("parameter")));
                    } else {
                        declaration.push(arg);
                    }
                }
            }
            add(
                pending,
                Pending {
                    segments: named(scope, name),
                    kinds: vec!["test"],
                    is_test: true,
                    node: call,
                    declaration,
                    body: callback
                        .and_then(|f| f.child_by_field_name("body"))
                        .into_iter()
                        .collect(),
                },
            );
        }
        Role::Group => {
            let Some(body) = callback.and_then(|f| f.child_by_field_name("body")) else {
                return;
            };
            let mut groups = groups.to_vec();
            groups.push(callee);
            scope.push(name);
            let mut cursor = body.walk();
            let children: Vec<Node<'t>> = body.named_children(&mut cursor).collect();
            for statement in children {
                if statement.kind() != "expression_statement" {
                    continue;
                }
                if let Some(inner) = statement.named_child(0) {
                    if inner.kind() == "call_expression" {
                        test_calls(inner, &groups, cx, scope, pending);
                    }
                }
            }
            scope.pop();
        }
    }
}

/// Removes the quotes from a quoted name such as `'charge'` in `'charge'() {}`.
fn unquote(text: &str) -> String {
    let quoted = text.len() >= 2
        && (text.starts_with('"') && text.ends_with('"')
            || text.starts_with('\'') && text.ends_with('\''));
    if quoted {
        text[1..text.len() - 1].to_string()
    } else {
        text.to_string()
    }
}

/// Rewrites the tokens that prettier changes without changing the code.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    match node.kind() {
        // `'a'` and `"a"`, and `'it\'s'` and `"it's"`, are the same string.
        "string" => {
            let value = string_value(e, node);
            // `{ "a": 1 }` and `{ a: 1 }` are the same key.
            if matches!(field, Some("key" | "name" | "property")) && is_identifier(&value) {
                if let Some(field) = field {
                    e.field(field);
                }
                e.push(value);
                return true;
            }
            if let Some(field) = field {
                e.field(field);
            }
            e.push(format!("\u{4}{value}"));
            true
        }
        // A stray `;`, such as the leading `;` that prettier writes before `[`
        // or `(` when semicolons are off. The shape markers keep `if (a);`
        // distinct from `if (a) b();`: the field marker of the empty branch
        // stays, and `b()` falls outside the `if`.
        "empty_statement" => true,
        // `1.50`, `1.5`, and `1.5e+0` differ only in spelling.
        "number" => {
            if let Some(field) = field {
                e.field(field);
            }
            e.push(normalize_number(e.text(node)));
            true
        }
        // `x => x` is `(x) => x`.
        "identifier" if field == Some("parameter") => {
            e.field("parameters");
            e.open("formal_parameters");
            e.push("(");
            e.open("required_parameter");
            e.field("pattern");
            e.push(e.text(node));
            e.close();
            e.push(")");
            e.close();
            true
        }
        // `new Foo` is `new Foo()`.
        "new_expression" if node.child_by_field_name("arguments").is_none() => {
            if let Some(field) = field {
                e.field(field);
            }
            e.open("new_expression");
            e.children(node, false);
            e.field("arguments");
            e.open("arguments");
            e.push("(");
            e.push(")");
            e.close();
            e.close();
            true
        }
        // Prettier starts a wrapped union with `|`, and the grammar parses
        // `| "a"` as a union of one member. Such a union is its member.
        "union_type" | "intersection_type" => {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node
                .children(&mut cursor)
                .filter(|c| c.kind() != "comment")
                .collect();
            match children.as_slice() {
                [op, member] if matches!(op.kind(), "|" | "&") => {
                    e.node_in_field(*member, field);
                    true
                }
                _ => false,
            }
        }
        _ => false,
    }
}

/// The value of a string literal, with the escapes that prettier adds and
/// removes (`\'` and `\"`) replaced by the quote itself.
fn string_value(e: &Emitter<'_, '_>, node: Node<'_>) -> String {
    let mut value = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "string_fragment" => value.push_str(e.text(child)),
            "escape_sequence" => match e.text(child) {
                "\\'" => value.push('\''),
                "\\\"" => value.push('"'),
                other => value.push_str(other),
            },
            _ => {}
        }
    }
    value
}

fn is_identifier(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_' || c == '$')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '$')
}

/// Spells a number literal the way prettier does: lowercase, no `+` or leading
/// zeros in the exponent, no trailing zeros after the decimal point, and no
/// trailing or leading dot.
fn normalize_number(text: &str) -> Cow<'static, str> {
    let lower = text.to_ascii_lowercase();
    let radix = ["0x", "0b", "0o"].iter().any(|p| lower.starts_with(p));
    if radix || lower.ends_with('n') {
        return Cow::Owned(lower);
    }
    let (mantissa, exponent) = match lower.split_once('e') {
        Some((m, e)) => (m.to_string(), Some(e.to_string())),
        None => (lower, None),
    };
    let mut mantissa = mantissa;
    if mantissa.contains('.') {
        mantissa = mantissa
            .trim_end_matches('0')
            .trim_end_matches('.')
            .to_string();
    }
    if mantissa.starts_with('.') {
        mantissa.insert(0, '0');
    }
    if mantissa.is_empty() {
        mantissa.push('0');
    }
    match exponent {
        Some(exp) => {
            let (sign, digits) = match exp.strip_prefix('-') {
                Some(d) => ("-", d),
                None => ("", exp.trim_start_matches('+')),
            };
            let digits = digits.trim_start_matches('0');
            let digits = if digits.is_empty() { "0" } else { digits };
            Cow::Owned(format!("{mantissa}e{sign}{digits}"))
        }
        None => Cow::Owned(mantissa),
    }
}

#[cfg(test)]
mod tests {
    use crate::{Resolution, SymbolIndex, SymbolRecord};

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("src/billing.ts", src)]).unwrap()
    }

    fn unique<'a>(idx: &'a SymbolIndex, target: &str) -> &'a SymbolRecord {
        match idx.resolve(target) {
            Resolution::Unique(s) => s,
            other => panic!("expected `{target}` to resolve uniquely, got {other:?}"),
        }
    }

    fn hashes(src: &str, target: &str) -> (String, String) {
        let idx = index(src);
        let sym = unique(&idx, target);
        (sym.sig_hash.clone(), sym.body_hash.clone())
    }

    const BASE: &str = r#"
@Injectable()
export class BillingService {
  private retries = 3;
  constructor(private readonly repo: Repo) {}
  async charge(amount: number, opts: Options = {}): Promise<Receipt> {
    const total = (amount + fee) * rate;
    const kind: Kind = "card";
    return this.repo.save({ "total": total, kind }, (r) => r.id, new Audit);
  }
}
export type Kind =
  | "card"
  | "bank";
export const LIMIT = 1.50;
"#;

    /// What prettier changes, written the other way: single quotes, no
    /// semicolons, redundant parentheses, an unwrapped arrow parameter,
    /// trailing commas, quoted keys, `new` without arguments, number spelling,
    /// and comments. If any of these registered as drift, every prettier run
    /// would demand a re-ack and the signal would be ignored.
    const REFORMATTED: &str = r#"
// The billing entry point.
@Injectable()
export class BillingService {
  private retries = (3)
  constructor(
    private readonly repo: Repo, // injected
  ) {}
  /** Charges the card. */
  async charge(
    amount: number,
    opts: Options = {},
  ): Promise<Receipt> {
    const total = ((amount + fee)) * rate
    const kind: Kind = 'card'
    return this.repo.save({ total: total, kind, }, r => r.id, new Audit())
  }
}
export type Kind = "card" | 'bank'
export const LIMIT = 1.5
"#;

    #[test]
    fn typescript_formatting_and_comments_do_not_change_hashes() {
        for target in [
            "BillingService",
            "BillingService::charge",
            "BillingService::retries",
            "BillingService::constructor",
            "Kind",
            "LIMIT",
        ] {
            assert_eq!(
                hashes(BASE, target),
                hashes(REFORMATTED, target),
                "{target}"
            );
        }
    }

    /// Dropping parentheses and semicolons is safe only because the tree's
    /// shape is hashed. Without it, these edits change behavior and leave the
    /// token stream as it was.
    #[test]
    fn typescript_precedence_and_statement_boundaries_are_not_formatting() {
        let body = |b: &str| hashes(&format!("export function f(a, b, c) {{\n{b}\n}}"), "f").1;
        assert_ne!(body("return (a + b) * c;"), body("return a + b * c;"));
        // Automatic semicolon insertion: without `;`, `(c)` calls `b`.
        assert_ne!(body("x = b;\n(c);"), body("x = b\n(c)"));
        assert_ne!(body("if (a) b();"), body("if (a); b();"));
    }

    /// The line-based extractor stopped reading a body after 200 lines.
    #[test]
    fn typescript_body_change_late_in_a_long_function_is_detected() {
        let make = |tail: &str| {
            let mut s = String::from("export function longFn(): number {\n");
            for i in 0..400 {
                s.push_str(&format!("  const a{i} = {i};\n"));
            }
            s.push_str(tail);
            s.push_str("\n}\n");
            s
        };
        let (a, b) = (
            hashes(&make("  return 1;"), "longFn"),
            hashes(&make("  return 2;"), "longFn"),
        );
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    /// Quote style is formatting, so the string's value must still reach the
    /// hash, including after an escaped quote.
    #[test]
    fn typescript_change_inside_a_string_is_detected() {
        let body = |s: &str| hashes(&format!("export const url = () => {s};"), "url").1;
        assert_ne!(
            body(r#""http://example.com/a""#),
            body(r#""http://example.com/b""#)
        );
        assert_eq!(body(r#"'it\'s'"#), body(r#""it's""#));
        assert_ne!(body(r#""it's""#), body(r#""its""#));
        assert_ne!(body("`a${x}b`"), body("`a${x}c`"));
    }

    /// Two classes with one name in two files must not resolve to the first
    /// one found. The anchor is reported and can be qualified.
    #[test]
    fn typescript_ambiguous_names_are_reported_and_resolved_by_qualifying() {
        let idx = SymbolIndex::from_sources(&[
            ("src/a/config.ts", "export class Config { load() {} }"),
            ("src/b/index.ts", "export class Config { load() {} }"),
        ])
        .unwrap();
        assert!(matches!(idx.resolve("Config::load"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(
            unique(&idx, "config::Config::load").fqn,
            "src::a::config::Config::load"
        );
        // `index.ts` takes its directory's name.
        assert_eq!(unique(&idx, "b::Config::load").fqn, "src::b::Config::load");
        assert_eq!(
            unique(&idx, "src/b/index.ts::Config::load").fqn,
            "src::b::Config::load"
        );
    }

    const TESTS: &str = r#"
export function rejectsDuplicates() {}

describe("BillingService", () => {
  const helper = () => {};
  beforeEach(() => {});

  it("rejects a duplicate key", async () => {
    expect(charge(1)).rejects.toThrow();
  });

  describe("refunds", () => {
    test("are idempotent", () => {}, 5000);
  });

  it.each([1, 2])("charges %i once", (n) => {});
});

test.describe("checkout", () => {
  test("pays", async ({ page }) => {});
});
"#;

    /// Tests are calls, not declarations. A `[[test:...]]` anchor must resolve
    /// to a test call and never to a function, a helper, or a hook.
    #[test]
    fn typescript_test_anchors_resolve_only_to_tests() {
        let idx = index(TESTS);
        let found = |t: &str| matches!(idx.resolve_test(t), Resolution::Unique(s) if s.is_test);
        assert!(found("BillingService::rejects a duplicate key"));
        assert!(found("refunds::are idempotent"));
        assert!(found("charges %i once"));
        assert!(found("checkout::pays"));
        assert_eq!(idx.resolve_test("rejectsDuplicates"), Resolution::Missing);
        assert_eq!(
            idx.resolve_test("BillingService::helper"),
            Resolution::Missing
        );
        assert_eq!(idx.resolve_test("beforeEach"), Resolution::Missing);
        assert_eq!(
            unique(&idx, "BillingService::rejects a duplicate key").fqn,
            "src::billing::BillingService::rejects a duplicate key"
        );
    }

    /// Skipping a test, or the group around it, switches off the evidence that
    /// the test gives, so it is a signature change. An edit to the test's code
    /// is a body change.
    #[test]
    fn typescript_skipping_a_test_is_a_signature_change() {
        let name = "BillingService::rejects a duplicate key";
        let base = hashes(TESTS, name);
        let skipped = hashes(
            &TESTS.replace("  it(\"rejects", "  it.skip(\"rejects"),
            name,
        );
        let group = hashes(
            &TESTS.replace(
                "describe(\"BillingService\"",
                "describe.skip(\"BillingService\"",
            ),
            name,
        );
        let gutted = hashes(
            &TESTS.replace(".rejects.toThrow()", ".resolves.toBe(1)"),
            name,
        );
        assert_ne!(base.0, skipped.0);
        assert_eq!(base.1, skipped.1);
        assert_ne!(base.0, group.0);
        assert_eq!(base.0, gutted.0);
        assert_ne!(base.1, gutted.1);
    }

    /// A default parameter value and a decorator argument are part of a
    /// declaration even when they are arrow functions. Skipping every arrow
    /// function body hid `@Field(() => Int)` changing to `@Field(() => String)`.
    #[test]
    fn typescript_arrow_functions_in_a_signature_are_part_of_it() {
        let class = |t: &str| {
            hashes(
                &format!("export class A {{\n  @Field(() => {t})\n  count = 0;\n}}"),
                "A::count",
            )
            .0
        };
        assert_ne!(class("Int"), class("String"));
        let f = |d: &str| {
            hashes(
                &format!("export function eq(cmp = (a, b) => a {d} b) {{}}"),
                "eq",
            )
            .0
        };
        assert_ne!(f("==="), f("!=="));
    }

    /// Overloads and a getter and setter pair share a name. Each name in a
    /// scope is one symbol, so the anchor resolves, and an edit to any of the
    /// declarations is drift on it.
    #[test]
    fn typescript_overloads_and_accessors_are_one_symbol() {
        let src = r#"
export class Cart {
  get total(): number { return this.t; }
  set total(v: number) { this.t = v; }
  add(item: string): void;
  add(item: number): void;
  add(item: any): void { this.items.push(item); }
}
export function parse(x: string): number;
export function parse(x: any) { return Number(x); }
"#;
        let idx = index(src);
        for target in ["Cart::total", "Cart::add", "parse"] {
            unique(&idx, target);
        }
        let changed = src.replace("this.t = v", "this.t = -v");
        assert_ne!(
            hashes(src, "Cart::total").1,
            hashes(&changed, "Cart::total").1
        );
        let narrowed = src.replace("add(item: number): void;\n", "");
        assert_ne!(hashes(src, "Cart::add").0, hashes(&narrowed, "Cart::add").0);
    }

    /// Text that looks like a declaration inside a string, a comment, or a
    /// function body is not an anchorable symbol.
    #[test]
    fn typescript_items_in_strings_comments_and_bodies_are_not_indexed() {
        let idx = index(
            r#"
// export function commentedOut() {}
export function outer(): string {
  function localHelper() {}
  return "function inAString() {}";
}
"#,
        );
        let names: Vec<&str> = idx.symbols().iter().map(|s| s.fqn.as_str()).collect();
        assert_eq!(names, vec!["src::billing::outer"]);
    }

    #[test]
    fn typescript_declarations_are_named_by_file_namespace_and_class() {
        let idx = SymbolIndex::from_sources(&[(
            "web/src/api.tsx",
            r#"
export namespace Billing.V1 { export function charge() {} }
export interface Repo { save(x: string): void; id: string }
export enum Kind { A, B }
export default function () { return <div />; }
export const handler = async (e: Event) => e, other = 2;
"#,
        )])
        .unwrap();
        let fqns: Vec<(&str, &str)> = idx
            .symbols()
            .iter()
            .map(|s| (s.fqn.as_str(), s.kind.as_str()))
            .collect();
        assert_eq!(
            fqns,
            vec![
                ("web::src::api::Billing::V1::charge", "fn"),
                ("web::src::api::Repo", "interface"),
                ("web::src::api::Repo::save", "method"),
                ("web::src::api::Kind", "enum"),
                ("web::src::api::default", "fn"),
                ("web::src::api::handler", "fn"),
                ("web::src::api::other", "const"),
            ]
        );

        // The body of a default export is its body, not its signature.
        let default = |b: &str| {
            hashes(
                &format!("export default () => {{ return {b}; }}"),
                "default",
            )
        };
        let (a, b) = (default("1"), default("2"));
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }
}
