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

use super::{
    add, flush, named, Collector, Emitter, Language, Manifests, Normalization, Pending, Structure,
};

pub struct TypeScript;

/// Shared with the JavaScript adapter, which reads the same syntax tree.
pub(super) static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["comment", "html_comment"],
    tuple_kinds: &[],
    open_list_kinds: &[],
    function_kinds: &["function_declaration", "generator_function_declaration"],
    // `method_definition` also appears in object literals (such as default
    // parameters and decorators), so its body is skipped only when it is a
    // direct member of a `class_body` or the root of a method's declaration.
    function_value_kinds: &[
        "arrow_function",
        "function_expression",
        "generator_function",
        "method_definition",
    ],
    // `export default () => {}` binds the function to the name `default`.
    binding_kinds: &[
        "variable_declarator",
        "public_field_definition",
        "export_statement",
        "class_body",
    ],
    structure: Some(Structure {
        transparent_kinds: &["parenthesized_expression", "parenthesized_type"],
        dropped_leaf_kinds: &[";"],
        separator_kinds: &["object_type", "interface_body"],
    }),
    rewrite: Some(rewrite),
};

impl Language for TypeScript {
    fn name(&self) -> &'static str {
        "TypeScript"
    }

    fn hash_rules(&self) -> u32 {
        1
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
        path_scope(rel)
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let mut pending = Vec::new();
        statements(root, cx, scope, &mut pending);
        flush(cx, pending);
    }
}

/// The file's path without its extension, so `src/billing/service.ts` is
/// `src::billing::service`. A file named `index` is its directory.
pub(super) fn path_scope(rel: &Path) -> Vec<String> {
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

/// Handles one top-level statement of a file.
pub(super) fn statement<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    pending: &mut Vec<Pending<'t>>,
) {
    declaration(node, node, Vec::new(), cx, scope, pending);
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
        statement(child, cx, scope, pending);
    }
}

