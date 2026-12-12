//! The Python adapter, for `.py` and `.pyi` files.
//!
//! A symbol's name is the file's path without its extension, followed by any
//! enclosing classes: `billing::service::BillingService::charge`. A file named
//! `__init__` takes its package directory's name.
//!
//! The adapter indexes these statements, at the top level of a file and
//! inside class bodies, with or without decorators:
//!
//! - Functions and methods, including `async def`.
//! - Classes, nested classes included.
//! - Assignments to a plain name, such as `LIMIT = 10` or `retries: int = 3`.
//!   An assignment whose value is a `lambda` is a function.
//! - `type` alias statements.
//! - Tests, as pytest collects them: in a file named `test_*.py` or
//!   `*_test.py`, a function whose name starts with `test`, a class whose name
//!   starts with `Test` and that has no `__init__`, a subclass of
//!   `unittest.TestCase`, and the `test` methods of such a class.
//!
//! Python lets one name be bound more than once in a scope, as with a
//! `@property` and its setter, or `@overload` stubs. Each name in a scope is
//! one symbol, whose hashes cover every binding of that name.
//!
//! # Indentation
//!
//! Indentation is syntax: moving a statement out of an `if` block changes what
//! the code does. The grammar turns indentation into zero-width `INDENT` and
//! `DEDENT` tokens, which leave no text in the token stream, so a token hash
//! would read `if a:\n    b()\nc()` and `if a:\n    b()\n    c()` as the same
//! code. The adapter hashes the tree's shape (see [`super::Structure`]): every
//! `block` node opens and closes with a marker, so the hash records which block
//! each statement belongs to. The amount of indentation is never hashed, so a
//! formatter that re-indents a whole block from two spaces to four changes
//! nothing.
//!
//! # Formatting
//!
//! Black and `ruff format` change tokens that carry no meaning: they swap
//! quote styles and string prefix case, rewrite number literal case, add and
//! remove parentheses, wrap a long tuple in parentheses, drop the empty
//! parentheses of `class A():`, join implicitly concatenated strings, remove
//! semicolons and backslash continuations, and rewrite docstrings. The
//! normalization rewrites each of those to one form. Docstrings, like comments,
//! never reach a hash.

use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;

use tree_sitter::Node;

use super::{
    add, flush, named, Collector, Emitter, Language, Manifests, Normalization, Pending, Structure,
};

pub struct Python;

static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["comment"],
    // One-element tuples are rewritten in `rewrite`, so no comma rule is needed.
    tuple_kinds: &[],
    open_list_kinds: &[],
    function_kinds: &["function_definition"],
    function_value_kinds: &["lambda"],
    binding_kinds: &["assignment"],
    structure: Some(Structure {
        transparent_kinds: &["parenthesized_expression"],
        dropped_leaf_kinds: &[";", "line_continuation"],
        separator_kinds: &[],
    }),
    rewrite: Some(rewrite),
};

impl Language for Python {
    fn name(&self) -> &'static str {
        "Python"
    }

    fn hash_rules(&self) -> u32 {
        1
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["py", "pyi"]
    }

    fn grammar(&self, _ext: &str) -> tree_sitter::Language {
        tree_sitter_python::LANGUAGE.into()
    }

    fn refuse(&self, src: &str) -> Option<&'static str> {
        (indent_widths(src).len() >= TOO_MANY_WIDTHS).then_some(TOO_MANY_INDENTS)
    }

    fn normalization(&self) -> &'static Normalization {
        &NORMALIZATION
    }

    /// The file's path without its extension, so `billing/service.py` is
    /// `billing::service`. A file named `__init__` is its package directory.
    fn module_scope(&self, rel: &Path, _manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        let mut parts: Vec<String> = rel
            .with_extension("")
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_string())
            .collect();
        if parts.last().map(String::as_str) == Some("__init__") {
            parts.pop();
        }
        parts
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let context = Context {
            test_file: is_test_file(cx.file()),
            class: None,
            headers: Vec::new(),
        };
        let mut pending = Vec::new();
        statements(root, cx, scope, &context, &mut pending);
        flush(cx, pending);
    }
}

const TOO_MANY_INDENTS: &str = "lines are indented to 384 or more different widths, \
     which is too deep for the Python parser; Ply skipped this file";

/// The fewest levels of indentation that could stop the process.
///
/// Between tokens, the scanner of tree-sitter-python 0.25.0 saves its state in
/// a 1,024-byte buffer: 2 bytes, one byte for each open string up to 255, and
/// 2 bytes for each level of indentation. It writes a level whenever any space
/// is left, so when only 1 byte is, it writes past the end. That fails an
/// assertion, in C, which Rust can't catch. With one open string, it takes 511
/// levels, and with 255, it takes 384. Python itself refuses more than 100.
const TOO_MANY_WIDTHS: usize = 384;

/// The different widths, other than 0, that the lines of `src` are indented
/// to, as the scanner counts them.
///
/// Each level of indentation that the scanner holds is wider than the one
/// before it, so it never holds more levels than this, even in a file with
/// syntax errors.
fn indent_widths(src: &str) -> HashSet<u16> {
    let mut widths = HashSet::new();
    let mut width = 0u16;
    for line in src.split('\n').skip(1) {
        let text = line.trim_start_matches([' ', '\t', '\r', '\x0c']);
        for byte in line[..line.len() - text.len()].bytes() {
            width = match byte {
                b' ' => width.wrapping_add(1),
                b'\t' => width.wrapping_add(8),
                _ => 0,
            };
        }
        // After a `\` at the end of a line, the scanner counts on.
        if matches!(text, "\\" | "\\\r") {
            continue;
        }
        if width > 0 {
            widths.insert(width);
        }
        width = 0;
    }
    widths
}

/// Where a statement is.
struct Context<'t> {
    /// True in a file that pytest collects tests from.
    test_file: bool,
    /// In a class body: whether pytest collects the class as a test class.
    class: Option<bool>,
    /// The decorators and `class` line of each enclosing class, outermost
    /// first. They change what a member means: `@dataclass` makes its
    /// attributes fields, `@pytest.mark.skip` skips its tests, and the bases
    /// decide what `super()` calls.
    headers: Vec<Node<'t>>,
}

/// True for a file name that pytest collects tests from by default.
fn is_test_file(rel: &Path) -> bool {
    let stem = rel.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    rel.extension().is_some_and(|e| e == "py")
        && (stem.starts_with("test_") || stem.ends_with("_test"))
}

