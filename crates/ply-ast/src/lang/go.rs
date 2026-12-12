//! The Go adapter, for `.go` files.
//!
//! A symbol's name is its package directory's path, followed by the receiver
//! type for a method: `internal::billing::Service::Charge`. All files in a
//! directory belong to one Go package, so the file name is not part of the
//! name.
//!
//! The adapter indexes these top-level declarations:
//!
//! - Functions, and methods under their receiver's type name.
//! - Types and type aliases, and the methods of an interface type.
//! - Each name of a `const` or `var` declaration, except `_`. A `var` whose
//!   value is a function literal is a function.
//! - Tests, as `go test` runs them: in a `_test.go` file, a function named
//!   `Test` or `TestX`, where `X` does not start with a lowercase letter,
//!   with one `*testing.T` parameter and no results. A subtest declared with
//!   `t.Run("name", func(t *testing.T) { ... })` directly in a test's body is
//!   a test named `TestX::name`.
//!
//! `gofmt` changes few tokens: it removes the parentheses around an `if`,
//! `for`, or `switch` header and a `range` expression, removes semicolons
//! when it splits a line, and lowercases number literal prefixes and
//! exponents. `gofmt -s` also elides a composite literal's type where the
//! enclosing literal's type implies it, drops `len(s)` from `s[a:len(s)]`,
//! and drops a trailing `_` from a `range` clause. The normalization hashes
//! the tree's shape and rewrites each of those to one form.

use std::path::Path;

use tree_sitter::Node;

use super::{
    add, flush, named, Collector, Emitter, Language, Manifests, Normalization, Pending, Structure,
};

pub struct Go;

static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["comment"],
    tuple_kinds: &[],
    open_list_kinds: &[],
    function_kinds: &["function_declaration", "method_declaration"],
    function_value_kinds: &["func_literal"],
    // `var h = func() {}`: the literal's parent is the value list.
    binding_kinds: &["expression_list"],
    structure: Some(Structure {
        transparent_kinds: &["parenthesized_expression", "parenthesized_type"],
        dropped_leaf_kinds: &[";", "\n"],
        separator_kinds: &[],
    }),
    rewrite: Some(rewrite),
};

impl Language for Go {
    fn name(&self) -> &'static str {
        "Go"
    }

    fn hash_rules(&self) -> u32 {
        1
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["go"]
    }

    fn grammar(&self, _ext: &str) -> tree_sitter::Language {
        tree_sitter_go::LANGUAGE.into()
    }

    fn normalization(&self) -> &'static Normalization {
        &NORMALIZATION
    }

    /// The package directory's path, so `internal/billing/service.go` is
    /// `internal::billing`.
    fn module_scope(&self, rel: &Path, _manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        rel.parent()
            .map(|dir| {
                dir.components()
                    .map(|c| c.as_os_str().to_string_lossy().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let test_file = cx
            .file()
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.ends_with("_test.go"));
        let mut pending = Vec::new();
        let mut cursor = root.walk();
        let children: Vec<Node<'_>> = root.named_children(&mut cursor).collect();
        for child in children {
            match child.kind() {
                "function_declaration" => function(child, test_file, cx, scope, &mut pending),
                "method_declaration" => method(child, cx, scope, &mut pending),
                "type_declaration" => types(child, cx, scope, &mut pending),
                "const_declaration" | "var_declaration" => values(child, cx, scope, &mut pending),
                _ => {}
            }
        }
        flush(cx, pending);
    }
}

fn function<'t>(
    node: Node<'t>,
    test_file: bool,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node.child_by_field_name("name").map(|n| cx.text(n)) else {
        return;
    };
    let tester = if test_file && is_test_name(name) && node.child_by_field_name("result").is_none()
    {
        testing_t_parameter(node, cx)
    } else {
        None
    };
    let body = node.child_by_field_name("body");
    let segments = named(scope, name.to_string());
    add(
        pending,
        Pending {
            segments: segments.clone(),
            kinds: vec!["fn"],
            is_test: tester.is_some(),
            node,
            declaration: vec![node],
            body: body.into_iter().collect(),
            context: Vec::new(),
        },
    );
    if let (Some(Some(t)), Some(body)) = (tester, body) {
        subtests(body, t, &segments, cx, pending);
    }
}