/// Handles one statement. `prefix` holds the nodes of enclosing `export` and
/// `declare` wrappers that belong to the declaration hash: the keywords and
/// any decorators.
fn declaration<'t>(
    node: Node<'t>,
    line_node: Node<'t>,
    mut prefix: Vec<Node<'t>>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    pending: &mut Vec<Pending<'t>>,
) {
    match node.kind() {
        "export_statement" | "ambient_declaration" => {
            let inner = if node.kind() == "export_statement" {
                node.child_by_field_name("declaration")
                    .or_else(|| node.child_by_field_name("value"))
            } else {
                // `declare` wraps its declaration without a field name.
                let mut cursor = node.walk();
                let last = node
                    .named_children(&mut cursor)
                    .filter(|c| !matches!(c.kind(), "comment" | "html_comment"))
                    .last();
                last
            };
            let Some(inner) = inner else {
                return;
            };
            let mut cursor = node.walk();
            prefix.extend(node.children(&mut cursor).filter(|c| {
                c.id() != inner.id() && !matches!(c.kind(), "comment" | "html_comment")
            }));
            // `export declare ...` nests `ambient_declaration` inside `export_statement`.
            if inner.kind() == "ambient_declaration" {
                declaration(inner, line_node, prefix, cx, scope, pending);
                return;
            }
            // Look through redundant parens on `export default (() => {})`.
            let mut target = inner;
            while target.kind() == "parenthesized_expression" {
                let Some(child) = target.named_child(0) else {
                    return;
                };
                target = child;
            }
            // `export default function () {}` has no name of its own.
            let fallback = (node.kind() == "export_statement"
                && node.child_by_field_name("value").is_some())
            .then_some("default");
            declaration_with_line(target, line_node, prefix, fallback, cx, scope, pending);
        }
        "expression_statement" => {
            let Some(inner) = node.named_child(0) else {
                return;
            };
            match inner.kind() {
                "internal_module" | "module" => {
                    declaration_with_line(inner, line_node, prefix, None, cx, scope, pending)
                }
                "call_expression" => test_calls(inner, &[], cx, scope, pending),
                _ => {}
            }
        }
        _ => declaration_with_line(node, line_node, prefix, None, cx, scope, pending),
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
            .map(|n| node_name(n, cx))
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
            // `namespace A.B {}` nests two scopes; a string module name such as
            // `declare module "./styles.css"` is one scope segment.
            let Some(name_node) = node.child_by_field_name("name") else {
                return;
            };
            let Some(body) = node.child_by_field_name("body") else {
                return;
            };
            let depth = scope.len();
            if name_node.kind() == "string" {
                let name = string_literal_value(name_node, |n| cx.text(n));
                if name.is_empty() {
                    return;
                }
                scope.push(name);
            } else {
                let parts: Vec<String> = cx
                    .text(name_node)
                    .split('.')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
                if parts.is_empty() {
                    return;
                }
                scope.extend(parts);
            }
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
    // A member's meaning depends on its class or interface: the decorators,
    // the `export` and `declare` keywords, the type parameters, and what it
    // extends and implements. Those cover the member's declaration too,
    // without the other members.
    let header = matches!(kind, "class" | "interface").then(|| declaration.clone());
    add(
        pending,
        Pending {
            segments,
            kinds: vec![kind],
            is_test: false,
            node: line_node,
            declaration,
            body,
            context: Vec::new(),
        },
    );

    // Class members are anchorable as `Class::member`, and interface method
    // signatures as `Interface::method`.
    if let (Some(header), Some(body)) = (header, body_node) {
        scope.push(symbol);
        members(body, &header, cx, scope, pending);
        scope.pop();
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
        // A function's body is its body, and so is the body of a function
        // that the value wraps. A value has no body apart from its
        // declaration, as for a Rust `const`.
        let body = match function
            .or_else(|| wrapped_function(declarator.child_by_field_name("value"), cx.source()))
        {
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
                context: Vec::new(),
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
pub(super) fn function_value(value: Option<Node<'_>>) -> Option<Node<'_>> {
    let mut value = value?;
    while value.kind() == "parenthesized_expression" {
        value = value.named_child(0)?;
    }
    is_function(value.kind()).then_some(value)
}

/// The function that `value` wraps in a call, such as the component in
/// `memo((props) => { ... })` or the callback in `useCallback(() => { ... },
/// [a])`: the one function among the call's arguments. When no argument is a
/// function and one argument is a call, as in `memo(forwardRef((props, ref)
/// => { ... }))`, the function that call wraps.
///
/// A declaration hash skips the function's body, and the symbol's body is
/// that function's body, as for a binding whose value is the function. A
/// call with more than one function argument, such as `p.then(a, b)`, wraps
/// none, and neither does a call of an array or promise method that
/// [`COMPUTING_METHODS`] lists, such as `items.reduce((a, b) => a + b, 0)`:
/// its function computes the value, so the function is part of the value.
pub(super) fn wrapped_function<'t>(value: Option<Node<'t>>, src: &[u8]) -> Option<Node<'t>> {
    let mut value = unparenthesized(value?)?;
    loop {
        if value.kind() != "call_expression" || calls_computing_method(value, src) {
            return None;
        }
        // A tagged template, such as `` css`...` ``, takes no function.
        let args = value.child_by_field_name("arguments")?;
        let mut cursor = args.walk();
        let args: Vec<Node<'_>> = args
            .named_children(&mut cursor)
            .filter_map(unparenthesized)
            .filter(|a| !matches!(a.kind(), "comment" | "html_comment"))
            .collect();
        let mut functions = args.iter().filter(|a| is_function(a.kind()));
        match (functions.next(), functions.next()) {
            (Some(f), None) => return Some(*f),
            (Some(_), Some(_)) => return None,
            (None, _) => {}
        }
        let mut calls = args.iter().filter(|a| a.kind() == "call_expression");
        match (calls.next(), calls.next()) {
            (Some(call), None) => value = *call,
            _ => return None,
        }
    }
}

/// The methods of JavaScript's arrays and promises that call a function to
/// compute the value they return. A library's wrappers, such as `memo` or
/// `debounce`, return a function, and no list of them could be complete.
const COMPUTING_METHODS: &[&str] = &[
    "every",
    "filter",
    "find",
    "findIndex",
    "findLast",
    "findLastIndex",
    "flatMap",
    "forEach",
    "map",
    "reduce",
    "reduceRight",
    "some",
    "sort",
    "toSorted",
    "then",
    "catch",
    "finally",
];

/// True when `call` calls a method that [`COMPUTING_METHODS`] lists, as in
/// `items.map(f)` or `items?.map(f)`.
fn calls_computing_method(call: Node<'_>, src: &[u8]) -> bool {
    call.child_by_field_name("function")
        .and_then(|f| f.child_by_field_name("property"))
        .is_some_and(|p| COMPUTING_METHODS.contains(&super::node_text(p, src)))
}

/// Walks the body of a class or an interface. Decorators are siblings of the
/// member that they decorate, and belong to its declaration. `header` is the
/// member's context: the class or interface and the nodes before it.
fn members<'t>(
    body: Node<'t>,
    header: &[Node<'t>],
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
            "comment" | "html_comment" => continue,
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
            ("field", None) => (
                "field",
                match wrapped_function(value, cx.source()) {
                    Some(f) => f.child_by_field_name("body").into_iter().collect(),
                    None => value.into_iter().collect(),
                },
            ),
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
                segments: named(scope, node_name(name_node, cx)),
                kinds: vec![kind],
                is_test: false,
                node: line_node,
                declaration,
                body,
                context: header.to_vec(),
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

type Callback<'t> = (Node<'t>, Node<'t>);

/// Classifies a call such as `it("charges once", async () => {})`.
///
/// Tests in TypeScript are calls, not declarations, so this is the hard case
/// of the adapter. A test's name is its first argument: a string, a template
/// without substitutions, or, for any other expression such as
/// `BillingService.name`, the expression's source text. Its body is its first
/// function argument. A parameterized call such as `it.each(table)("adds %i", fn)`
/// is a test whose name is the pattern. A call that is not at the top level
/// of a file, a namespace, or a group callback is not a test.
fn test_call<'t>(
    call: Node<'t>,
    cx: &Collector<'_>,
) -> Option<(Role, String, Option<Callback<'t>>)> {
    let mut callee = call.child_by_field_name("function")?;
    let mut properties = Vec::new();
    // Walk chained modifiers and modifier calls such as `it.each(table)`,
    // `it.skipIf(cond).only`, and `describe.runIf(cond).each(table)`.
    loop {
        match callee.kind() {
            "member_expression" => {
                properties.push(cx.text(callee.child_by_field_name("property")?));
                callee = callee.child_by_field_name("object")?;
            }
            "call_expression" => {
                let inner = callee.child_by_field_name("function")?;
                if inner.kind() != "member_expression" {
                    return None;
                }
                callee = inner;
            }
            _ => break,
        }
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
        .filter(|a| !matches!(a.kind(), "comment" | "html_comment"))
        .collect();
    let first = args.first()?;
    let name = match first.kind() {
        "string" => string_literal_value(*first, |n| cx.text(n)),
        "template_string" => {
            let mut c = first.walk();
            let has_substitution = first
                .named_children(&mut c)
                .any(|n| n.kind() == "template_substitution");
            if has_substitution {
                cx.text(*first).to_string()
            } else {
                let text = cx.text(*first);
                text.get(1..text.len().saturating_sub(1))
                    .unwrap_or("")
                    .to_string()
            }
        }
        _ => cx.text(*first).to_string(),
    };
    // An anchor is one line, so a name that spans lines is read with each
    // run of whitespace as one space.
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if name.is_empty() || name.contains("::") {
        return None;
    }
    let callback = args[1..]
        .iter()
        .copied()
        .find_map(|arg| function_value(Some(arg)).map(|func| (arg, func)));

    // Playwright's `test.skip(condition, "reason")` and `test.fixme(condition)`
    // inside a group are runtime annotations, not test declarations.
    if role == Role::Test && callback.is_none() {
        let first_is_literal = matches!(first.kind(), "string" | "template_string");
        let second_is_literal = args
            .get(1)
            .is_some_and(|a| matches!(a.kind(), "string" | "template_string"));
        if !first_is_literal || second_is_literal {
            return None;
        }
    }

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
            // as the name and a timeout, and the callback's signature (including
            // `async`, parameters, and return type).
            let mut declaration = groups.to_vec();
            declaration.push(callee);
            if let Some(arguments) = call.child_by_field_name("arguments") {
                let mut cursor = arguments.walk();
                for arg in arguments.named_children(&mut cursor) {
                    if let Some((cb_arg, cb_fn)) = callback {
                        if arg.id() == cb_arg.id() {
                            declaration.push(cb_fn);
                            continue;
                        }
                    }
                    declaration.push(arg);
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
                        .and_then(|(_, f)| f.child_by_field_name("body"))
                        .into_iter()
                        .collect(),
                    context: Vec::new(),
                },
            );
        }
        Role::Group => {
            let Some(mut body) = callback.and_then(|(_, f)| f.child_by_field_name("body")) else {
                return;
            };
            while body.kind() == "parenthesized_expression" {
                let Some(inner) = body.named_child(0) else {
                    return;
                };
                body = inner;
            }
            let mut groups = groups.to_vec();
            groups.push(callee);
            scope.push(name);
            if body.kind() == "call_expression" {
                test_calls(body, &groups, cx, scope, pending);
            } else {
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
            }
            scope.pop();
        }
    }
}

/// The name of a declaration or member, unquoting and unescaping a quoted string
/// name such as `'charge'` or `'it\'s'` so quote-style changes do not change the
/// symbol's name.
fn node_name(node: Node<'_>, cx: &Collector<'_>) -> String {
    if node.kind() == "string" {
        string_literal_value(node, |n| cx.text(n))
    } else {
        cx.text(node).to_string()
    }
}

/// Rewrites the tokens that prettier changes without changing the code.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    match node.kind() {
        // `'a'` and `"a"`, and `'it\'s'` and `"it's"`, are the same string.
        "string" => {
            let value = string_literal_value(node, |n| e.text(n));
            // `{ "a": 1 }` and `{ a: 1 }` are the same key, and so are
            // `{ "2": 1 }` and `{ 2: 1 }`.
            if matches!(field, Some("key" | "name" | "property"))
                && (is_identifier(&value) || is_canonical_number(&value))
            {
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
        // or `(` when semicolons are off. The enclosing node's open/close shape
        // markers still keep `if (a); b();` distinct from `if (a) b();` because
        // `b()` falls outside the `if_statement`.
        "empty_statement" => true,
        // `1.50`, `1.5`, and `1.5e+0` differ only in spelling.
        "number" => {
            if let Some(field) = field {
                e.field(field);
            }
            e.push(normalize_number(e.text(node)));
            true
        }
        // Regular expression flags are a set, and prettier sorts them:
        // `/a/ig` is `/a/gi`.
        "regex_flags" => {
            if let Some(field) = field {
                e.field(field);
            }
            let mut flags: Vec<char> = e.text(node).chars().collect();
            flags.sort_unstable();
            e.push(flags.into_iter().collect::<String>());
            true
        }
        // `x => x` is `(x) => x`.
        "identifier"
            if field == Some("parameter")
                && node.parent().is_some_and(|p| p.kind() == "arrow_function") =>
        {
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
        // Prettier drops the parentheses in `a || (b || c)`, which regroups
        // the chain without changing its value or the order in which its
        // operands run. Such a chain hashes as the grammar parses
        // `a || b || c`: nested to the left. A chain without a regrouped
        // operand is left to the emitter, so its hash is what it was before
        // this rule.
        "binary_expression" => {
            let Some(op) = node
                .child_by_field_name("operator")
                .map(|o| e.text(o))
                .filter(|op| matches!(*op, "||" | "&&" | "??"))
            else {
                return false;
            };
            let regrouped = node
                .child_by_field_name("right")
                .and_then(unparenthesized)
                .is_some_and(|r| same_operator(r, op, e));
            if !regrouped {
                return false;
            }
            let mut operands = Vec::new();
            chain_operands(node, op, e, &mut operands);
            left_nested(e, op, &operands, field);
            true
        }
        // Prettier starts a wrapped union with `|`, and the grammar parses
        // `| "a"` as a union of one member. Such a union is its member.
        "union_type" | "intersection_type" => {
            let mut cursor = node.walk();
            let children: Vec<Node<'_>> = node
                .children(&mut cursor)
                .filter(|c| !matches!(c.kind(), "comment" | "html_comment"))
                .collect();
            match children.as_slice() {
                [op, member] if matches!(op.kind(), "|" | "&") => {
                    e.node_in_field(*member, field);
                    true
                }
                _ => false,
            }
        }
        // In `const Button = memo((props) => { ... })` the function is the
        // symbol's implementation, as it is in `const f = () => { ... }`, so
        // a declaration hash skips its body. See [`wrapped_function`].
        "arrow_function" | "function_expression" | "generator_function"
            if is_wrapped_function(node, e.source()) =>
        {
            if let Some(field) = field {
                e.field(field);
            }
            e.plain_root(node);
            true
        }
        // These parentheses are code, which the emitter would drop.
        "parenthesized_expression" if parentheses_are_code(node) => {
            if let Some(field) = field {
                e.field(field);
            }
            e.open("parenthesized_expression");
            e.children(node, false);
            e.close();
            true
        }
        _ => false,
    }
}

/// True when the parentheses of `node` change what the code does:
///
/// - They end an optional chain. When `a` is null, `a?.b.c` is undefined and
///   `(a?.b).c` throws. The same holds for a call, `(a?.b)()`, an index,
///   `(a?.b)[0]`, and through a TypeScript non-null assertion, `(a?.b)!.c`.
/// - They wrap a string statement: `"use strict";` is a directive and
///   `("use strict");` is not.
fn parentheses_are_code(node: Node<'_>) -> bool {
    let Some(inner) = unparenthesized(node) else {
        return false;
    };
    let mut child = node;
    let Some(mut parent) = node.parent() else {
        return false;
    };
    while parent.kind() == "non_null_expression" {
        child = parent;
        let Some(next) = parent.parent() else {
            return false;
        };
        parent = next;
    }
    let field = match parent.kind() {
        "expression_statement" => return inner.kind() == "string",
        "member_expression" | "subscript_expression" => "object",
        "call_expression" => "function",
        _ => return false,
    };
    parent.child_by_field_name(field) == Some(child) && in_optional_chain(inner)
}

/// True when `node` is a member access, index, or call that an optional
/// chain such as `a?.b` or `a?.()` runs through.
fn in_optional_chain(mut node: Node<'_>) -> bool {
    loop {
        let next = match node.kind() {
            "member_expression" | "subscript_expression" => "object",
            "call_expression" => "function",
            "non_null_expression" => {
                let Some(inner) = node.named_child(0) else {
                    return false;
                };
                node = inner;
                continue;
            }
            _ => return false,
        };
        let mut cursor = node.walk();
        if node
            .children(&mut cursor)
            .any(|c| matches!(c.kind(), "optional_chain" | "?."))
        {
            return true;
        }
        let Some(inner) = node.child_by_field_name(next) else {
            return false;
        };
        node = inner;
    }
}

/// True when `node` is the function that a binding's value wraps: see
/// [`wrapped_function`].
fn is_wrapped_function(node: Node<'_>, src: &[u8]) -> bool {
    let mut ancestor = node.parent();
    while let Some(a) = ancestor.filter(|a| {
        matches!(
            a.kind(),
            "parenthesized_expression" | "arguments" | "call_expression"
        )
    }) {
        ancestor = a.parent();
    }
    let value = ancestor.and_then(|a| match a.kind() {
        "variable_declarator" | "public_field_definition" => a.child_by_field_name("value"),
        "assignment_expression" => a.child_by_field_name("right"),
        _ => None,
    });
    wrapped_function(value, src).is_some_and(|f| f.id() == node.id())
}

/// `node` without the parentheses around it, if any.
fn unparenthesized(mut node: Node<'_>) -> Option<Node<'_>> {
    while node.kind() == "parenthesized_expression" {
        let mut cursor = node.walk();
        let inner = node
            .named_children(&mut cursor)
            .find(|c| !matches!(c.kind(), "comment" | "html_comment"))?;
        node = inner;
    }
    Some(node)
}

/// True when `node` is a binary expression with the operator `op`.
fn same_operator(node: Node<'_>, op: &str, e: &Emitter<'_, '_>) -> bool {
    node.kind() == "binary_expression"
        && node
            .child_by_field_name("operator")
            .is_some_and(|o| e.text(o) == op)
}

/// The operands of a chain of `op`, in source order, through parentheses.
/// An operand is pushed as written, with its own parentheses, so that it
/// hashes as it would in the chain the grammar builds.
fn chain_operands<'t>(node: Node<'t>, op: &str, e: &Emitter<'_, '_>, out: &mut Vec<Node<'t>>) {
    for side in ["left", "right"] {
        let Some(operand) = node.child_by_field_name(side) else {
            continue;
        };
        match unparenthesized(operand).filter(|inner| same_operator(*inner, op, e)) {
            Some(inner) => chain_operands(inner, op, e, out),
            None => out.push(operand),
        }
    }
}

/// Emits `operands` joined by `op`, nested to the left, with the shape and
/// field markers that the emitter writes for `a || b || c`.
fn left_nested(e: &mut Emitter<'_, '_>, op: &str, operands: &[Node<'_>], field: Option<&str>) {
    let Some((last, rest)) = operands.split_last() else {
        return;
    };
    if rest.is_empty() {
        e.node_in_field(*last, field);
        return;
    }
    if let Some(field) = field {
        e.field(field);
    }
    e.open("binary_expression");
    left_nested(e, op, rest, Some("left"));
    e.field("operator");
    let op = op.to_string();
    e.push(op);
    e.node_in_field(*last, Some("right"));
    e.close();
}

/// The value of a string literal, with the escapes that prettier adds and
/// removes (`\'` and `\"`) replaced by the quote itself.
fn string_literal_value<'a>(node: Node<'_>, text: impl Fn(Node<'_>) -> &'a str) -> String {
    let mut value = String::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "string_fragment" => value.push_str(text(child)),
            "escape_sequence" => match text(child) {
                "\\'" => value.push('\''),
                "\\\"" => value.push('"'),
                other => value.push_str(other),
            },
            _ => {}
        }
    }
    value
}

/// True when JavaScript prints `text` back unchanged after reading it as a
/// number, as with `2` and `1.5` but not `02`, `1e3`, or `-1`. Such a quoted
/// key names the same property as the number, and prettier unquotes it in
/// JavaScript. Only keys with at most 15 significant digits qualify, which
/// every decimal number keeps through a round trip, and none of them is at
/// least `1e21` or below `1e-6`, which JavaScript prints with an exponent.
fn is_canonical_number(text: &str) -> bool {
    let (int, frac) = match text.split_once('.') {
        Some((int, frac)) => (int, Some(frac)),
        None => (text, None),
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    if !digits(int) || (int.len() > 1 && int.starts_with('0')) {
        return false;
    }
    let Some(frac) = frac else {
        return int.len() <= 15;
    };
    if !digits(frac) || frac.ends_with('0') {
        return false;
    }
    if int == "0" {
        let leading_zeros = frac.len() - frac.trim_start_matches('0').len();
        leading_zeros <= 5 && frac.len() - leading_zeros <= 15
    } else {
        int.len() + frac.len() <= 15
    }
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

    /// A member means what its class or interface header says: the
    /// decorators, `export`, the type parameters, and what the class extends
    /// and implements. Changing the header is a signature change on each
    /// member, while another member is not, and the member's lines stay its
    /// own.
    #[test]
    fn typescript_a_member_signature_covers_its_class_or_interface_header() {
        let src = r#"
@Injectable({ scope: Scope.Request })
export class Repo<T extends Row> extends Base implements Store {
  private cache = new Map();
  find(id: string): T { return this.cache.get(id); }
}
export interface Shape<T> extends Named {
  area(unit: T): number;
}
"#;
        let find = hashes(src, "Repo::find");
        for (from, to) in [
            ("Scope.Request", "Scope.Default"),
            ("export class", "class"),
            ("T extends Row", "T extends Cell"),
            ("extends Base", "extends Other"),
            ("implements Store", "implements Cache"),
        ] {
            let changed = hashes(&src.replace(from, to), "Repo::find");
            assert_ne!(changed.0, find.0, "{from} -> {to}");
            assert_eq!(changed.1, find.1, "{from} -> {to}");
        }
        let sibling = src.replace("new Map()", "new WeakMap()");
        assert_eq!(hashes(&sibling, "Repo::find"), find);

        let area = hashes(src, "Shape::area");
        for (from, to) in [("extends Named", "extends Sized"), ("<T>", "<T = number>")] {
            assert_ne!(
                hashes(&src.replace(from, to), "Shape::area").0,
                area.0,
                "{from} -> {to}"
            );
        }

        let idx = index(src);
        let find = unique(&idx, "Repo::find");
        assert_eq!((find.start_line, find.end_line), (5, 5));

        // Declarations of an interface merge, and a method declared in more
        // than one of them covers each header.
        let merged = "export interface Doc {\n  get(k: string): string;\n}\nexport interface Doc extends Base {\n  get(k: number): string;\n}\n";
        assert_ne!(
            hashes(merged, "Doc::get").0,
            hashes(&merged.replace("Base", "Other"), "Doc::get").0
        );
    }

    /// `const Button = memo((props) => { ... })` is a component, and its body
    /// is the body of the function that `memo` wraps, as in `const Button =
    /// (props) => { ... }`. The call around the function stays in the
    /// signature. A call that takes more than one function wraps none of
    /// them, so its functions stay in both hashes.
    #[test]
    fn typescript_the_function_a_value_wraps_is_its_body() {
        let src = r#"
export const Button = memo((props: Props) => {
  return props.label.toUpperCase();
});
export const Input = memo(forwardRef((props, ref) => {
  return ref.current;
}), same);
export const onSave = useCallback(() => {
  save(a);
}, [a]);
export const outcome = load().then((r) => r.ok, (e) => e.code);
export const both = all(memo(() => {
  first();
}), memo(() => {
  second();
}));
export class Form {
  submit = debounce(() => {
    send(1);
  }, 300);
}
"#;
        let check = |target: &str, body: (&str, &str), sig: (&str, &str)| {
            let base = hashes(src, target);
            let edited = hashes(&src.replace(body.0, body.1), target);
            assert_eq!(edited.0, base.0, "{target}: {body:?}");
            assert_ne!(edited.1, base.1, "{target}: {body:?}");
            let wrapper = hashes(&src.replace(sig.0, sig.1), target);
            assert_ne!(wrapper.0, base.0, "{target}: {sig:?}");
            assert_eq!(wrapper.1, base.1, "{target}: {sig:?}");
        };
        check(
            "Button",
            ("toUpperCase", "toLowerCase"),
            ("memo((props: Props)", "observer((props: Props)"),
        );
        check(
            "Button",
            ("toUpperCase", "toLowerCase"),
            ("(props: Props)", "(props: Other)"),
        );
        check(
            "Input",
            ("ref.current", "ref.previous"),
            ("same);", "equal);"),
        );
        check("onSave", ("save(a)", "save(b)"), ("[a]", "[a, b]"));
        check("Form::submit", ("send(1)", "send(2)"), ("300", "500"));

        for (target, from, to) in [
            ("outcome", "r.ok", "r.fail"),
            ("both", "first()", "third()"),
        ] {
            let base = hashes(src, target);
            let edited = hashes(&src.replace(from, to), target);
            assert_ne!(edited.0, base.0, "{target}");
            assert_ne!(edited.1, base.1, "{target}");
        }

        // An array or promise method calls its function to compute the value,
        // so the function is part of the value, in both hashes.
        for method in [
            "every",
            "filter",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "flatMap",
            "forEach",
            "map",
            "reduce",
            "reduceRight",
            "some",
            "sort",
            "toSorted",
            "then",
            "catch",
            "finally",
        ] {
            let value = |n: u8| {
                format!("export const total = items?.{method}((a, b) => {{\n  return a + {n};\n}}, 0);\n")
            };
            let (one, two) = (hashes(&value(1), "total"), hashes(&value(2), "total"));
            assert_ne!(one.0, two.0, "{method}");
            assert_ne!(one.1, two.1, "{method}");
        }
        let wrapped = |n: u8| format!("export const total = all(items.map((a) => a + {n}));\n");
        assert_ne!(
            hashes(&wrapped(1), "total").0,
            hashes(&wrapped(2), "total").0
        );
    }

    /// Parentheses around an optional chain end it, and parentheses around a
    /// string statement keep it from being a directive. Those are code, while
    /// other parentheses around the same expressions are formatting.
    #[test]
    fn typescript_parentheses_that_end_an_optional_chain_are_code() {
        let body = |b: &str| {
            hashes(
                &format!(
                    "export function f(a) {{
{b}
}}"
                ),
                "f",
            )
            .1
        };
        for (parenthesized, chained) in [
            ("return (a?.b).c;", "return a?.b.c;"),
            ("return (a?.b)();", "return a?.b();"),
            ("return (a?.[0])[1];", "return a?.[0][1];"),
            ("return (a?.()).c;", "return a?.().c;"),
            ("return (a?.b.c).d;", "return a?.b.c.d;"),
            ("return (a?.b)!.c;", "return a?.b!.c;"),
            ("return (a?.b!).c;", "return a?.b!.c;"),
            ("(\"use strict\");\nreturn a;", "\"use strict\";\nreturn a;"),
        ] {
            assert_ne!(body(parenthesized), body(chained), "{parenthesized}");
        }
        for (a, b) in [
            ("return ((a?.b)).c;", "return (a?.b).c;"),
            ("return ((a?.b).c).d;", "return (a?.b).c.d;"),
            ("return (a.b).c;", "return a.b.c;"),
            ("return (a?.b);", "return a?.b;"),
            ("return (a?.b)!;", "return a?.b!;"),
            ("return a[(b?.c)];", "return a[b?.c];"),
            ("return f((a?.b));", "return f(a?.b);"),
            ("a = (\"s\");", "a = \"s\";"),
        ] {
            assert_eq!(body(a), body(b), "{a}");
        }
    }

    /// Prettier turns `a || (b || c)` into `a || b || c`, which nests the
    /// chain the other way. The value and the order in which the operands run
    /// are the same, so the hash must be too. Regrouping any other operator,
    /// mixing two operators, or reordering operands changes the code.
    #[test]
    fn typescript_regrouped_logical_chains_are_formatting() {
        let body = |b: &str| hashes(&format!("export function f(a, b, c, d) {{\n{b}\n}}"), "f").1;
        assert_eq!(body("return a || (b || c);"), body("return a || b || c;"));
        assert_eq!(
            body("return a && (b && (c && d));"),
            body("return a && b && c && d;")
        );
        assert_eq!(
            body("return (a || (b || c)) || d;"),
            body("return a || b || c || d;")
        );
        assert_eq!(body("return a ?? (b ?? c);"), body("return (a ?? b) ?? c;"));
        assert_eq!(
            body("return a || (/* c */ b || c);"),
            body("return a || b || c;")
        );
        assert_eq!(
            body("return a || ((b && c) || d);"),
            body("return a || (b && c) || d;")
        );
        assert_ne!(body("return a + (b + c);"), body("return a + b + c;"));
        assert_ne!(body("return a || (b || c);"), body("return a || (c || b);"));
        assert_ne!(body("return (a || b) && c;"), body("return a || (b && c);"));
        assert_ne!(body("return a && (b || c);"), body("return a && b || c;"));
    }

    /// Prettier sorts regular expression flags, and in JavaScript it unquotes
    /// a numeric key that names the same property as the number. A key that
    /// reads as a different property, such as `"1e3"`, which is not `1000`,
    /// stays distinct.
    #[test]
    fn typescript_regex_flags_and_numeric_keys_are_formatting() {
        let body = |b: &str| hashes(&format!("export const v = () => {b};"), "v").1;
        assert_eq!(body("/a/ig"), body("/a/gi"));
        assert_ne!(body("/a/g"), body("/a/gi"));
        assert_ne!(body("/a/gi"), body("/b/gi"));
        assert_eq!(body(r#"({ "2": x })"#), body("({ 2: x })"));
        assert_eq!(body(r#"({ "1.5": x })"#), body("({ 1.50: x })"));
        assert_eq!(body(r#"({ "0": x })"#), body("({ 0: x })"));
        for distinct in ["02", "1e3", "-1", "1.0", "0.0000001", "1234567890123456"] {
            assert_ne!(
                body(&format!(r#"({{ "{distinct}": x }})"#)),
                body(&format!("({{ {}: x }})", distinct.trim_start_matches('-'))),
                "{distinct}"
            );
        }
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

    /// `export declare ...` is standard in declaration files and ambient
    /// exports; unwrapping the outer `export` must recurse into `declare`.
    #[test]
    fn typescript_export_declare_and_module_declarations_are_indexed() {
        let src = r#"
export declare function charge(amount: number): void;
export declare class Ledger {
  record(): void;
}
export declare const VERSION: string;
export declare enum Currency { USD }
export declare namespace V2 {
  export function refund(): void;
}
declare module "./styles.css" {
  export const classes: Record<string, string>;
}
namespace A . B {
  export function nested() {}
}
export default (() => { return 1; });
"#;
        let idx = index(src);
        let fqns: Vec<(&str, &str)> = idx
            .symbols()
            .iter()
            .map(|s| (s.fqn.as_str(), s.kind.as_str()))
            .collect();
        assert_eq!(
            fqns,
            vec![
                ("src::billing::charge", "fn"),
                ("src::billing::Ledger", "class"),
                ("src::billing::Ledger::record", "method"),
                ("src::billing::VERSION", "const"),
                ("src::billing::Currency", "enum"),
                ("src::billing::V2::refund", "fn"),
                ("src::billing::./styles.css::classes", "const"),
                ("src::billing::A::B::nested", "fn"),
                ("src::billing::default", "fn"),
            ]
        );
        // Parenthesized default export hashes identically to an unparenthesized one.
        assert_eq!(
            hashes("export default (() => { return 1; });", "default"),
            hashes("export default () => { return 1; };", "default")
        );
    }

    /// Test callbacks must keep Prettier stability (`arrowParens: "avoid"` and
    /// parenthesized callbacks) while catching signature changes like dropping
    /// `async`.
    #[test]
    fn typescript_test_callbacks_preserve_async_and_arrow_parens_stability() {
        assert_eq!(
            hashes(r#"it("runs", (done) => { done(); });"#, "runs"),
            hashes(r#"it("runs", done => { done(); });"#, "runs")
        );
        assert_eq!(
            hashes(r#"it("runs", (() => { return 1; }));"#, "runs"),
            hashes(r#"it("runs", () => { return 1; });"#, "runs")
        );
        let async_test = hashes(r#"it("runs", async () => { return check(); });"#, "runs");
        let sync_test = hashes(r#"it("runs", () => { return check(); });"#, "runs");
        assert_ne!(async_test.0, sync_test.0);
        assert_eq!(async_test.1, sync_test.1);
    }

    /// Escaped quotes in test names and quoted members must unescape so that
    /// switching quote styles does not rename the symbol and break anchors.
    /// Templates with substitutions keep their source text per the spec.
    #[test]
    fn typescript_escaped_quotes_and_template_test_names() {
        let double = index(r#"it("doesn't fail", () => {});"#);
        let single = index(r#"it('doesn\'t fail', () => {});"#);
        assert_eq!(
            unique(&double, "doesn't fail").fqn,
            unique(&single, "doesn't fail").fqn
        );
        let class_double = index(r#"export class A { "it's"() {} }"#);
        let class_single = index(r#"export class A { 'it\'s'() {} }"#);
        assert_eq!(
            unique(&class_double, "A::it's").fqn,
            unique(&class_single, "A::it's").fqn
        );
        let tpl = index(r#"it(`plain`, () => {}); it(`charges ${amount}`, () => {});"#);
        assert!(matches!(tpl.resolve_test("plain"), Resolution::Unique(_)));
        assert!(matches!(
            tpl.resolve_test("`charges ${amount}`"),
            Resolution::Unique(_)
        ));
    }

    /// Chained test modifiers after call modifiers (`skipIf(c).only`),
    /// expression-body `describe` callbacks, and Playwright runtime
    /// `test.skip(condition, reason)` annotations are all handled cleanly.
    #[test]
    fn typescript_chained_test_modifiers_and_runtime_skip_annotations() {
        let src = r#"
it.skipIf(cond).only("chained", () => {});
describe.runIf(cond).each([1])("grp", () => {
  it("inner", () => {});
});
describe("expr", () => it("inline", () => {}));
test.describe("checkout", () => {
  test.skip(isMobile, "skip on mobile");
  test.fixme(isLegacy);
  it.todo("future behavior");
  it("shared", sharedFn);
  test("pays", () => {});
});
"#;
        let idx = index(src);
        let tests: Vec<&str> = idx
            .symbols()
            .iter()
            .filter(|s| s.is_test)
            .map(|s| s.fqn.as_str())
            .collect();
        assert_eq!(
            tests,
            vec![
                "src::billing::chained",
                "src::billing::grp::inner",
                "src::billing::expr::inline",
                "src::billing::checkout::future behavior",
                "src::billing::checkout::shared",
                "src::billing::checkout::pays",
            ]
        );
    }

    /// Object literal methods inside default parameters or decorators are part
    /// of the signature, and sparse array elisions (`[,]`) differ from `[]`.
    #[test]
    fn typescript_object_methods_in_signatures_and_sparse_arrays() {
        assert_ne!(
            hashes(
                "export function foo(opt = { handler() { return 1; } }) {}",
                "foo"
            )
            .0,
            hashes(
                "export function foo(opt = { handler() { return 2; } }) {}",
                "foo"
            )
            .0
        );
        assert_ne!(
            hashes(
                "export class A { @Dec({ handler() { return 1; } }) x = 0; }",
                "A::x"
            )
            .0,
            hashes(
                "export class A { @Dec({ handler() { return 2; } }) x = 0; }",
                "A::x"
            )
            .0
        );
        // Class method bodies are still excluded from the class signature.
        assert_eq!(
            hashes("export class A { m() { return 1; } }", "A").0,
            hashes("export class A { m() { return 2; } }", "A").0
        );
        assert_ne!(
            hashes("export const a = [,];", "a").0,
            hashes("export const a = [];", "a").0
        );
        assert_ne!(
            hashes("export const a = [,,];", "a").0,
            hashes("export const a = [,];", "a").0
        );
        assert_eq!(
            hashes("export const a = [1,];", "a").0,
            hashes("export const a = [1];", "a").0
        );
    }
}