/// Walks a file or a class body.
fn statements<'t>(
    body: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &Context<'t>,
    pending: &mut Vec<Pending<'t>>,
) {
    let mut cursor = body.walk();
    let children: Vec<Node<'t>> = body.named_children(&mut cursor).collect();
    for child in children {
        // Decorators belong to the declaration of the definition they wrap.
        let (decorators, definition) = if child.kind() == "decorated_definition" {
            let Some(definition) = child.child_by_field_name("definition") else {
                continue;
            };
            let mut cursor = child.walk();
            let decorators: Vec<Node<'t>> = child
                .named_children(&mut cursor)
                .filter(|c| c.kind() == "decorator")
                .collect();
            (decorators, definition)
        } else {
            (Vec::new(), child)
        };
        match definition.kind() {
            "function_definition" => {
                function(child, decorators, definition, cx, scope, context, pending)
            }
            "class_definition" => class(child, decorators, definition, cx, scope, context, pending),
            "expression_statement" => assignment(definition, cx, scope, context, pending),
            "type_alias_statement" => {
                let Some(name) = type_alias_name(definition) else {
                    continue;
                };
                add(
                    pending,
                    Pending {
                        segments: named(scope, cx.text(name).to_string()),
                        kinds: vec!["type"],
                        is_test: false,
                        node: definition,
                        declaration: vec![definition],
                        body: vec![definition],
                        context: context.headers.clone(),
                    },
                );
            }
            _ => {}
        }
    }
}

fn function<'t>(
    line_node: Node<'t>,
    decorators: Vec<Node<'t>>,
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    context: &Context<'t>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node.child_by_field_name("name").map(|n| cx.text(n)) else {
        return;
    };
    // pytest collects a module-level `test` function, and a `test` method of a
    // test class.
    let is_test = context.test_file && name.starts_with("test") && context.class != Some(false);
    let mut declaration = decorators;
    declaration.push(node);
    add(
        pending,
        Pending {
            segments: named(scope, name.to_string()),
            kinds: vec![if context.class.is_some() {
                "method"
            } else {
                "fn"
            }],
            is_test,
            node: line_node,
            declaration,
            body: node.child_by_field_name("body").into_iter().collect(),
            context: context.headers.clone(),
        },
    );
}

fn class<'t>(
    line_node: Node<'t>,
    decorators: Vec<Node<'t>>,
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &Context<'t>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node.child_by_field_name("name").map(|n| cx.text(n)) else {
        return;
    };
    let body = node.child_by_field_name("body");
    // pytest skips a `Test` class that has an `__init__`, and collects a
    // nested class only inside a test class.
    let is_test = context.test_file
        && context.class != Some(false)
        && (name.starts_with("Test") && !body.is_some_and(|b| defines_init(b, cx))
            || subclasses_test_case(node, cx));
    let mut headers = context.headers.clone();
    headers.extend(&decorators);
    headers.push(node);
    let mut declaration = decorators;
    declaration.push(node);
    add(
        pending,
        Pending {
            segments: named(scope, name.to_string()),
            kinds: vec!["class"],
            is_test,
            node: line_node,
            declaration,
            body: body.into_iter().collect(),
            context: context.headers.clone(),
        },
    );
    if let Some(body) = body {
        scope.push(name.to_string());
        let inner = Context {
            test_file: context.test_file,
            class: Some(is_test),
            headers,
        };
        statements(body, cx, scope, &inner, pending);
        scope.pop();
    }
}

/// True when a class body defines `__init__`.
fn defines_init(body: Node<'_>, cx: &Collector<'_>) -> bool {
    let mut cursor = body.walk();
    let found = body.named_children(&mut cursor).any(|c| {
        let def = if c.kind() == "decorated_definition" {
            c.child_by_field_name("definition")
        } else {
            Some(c)
        };
        def.filter(|d| d.kind() == "function_definition")
            .and_then(|d| d.child_by_field_name("name"))
            .is_some_and(|n| cx.text(n) == "__init__")
    });
    found
}

/// True when a class lists a base class named `TestCase`, such as
/// `unittest.TestCase` or `IsolatedAsyncioTestCase`.
fn subclasses_test_case(node: Node<'_>, cx: &Collector<'_>) -> bool {
    let Some(bases) = node.child_by_field_name("superclasses") else {
        return false;
    };
    let mut cursor = bases.walk();
    let found = bases.named_children(&mut cursor).any(|base| {
        let name = match base.kind() {
            "attribute" => base.child_by_field_name("attribute"),
            "identifier" => Some(base),
            _ => None,
        };
        name.is_some_and(|n| cx.text(n).ends_with("TestCase"))
    });
    found
}

/// Handles an assignment to a plain name. Destructuring, attribute, and
/// subscript targets are not symbols.
fn assignment<'t>(
    statement: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    context: &Context<'t>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(node) = statement
        .named_child(0)
        .filter(|n| n.kind() == "assignment")
    else {
        return;
    };
    let Some(name) = node
        .child_by_field_name("left")
        .filter(|n| n.kind() == "identifier")
    else {
        return;
    };
    let lambda = function_value(node.child_by_field_name("right"));
    let kind = match (context.class.is_some(), lambda.is_some()) {
        (true, true) => "method",
        (true, false) => "field",
        (false, true) => "fn",
        (false, false) => "var",
    };
    // A function's body is its body. A value has no body apart from its
    // declaration.
    let body = match lambda {
        Some(f) => f.child_by_field_name("body").into_iter().collect(),
        None => vec![statement],
    };
    add(
        pending,
        Pending {
            segments: named(scope, cx.text(name).to_string()),
            kinds: vec![kind],
            is_test: false,
            node: statement,
            declaration: vec![statement],
            body,
            context: context.headers.clone(),
        },
    );
}