/// True for a name that `go test` runs as a test: `Test`, or `Test`
/// followed by anything but a lowercase letter, as in `TestCharge` or
/// `Test_charge` but not `Testify`.
fn is_test_name(name: &str) -> bool {
    name.strip_prefix("Test")
        .is_some_and(|rest| !rest.chars().next().is_some_and(char::is_lowercase))
}

/// Checks whether a function has a single non-variadic `*testing.T` parameter.
/// Returns `Some(Some(name))` when named, `Some(None)` when unnamed (still a
/// valid `go test` function, just without `t.Run` subtests), and `None` otherwise.
fn testing_t_parameter<'a>(node: Node<'_>, cx: &Collector<'a>) -> Option<Option<&'a str>> {
    if node.child_by_field_name("type_parameters").is_some() {
        return None;
    }
    let params = node.child_by_field_name("parameters")?;
    let mut cursor = params.walk();
    let decls: Vec<Node<'_>> = params
        .named_children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect();
    let [decl] = decls.as_slice() else {
        return None;
    };
    if decl.kind() != "parameter_declaration" {
        return None;
    }
    let ty = decl.child_by_field_name("type")?;
    let ty: String = cx.text(ty).split_whitespace().collect();
    if ty != "*testing.T" {
        return None;
    }
    let mut cursor = decl.walk();
    let names: Vec<Node<'_>> = decl.children_by_field_name("name", &mut cursor).collect();
    match names.as_slice() {
        [] => Some(None),
        [name] => Some(Some(cx.text(*name))),
        _ => None,
    }
}

/// Indexes the `t.Run("name", func(t *testing.T) { ... })` calls that are
/// statements of `body`, where `t` is the enclosing test's parameter. A
/// subtest's declaration is the call without its function's body, so a
/// renamed subtest or a changed parameter is a signature change.
fn subtests<'t>(
    body: Node<'t>,
    t: &str,
    scope: &[String],
    cx: &mut Collector<'_>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(list) = body
        .named_children(&mut body.walk())
        .find(|l| l.kind() == "statement_list")
    else {
        return;
    };
    let mut cursor = list.walk();
    let statements: Vec<Node<'t>> = list.named_children(&mut cursor).collect();
    for statement in statements {
        if statement.kind() != "expression_statement" {
            continue;
        }
        let Some(call) = statement
            .named_children(&mut statement.walk())
            .find(|c| c.kind() == "call_expression")
        else {
            continue;
        };
        let Some(callee) = call.child_by_field_name("function") else {
            continue;
        };
        let runs = callee.kind() == "selector_expression"
            && callee
                .child_by_field_name("operand")
                .is_some_and(|o| cx.text(o) == t)
            && callee
                .child_by_field_name("field")
                .is_some_and(|f| cx.text(f) == "Run");
        if !runs {
            continue;
        }
        let Some(arguments) = call.child_by_field_name("arguments") else {
            continue;
        };
        let mut cursor = arguments.walk();
        let args: Vec<Node<'t>> = arguments
            .named_children(&mut cursor)
            .filter(|a| a.kind() != "comment")
            .collect();
        let [name_arg, func] = args.as_slice() else {
            continue;
        };
        let Some(name) = string_literal_text(*name_arg, cx) else {
            continue;
        };
        if func.kind() != "func_literal" || name.is_empty() || name.contains("::") {
            continue;
        }
        let inner_t = testing_t_parameter(*func, cx).flatten();
        let segments = named(scope, name);
        let func_body = func.child_by_field_name("body");
        add(
            pending,
            Pending {
                segments: segments.clone(),
                kinds: vec!["test"],
                is_test: true,
                node: call,
                declaration: vec![callee, *name_arg]
                    .into_iter()
                    .chain(func.child_by_field_name("parameters"))
                    .collect(),
                body: func_body.into_iter().collect(),
                context: Vec::new(),
            },
        );
        if let (Some(inner_t), Some(func_body)) = (inner_t, func_body) {
            subtests(func_body, inner_t, &segments, cx, pending);
        }
    }
}