/// The `lambda` that `value` is, looking through parentheses.
fn function_value(value: Option<Node<'_>>) -> Option<Node<'_>> {
    let mut value = value?;
    while value.kind() == "parenthesized_expression" {
        value = value
            .named_children(&mut value.walk())
            .find(|c| c.kind() != "comment")?;
    }
    (value.kind() == "lambda").then_some(value)
}

/// The name in `type Name[T] = ...`.
fn type_alias_name(node: Node<'_>) -> Option<Node<'_>> {
    let mut left = node.child_by_field_name("left")?;
    loop {
        match left.kind() {
            "identifier" => return Some(left),
            "type" | "generic_type" => {
                left = left
                    .named_children(&mut left.walk())
                    .find(|c| c.kind() != "comment")?;
            }
            _ => return None,
        }
    }
}

/// Rewrites the tokens that black and `ruff format` change without changing
/// the code.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    // In an annotation, which hashes as its tokens, only the rules that spell
    // a token one way apply. The others drop commas and parentheses that
    // only shape markers would keep apart, and a `type` inside the
    // annotation keeps its parentheses, as the same text parsed as an
    // expression does.
    if e.is_flat()
        && !matches!(
            node.kind(),
            "string" | "concatenated_string" | "integer" | "float" | "format_specifier"
        )
    {
        return false;
    }
    match node.kind() {
        // An annotation hashes as its tokens. The grammar parses `x: A | B`
        // as a type and `x: (A | B)`, which black writes for a long
        // annotation, as an expression, and the two nest differently. The
        // parentheses around the whole annotation are dropped, and any inside
        // it are kept, so `Annotated[int, (a + b) * c]` is not
        // `Annotated[int, a + b * c]`. The keyword of `type X = int` is a
        // `type` leaf.
        "type" if node.is_named() => {
            mark_field(e, field);
            e.open("type");
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                let mut inner = child;
                while inner.kind() == "parenthesized_expression" {
                    let mut cursor = inner.walk();
                    let Some(next) = inner
                        .named_children(&mut cursor)
                        .find(|c| c.kind() != "comment")
                    else {
                        break;
                    };
                    inner = next;
                }
                e.tokens(inner);
            }
            e.close();
            true
        }
        // Formatters rewrite a docstring's indentation, trailing whitespace,
        // and quotes. A docstring documents the code, as a comment does.
        "expression_statement" if is_docstring(e, node) => true,
        // `f(x),` is the tuple statement `(f(x),)`. The grammar puts the
        // comma in the statement, without a tuple node.
        "expression_statement" if has_child(node, ",") => {
            mark_field(e, field);
            e.open("expression_statement");
            e.open("tuple");
            unparenthesized(e, node);
            e.close();
            e.close();
            true
        }
        // `case a, b:` is `case (a, b):`, and `match a, b:` is
        // `match (a, b):`. The grammar puts the commas of the open form in
        // the clause, without a tuple node.
        "case_clause" if has_child(node, ",") => {
            grouped(
                e,
                node,
                field,
                |c, _| c.kind() == "case_pattern",
                None,
                Some("case_pattern"),
            );
            true
        }
        "match_statement" if has_child(node, ",") => {
            grouped(
                e,
                node,
                field,
                |_, f| f == Some("subject"),
                Some("subject"),
                None,
            );
            true
        }
        // `del a,` and `del (a)` delete the same target as `del a`.
        "delete_statement" => {
            mark_field(e, field);
            e.open("delete_statement");
            let mut cursor = node.walk();
            for child in node.children(&mut cursor) {
                match lone_element(child) {
                    Some(target) => e.node_in_field(target, None),
                    None => e.node_in_field(child, None),
                }
            }
            e.close();
            true
        }
        "string" | "concatenated_string" => {
            mark_field(e, field);
            string(e, node);
            true
        }
        "integer" | "float" => {
            mark_field(e, field);
            e.push(number(e.text(node)));
            true
        }
        // In a `case` clause, `(p)` groups the pattern `p`, and `(p,)` is a
        // sequence. `ruff format` removes the parentheses of a group.
        "tuple_pattern" if is_group(node) => {
            let Some(inner) = node
                .named_children(&mut node.walk())
                .find(|c| c.kind() != "comment")
            else {
                return false;
            };
            if inner.kind() == "case_pattern" {
                mark_field(e, field);
                e.children(inner, false);
            } else {
                e.node_in_field(inner, field);
            }
            true
        }
        // `a, b` and `(a, b)` are the same tuple, and a formatter adds the
        // parentheses when it wraps a long one. The shape marker records that
        // the node is a tuple, so `(a,)` stays distinct from `(a)`, and the
        // parentheses and commas can be dropped.
        "tuple" | "expression_list" | "tuple_pattern" | "pattern_list" => {
            mark_field(e, field);
            e.open("tuple");
            unparenthesized(e, node);
            e.close();
            true
        }
        // `t[a, b]` is `t[(a, b)]`: the subscript is a tuple.
        "subscript" if has_child(node, ",") => {
            mark_field(e, field);
            e.open("subscript");
            if let Some(value) = node.child_by_field_name("value") {
                e.node_in_field(value, Some("value"));
            }
            e.push("[");
            e.field("subscript");
            e.open("tuple");
            let mut cursor = node.walk();
            for (idx, child) in node.children(&mut cursor).enumerate() {
                let is_index = u32::try_from(idx)
                    .ok()
                    .and_then(|i| node.field_name_for_child(i))
                    == Some("subscript");
                if is_index {
                    e.node_in_field(child, None);
                }
            }
            e.close();
            e.push("]");
            e.close();
            true
        }
        // `class A():` is `class A:`.
        "argument_list" if field == Some("superclasses") && node.named_child_count() == 0 => true,
        // `from a import (b, c)` is `from a import b, c`, and
        // `with (a as b, c as d):` is `with a as b, c as d:`.
        "import_from_statement" | "with_clause" => {
            mark_field(e, field);
            e.open(node.kind());
            unparenthesized(e, node);
            e.close();
            true
        }
        // The literal text of a format specifier, such as `>10` in `{x:>10}`,
        // is not a child node.
        "format_specifier" => {
            mark_field(e, field);
            e.open("format_specifier");
            let mut text = String::new();
            gaps(e, node, &mut text, |e, child, text| {
                flush_text(e, text);
                e.node_in_field(child, None);
            });
            flush_text(e, &mut text);
            e.close();
            true
        }
        _ => false,
    }
}

/// Spells a number literal the way `ruff format` does. `0XAB` and `0xab`,
/// `1E5` and `1e5`, `1J` and `1j`, and `6.`, `6.0`, and `.5` and `0.5` are the
/// same number, and so are `1e+5` and `1e5`.
fn number(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if ["0x", "0b", "0o"].iter().any(|p| lower.starts_with(p)) {
        return lower;
    }
    let (mantissa, rest) = match lower.find(['e', 'j']) {
        Some(at) => lower.split_at(at),
        None => (lower.as_str(), ""),
    };
    let mut out = String::new();
    if mantissa.starts_with('.') {
        out.push('0');
    }
    out.push_str(mantissa);
    if mantissa.ends_with('.') {
        out.push('0');
    }
    // `1e+5` is `1e5`.
    out.push_str(&rest.replacen("e+", "e", 1));
    out
}

/// Emits `node` with its members, the children for which `member` is true,
/// as one tuple at the place of the first member, as if they were written in
/// parentheses. The tuple fills `group_field` and is wrapped in a node of
/// `group_kind`, when set.
fn grouped(
    e: &mut Emitter<'_, '_>,
    node: Node<'_>,
    field: Option<&str>,
    member: fn(Node<'_>, Option<&str>) -> bool,
    group_field: Option<&str>,
    group_kind: Option<&str>,
) {
    mark_field(e, field);
    e.open(node.kind());
    // 0: before the members, 1: in them, 2: after them.
    let mut state = 0;
    let mut cursor = node.walk();
    for (idx, child) in node.children(&mut cursor).enumerate() {
        let child_field = u32::try_from(idx)
            .ok()
            .and_then(|i| node.field_name_for_child(i));
        if child.kind() == "," && state == 1 {
            continue;
        }
        if member(child, child_field) {
            if state == 0 {
                if let Some(f) = group_field {
                    e.field(f);
                }
                if let Some(k) = group_kind {
                    e.open(k);
                }
                e.open("tuple");
                state = 1;
            }
            e.node_in_field(child, None);
            continue;
        }
        if state == 1 && child.kind() != "comment" {
            e.close();
            if group_kind.is_some() {
                e.close();
            }
            state = 2;
        }
        e.node_in_field(child, child_field);
    }
    if state == 1 {
        e.close();
        if group_kind.is_some() {
            e.close();
        }
    }
    e.close();
}

/// The element of a one-element tuple or target list.
fn lone_element(node: Node<'_>) -> Option<Node<'_>> {
    if !matches!(node.kind(), "tuple" | "expression_list") {
        return None;
    }
    let mut cursor = node.walk();
    let elements: Vec<Node<'_>> = node
        .named_children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect();
    match elements.as_slice() {
        [one] => Some(*one),
        _ => None,
    }
}

/// True for a `case` pattern in parentheses without a comma: a group, not a
/// sequence.
fn is_group(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node
        .children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect();
    matches!(children.as_slice(), [open, _, close] if open.kind() == "(" && close.kind() == ")")
}

fn mark_field(e: &mut Emitter<'_, '_>, field: Option<&str>) {
    if let Some(field) = field {
        e.field(field);
    }
}

fn has_child(node: Node<'_>, kind: &str) -> bool {
    let mut cursor = node.walk();
    let found = node.children(&mut cursor).any(|c| c.kind() == kind);
    found
}

/// Emits `node`'s children without its parentheses and commas. A shape
/// marker around the children must keep them apart.
fn unparenthesized(e: &mut Emitter<'_, '_>, node: Node<'_>) {
    let mut cursor = node.walk();
    for (idx, child) in node.children(&mut cursor).enumerate() {
        if matches!(child.kind(), "(" | ")" | ",") {
            continue;
        }
        let field = u32::try_from(idx)
            .ok()
            .and_then(|i| node.field_name_for_child(i));
        e.node_in_field(child, field);
    }
}

/// True for a plain string literal statement (not a 1-tuple, bytes literal,
/// f-string, or t-string) that is the first statement of a file, class, or
/// function.
fn is_docstring(e: &Emitter<'_, '_>, node: Node<'_>) -> bool {
    if has_child(node, ",") {
        return false;
    }
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node
        .named_children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect();
    let [mut expr] = children.as_slice() else {
        return false;
    };
    while expr.kind() == "parenthesized_expression" {
        let Some(inner) = expr
            .named_children(&mut expr.walk())
            .find(|c| c.kind() != "comment")
        else {
            return false;
        };
        expr = inner;
    }
    if !is_plain_docstring_expr(e, expr) {
        return false;
    }
    let Some(parent) = node.parent() else {
        return false;
    };
    let mut cursor = parent.walk();
    let first = parent
        .named_children(&mut cursor)
        .find(|c| c.kind() != "comment");
    if first.map(|f| f.id()) != Some(node.id()) {
        return false;
    }
    match parent.kind() {
        "module" => true,
        "block" => parent
            .parent()
            .is_some_and(|p| matches!(p.kind(), "function_definition" | "class_definition")),
        _ => false,
    }
}

fn is_plain_docstring_expr(e: &Emitter<'_, '_>, expr: Node<'_>) -> bool {
    let parts: Vec<Node<'_>> = match expr.kind() {
        "string" => vec![expr],
        "concatenated_string" => {
            let mut cursor = expr.walk();
            let parts: Vec<Node<'_>> = expr
                .named_children(&mut cursor)
                .filter(|c| c.kind() == "string")
                .collect();
            if parts.is_empty() {
                return false;
            }
            parts
        }
        _ => return false,
    };
    parts.into_iter().all(|part| {
        let p = prefix(e, part);
        if p.contains('b') || p.contains('f') || p.contains('t') {
            return false;
        }
        let mut cursor = part.walk();
        let has_interp = part
            .children(&mut cursor)
            .any(|c| c.kind() == "interpolation");
        !has_interp
    })
}

/// Marks string content, so that a string's text never equals a code token.
const CONTENT: char = '\u{4}';
/// Marks the start of raw string content in a concatenated string.
const RAW: &str = "\u{5}r";
/// Marks the start of non-raw string content after raw content.
const COOKED: &str = "\u{5}";

/// Emits a string or an implicitly concatenated string as one string.
///
/// `'a'` and `"a"`, `'it\'s'` and `"it's"`, `U'a'` and `'a'`, and `"a" "b"`
/// and `"ab"` are the same string. The prefix is lowercased and `u` dropped.
/// `f` is dropped too: an f-string's interpolations are child nodes, and
/// `{{` in an f-string is the text `{`, so `f"a"` hashes as `"a"`. The
/// content of consecutive parts is joined, because `ruff format` joins
/// implicitly concatenated strings that fit on one line. A raw part is marked
/// where rawness changes, so `r"\n"` stays distinct from `"\n"`.
fn string(e: &mut Emitter<'_, '_>, node: Node<'_>) {
    let parts: Vec<Node<'_>> = if node.kind() == "concatenated_string" {
        let mut cursor = node.walk();
        let parts = node
            .named_children(&mut cursor)
            .filter(|c| c.kind() == "string")
            .collect();
        parts
    } else {
        vec![node]
    };
    e.open("string");
    if parts.iter().any(|p| prefix(e, *p).contains('b')) {
        e.push("b");
    }
    if parts.iter().any(|p| prefix(e, *p).contains('t')) {
        e.push("t");
    }
    let mut text = String::new();
    let mut raw = false;
    for part in parts {
        let prefix = prefix(e, part);
        let part_raw = prefix.contains('r');
        let formatted = prefix.contains('f') || prefix.contains('t');
        if part_raw != raw {
            flush_text(e, &mut text);
            e.push(if part_raw { RAW } else { COOKED });
            raw = part_raw;
        }
        let mut cursor = part.walk();
        for child in part.children(&mut cursor) {
            match child.kind() {
                "string_content" => {
                    gaps(e, child, &mut text, |e, escape, text| {
                        text.push_str(&escape_value(e.text(escape), raw, formatted));
                    });
                }
                "interpolation" => {
                    flush_text(e, &mut text);
                    e.node_in_field(child, None);
                }
                // The grammar ends a raw string such as `r"\""` with the
                // token `\""`, so content can precede the closing quotes.
                "string_end" => {
                    let end = e.text(child);
                    let quotes = delimiter(e, part).len();
                    text.push_str(end.get(..end.len().saturating_sub(quotes)).unwrap_or(""));
                }
                _ => {}
            }
        }
    }
    flush_text(e, &mut text);
    e.close();
}