/// The text of a string literal without its quotes, with each run of
/// whitespace read as one space, because an anchor is one line. `None` for
/// any other expression, such as `tc.name`.
fn string_literal_text(node: Node<'_>, cx: &Collector<'_>) -> Option<String> {
    if !matches!(
        node.kind(),
        "interpreted_string_literal" | "raw_string_literal"
    ) {
        return None;
    }
    let text = cx.text(node);
    let inner = text.get(1..text.len().saturating_sub(1))?;
    Some(inner.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn method<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node.child_by_field_name("name").map(|n| cx.text(n)) else {
        return;
    };
    let Some(receiver) = node
        .child_by_field_name("receiver")
        .and_then(|r| {
            r.named_children(&mut r.walk())
                .find(|c| c.kind() != "comment")
        })
        .and_then(|d| d.child_by_field_name("type"))
        .and_then(|t| receiver_type_name(t, cx))
    else {
        return;
    };
    let mut segments = named(scope, receiver.to_string());
    segments.push(name.to_string());
    add(
        pending,
        Pending {
            segments,
            kinds: vec!["method"],
            is_test: false,
            node,
            declaration: vec![node],
            body: node.child_by_field_name("body").into_iter().collect(),
            context: Vec::new(),
        },
    );
}

/// `Service` in the receiver types `Service`, `*Service`, and `*Service[T]`.
fn receiver_type_name<'a>(mut ty: Node<'_>, cx: &Collector<'a>) -> Option<&'a str> {
    loop {
        match ty.kind() {
            "type_identifier" => return Some(cx.text(ty)),
            "pointer_type" | "parenthesized_type" => {
                ty = ty
                    .named_children(&mut ty.walk())
                    .find(|c| c.kind() != "comment")?
            }
            "generic_type" => ty = ty.child_by_field_name("type")?,
            _ => return None,
        }
    }
}

/// Handles `type T ...`, a group `type ( ... )`, and aliases.
fn types<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let keyword = node.child(0).filter(|k| k.kind() == "type");
    let mut cursor = node.walk();
    let specs: Vec<Node<'t>> = node
        .named_children(&mut cursor)
        .filter(|c| matches!(c.kind(), "type_spec" | "type_alias"))
        .collect();
    for spec in specs {
        let Some(name) = spec.child_by_field_name("name").map(|n| cx.text(n)) else {
            continue;
        };
        let ty = spec.child_by_field_name("type");
        let kind = match (spec.kind(), ty.map(|t| t.kind())) {
            ("type_alias", _) => "type",
            (_, Some("struct_type")) => "struct",
            (_, Some("interface_type")) => "interface",
            _ => "type",
        };
        let segments = named(scope, name.to_string());
        add(
            pending,
            Pending {
                segments: segments.clone(),
                kinds: vec![kind],
                is_test: false,
                node: spec,
                declaration: keyword.into_iter().chain([spec]).collect(),
                body: vec![spec],
                context: Vec::new(),
            },
        );
        // The methods of an interface are anchorable as `Interface::Method`.
        if let Some(interface) = ty.filter(|t| t.kind() == "interface_type") {
            let mut cursor = interface.walk();
            let elems: Vec<Node<'t>> = interface
                .named_children(&mut cursor)
                .filter(|c| c.kind() == "method_elem")
                .collect();
            for elem in elems {
                let Some(method) = elem.child_by_field_name("name") else {
                    continue;
                };
                add(
                    pending,
                    Pending {
                        segments: named(&segments, cx.text(method).to_string()),
                        kinds: vec!["method"],
                        is_test: false,
                        node: elem,
                        declaration: vec![elem],
                        body: Vec::new(),
                        context: Vec::new(),
                    },
                );
            }
        }
    }
}

/// Handles `const` and `var` declarations. Each name is a symbol, except `_`.
fn values<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) {
    let keyword = node
        .child(0)
        .filter(|k| matches!(k.kind(), "const" | "var"));
    let keyword_kind = if node.kind() == "const_declaration" {
        "const"
    } else {
        "var"
    };
    let mut specs: Vec<Node<'t>> = Vec::new();
    collect_specs(node, &mut specs);
    for spec in specs {
        let value = spec.child_by_field_name("value");
        // `var h = func() {}`
        let function = value.and_then(|v| {
            let mut cursor = v.walk();
            let values: Vec<Node<'t>> = v
                .named_children(&mut cursor)
                .filter(|c| c.kind() != "comment")
                .collect();
            match values.as_slice() {
                [f] if f.kind() == "func_literal" => Some(*f),
                _ => None,
            }
        });
        let is_const = node.kind() == "const_declaration";
        let body: Vec<Node<'t>> = match (function, value) {
            (Some(f), _) => f.child_by_field_name("body").into_iter().collect(),
            // In a `const` block, an omitted expression repeats the previous
            // spec, and any expression referencing `iota` depends on the spec's
            // position in the block — so both depend on the whole group.
            // Uninitialized `var` specs have no implicit value dependence.
            (None, None) if is_const => vec![node],
            (None, Some(v)) if is_const && contains_iota(v, cx) => vec![node],
            (None, _) => vec![spec],
        };
        let mut cursor = spec.walk();
        let names: Vec<Node<'t>> = spec.children_by_field_name("name", &mut cursor).collect();
        for name in names {
            let name = cx.text(name);
            if name == "_" {
                continue;
            }
            add(
                pending,
                Pending {
                    segments: named(scope, name.to_string()),
                    kinds: vec![if function.is_some() {
                        "fn"
                    } else {
                        keyword_kind
                    }],
                    is_test: false,
                    node: spec,
                    declaration: keyword.into_iter().chain([spec]).collect(),
                    body: body.clone(),
                    context: Vec::new(),
                },
            );
        }
    }
}