/// The quotes that open and close one string part: `'`, `"`, `'''`, or `"""`.
fn delimiter<'s>(e: &Emitter<'s, '_>, part: Node<'_>) -> &'s str {
    let start = part
        .child(0)
        .filter(|c| c.kind() == "string_start")
        .map(|c| e.text(c))
        .unwrap_or("");
    let prefix = start.trim_end_matches(['\'', '"']).len();
    &start[prefix..]
}

/// The lowercased prefix of one string part, without `u`.
fn prefix(e: &Emitter<'_, '_>, part: Node<'_>) -> String {
    let start = part
        .child(0)
        .filter(|c| c.kind() == "string_start")
        .map(|c| e.text(c))
        .unwrap_or("");
    start
        .trim_end_matches(['\'', '"'])
        .to_ascii_lowercase()
        .replace('u', "")
}

/// The text that an escape node stands for, where a formatter can write it
/// either way.
///
/// `ruff format` writes the hex digits of `\x`, `\u`, and `\U` escapes in
/// lowercase and the names of `\N{...}` escapes in uppercase.
fn escape_value(escape: &str, raw: bool, formatted: bool) -> Cow<'_, str> {
    match escape {
        "\\'" if !raw => Cow::Borrowed("'"),
        "\\\"" if !raw => Cow::Borrowed("\""),
        "{{" if formatted => Cow::Borrowed("{"),
        "}}" if formatted => Cow::Borrowed("}"),
        _ if !raw && ["\\x", "\\u", "\\U"].iter().any(|p| escape.starts_with(p)) => {
            let (kind, digits) = escape.split_at(2);
            Cow::Owned(format!("{kind}{}", digits.to_ascii_lowercase()))
        }
        _ if !raw && escape.starts_with("\\N{") => Cow::Owned(escape.to_ascii_uppercase()),
        other => Cow::Borrowed(other),
    }
}

/// Appends `node`'s text to `text`, passing each child node to `child`
/// instead of appending its text.
fn gaps<'s, 'o>(
    e: &mut Emitter<'s, 'o>,
    node: Node<'_>,
    text: &mut String,
    mut child: impl FnMut(&mut Emitter<'s, 'o>, Node<'_>, &mut String),
) {
    let all = e.text(node);
    let base = node.start_byte();
    let mut at = base;
    let mut cursor = node.walk();
    for c in node.children(&mut cursor) {
        text.push_str(all.get(at - base..c.start_byte() - base).unwrap_or(""));
        child(e, c, text);
        at = c.end_byte();
    }
    text.push_str(all.get(at - base..).unwrap_or(""));
}

fn flush_text(e: &mut Emitter<'_, '_>, text: &mut String) {
    if !text.is_empty() {
        e.push(format!("{CONTENT}{}", std::mem::take(text)));
    }
}

#[cfg(test)]
mod tests {
    use crate::{Resolution, SymbolIndex, SymbolRecord};

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("billing/service.py", src)]).unwrap()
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

    /// `levels` nested `if` blocks, each with the whitespace that `indent`
    /// gives for its width, around `body`, and then a function.
    fn nested(levels: usize, indent: impl Fn(usize) -> String, body: &str) -> String {
        let blocks: String = (0..levels).map(|i| indent(i) + "if x:\n").collect();
        format!("{blocks}{}{body}\ndef foo():\n    pass\n", indent(levels))
    }

    fn refused(src: &str) -> bool {
        match SymbolIndex::from_sources(&[("a.py", src)]) {
            Ok(_) => false,
            Err(err) => {
                assert_eq!(err.to_string(), super::TOO_MANY_INDENTS);
                true
            }
        }
    }

    /// The scanner's buffer holds 383 levels whatever else it holds. With one
    /// more, and 255 open strings, a C assertion stopped the process, so
    /// without the check this test doesn't fail: the test binary aborts.
    #[test]
    fn python_indentation_that_the_scanner_cannot_save_is_refused() {
        let spaces = |width: usize| " ".repeat(width);
        let strings = format!("y = {}1{}", "f'{".repeat(255), "}'".repeat(255));
        // Python's own limit is 100.
        for levels in [100, 383] {
            let idx = index(&nested(levels, spaces, "y = 'a'"));
            assert!(idx.files_with_syntax_errors().is_empty(), "{levels}");
            unique(&idx, "foo");
            assert!(!refused(&nested(levels, spaces, &strings)), "{levels}");
        }
        assert!(refused(&nested(384, spaces, &strings)));
        assert!(refused(&nested(511, spaces, "y = 'a'")));
    }

    /// The check counts a line's width as the scanner does. If it counted
    /// fewer different widths, a file could get past it and stop the process.
    #[test]
    fn python_indentation_is_counted_as_the_scanner_counts_it() {
        let mixed = |width: usize| " ".repeat(width % 8) + &"\t".repeat(width / 8);
        let restarted = |width: usize| " ".repeat(600 - width) + "\x0c" + &" ".repeat(width);
        let continued = |width: usize| {
            let (first, rest) = (width % 24, width - width % 24);
            " ".repeat(first) + "\\\n" + &" ".repeat(rest)
        };
        let continued_crlf = |width: usize| continued(width).replace('\n', "\r\n");
        assert!(refused(&nested(520, mixed, "y = 'a'")), "tabs");
        assert!(refused(&nested(520, restarted, "y = 'a'")), "form feeds");
        assert!(refused(&nested(520, continued, "y = 'a'")), "backslashes");
        assert!(refused(&nested(520, continued_crlf, "y = 'a'")), "CRLF");
        // The same width on many lines is one level.
        let long = "if x:\n    y = 'a'\n\tz = 1\n".repeat(1_000);
        assert_eq!(super::indent_widths(&long).len(), 2);
    }

    const BASE: &str = r#"
@dataclass
class BillingService(Base):
    """Charges cards."""

    retries: int = 3

    def charge(self, amount, *, key=None) -> Receipt:
        """Charge once."""
        total = (amount + fee) * rate
        kind = "card"
        pair = a, b
        self.audit("charged " "once", f"{total!r:>10}", 0xAB, 1e5)
        return self.repo.save({"total": total, "kind": kind}, pair)


class Plain:
    pass


LIMIT = 10
"#;

    /// What black and `ruff format` change, written the other way: two-space
    /// indentation, single quotes, a `U` prefix, an escaped quote, number
    /// case, redundant parentheses, a parenthesized tuple, trailing commas,
    /// split strings, semicolons, a backslash continuation, `class A():`,
    /// docstring text, and comments. If any of these registered as drift,
    /// every formatter run would demand a re-ack and the signal would be
    /// ignored.
    const REFORMATTED: &str = r#"
# The billing entry point.
@dataclass
class BillingService(Base):
  '''Charges cards, reformatted.   '''
  retries: int = (3)
  def charge(
      self,
      amount,
      *,
      key=None,
  ) -> Receipt:
    total = ((amount + fee)) * rate  # weighted
    kind = U'card';
    pair = (a, b,)
    self.audit('charged once', f'{total!r:>10}', 0Xab, 1E5)
    return self.repo.save(
        {'total': total, 'kind': kind,},
        pair,
    )
class Plain():
    pass
LIMIT = \
    10