/// The `const_spec` and `var_spec` nodes of a declaration, including those
/// in a parenthesized group.
fn collect_specs<'t>(node: Node<'t>, out: &mut Vec<Node<'t>>) {
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "const_spec" | "var_spec" => out.push(child),
            "var_spec_list" => collect_specs(child, out),
            _ => {}
        }
    }
}

/// True when `node` references Go's predeclared `iota` identifier.
/// `tree-sitter-go` parses `iota` as its own node kind (`"iota"`), not `"identifier"`.
fn contains_iota(node: Node<'_>, cx: &Collector<'_>) -> bool {
    if node.kind() == "iota" || (node.kind() == "identifier" && cx.text(node) == "iota") {
        return true;
    }
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        if contains_iota(child, cx) {
            return true;
        }
    }
    false
}

/// Rewrites the tokens that `gofmt` and `gofmt -s` change without changing
/// the code.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    match node.kind() {
        // `0X1F` and `0x1F`, and `1E5` and `1e5`, are the same number.
        "int_literal" | "float_literal" | "imaginary_literal" => {
            mark_field(e, field);
            e.push(e.text(node).to_ascii_lowercase());
            true
        }
        // `for ;; {}` is `for {}`.
        "for_clause" if node.named_child_count() == 0 => true,
        // `gofmt -s`: in `[]T{T{1}}` and `[]*T{&T{1}}`, the inner `T` is
        // implied, and `gofmt -s` writes `[]T{{1}}` and `[]*T{{1}}`.
        "composite_literal" | "unary_expression" if elided_by_simplify(e, node) => {
            let literal = if node.kind() == "unary_expression" {
                node.child_by_field_name("operand")
            } else {
                Some(node)
            };
            if let Some(body) = literal.and_then(|l| l.child_by_field_name("body")) {
                e.node_in_field(body, field);
            }
            true
        }
        // `gofmt -s`: `s[a:len(s)]` is `s[a:]`.
        "slice_expression" if end_is_length(e, node) => {
            mark_field(e, field);
            e.open("slice_expression");
            let mut cursor = node.walk();
            for (idx, child) in node.children(&mut cursor).enumerate() {
                let child_field = u32::try_from(idx)
                    .ok()
                    .and_then(|i| node.field_name_for_child(i));
                if child_field != Some("end") {
                    e.node_in_field(child, child_field);
                }
            }
            e.close();
            true
        }
        // `gofmt -s`: `for x, _ := range v` is `for x := range v`, and
        // `for _ = range v` is `for range v`.
        "range_clause" if has_trailing_blank(e, node) => {
            mark_field(e, field);
            e.open("range_clause");
            let left = node.child_by_field_name("left");
            let kept: Vec<Node<'_>> = left
                .map(|l| {
                    let mut cursor = l.walk();
                    let mut names: Vec<Node<'_>> = l
                        .named_children(&mut cursor)
                        .filter(|c| c.kind() != "comment")
                        .collect();
                    while names.last().is_some_and(|n| e.text(*n) == "_") {
                        names.pop();
                    }
                    names
                })
                .unwrap_or_default();
            let mut cursor = node.walk();
            for (idx, child) in node.children(&mut cursor).enumerate() {
                let child_field = u32::try_from(idx)
                    .ok()
                    .and_then(|i| node.field_name_for_child(i));
                if child_field == Some("left") {
                    if !kept.is_empty() {
                        e.field("left");
                        e.open("expression_list");
                        for (i, name) in kept.iter().enumerate() {
                            if i > 0 {
                                e.push(",");
                            }
                            e.node_in_field(*name, None);
                        }
                        e.close();
                    }
                    continue;
                }
                if matches!(child.kind(), ":=" | "=") && kept.is_empty() {
                    continue;
                }
                e.node_in_field(child, child_field);
            }
            e.close();
            true
        }
        _ => false,
    }
}

fn mark_field(e: &mut Emitter<'_, '_>, field: Option<&str>) {
    if let Some(field) = field {
        e.field(field);
    }
}

/// Source text without whitespace, to compare types.
fn compact(e: &Emitter<'_, '_>, node: Node<'_>) -> String {
    e.text(node).split_whitespace().collect()
}

/// True when `gofmt -s` would remove the type of `node`, a composite literal
/// or `&` applied to one, because the enclosing composite literal's type
/// implies it.
fn elided_by_simplify(e: &Emitter<'_, '_>, node: Node<'_>) -> bool {
    let (literal, address) = match node.kind() {
        "composite_literal" => (node, false),
        "unary_expression" => {
            let is_address = node
                .child_by_field_name("operator")
                .is_some_and(|o| o.kind() == "&");
            match node.child_by_field_name("operand") {
                Some(op) if is_address && op.kind() == "composite_literal" => (op, true),
                _ => return false,
            }
        }
        _ => return false,
    };
    let Some(ty) = literal.child_by_field_name("type") else {
        return false;
    };
    let Some(implied) = implied_type(e, node) else {
        return false;
    };
    let ty = compact(e, ty);
    if address {
        implied.strip_prefix('*') == Some(ty.as_str())
    } else {
        implied == ty
    }
}

/// The element type that the enclosing composite literal implies for
/// `node`, an element or a map key, as compact text.
fn implied_type(e: &Emitter<'_, '_>, node: Node<'_>) -> Option<String> {
    let element = node.parent().filter(|p| p.kind() == "literal_element")?;
    let mut parent = element.parent()?;
    let is_key = parent.kind() == "keyed_element"
        && parent
            .child_by_field_name("key")
            .is_some_and(|k| k.id() == element.id());
    if parent.kind() == "keyed_element" {
        parent = parent.parent()?;
    }
    if parent.kind() != "literal_value" {
        return None;
    }
    let container = literal_type(parent)?;
    element_type_node(container, is_key).map(|n| compact(e, n))
}

/// The type of the composite literal whose body is `value`, recovered
/// through elided literals, or `None` when it can't be recovered.
fn literal_type<'t>(value: Node<'t>) -> Option<Node<'t>> {
    let owner = value.parent()?;
    match owner.kind() {
        "composite_literal" => owner.child_by_field_name("type"),
        // An elided literal, as in the inner `{1}` of `[][]int{{1}}`.
        "literal_element" => {
            let mut parent = owner.parent()?;
            let is_key = parent.kind() == "keyed_element"
                && parent
                    .child_by_field_name("key")
                    .is_some_and(|k| k.id() == owner.id());
            if parent.kind() == "keyed_element" {
                parent = parent.parent()?;
            }
            let container = literal_type(parent)?;
            element_type_node(container, is_key)
        }
        _ => None,
    }
}

/// The type of an element (or, with `is_key`, a key) of a literal of type
/// `ty`.
fn element_type_node(ty: Node<'_>, is_key: bool) -> Option<Node<'_>> {
    match ty.kind() {
        "slice_type" | "array_type" | "implicit_length_array_type" if !is_key => {
            ty.child_by_field_name("element")
        }
        "map_type" => ty.child_by_field_name(if is_key { "key" } else { "value" }),
        _ => None,
    }
}

/// True for `s[a:len(s)]`, where `s` is a plain name, with no third index.
fn end_is_length(e: &Emitter<'_, '_>, node: Node<'_>) -> bool {
    if node.child_by_field_name("capacity").is_some() {
        return false;
    }
    let (Some(operand), Some(end)) = (
        node.child_by_field_name("operand"),
        node.child_by_field_name("end"),
    ) else {
        return false;
    };
    if operand.kind() != "identifier" || end.kind() != "call_expression" {
        return false;
    }
    let is_len = end
        .child_by_field_name("function")
        .is_some_and(|f| e.text(f) == "len");
    let arg = end.child_by_field_name("arguments").and_then(|a| {
        let mut cursor = a.walk();
        let args: Vec<Node<'_>> = a
            .named_children(&mut cursor)
            .filter(|c| c.kind() != "comment")
            .collect();
        match args.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    });
    is_len && arg.is_some_and(|a| a.kind() == "identifier" && e.text(a) == e.text(operand))
}

/// True for a `range` clause whose last variable is `_`.
fn has_trailing_blank(e: &Emitter<'_, '_>, node: Node<'_>) -> bool {
    node.child_by_field_name("left")
        .and_then(|l| {
            let mut cursor = l.walk();
            let last = l
                .named_children(&mut cursor)
                .filter(|c| c.kind() != "comment")
                .last();
            last
        })
        .is_some_and(|last| e.text(last) == "_")
}

#[cfg(test)]
mod tests {
    use crate::{Resolution, SymbolIndex, SymbolRecord};

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("internal/billing/service.go", src)]).unwrap()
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

    const BASE: &str = r#"package billing