"#;

    #[test]
    fn python_formatting_and_comments_do_not_change_hashes() {
        for target in [
            "BillingService",
            "BillingService::charge",
            "BillingService::retries",
            "Plain",
            "LIMIT",
        ] {
            assert_eq!(
                hashes(BASE, target),
                hashes(REFORMATTED, target),
                "{target}"
            );
        }
    }

    /// Indentation is syntax. Moving a statement into or out of a block
    /// changes what the code does, and leaves the token stream as it was.
    /// Changing the amount of indentation of a whole block does not.
    #[test]
    fn python_reindenting_a_block_is_detected_and_resizing_indentation_is_not() {
        let body = |b: &str| hashes(&format!("def f(a):\n{b}\n"), "f").1;
        let inside = body("    if a:\n        log()\n        return 1\n    return 2");
        let outside = body("    if a:\n        log()\n    return 1\n    return 2");
        let two_spaces = body("  if a:\n    log()\n    return 1\n  return 2");
        assert_ne!(inside, outside);
        assert_eq!(inside, two_spaces);
        // A loop body that moves out of the loop runs once instead of every time.
        assert_ne!(
            body("    for x in a:\n        x.save()\n        count()"),
            body("    for x in a:\n        x.save()\n    count()")
        );
    }

    /// black wraps a long annotation in parentheses, and the grammar parses
    /// the annotation with them as an expression and without them as a type,
    /// which nests differently. An annotation hashes as its tokens, without
    /// the parentheses around it, and with the rules that spell a token one
    /// way. Parentheses inside it are code.
    #[test]
    fn python_parenthesized_annotations_are_formatting() {
        let sig = |s: &str| hashes(&format!("def f{s}:\n    pass\n"), "f").0;
        for (wrapped, bare) in [
            ("(x: (A | B) = 1)", "(x: A | B = 1)"),
            (
                "(x: (dict[str, Any] | a.B | None) = 1)",
                "(x: dict[str, Any] | a.B | None = 1)",
            ),
            ("(x: ((tuple[int, str])))", "(x: tuple[int, str])"),
            ("() -> (list[int])", "() -> list[int]"),
            ("(x: (dict[(str), int]))", "(x: dict[(str), int])"),
            ("(x: ('Foo'))", "(x: \"Foo\")"),
            ("(x: (Literal[0XFF, 1E5]))", "(x: Literal[0xff, 1e5])"),
            ("(x: (Literal['a' \"b\"]))", "(x: Literal[\"ab\"])"),
        ] {
            assert_eq!(sig(wrapped), sig(bare), "{wrapped}");
        }
        for (a, b) in [
            ("(x: A | B)", "(x: A | C)"),
            ("(x: tuple[A, B])", "(x: tuple[A][B])"),
            (
                "(x: (Annotated[int, (a + b) * c]))",
                "(x: Annotated[int, a + b * c])",
            ),
            (
                "(x: Annotated[int, (a + b) * c])",
                "(x: Annotated[int, a + b * c])",
            ),
            ("(x: A[f\"{a:>1}\"])", "(x: A[f\"{a:<1}\"])"),
        ] {
            assert_ne!(sig(a), sig(b), "{a}");
        }
    }

    /// Dropping parentheses, commas, and semicolons is safe only because the
    /// tree's shape is hashed.
    #[test]
    fn python_precedence_and_tuples_are_not_formatting() {
        let body = |b: &str| hashes(&format!("def f(a, b, c):\n    {b}\n"), "f").1;
        assert_ne!(body("return (a + b) * c"), body("return a + b * c"));
        assert_ne!(body("return (a,)"), body("return (a)"));
        assert_ne!(body("return t[a,]"), body("return t[a]"));
        assert_ne!(body("g((a, b))"), body("g(a, b)"));
        assert_eq!(body("return a, b"), body("return (a, b)"));
        assert_eq!(body("return t[a, b]"), body("return t[(a, b)]"));
    }

    /// A `lambda` in a default value or a decorator argument is part of the
    /// declaration. Only a `lambda` bound to a name, as in `f = lambda: 1`,
    /// has its body outside the declaration.
    #[test]
    fn python_lambdas_in_a_signature_are_part_of_it() {
        let sig = |src: &str| hashes(src, "f").0;
        assert_ne!(
            sig("def f(key=lambda r: r.a):\n    pass\n"),
            sig("def f(key=lambda r: r.b):\n    pass\n")
        );
        assert_ne!(
            sig("@route(table[lambda r: r.a, 0])\ndef f():\n    pass\n"),
            sig("@route(table[lambda r: r.b, 0])\ndef f():\n    pass\n")
        );
        let bound = |b: &str| hashes(&format!("f = lambda r: {b}\n"), "f");
        let (a, b) = (bound("r.a"), bound("r.b"));
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    /// The line-based extractor stopped reading a body after 200 lines.
    #[test]
    fn python_body_change_late_in_a_long_function_is_detected() {
        let make = |tail: &str| {
            let mut s = String::from("def long_fn() -> int:\n");
            for i in 0..400 {
                s.push_str(&format!("    a{i} = {i}\n"));
            }
            s.push_str(tail);
            s.push('\n');
            s
        };
        let (a, b) = (
            hashes(&make("    return 1"), "long_fn"),
            hashes(&make("    return 2"), "long_fn"),
        );
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    /// Quote style, prefix case, and string joining are formatting, so the
    /// string's value must still reach the hash.
    #[test]
    fn python_change_inside_a_string_is_detected() {
        let body = |s: &str| hashes(&format!("def url():\n    return {s}\n"), "url").1;
        assert_ne!(
            body(r#""http://example.com/a""#),
            body(r#""http://example.com/b""#)
        );
        assert_eq!(body(r#"'it\'s'"#), body(r#""it's""#));
        assert_ne!(body(r#""it's""#), body(r#""its""#));
        assert_eq!(body(r#""a" "b""#), body(r#""ab""#));
        assert_ne!(body(r#""a" "b""#), body(r#""ac""#));
        assert_ne!(body(r#"f"a{x}b""#), body(r#"f"a{x}c""#));
        assert_ne!(body(r#"f"{x:>10}""#), body(r#"f"{x:>12}""#));
        // Raw and bytes strings are different values.
        assert_ne!(body(r#"r"\n""#), body(r#""\n""#));
        assert_ne!(body(r#"r"a" "\n""#), body(r#"r"a\n""#));
        assert_ne!(body(r#"b"a""#), body(r#""a""#));
        // The grammar ends `r"\""` with the token `\""`.
        assert_ne!(body(r#"r"\"""#), body(r#"r"""#));
        assert_eq!(body(r#"r"\"""#), body(r#"r'\"'"#));
        assert_ne!(body(r#"r"\"""#), body(r#"r"\'""#));
        // `{{` is `{` only in an f-string.
        assert_eq!(body(r#"f"{{a}}""#), body(r#""{a}""#));
        assert_ne!(body(r#""{{a}}""#), body(r#""{a}""#));
    }

    /// A docstring documents the code, as a comment does. A string anywhere
    /// else is code.
    #[test]
    fn python_docstrings_are_documentation_and_other_strings_are_code() {
        let body = |doc: &str, s: &str| {
            hashes(
                &format!("def f():\n    {doc}\n    x = {s}\n    return x\n"),
                "f",
            )
            .1
        };
        assert_eq!(body(r#""""Old.""""#, "1"), body(r#""""New.""""#, "1"));
        assert_ne!(body("pass", r#""old""#), body("pass", r#""new""#));
    }

    /// Two classes with one name in two files must not resolve to the first
    /// one found. The anchor is reported and can be qualified.
    #[test]
    fn python_ambiguous_names_are_reported_and_resolved_by_qualifying() {
        let idx = SymbolIndex::from_sources(&[
            (
                "app/a/config.py",
                "class Config:\n    def load(self): pass\n",
            ),
            (
                "app/b/__init__.py",
                "class Config:\n    def load(self): pass\n",
            ),
        ])
        .unwrap();
        assert!(matches!(idx.resolve("Config::load"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(
            unique(&idx, "config::Config::load").fqn,
            "app::a::config::Config::load"
        );
        // `__init__.py` takes its package's name.
        assert_eq!(unique(&idx, "b::Config::load").fqn, "app::b::Config::load");
        assert_eq!(
            unique(&idx, "app/b/__init__.py::Config::load").fqn,
            "app::b::Config::load"
        );
    }

    const TESTS: &str = r#"
import pytest

def helper():
    pass

def test_rejects_duplicate_key():
    assert charge(1) is None

@pytest.mark.parametrize("n", [1, 2])
def test_charges_once(n):
    assert n

class TestRefunds:
    def setup_method(self):
        pass

    def test_are_idempotent(self):
        assert refund() == refund()

class TestWithInit:
    def __init__(self):
        pass

    def test_never_collected(self):
        pass

class LegacyRefunds(unittest.TestCase):
    def test_legacy(self):
        self.assertTrue(True)

class Helpers:
    def test_not_in_a_test_class(self):
        pass
"#;

    /// A `[[test:...]]` anchor must resolve to a test that pytest collects,
    /// and never to a helper, a fixture method, or a function in a file that
    /// pytest does not read.
    #[test]
    fn python_test_anchors_resolve_only_to_tests() {
        let idx = SymbolIndex::from_sources(&[
            ("tests/test_billing.py", TESTS),
            ("billing/service.py", "def test_connection():\n    pass\n"),
        ])
        .unwrap();
        let found = |t: &str| matches!(idx.resolve_test(t), Resolution::Unique(s) if s.is_test);
        assert!(found("test_rejects_duplicate_key"));
        assert!(found("test_charges_once"));
        assert!(found("TestRefunds"));
        assert!(found("TestRefunds::test_are_idempotent"));
        assert!(found("LegacyRefunds::test_legacy"));
        for missing in [
            "helper",
            "TestRefunds::setup_method",
            "TestWithInit",
            "TestWithInit::test_never_collected",
            "Helpers::test_not_in_a_test_class",
            "test_connection",
        ] {
            assert_eq!(idx.resolve_test(missing), Resolution::Missing, "{missing}");
        }
        assert_eq!(
            unique(&idx, "TestRefunds::test_are_idempotent").fqn,
            "tests::test_billing::TestRefunds::test_are_idempotent"
        );
    }

    /// Skipping a test switches off the evidence that it gives, so it is a
    /// signature change. An edit to the test's code is a body change.
    #[test]
    fn python_skipping_a_test_is_a_signature_change() {
        let test = |src: &str| {
            let idx = SymbolIndex::from_sources(&[("tests/test_billing.py", src)]).unwrap();
            let sym = unique(&idx, "test_rejects_duplicate_key");
            (sym.sig_hash.clone(), sym.body_hash.clone())
        };
        let base = test(TESTS);
        let skipped = test(&TESTS.replace(
            "def test_rejects_duplicate_key",
            "@pytest.mark.skip\ndef test_rejects_duplicate_key",
        ));
        let gutted = test(&TESTS.replace("is None", "is not None"));
        assert_ne!(base.0, skipped.0);
        assert_eq!(base.1, skipped.1);
        assert_eq!(base.0, gutted.0);
        assert_ne!(base.1, gutted.1);

        // A decorator on the test class skips each test in it.
        let method = |src: &str| {
            let idx = SymbolIndex::from_sources(&[("tests/test_billing.py", src)]).unwrap();
            let sym = unique(&idx, "TestRefunds::test_are_idempotent");
            (sym.sig_hash.clone(), sym.body_hash.clone())
        };
        let base = method(TESTS);
        let skipped = method(&TESTS.replace(
            "class TestRefunds:",
            "@pytest.mark.skip\nclass TestRefunds:",
        ));
        assert_ne!(base.0, skipped.0);
        assert_eq!(base.1, skipped.1);
    }

    /// A member means what its class header says. `@dataclass(frozen=True)`
    /// decides whether its attributes can be set, `@pytest.mark.skip` skips
    /// its tests, and the bases decide what `super()` calls. Changing the
    /// header of the class, or of a class around it, is a signature change on
    /// each member, while another member or the class docstring is not, and
    /// the member's lines stay its own.
    #[test]
    fn python_a_member_signature_covers_its_class_header() {
        let src = r#"
@dataclass(frozen=True)
class Order(Base, metaclass=Meta):
    total: int = 0
    type Id = int

    def pay(self):
        return self.total

    class Line:
        def cost(self):
            return 1
"#;
        for target in [
            "Order::total",
            "Order::Id",
            "Order::pay",
            "Order::Line",
            "Order::Line::cost",
        ] {
            let base = hashes(src, target);
            for (from, to) in [
                ("frozen=True", "frozen=False"),
                ("(Base,", "(Other,"),
                (", metaclass=Meta", ""),
            ] {
                let changed = hashes(&src.replace(from, to), target);
                assert_ne!(changed.0, base.0, "{target}: {from} -> {to}");
                assert_eq!(changed.1, base.1, "{target}: {from} -> {to}");
            }
        }
        let line = hashes(
            &src.replace("class Line:", "class Line(Base):"),
            "Order::Line::cost",
        );
        assert_ne!(line.0, hashes(src, "Order::Line::cost").0);

        let pay = hashes(src, "Order::pay");
        let sibling = src.replace("total: int = 0", "total: int = 1");
        assert_eq!(hashes(&sibling, "Order::pay"), pay);
        let documented = src.replace(
            "metaclass=Meta):\n",
            "metaclass=Meta):\n    \"\"\"An order.\"\"\"\n\n",
        );
        assert_eq!(hashes(&documented, "Order::pay"), pay);
        // A decorator on a sibling method is that method's own.
        let decorated = src.replace("    class Line:", "    @staticmethod\n    class Line:");
        assert_eq!(hashes(&decorated, "Order::pay"), pay);

        let idx = index(src);
        let pay = unique(&idx, "Order::pay");
        assert_eq!((pay.start_line, pay.end_line), (7, 8));
    }

    /// A property and its setter bind one name twice. The name is one
    /// symbol, and an edit to either binding is drift on it.
    #[test]
    fn python_rebinding_a_name_is_one_symbol() {
        let src = r#"
class Cart:
    @property
    def total(self):
        return self._t

    @total.setter
    def total(self, v):
        self._t = v
"#;
        let idx = index(src);
        assert_eq!(unique(&idx, "Cart::total").kind, "method");
        let changed = src.replace("self._t = v", "self._t = -v");
        assert_ne!(
            hashes(src, "Cart::total").1,
            hashes(&changed, "Cart::total").1
        );
    }

    #[test]
    fn python_declarations_are_named_by_file_and_class() {
        let idx = index(
            r#"
# def commented_out(): pass
LIMIT: int = 10
handler = lambda e: e
type Pair[T] = tuple[T, T]

async def fetch(url):
    def local_helper():
        pass
    return "def in_a_string(): pass"

class Outer:
    x = 1
    class Inner:
        def method(self):
            pass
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
                ("billing::service::LIMIT", "var"),
                ("billing::service::handler", "fn"),
                ("billing::service::Pair", "type"),
                ("billing::service::fetch", "fn"),
                ("billing::service::Outer", "class"),
                ("billing::service::Outer::x", "field"),
                ("billing::service::Outer::Inner", "class"),
                ("billing::service::Outer::Inner::method", "method"),
            ]
        );
    }

    #[test]
    fn python_executable_strings_and_one_tuples_are_not_docstrings() {
        let fstr_a = "def f():\n    f\"{audit()}\"\n    return 1\n";
        let fstr_b = "def f():\n    f\"{delete_all()}\"\n    return 1\n";
        assert_ne!(
            hashes(fstr_a, "f").1,
            hashes(fstr_b, "f").1,
            "an f-string as the first statement is executable code, not a docstring"
        );

        let bytes_a = "def f():\n    b\"one\"\n    return 1\n";
        let bytes_b = "def f():\n    b\"two\"\n    return 1\n";
        assert_ne!(
            hashes(bytes_a, "f").1,
            hashes(bytes_b, "f").1,
            "a bytes literal is not a docstring"
        );

        let tuple_a = "def f():\n    \"x\",\n    return 1\n";
        let tuple_b = "def f():\n    \"y\",\n    return 1\n";
        assert_ne!(
            hashes(tuple_a, "f").1,
            hashes(tuple_b, "f").1,
            "a trailing-comma 1-tuple is not a docstring"
        );

        let paren_doc = "def f():\n    (\"doc\")\n    return 1\n";
        let plain_doc = "def f():\n    \"doc\"\n    return 1\n";
        assert_eq!(
            hashes(paren_doc, "f"),
            hashes(plain_doc, "f"),
            "parenthesized plain string docstrings match unwrapped docstrings"
        );
    }

    #[test]
    fn python_template_strings_stay_distinct_from_fstrings_and_plain_strings() {
        let t_interp = "def q(x):\n    return t\"SELECT * FROM t WHERE id = {x}\"\n";
        let f_interp = "def q(x):\n    return f\"SELECT * FROM t WHERE id = {x}\"\n";
        assert_ne!(
            hashes(t_interp, "q").1,
            hashes(f_interp, "q").1,
            "PEP 750 t-strings must not hash identically to f-strings"
        );

        let t_plain = "def q():\n    return t\"a\"\n";
        let s_plain = "def q():\n    return \"a\"\n";
        assert_ne!(
            hashes(t_plain, "q").1,
            hashes(s_plain, "q").1,
            "PEP 750 t-strings must not hash identically to plain strings"
        );
    }

    #[test]
    fn python_comment_inside_parenthesized_lambda_keeps_kind_and_hash() {
        let plain = "handler = (lambda e: e)\n";
        let commented = "handler = (\n    # fallback handler\n    lambda e: e\n)\n";
        let idx = index(commented);
        assert_eq!(unique(&idx, "handler").kind, "fn");
        assert_eq!(hashes(plain, "handler"), hashes(commented, "handler"));
    }

    #[test]
    fn python_dict_pattern_key_group_preserves_field_marker() {
        let grouped = "def f(x):\n    match x:\n        case {(\"a\"): v}:\n            return v\n";
        let plain = "def f(x):\n    match x:\n        case {\"a\": v}:\n            return v\n";
        assert_eq!(hashes(grouped, "f"), hashes(plain, "f"));
    }
}