type Service struct {
	repo Repo
}

const Limit = 0x1f

func (s *Service) Charge(key string, amounts []int) (Receipt, error) {
	if s.seen(key) {
		return Receipt{}, ErrDuplicate
	}
	items := []Item{{1}, {2}}
	ptrs := map[string]*Item{"a": {3}}
	rest := amounts[1:]
	for i := range amounts {
		total += amounts[i] * 1e3
	}
	for {
		break
	}
	return s.repo.Save(key, items, ptrs, rest)
}
"#;

    /// What `gofmt` and `gofmt -s` change, written the other way:
    /// parentheses around an `if` condition, semicolons on one line, number
    /// prefix and exponent case, composite literal types that `-s` elides,
    /// `s[a:len(s)]`, a trailing `_` in a `range` clause, `for ;; {}`,
    /// alignment, and comments. If any of these registered as drift, every
    /// `gofmt` run would demand a re-ack and the signal would be ignored.
    const REFORMATTED: &str = r#"package billing

// Service charges cards.
type Service struct {
	repo    Repo // injected
}

const Limit = 0X1F

func (s *Service) Charge(key string, amounts []int) (Receipt, error) {
	if (s.seen(key)) { return Receipt{}, ErrDuplicate }
	items := []Item{Item{1}, Item{2}}; ptrs := map[string]*Item{"a": &Item{3}}
	rest := amounts[1:len(amounts)]
	for i, _ := range amounts {
		total += amounts[i] * 1E3
	}
	for ;; {
		break
	}
	return s.repo.Save(key, items, ptrs, rest)
}
"#;

    #[test]
    fn go_formatting_and_comments_do_not_change_hashes() {
        for target in ["Service", "Service::Charge", "Limit"] {
            assert_eq!(
                hashes(BASE, target),
                hashes(REFORMATTED, target),
                "{target}"
            );
        }
    }

    /// Each `gofmt -s` rewrite applies only where the code means the same.
    /// An element whose type differs from the one the enclosing literal
    /// implies keeps its type, and `len` of another slice is a real bound.
    #[test]
    fn go_simplify_rewrites_apply_only_where_meaning_is_unchanged() {
        let body = |b: &str| hashes(&format!("package p\n\nfunc f() {{\n\t{b}\n}}\n"), "f").1;
        assert_eq!(body("x := [][]int{[]int{1}}"), body("x := [][]int{{1}}"));
        assert_ne!(body("x := []any{T{1}}"), body("x := []any{{1}}"));
        assert_ne!(body("x := []*T{&U{1}}"), body("x := []*T{{1}}"));
        assert_eq!(body("x := s[a:len(s)]"), body("x := s[a:]"));
        assert_ne!(body("x := s[a:len(t)]"), body("x := s[a:]"));
        assert_eq!(body("for _ = range x {}"), body("for range x {}"));
        assert_ne!(body("for _, v := range x {}"), body("for range x {}"));
        assert_ne!(body("for i := range x {}"), body("for range x {}"));
    }

    /// Dropping parentheses and semicolons is safe only because the tree's
    /// shape is hashed.
    #[test]
    fn go_precedence_and_statement_boundaries_are_not_formatting() {
        let body = |b: &str| hashes(&format!("package p\n\nfunc f() {{\n\t{b}\n}}\n"), "f").1;
        assert_ne!(body("x = (a + b) * c"), body("x = a + b * c"));
        assert_ne!(
            body("if a {\n\t\tb()\n\t}\n\tc()"),
            body("if a {\n\t\tb()\n\t\tc()\n\t}")
        );
        assert_eq!(body("a := 1; b := 2"), body("a := 1\n\tb := 2"));
    }

    /// The line-based extractor stopped reading a body after 200 lines.
    #[test]
    fn go_body_change_late_in_a_long_function_is_detected() {
        let make = |tail: &str| {
            let mut s = String::from("package p\n\nfunc LongFn() int {\n");
            for i in 0..400 {
                s.push_str(&format!("\ta{i} := {i}\n\t_ = a{i}\n"));
            }
            s.push_str(tail);
            s.push_str("\n}\n");
            s
        };
        let (a, b) = (
            hashes(&make("\treturn 1"), "LongFn"),
            hashes(&make("\treturn 2"), "LongFn"),
        );
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    #[test]
    fn go_change_inside_a_string_is_detected() {
        let body = |s: &str| {
            hashes(
                &format!("package p\n\nfunc URL() string {{\n\treturn {s}\n}}\n"),
                "URL",
            )
            .1
        };
        assert_ne!(
            body(r#""http://example.com/a""#),
            body(r#""http://example.com/b""#)
        );
        assert_ne!(body(r#""a\nb""#), body(r#""a\nc""#));
        assert_ne!(body("`a`"), body("`b`"));
        assert_ne!(body("'a'"), body("'b'"));
    }

    /// Two types with one name in two packages must not resolve to the first
    /// one found. The anchor is reported and can be qualified.
    #[test]
    fn go_ambiguous_names_are_reported_and_resolved_by_qualifying() {
        let src = "package config\n\ntype Config struct{}\n\nfunc (c *Config) Load() {}\n";
        let idx =
            SymbolIndex::from_sources(&[("a/config/config.go", src), ("b/config/load.go", src)])
                .unwrap();
        assert!(matches!(idx.resolve("Config::Load"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(
            unique(&idx, "a::config::Config::Load").fqn,
            "a::config::Config::Load"
        );
        assert_eq!(
            unique(&idx, "b/config/load.go::Config::Load").fqn,
            "b::config::Config::Load"
        );
    }

    const TESTS: &str = r#"package billing

func helper(t *testing.T) {}

func TestRejectsDuplicateKey(t *testing.T) {
	if Charge("k") == nil {
		t.Fatal("charged twice")
	}
	t.Run("same amount", func(t *testing.T) {
		t.Run("zero", func(t *testing.T) {})
	})
	for _, tc := range cases {
		t.Run(tc.name, func(t *testing.T) {})
	}
}

func Test_refunds(t *testing.T) {}

func Testify(t *testing.T) {}

func TestNotATest(b *testing.B) {}

func BenchmarkCharge(b *testing.B) {}
"#;

    /// A `[[test:...]]` anchor must resolve to a function that `go test`
    /// runs, or to a subtest with a literal name, and never to a helper, a
    /// benchmark, or a function in a file that `go test` treats as code.
    #[test]
    fn go_test_anchors_resolve_only_to_tests() {
        let idx = SymbolIndex::from_sources(&[
            ("billing/service_test.go", TESTS),
            (
                "billing/service.go",
                "package billing\n\nfunc TestConnection(t *testing.T) {}\n",
            ),
        ])
        .unwrap();
        let found = |t: &str| matches!(idx.resolve_test(t), Resolution::Unique(s) if s.is_test);
        assert!(found("TestRejectsDuplicateKey"));
        assert!(found("TestRejectsDuplicateKey::same amount"));
        assert!(found("TestRejectsDuplicateKey::same amount::zero"));
        assert!(found("Test_refunds"));
        for missing in [
            "helper",
            "Testify",
            "TestNotATest",
            "BenchmarkCharge",
            "TestConnection",
        ] {
            assert_eq!(idx.resolve_test(missing), Resolution::Missing, "{missing}");
        }
        assert_eq!(
            unique(&idx, "TestRejectsDuplicateKey::same amount").fqn,
            "billing::TestRejectsDuplicateKey::same amount"
        );
    }

    /// Renaming a subtest changes what its anchor names, so it is a signature
    /// change on the subtest. An edit to its code is a body change on the
    /// subtest and on the test around it.
    #[test]
    fn go_subtest_edits_are_drift_on_the_subtest_and_its_test() {
        let test = |src: &str, target: &str| {
            let idx = SymbolIndex::from_sources(&[("billing/service_test.go", src)]).unwrap();
            let sym = unique(&idx, target);
            (sym.sig_hash.clone(), sym.body_hash.clone())
        };
        let sub = "TestRejectsDuplicateKey::same amount::zero";
        let edited = TESTS.replace(
            "t.Run(\"zero\", func(t *testing.T) {})",
            "t.Run(\"zero\", func(t *testing.T) { t.Skip() })",
        );
        assert_eq!(test(TESTS, sub).0, test(&edited, sub).0);
        assert_ne!(test(TESTS, sub).1, test(&edited, sub).1);
        assert_ne!(
            test(TESTS, "TestRejectsDuplicateKey").1,
            test(&edited, "TestRejectsDuplicateKey").1
        );
    }

    #[test]
    fn go_declarations_are_named_by_package_and_receiver() {
        let idx = index(
            r#"package billing

// func CommentedOut() {}

const (
	A = iota
	B
	_ = 3
)

var X, handler = 1, 2

var h = func(x int) int { return x }

type (
	Pair[T any] struct{ a, b T }
	Alias = int
)

type Repo interface {
	Save(k string) error
}

func (p *Pair[T]) Swap() {
	local := func() {}
	_ = "func InAString() {}"
	local()
}

func init() {}
func init() {}
"#,
        );
        let fqns: Vec<(&str, &str)> = idx
            .symbols()
            .iter()
            .map(|s| (s.fqn.as_str(), s.kind.as_str()))
            .collect();
        assert_eq!(
            fqns,
            vec![
                ("internal::billing::A", "const"),
                ("internal::billing::B", "const"),
                ("internal::billing::X", "var"),
                ("internal::billing::handler", "var"),
                ("internal::billing::h", "fn"),
                ("internal::billing::Pair", "struct"),
                ("internal::billing::Alias", "type"),
                ("internal::billing::Repo", "interface"),
                ("internal::billing::Repo::Save", "method"),
                ("internal::billing::Pair::Swap", "method"),
                ("internal::billing::init", "fn"),
            ]
        );

        // `B` repeats `iota` from the line before it, so changing that line
        // changes `B`.
        let src = "package p\n\nconst (\n\tA = iota\n\tB\n)\n";
        assert_ne!(
            hashes(src, "B").1,
            hashes(&src.replace("iota", "iota * 2"), "B").1
        );
    }

    #[test]
    fn go_leading_comment_in_test_keeps_subtests_indexed() {
        let src = r#"
package billing

import "testing"

func TestCharge(t *testing.T) {
	// Regression test for duplicate charges.
	t.Run("same amount", func(t *testing.T) {
		// Nested comment before inner subtest.
		t.Run("retry", func(t *testing.T) {
			_ = 1
		})
	})
}
"#;
        let idx = SymbolIndex::from_sources(&[("billing_test.go", src)]).unwrap();
        assert!(matches!(
            idx.resolve_test("TestCharge::same amount"),
            Resolution::Unique(_)
        ));
        assert!(matches!(
            idx.resolve_test("TestCharge::same amount::retry"),
            Resolution::Unique(_)
        ));
    }

    #[test]
    fn go_test_parameter_rejects_variadic_and_accepts_unnamed() {
        let src = r#"
package billing

import "testing"

func TestBad(t ...*testing.T) {}
func TestUnnamed(*testing.T) {}
"#;
        let idx = SymbolIndex::from_sources(&[("billing_test.go", src)]).unwrap();
        assert!(matches!(idx.resolve_test("TestBad"), Resolution::Missing));
        assert!(matches!(
            idx.resolve_test("TestUnnamed"),
            Resolution::Unique(_)
        ));
    }

    #[test]
    fn go_explicit_iota_const_tracks_position_and_uninitialized_var_does_not_leak() {
        let before_const =
            "package p\n\nconst (\n\tFlagRead = 1 << iota\n\tFlagWrite = 1 << iota\n)\n";
        let after_const = "package p\n\nconst (\n\tFlagExtra = 1 << iota\n\tFlagRead = 1 << iota\n\tFlagWrite = 1 << iota\n)\n";
        assert_ne!(
            hashes(before_const, "FlagWrite").1,
            hashes(after_const, "FlagWrite").1,
            "inserting before an explicit `iota` const changes its value and must drift"
        );

        let before_var = "package p\n\nvar (\n\tmu int\n\tcount int\n)\n";
        let after_var = "package p\n\nvar (\n\tmu int\n\tcount int\n\textra string\n)\n";
        assert_eq!(
            hashes(before_var, "mu"),
            hashes(after_var, "mu"),
            "adding an unrelated sibling to a `var (...)` block must not drift `mu`"
        );
    }
}
