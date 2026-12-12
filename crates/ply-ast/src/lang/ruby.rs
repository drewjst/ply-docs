//! The Ruby adapter, for `.rb` and `.rake` files.
//!
//! A symbol's name follows Ruby's own namespaces: the enclosing `module` and
//! `class` names, then the symbol. `module Billing; class Service; def charge`
//! names the method `Billing::Service::charge`, and so does
//! `class Billing::Service; def charge`. The file path is not part of the
//! name, because in Ruby a path is a loader convention and the nesting is the
//! namespace. Two symbols with one name in two files are resolved by
//! qualifying the anchor with a file path.
//!
//! The adapter indexes these, at the top level of a file and in `module`,
//! `class`, and `class << self` bodies:
//!
//! - Modules and classes, nested and compact (`class A::B`) names included.
//!   A module or class that a file opens twice is one symbol.
//! - Methods and class methods (`def self.x`, or `def x` in `class << self`),
//!   endless methods included, and a method that a visibility call wraps, as
//!   in `private def x`. An instance method and a class method with one name
//!   are one symbol.
//! - Constants assigned at the top level or in a namespace, such as
//!   `LIMIT = 10`. When the value is a call with a block, such as
//!   `Point = Struct.new(:x) do ... end`, the methods in the block belong to
//!   the constant.
//! - Each name in an `attr_reader`, `attr_writer`, or `attr_accessor` call.
//! - In a module, the methods in `included do` and `class_methods do`
//!   blocks, which is how an `ActiveSupport::Concern` declares them.
//! - Tests, as RSpec, Minitest, and Rails run them. The file name rules are in `is_test_file`.
//!
//! # Statements
//!
//! A statement ends at a newline, which leaves no token, so a token hash
//! would read `foo\n-1` and `foo -1` as the same code. The adapter hashes the
//! tree's shape (see [`super::Structure`]), which records where each statement
//! starts and ends. With the shape hashed, the delimiters that only close a
//! node, such as `end`, `}`, `)`, `then`, `do`, and `;`, carry no meaning of
//! their own and are dropped.
//!
//! # Formatting
//!
//! RuboCop's layout cops and its formatting style cops rewrite tokens that
//! carry no meaning: quote style, `:a => 1` against `a: 1`, `{ x: x }`
//! against `{ x: }`, `%w[]` and `%i[]` against plain arrays, underscores and
//! prefix case in numbers, redundant parentheses, `do ... end` against
//! `{ ... }`, `y if x` against an `if` block, and `then` after a condition.
//! The normalization rewrites each of those to one form.

use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::parse_in_budget;

use super::{
    add, flush, named, Collector, Emitter, Language, Manifests, Normalization, Pending, Structure,
};

pub struct Ruby;

static NORMALIZATION: Normalization = Normalization {
    comment_kinds: &["comment"],
    // `|a,|` destructures, so its comma is kept by leaving `block_parameters`
    // out of `separator_kinds`; no other Ruby list needs a comma rule.
    tuple_kinds: &[],
    open_list_kinds: &[],
    function_kinds: &["method", "singleton_method"],
    // A block passed to a call is that call's body: a test's code, or the
    // methods of `Struct.new do ... end`. A declaration hash skips it.
    function_value_kinds: &["block", "do_block"],
    binding_kinds: &["call"],
    structure: Some(Structure {
        transparent_kinds: &["parenthesized_statements"],
        dropped_leaf_kinds: &[";", "then", "do", "end", "{", "}", "(", ")"],
        separator_kinds: &[
            "argument_list",
            "hash",
            "method_parameters",
            "lambda_parameters",
        ],
    }),
    rewrite: Some(rewrite),
};

impl Language for Ruby {
    fn name(&self) -> &'static str {
        "Ruby"
    }

    fn hash_rules(&self) -> u32 {
        1
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["rb", "rake"]
    }

    fn grammar(&self, _ext: &str) -> tree_sitter::Language {
        tree_sitter_ruby::LANGUAGE.into()
    }

    fn refuse(&self, src: &str) -> Option<&'static str> {
        let names = long_heredoc_names(src);
        (stops_scanner(&names) && stops_scanner(&outside_text(src, names)))
            .then_some(HEREDOC_NAMES_TOO_LONG)
    }

    fn normalization(&self) -> &'static Normalization {
        &NORMALIZATION
    }

    /// Ruby's namespaces come from `module` and `class` nesting, not from the
    /// file path, so a file adds no scope.
    fn module_scope(&self, _rel: &Path, _manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        Vec::new()
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let context = Context {
            test_file: is_test_file(cx.file()),
            namespace: false,
            singleton: false,
            test_class: false,
            headers: &[],
        };
        let mut pending = Vec::new();
        statements(root, cx, scope, &context, &mut pending);
        flush(cx, pending);
    }
}

const HEREDOC_NAMES_TOO_LONG: &str = "a heredoc name after `<<` is too long for the Ruby parser, \
     or its closing quote is missing; Ply skipped this file";

/// A `<<` in a Ruby file, with the name that a heredoc there would have.
struct HeredocName {
    /// The byte offset of the `<<`.
    at: usize,
    /// The name's length in characters.
    len: usize,
}

/// The shortest name that [`long_heredoc_names`] finds. Of 20,088 real files,
/// none has a heredoc with a name this long.
const LONG_NAME: usize = 64;

/// The longest name that tree-sitter-ruby 0.23.1 saves. It drops its state
/// when a longer one doesn't fit in the buffer, which loses the heredoc but
/// not the process.
const LONGEST_SAVED_NAME: usize = 1_019;

/// The most bytes that the names of a file's long heredocs may take in the
/// scanner's 1,024-byte buffer. The rest is for what [`stops_scanner`] doesn't
/// count: 5 bytes for each string that is open around a heredoc, and short
/// heredocs.
const MAX_SAVED_NAMES: usize = 768;

/// True when heredocs with these names could stop the process.
///
/// Between tokens, the scanner of tree-sitter-ruby 0.23.1 saves the names of
/// the open heredocs in a buffer. It writes a name's length as one byte, so it
/// can't read back a name of 256 characters, and its check for free space
/// counts 2 bytes too few for each name, so several shorter names can run past
/// the end of the buffer. Either one fails an assertion, in C, which Rust
/// can't catch. Upstream commit `ad907a69` fixes both. When a release includes
/// it, remove this check.
fn stops_scanner(names: &[HeredocName]) -> bool {
    names.iter().any(|name| name.len > usize::from(u8::MAX))
        || names.iter().map(|name| name.len + 4).sum::<usize>() > MAX_SAVED_NAMES
}

/// Every `<<` in `src` that would start a heredoc with a long name if the
/// scanner read it as one. The scanner takes everything up to the next quote
/// of the same kind as a quoted name, so `<<'` finds one in a file where
/// someone is typing, and so does the string `"<<"`.
fn long_heredoc_names(src: &str) -> Vec<HeredocName> {
    src.match_indices('<')
        .filter_map(|(at, _)| {
            let name = src[at..].strip_prefix("<<")?;
            let name = name.strip_prefix(['-', '~']).unwrap_or(name);
            let len = match name.chars().next()? {
                quote @ ('\'' | '"' | '`') => name[1..]
                    .chars()
                    .take(LONGEST_SAVED_NAME + 1)
                    .take_while(|c| *c != quote)
                    .count(),
                // Which characters past ASCII belong to a name depends on the
                // C library, so all of them count, and a name that is too
                // long to be saved counts too.
                _ => name
                    .chars()
                    .take(LONGEST_SAVED_NAME)
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == '_' || !c.is_ascii())
                    .count(),
            };
            (LONG_NAME..=LONGEST_SAVED_NAME)
                .contains(&len)
                .then_some(HeredocName { at, len })
        })
        .collect()
}

/// The `names` whose `<<` the scanner could read as the start of a heredoc,
/// which leaves out those inside a string or a comment.
///
/// The scanner can't read the file to find out, so it reads a copy with `..`
/// in place of each `<<`. Inside text, the two are read alike, so when the
/// copy has no syntax error and puts a `..` inside text, the original puts the
/// `<<` there too. After a syntax error, the parser tries several readings and
/// the tree shows one of them, so every name is returned. Without that rule,
/// 13 of 240,000 randomly edited files still stopped the process.
fn outside_text(src: &str, mut names: Vec<HeredocName>) -> Vec<HeredocName> {
    let mut copy = src.as_bytes().to_vec();
    for name in &names {
        copy[name.at..name.at + 2].copy_from_slice(b"..");
    }
    let mut parser = Parser::new();
    let loaded = parser.set_language(&tree_sitter_ruby::LANGUAGE.into());
    let tree = loaded
        .ok()
        .and_then(|()| parse_in_budget(&mut parser, &copy));
    if let Some(Ok(tree)) = tree {
        let root = tree.root_node();
        if !root.has_error() {
            names.retain(|name| {
                let node = root.descendant_for_byte_range(name.at, name.at + 2);
                !node.is_some_and(|node| TEXT_KINDS.contains(&node.kind()))
            });
        }
    }
    names
}

/// Node kinds that hold text, which the scanner reads without looking for a
/// heredoc. `uninterpreted` is what follows `__END__`.
const TEXT_KINDS: &[&str] = &[
    "string_content",
    "heredoc_content",
    "comment",
    "uninterpreted",
];

/// Where a statement is.
#[derive(Clone, Copy)]
struct Context<'h, 't> {
    /// True in a file that RSpec or Minitest loads tests from.
    test_file: bool,
    /// True in a `module` or `class` body, where a `def` is a method.
    namespace: bool,
    /// True in `class << self` and `class_methods do`, where a `def` is a
    /// class method.
    singleton: bool,
    /// True in the body of a Minitest or Rails test class.
    test_class: bool,
    /// The `class` and `module` lines around the statement, outermost first.
    /// A superclass changes what each method means: what `super` calls and
    /// which methods it overrides.
    headers: &'h [Node<'t>],
}

/// True for a file name that RSpec or Minitest loads tests from by default:
/// `*_spec.rb` for RSpec, and `*_test.rb` and `test_*.rb` for Minitest and
/// Rails, which also run Minitest's spec DSL.
fn is_test_file(rel: &Path) -> bool {
    let stem = rel.file_stem().and_then(|s| s.to_str()).unwrap_or("");
    rel.extension().is_some_and(|e| e == "rb")
        && (stem.ends_with("_spec") || stem.ends_with("_test") || stem.starts_with("test_"))
}

/// Walks a file, a namespace body, or a block body that declares methods.
fn statements<'t>(
    body: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &Context<'_, 't>,
    pending: &mut Vec<Pending<'t>>,
) {
    let mut cursor = body.walk();
    let children: Vec<Node<'t>> = body
        .named_children(&mut cursor)
        .filter(|c| c.kind() != "comment")
        .collect();
    // A heredoc's text follows the statement that opens it, as a sibling. It
    // belongs to the symbol that the statement declares.
    let heredocs_after = |idx: usize| -> Vec<Node<'t>> {
        children[idx + 1..]
            .iter()
            .copied()
            .take_while(|c| c.kind() == "heredoc_body")
            .collect()
    };
    // Minitest runs only public `test_` methods, so after a bare `private` or
    // `protected`, the `def`s that follow aren't tests until a `public`.
    let mut public = true;
    for (idx, child) in children.iter().enumerate() {
        let child = *child;
        match child.kind() {
            "identifier" => match cx.text(child) {
                "private" | "protected" => public = false,
                "public" => public = true,
                _ => {}
            },
            "module" | "class" => namespace(child, cx, scope, context, pending),
            "singleton_class" => {
                // `class << self` opens the namespace's own singleton class. A
                // singleton class of any other object is not anchorable API.
                let is_self = child
                    .child_by_field_name("value")
                    .is_some_and(|v| v.kind() == "self");
                if let (true, Some(inner)) = (is_self, child.child_by_field_name("body")) {
                    let inner_context = Context {
                        singleton: true,
                        ..*context
                    };
                    statements(inner, cx, scope, &inner_context, pending);
                }
            }
            "method" | "singleton_method" => {
                let here = Context {
                    test_class: context.test_class && public,
                    ..*context
                };
                method(
                    child,
                    child,
                    &heredocs_after(idx),
                    cx,
                    scope,
                    &here,
                    pending,
                );
            }
            "assignment" => constant(child, heredocs_after(idx), cx, scope, context, pending),
            "call" => call(child, &heredocs_after(idx), cx, scope, context, pending),
            _ => {}
        }
    }
}

/// The name segments of a `module` or `class` name: `Billing` or
/// `Billing::Service`. A leading `::`, as in `class ::Service`, adds nothing.
fn constant_segments(node: Node<'_>, cx: &Collector<'_>) -> Option<Vec<String>> {
    match node.kind() {
        "constant" | "scope_resolution" => {
            let segments: Vec<String> = cx
                .text(node)
                .split("::")
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string)
                .collect();
            (!segments.is_empty()).then_some(segments)
        }
        _ => None,
    }
}

fn namespace<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &Context<'_, 't>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(segments) = node
        .child_by_field_name("name")
        .and_then(|n| constant_segments(n, cx))
    else {
        return;
    };
    let is_class = node.kind() == "class";
    // Minitest runs the `test_` methods of a subclass of `Minitest::Test`, and
    // Rails names its test base classes `ActiveSupport::TestCase`,
    // `ActionDispatch::IntegrationTest`, and so on.
    let test_class = context.test_file
        && is_class
        && node
            .child_by_field_name("superclass")
            .and_then(|s| s.named_child(0))
            .is_some_and(|base| {
                let base = cx.text(base);
                base.ends_with("Test") || base.ends_with("TestCase")
            });
    let body = node.child_by_field_name("body");
    let mut full = scope.clone();
    full.extend(segments.iter().cloned());
    add(
        pending,
        Pending {
            segments: full,
            kinds: vec![if is_class { "class" } else { "module" }],
            is_test: test_class,
            node,
            declaration: vec![node],
            body: body.into_iter().collect(),
            context: context.headers.to_vec(),
        },
    );
    if let Some(body) = body {
        let depth = scope.len();
        scope.extend(segments);
        let mut headers = context.headers.to_vec();
        headers.push(node);
        let inner = Context {
            test_file: context.test_file,
            namespace: true,
            singleton: false,
            test_class,
            headers: &headers,
        };
        statements(body, cx, scope, &inner, pending);
        scope.truncate(depth);
    }
}

/// Records a `def`. `line_node` is the statement that holds it: the `def`
/// itself, or a call that wraps it, such as `private def x`. `heredocs` are
/// the texts of the heredocs that the statement opens, as in
/// `def sql = <<~EOS`, which belong to the method's body.
fn method<'t>(
    line_node: Node<'t>,
    node: Node<'t>,
    heredocs: &[Node<'t>],
    cx: &mut Collector<'_>,
    scope: &[String],
    context: &Context<'_, 't>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node.child_by_field_name("name").map(|n| cx.text(n)) else {
        return;
    };
    let kind = if node.kind() == "singleton_method" || context.singleton {
        "class_method"
    } else if context.namespace {
        "method"
    } else {
        "fn"
    };
    // Minitest runs every public method whose name starts with `test_`.
    let is_test = context.test_class && kind == "method" && name.starts_with("test_");
    add(
        pending,
        Pending {
            segments: named(scope, name.to_string()),
            kinds: vec![kind],
            is_test,
            node: line_node,
            declaration: vec![line_node],
            body: node
                .child_by_field_name("body")
                .into_iter()
                .chain(heredocs.iter().copied())
                .collect(),
            context: context.headers.to_vec(),
        },
    );
}

/// Records an assignment to a constant, such as `LIMIT = 10`.
fn constant<'t>(
    node: Node<'t>,
    heredocs: Vec<Node<'t>>,
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &Context<'_, 't>,
    pending: &mut Vec<Pending<'t>>,
) {
    let Some(name) = node
        .child_by_field_name("left")
        .filter(|n| n.kind() == "constant")
        .map(|n| cx.text(n).to_string())
    else {
        return;
    };
    let mut declaration = vec![node];
    declaration.extend(heredocs);
    add(
        pending,
        Pending {
            segments: named(scope, name.clone()),
            kinds: vec!["const"],
            is_test: false,
            node,
            declaration: declaration.clone(),
            body: declaration,
            context: context.headers.to_vec(),
        },
    );
    // `Point = Struct.new(:x, :y) do def dist ... end end` declares methods of
    // `Point`, as do `Data.define` and `Class.new`. The call is their class
    // line, without the block's body, which a header skips:
    // `Struct.new(:x, :y)` says what `x` is, as `Class.new(Base)` names the
    // superclass.
    let Some(call) = node
        .child_by_field_name("right")
        .filter(|r| r.kind() == "call")
    else {
        return;
    };
    let block_body = call
        .child_by_field_name("block")
        .and_then(|b| b.child_by_field_name("body"));
    if let Some(body) = block_body {
        let mut headers = context.headers.to_vec();
        headers.extend(node.child_by_field_name("left"));
        let mut cursor = call.walk();
        headers.extend(call.children(&mut cursor));
        scope.push(name);
        let inner = Context {
            test_file: context.test_file,
            namespace: true,
            singleton: false,
            test_class: false,
            headers: &headers,
        };
        statements(body, cx, scope, &inner, pending);
        scope.pop();
    }
}

/// Calls that make the `def` they wrap private, protected, or public.
const VISIBILITY: &[&str] = &[
    "private",
    "protected",
    "public",
    "module_function",
    "private_class_method",
    "public_class_method",
];

const ATTRIBUTES: &[&str] = &["attr_reader", "attr_writer", "attr_accessor"];

fn call<'t>(
    node: Node<'t>,
    heredocs: &[Node<'t>],
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &Context<'_, 't>,
    pending: &mut Vec<Pending<'t>>,
) {
    if context.test_file && test_call(node, &[], cx, scope, context, pending) {
        return;
    }
    if node.child_by_field_name("receiver").is_some() {
        return;
    }
    let Some(name) = node.child_by_field_name("method").map(|m| cx.text(m)) else {
        return;
    };
    let arguments: Vec<Node<'t>> = node
        .child_by_field_name("arguments")
        .map(|args| {
            let mut cursor = args.walk();
            let named: Vec<Node<'t>> = args
                .named_children(&mut cursor)
                .filter(|c| c.kind() != "comment")
                .collect();
            named
        })
        .unwrap_or_default();
    let block_body = node
        .child_by_field_name("block")
        .and_then(|b| b.child_by_field_name("body"));
    match name {
        _ if VISIBILITY.contains(&name) => {
            if let [def] = arguments.as_slice() {
                if matches!(def.kind(), "method" | "singleton_method") {
                    let inner = Context {
                        singleton: context.singleton || name.ends_with("_class_method"),
                        test_class: context.test_class && !matches!(name, "private" | "protected"),
                        ..*context
                    };
                    method(node, *def, heredocs, cx, scope, &inner, pending);
                }
            }
        }
        _ if ATTRIBUTES.contains(&name) && context.namespace => {
            for arg in arguments {
                let attr = match arg.kind() {
                    "simple_symbol" => cx.text(arg).trim_start_matches(':').to_string(),
                    "string" | "delimited_symbol" => match plain_content(arg, cx) {
                        Some(text) => text,
                        None => continue,
                    },
                    _ => continue,
                };
                add(
                    pending,
                    Pending {
                        segments: named(scope, attr),
                        kinds: vec!["attr"],
                        is_test: false,
                        node,
                        declaration: vec![node],
                        body: vec![node],
                        context: context.headers.to_vec(),
                    },
                );
            }
        }
        // An `ActiveSupport::Concern` declares instance methods in
        // `included do` and class methods in `class_methods do`.
        "included" | "class_methods" if context.namespace => {
            if let Some(body) = block_body {
                let inner = Context {
                    singleton: name == "class_methods",
                    ..*context
                };
                statements(body, cx, scope, &inner, pending);
            }
        }
        _ => {}
    }
}

/// RSpec and Minitest spec calls that group examples.
const GROUPS: &[&str] = &[
    "describe",
    "context",
    "feature",
    "example_group",
    "xdescribe",
    "xcontext",
    "xfeature",
    "fdescribe",
    "fcontext",
    "ffeature",
];

/// RSpec and Minitest spec calls that declare an example. `pending` and
/// `skip` declare one only with a block; without one, they are statements in
/// an example's body.
const EXAMPLES: &[&str] = &[
    "it",
    "specify",
    "example",
    "scenario",
    "its",
    "xit",
    "xspecify",
    "xexample",
    "xscenario",
    "fit",
    "fspecify",
    "fexample",
    "fscenario",
    "pending",
    "skip",
];

/// Records an RSpec or Minitest example, a Rails `test "..." do` block, or
/// the examples in a group. `groups` holds the method names of the enclosing
/// groups, which are part of each example's declaration: changing `describe`
/// to `xdescribe` skips every example in the group. Returns true when `node`
/// is such a call.
fn test_call<'t>(
    node: Node<'t>,
    groups: &[Node<'t>],
    cx: &mut Collector<'_>,
    scope: &mut Vec<String>,
    context: &Context<'_, 't>,
    pending: &mut Vec<Pending<'t>>,
) -> bool {
    let receiver_ok = node
        .child_by_field_name("receiver")
        .is_none_or(|r| cx.text(r) == "RSpec");
    let Some(method) = node.child_by_field_name("method") else {
        return false;
    };
    let name = cx.text(method);
    let block = node.child_by_field_name("block");
    let is_group = receiver_ok && GROUPS.contains(&name);
    let rails_test = context.test_class
        && name == "test"
        && node.child_by_field_name("receiver").is_none()
        && block.is_some();
    let is_example = receiver_ok
        && EXAMPLES.contains(&name)
        && (block.is_some() || !matches!(name, "pending" | "skip"));
    if !is_group && !is_example && !rails_test {
        return false;
    }
    let arguments = node.child_by_field_name("arguments");
    // An example without a description, such as `it { is_expected.to ... }`,
    // has no name to anchor.
    let Some(segments) = arguments
        .and_then(|a| {
            let mut cursor = a.walk();
            let first = a
                .named_children(&mut cursor)
                .find(|c| c.kind() != "comment");
            first
        })
        .and_then(|first| description(first, cx))
    else {
        return true;
    };
    let block_body = block.and_then(|b| b.child_by_field_name("body"));
    if is_group {
        let Some(body) = block_body else {
            return true;
        };
        let mut inner_groups = groups.to_vec();
        inner_groups.push(method);
        let depth = scope.len();
        scope.extend(segments);
        let mut cursor = body.walk();
        let children: Vec<Node<'t>> = body
            .named_children(&mut cursor)
            .filter(|c| c.kind() == "call")
            .collect();
        for child in children {
            test_call(child, &inner_groups, cx, scope, context, pending);
        }
        scope.truncate(depth);
        return true;
    }
    let mut declaration = groups.to_vec();
    declaration.push(method);
    declaration.extend(arguments);
    let mut full = scope.clone();
    full.extend(segments);
    add(
        pending,
        Pending {
            segments: full,
            kinds: vec!["test"],
            is_test: true,
            node,
            declaration,
            body: block_body.into_iter().collect(),
            context: context.headers.to_vec(),
        },
    );
    true
}

/// The name segments of a group or example description: a string without
/// interpolation, or a constant such as `Billing::Service`, which RSpec
/// prints as written. A description that is computed has no name.
fn description(node: Node<'_>, cx: &Collector<'_>) -> Option<Vec<String>> {
    let text = match node.kind() {
        "constant" | "scope_resolution" => return constant_segments(node, cx),
        "simple_symbol" => cx.text(node).trim_start_matches(':').to_string(),
        "string" => plain_content(node, cx)?,
        _ => return None,
    };
    // An anchor splits its target at `::`, so a description that contains
    // `::` must be split the same way to resolve.
    let segments: Vec<String> = text
        .split("::")
        .map(str::trim)
        .map(str::to_string)
        .collect();
    segments.iter().all(|s| !s.is_empty()).then_some(segments)
}

/// The text of a string or quoted symbol without escapes or interpolation.
fn plain_content(node: Node<'_>, cx: &Collector<'_>) -> Option<String> {
    let mut cursor = node.walk();
    let mut text = String::new();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "string_content" => text.push_str(cx.text(child)),
            _ => return None,
        }
    }
    Some(text)
}

/// Marks a token stream's string content, so that it never equals code.
const CONTENT: &str = "\u{5}";
/// Marks an escape that stands for something other than its own character,
/// such as `\n`, so that it never equals the same text in a single-quoted
/// string, where `\n` is a backslash and an `n`.
const ESCAPE: &str = "\u{4}";

/// Rewrites the tokens that RuboCop's formatting cops change without
/// changing the code.
fn rewrite(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    match node.kind() {
        "string" => {
            let Some(quoting) = quoting(e.text(node)) else {
                return false;
            };
            mark_field(e, field);
            string(e, node, &quoting);
            true
        }
        "string_array" | "symbol_array" => {
            mark_field(e, field);
            word_array(e, node);
            true
        }
        // `[a, b]` hashes as its elements, so that a `%w[]` or `%i[]` literal
        // and the array it spells hash the same.
        "array" => {
            mark_field(e, field);
            e.open("array");
            let mut cursor = node.walk();
            for (idx, child) in node.children(&mut cursor).enumerate() {
                if matches!(child.kind(), "[" | "]" | ",") {
                    continue;
                }
                let child_field = u32::try_from(idx)
                    .ok()
                    .and_then(|i| node.field_name_for_child(i));
                e.node_in_field(child, child_field);
            }
            e.close();
            true
        }
        "heredoc_body" => {
            mark_field(e, field);
            heredoc(e, node);
            true
        }
        "regex" => {
            mark_field(e, field);
            regex(e, node);
            true
        }
        // `<<-EOS` and `<<~EOS` differ only in how the text is indented,
        // which `heredoc` resolves, and the identifier names nothing. A
        // quoted identifier turns off interpolation and escapes, which the
        // text's tokens show, but is kept to be safe.
        "heredoc_beginning" => {
            mark_field(e, field);
            let quoted = e.text(node).contains(['\'', '"', '`']);
            e.push(if quoted { "<<'" } else { "<<" });
            true
        }
        "simple_symbol" => {
            mark_field(e, field);
            e.push(e.text(node));
            true
        }
        // `:"foo"` is `:foo`.
        "delimited_symbol" => {
            let Some(text) = plain_text(e, node) else {
                return false;
            };
            mark_field(e, field);
            e.push(format!(":{text}"));
            true
        }
        "pair" => pair(e, node, field),
        "integer" => {
            mark_field(e, field);
            e.push(integer(e.text(node)));
            true
        }
        "float" => {
            mark_field(e, field);
            e.push(e.text(node).replace('_', "").to_ascii_lowercase());
            true
        }
        // `def f()` is `def f`, and `o.f()` is `o.f`.
        "method_parameters" | "lambda_parameters" if is_empty(node) => true,
        "argument_list" if is_empty(node) && !is_super_call(node.parent()) => true,
        // `f()` with no receiver is the call `f`, which the grammar reads as
        // an identifier.
        // `a && (b && c)` is `a && b && c`: RuboCop drops the parentheses.
        "binary" if chain_operator(node, e).is_some() => {
            let Some(op) = chain_operator(node, e) else {
                return false;
            };
            let mut operands = Vec::new();
            chain_operands(node, op, e, &mut operands);
            mark_field(e, field);
            e.open("chain");
            e.push(op);
            for operand in operands {
                e.node_in_field(operand, None);
            }
            e.close();
            true
        }
        // A lone `;` is an empty statement, and a body of nothing else is no
        // body: `f { ; }` is `f do end`.
        "empty_statement" => true,
        "block_body" | "body_statement" | "then" | "else" if holds_nothing(node) => true,
        // A body whose one statement is `begin ... end` is that body: RuboCop
        // adds the `begin` when it turns `do ... rescue ... end` into braces,
        // and removes it from `def` and `do` bodies.
        "block_body" | "body_statement" if sole_begin(node).is_some() => {
            let Some(begin) = sole_begin(node) else {
                return false;
            };
            mark_field(e, field);
            e.open(body_kind(node));
            let mut cursor = begin.walk();
            for child in begin.children(&mut cursor) {
                if child.kind() != "begin" {
                    e.node_in_field(child, None);
                }
            }
            e.close();
            true
        }
        "call" if is_bare_call(node, e) => {
            let Some(method) = node.child_by_field_name("method") else {
                return false;
            };
            mark_field(e, field);
            e.push(e.text(method));
            true
        }
        "if_modifier" => modifier(e, node, field, "if", "consequence", "then"),
        "unless_modifier" => modifier(e, node, field, "unless", "consequence", "then"),
        // `begin ... end while x` runs its body before testing `x`, unlike
        // `while x ... end`, so only a modifier on a plain statement is the
        // same loop as the block form.
        "while_modifier" if !modifies_begin(node) => {
            modifier(e, node, field, "while", "body", "do")
        }
        "until_modifier" if !modifies_begin(node) => {
            modifier(e, node, field, "until", "body", "do")
        }
        // `do ... end` and `{ ... }` are the same block.
        "do_block" => {
            mark_field(e, field);
            e.open("block");
            e.children(node, false);
            e.close();
            true
        }
        "body_statement" if node.parent().is_some_and(|p| p.kind() == "do_block") => {
            mark_field(e, field);
            e.open(body_kind(node));
            e.children(node, false);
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

/// The `begin` node that is a body's only statement.
fn sole_begin(node: Node<'_>) -> Option<Node<'_>> {
    let mut cursor = node.walk();
    let statements: Vec<Node<'_>> = node
        .named_children(&mut cursor)
        .filter(|c| !matches!(c.kind(), "empty_statement" | "comment"))
        .collect();
    match statements.as_slice() {
        [one] if one.kind() == "begin" => Some(*one),
        _ => None,
    }
}

/// The kind that a body hashes as: a block's body is `block_body` whether
/// the block is written with braces or with `do ... end`.
fn body_kind(node: Node<'_>) -> &'static str {
    match node.parent().map(|p| p.kind()) {
        Some("block" | "do_block") => "block_body",
        _ if node.kind() == "block_body" => "block_body",
        _ => "body_statement",
    }
}

/// True when a body holds no statement but empty ones.
fn holds_nothing(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    let empty = node
        .named_children(&mut cursor)
        .all(|c| matches!(c.kind(), "empty_statement" | "comment"));
    empty
}

/// True when a parameter or argument list holds nothing but its parentheses.
fn is_empty(node: Node<'_>) -> bool {
    let mut cursor = node.walk();
    let empty = node
        .named_children(&mut cursor)
        .all(|c| c.kind() == "comment");
    empty
}

/// True for `super(...)`. `super()` passes no arguments, and a bare `super`
/// passes the method's own, so their parentheses are not formatting.
fn is_super_call(call: Option<Node<'_>>) -> bool {
    call.filter(|c| c.kind() == "call")
        .and_then(|c| c.child_by_field_name("method"))
        .is_some_and(|m| m.kind() == "super")
}

/// True for `f()`: a call with no receiver, no block, and empty parentheses,
/// to a name that the grammar reads as an identifier when it stands alone.
/// `f?` and `f!` can't be variables, so the grammar reads them as calls, and
/// the empty argument list alone is dropped.
fn is_bare_call(node: Node<'_>, e: &Emitter<'_, '_>) -> bool {
    node.child_by_field_name("receiver").is_none()
        && node.child_by_field_name("block").is_none()
        && node
            .child_by_field_name("method")
            .is_some_and(|m| m.kind() == "identifier" && !e.text(m).ends_with(['?', '!']))
        && node.child_by_field_name("arguments").is_some_and(is_empty)
}

/// Operators for which `a op (b op c)` and `(a op b) op c` mean the same.
const CHAIN_OPERATORS: &[&str] = &["&&", "||", "and", "or"];

/// The operator of a `binary` node, if it is a chain operator.
fn chain_operator<'s>(node: Node<'_>, e: &Emitter<'s, '_>) -> Option<&'s str> {
    let op = e.text(node.child_by_field_name("operator")?);
    CHAIN_OPERATORS.contains(&op).then_some(op)
}

/// `node` without the parentheses around it.
fn unparenthesized(mut node: Node<'_>) -> Node<'_> {
    while node.kind() == "parenthesized_statements" {
        let mut cursor = node.walk();
        let inner: Vec<Node<'_>> = node
            .named_children(&mut cursor)
            .filter(|c| c.kind() != "comment")
            .collect();
        match inner.as_slice() {
            [one] => node = *one,
            _ => break,
        }
    }
    node
}

/// The operands of a chain of one operator, in order, through parentheses.
fn chain_operands<'t>(node: Node<'t>, op: &str, e: &Emitter<'_, '_>, out: &mut Vec<Node<'t>>) {
    for side in ["left", "right"] {
        let Some(operand) = node.child_by_field_name(side) else {
            continue;
        };
        let inner = unparenthesized(operand);
        if inner.kind() == "binary" && chain_operator(inner, e) == Some(op) {
            chain_operands(inner, op, e, out);
        } else {
            out.push(operand);
        }
    }
}

fn modifies_begin(node: Node<'_>) -> bool {
    node.child_by_field_name("body")
        .is_some_and(|b| b.kind() == "begin")
}

/// Emits `body if condition` as the block form
/// `if condition then body end`, which hashes as the `if` node, its keyword,
/// its condition, and a `then` node that holds the body. `while` and `until`
/// hold their body in a `do` node instead.
fn modifier(
    e: &mut Emitter<'_, '_>,
    node: Node<'_>,
    field: Option<&str>,
    keyword: &str,
    body_field: &str,
    body_kind: &str,
) -> bool {
    let (Some(body), Some(condition)) = (
        node.child_by_field_name("body"),
        node.child_by_field_name("condition"),
    ) else {
        return false;
    };
    mark_field(e, field);
    e.open(keyword);
    e.push(keyword.to_string());
    e.node_in_field(condition, Some("condition"));
    e.field(body_field);
    e.open(body_kind);
    e.node_in_field(body, None);
    e.close();
    e.close();
    true
}

/// How a string literal reads its content.
struct Quoting {
    /// True when the literal interprets escapes and interpolation, as `"..."`,
    /// `%Q(...)`, and `%(...)` do.
    double: bool,
    /// The characters that a backslash escapes in a single-quoted literal:
    /// the backslash and the delimiters.
    delimiters: Vec<char>,
}

/// The quoting of a string literal whose source is `text`, or `None` for a
/// form the adapter leaves as written, such as a character literal.
fn quoting(text: &str) -> Option<Quoting> {
    let mut chars = text.chars();
    let (double, open) = match chars.next()? {
        '\'' => (false, '\''),
        '"' => (true, '"'),
        '%' => match chars.next()? {
            'q' => (false, chars.next()?),
            'Q' => (true, chars.next()?),
            c if !c.is_alphanumeric() => (true, c),
            _ => return None,
        },
        _ => return None,
    };
    let close = match open {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '<' => '>',
        c => c,
    };
    Some(Quoting {
        double,
        delimiters: vec!['\\', open, close],
    })
}

/// Emits a string literal as its value: the text with formatting escapes
/// resolved, escapes that mean something else, and interpolations.
fn string(e: &mut Emitter<'_, '_>, node: Node<'_>, quoting: &Quoting) {
    e.open("string");
    let mut text = String::new();
    let mut cursor = node.walk();
    for child in node.named_children(&mut cursor) {
        match child.kind() {
            "string_content" if quoting.double => text.push_str(e.text(child)),
            "string_content" => unescape(e.text(child), &quoting.delimiters, &mut text),
            "escape_sequence" => match e.text(child) {
                // These escapes stand for their own character, which a
                // single-quoted string writes as itself.
                r"\\" | r#"\""# | r"\'" | r"\#" => {
                    text.push_str(&e.text(child)[1..]);
                }
                other => {
                    flush_text(e, &mut text);
                    e.push(format!("{ESCAPE}{other}"));
                }
            },
            _ => {
                flush_text(e, &mut text);
                e.node_in_field(child, None);
            }
        }
    }
    flush_text(e, &mut text);
    e.close();
}

/// Resolves the escapes of a single-quoted string: a backslash before a
/// backslash or a delimiter. Any other backslash is text.
fn unescape(raw: &str, delimiters: &[char], out: &mut String) {
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(&next) = chars.peek() {
                if delimiters.contains(&next) {
                    out.push(next);
                    chars.next();
                    continue;
                }
            }
        }
        out.push(c);
    }
}

fn flush_text(e: &mut Emitter<'_, '_>, text: &mut String) {
    if !text.is_empty() {
        e.push(format!("{CONTENT}{}", std::mem::take(text)));
    }
}

/// The text of a node whose only named children are `string_content`.
fn plain_text(e: &Emitter<'_, '_>, node: Node<'_>) -> Option<String> {
    let mut cursor = node.walk();
    let mut text = String::new();
    for child in node.named_children(&mut cursor) {
        if child.kind() != "string_content" {
            return None;
        }
        text.push_str(e.text(child));
    }
    Some(text)
}

/// Stands for an interpolation or an escape while a heredoc's text is
/// dedented. It is not whitespace, as Ruby treats both.
const HOLE: char = '\u{6}';

/// Emits a heredoc's text as its value. A heredoc's closing identifier may be
/// indented, and a `<<~` heredoc strips its least indentation from every
/// line, so RuboCop re-indents both when it re-indents the code around them.
/// Neither indentation is part of the value.
fn heredoc(e: &mut Emitter<'_, '_>, node: Node<'_>) {
    let squiggly = heredoc_beginning(node).is_some_and(|b| e.text(b).starts_with("<<~"));
    let mut text = String::new();
    let mut holes = Vec::new();
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        match child.kind() {
            "heredoc_content" => text.push_str(e.text(child)),
            "heredoc_end" => {}
            _ => {
                text.push(HOLE);
                holes.push(child);
            }
        }
    }
    // The indentation of the closing identifier's line.
    if let Some(at) = text.rfind('\n') {
        if text[at + 1..].chars().all(|c| c == ' ' || c == '\t') {
            text.truncate(at + 1);
        }
    }
    if squiggly {
        text = dedent(&text);
    }
    e.open("heredoc_body");
    for (idx, piece) in text.split(HOLE).enumerate() {
        if !piece.is_empty() {
            e.push(format!("{CONTENT}{piece}"));
        }
        match holes.get(idx) {
            Some(hole) if hole.kind() == "escape_sequence" => {
                e.push(format!("{ESCAPE}{}", e.text(*hole)));
            }
            Some(hole) => e.node_in_field(*hole, None),
            None => {}
        }
    }
    e.close();
}

/// The `<<~ID`, `<<-ID`, or `<<ID` that opens `body`. The grammar puts a
/// heredoc's text after the statement that opens it, as a sibling, and the
/// texts of a statement's heredocs follow it in the order that they open.
fn heredoc_beginning(body: Node<'_>) -> Option<Node<'_>> {
    let mut index = 0;
    let mut prev = body.prev_named_sibling();
    while let Some(p) = prev.filter(|p| matches!(p.kind(), "heredoc_body" | "comment")) {
        if p.kind() == "heredoc_body" {
            index += 1;
        }
        prev = p.prev_named_sibling();
    }
    let mut beginnings = Vec::new();
    let mut stack = vec![prev?];
    while let Some(n) = stack.pop() {
        if n.kind() == "heredoc_beginning" {
            beginnings.push(n);
            continue;
        }
        let mut cursor = n.walk();
        let children: Vec<Node<'_>> = n.children(&mut cursor).collect();
        stack.extend(children.into_iter().rev());
    }
    beginnings.get(index).copied()
}

/// Strips the least indentation of the lines that hold more than whitespace
/// from every line, as Ruby does for a `<<~` heredoc.
fn dedent(text: &str) -> String {
    let indent = |line: &str| line.chars().take_while(|c| *c == ' ' || *c == '\t').count();
    let least = text
        .split_inclusive('\n')
        .filter(|line| !line.trim().is_empty())
        .map(indent)
        .min()
        .unwrap_or(0);
    text.split_inclusive('\n')
        .map(|line| {
            let strip = indent(line).min(least);
            line.char_indices()
                .nth(strip)
                .map_or("", |(at, _)| &line[at..])
        })
        .collect()
}

/// Emits a regular expression as its pattern and flags. `/a\/b/i` and
/// `%r{a/b}i` are the same pattern: the delimiters are formatting, and an
/// escaped `/` is a `/`.
fn regex(e: &mut Emitter<'_, '_>, node: Node<'_>) {
    e.open("regex");
    let mut text = String::new();
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    // The closing token is the delimiter followed by the flags, as in `/i`.
    let flags: String = children
        .last()
        .filter(|c| !c.is_named())
        .map(|c| e.text(*c).chars().skip(1).collect())
        .unwrap_or_default();
    // With the `x` flag, Ruby ignores whitespace in the pattern, so
    // re-indenting a multi-line pattern is formatting. A run of whitespace
    // hashes as one space, so removing all of it is still a change.
    let extended = flags.contains('x');
    for child in &children {
        match child.kind() {
            "string_content" if extended => {
                let mut last_space = text.ends_with(' ');
                for c in e.text(*child).chars() {
                    if c.is_whitespace() {
                        if !last_space {
                            text.push(' ');
                        }
                        last_space = true;
                    } else {
                        text.push(c);
                        last_space = false;
                    }
                }
            }
            "string_content" => text.push_str(e.text(*child)),
            "escape_sequence" if e.text(*child) == "\\/" => text.push('/'),
            "escape_sequence" => {
                flush_text(e, &mut text);
                e.push(format!("{ESCAPE}{}", e.text(*child)));
            }
            _ if child.is_named() => {
                flush_text(e, &mut text);
                e.node_in_field(*child, None);
            }
            _ => {}
        }
    }
    flush_text(e, &mut text);
    e.push(format!("/{flags}"));
    e.close();
}

/// Emits `%w[a b]` as `["a", "b"]`, and `%i[a b]` as `[:a, :b]`.
fn word_array(e: &mut Emitter<'_, '_>, node: Node<'_>) {
    e.open("array");
    let symbols = node.kind() == "symbol_array";
    let mut cursor = node.walk();
    for word in node.named_children(&mut cursor) {
        if !matches!(word.kind(), "bare_string" | "bare_symbol") {
            e.node_in_field(word, None);
            continue;
        }
        if symbols {
            if let Some(text) = plain_text(e, word) {
                e.push(format!(":{text}"));
                continue;
            }
            e.node_in_field(word, None);
            continue;
        }
        e.open("string");
        let mut text = String::new();
        let mut inner = word.walk();
        for part in word.named_children(&mut inner) {
            match part.kind() {
                // `%w[a\ b]` is the one word `a b`.
                "string_content" => unescape(e.text(part), &[' ', '\\'], &mut text),
                "escape_sequence" => {
                    flush_text(e, &mut text);
                    e.push(format!("{ESCAPE}{}", e.text(part)));
                }
                _ => {
                    flush_text(e, &mut text);
                    e.node_in_field(part, None);
                }
            }
        }
        flush_text(e, &mut text);
        e.close();
    }
    e.close();
}

/// Emits a hash pair whose key is a symbol as `:key` and its value, so that
/// `a: 1`, `:a => 1`, `"a": 1`, and `:"a" => 1` hash the same, and the
/// shorthand `x:` hashes as `x: x`. A pair whose key is any other value, such
/// as the string in `"a" => 1`, is left as written.
fn pair(e: &mut Emitter<'_, '_>, node: Node<'_>, field: Option<&str>) -> bool {
    let Some(key) = node.child_by_field_name("key") else {
        return false;
    };
    let arrow = {
        let mut cursor = node.walk();
        let found = node.children(&mut cursor).any(|c| c.kind() == "=>");
        found
    };
    let name = match (key.kind(), arrow) {
        ("hash_key_symbol", false) => e.text(key).to_string(),
        ("simple_symbol", true) => e.text(key).trim_start_matches(':').to_string(),
        ("delimited_symbol", true) | ("string", false) => match plain_text(e, key) {
            Some(text) => text,
            None => return false,
        },
        _ => return false,
    };
    mark_field(e, field);
    e.open("pair");
    e.field("key");
    e.push(format!(":{name}"));
    match node.child_by_field_name("value") {
        Some(value) => e.node_in_field(value, Some("value")),
        None => {
            e.field("value");
            e.push(name);
        }
    }
    e.close();
    true
}

/// Spells an integer the way RuboCop does: without underscores, with a
/// lowercase prefix, and with `0o` for octal. `1_000` and `1000`, `0XFF` and
/// `0xff`, and `017`, `0o17`, and `0O17` are the same number, and so are
/// `0d10` and `10`.
fn integer(text: &str) -> String {
    let lower = text.replace('_', "").to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("0d") {
        return rest.to_string();
    }
    if let Some(rest) = lower.strip_prefix("0o") {
        return format!("0{rest}");
    }
    lower
}

#[cfg(test)]
mod tests {
    use crate::{Resolution, SymbolIndex, SymbolRecord};

    use super::{long_heredoc_names, stops_scanner, HEREDOC_NAMES_TOO_LONG};

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("lib/billing/service.rb", src)]).unwrap()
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

    fn body(code: &str) -> String {
        hashes(&format!("def f(a, b, c)\n  {code}\nend\n"), "f").1
    }

    const BASE: &str = r#"
module Billing
  class Service < Base
    LIMIT = 10_000
    KINDS = %w[card bank].freeze
    attr_reader :repo

    def self.build(repo:)
      new(repo: repo)
    end

    def charge(amount, key: nil)
      return :duplicate if seen?(key)

      total = (amount + fee) * rate
      items.each do |item|
        audit("charged #{item}", 'once', 0xAB, 1e5)
      end
      repo.save({ total: total, "kind": :card }, %i[a b])
    end

    def valid? = true
  end
end
"#;

    /// What RuboCop's layout and formatting style cops change, written the
    /// other way: indentation, double quotes, hash rockets, a quoted symbol,
    /// plain arrays instead of `%w` and `%i`, number spelling, redundant
    /// parentheses, `()` after a call and a `def`, `{ }` instead of
    /// `do ... end`, an `if` block instead of a modifier, `then`, semicolons,
    /// trailing commas, and comments. If any of these registered as drift,
    /// every `rubocop -a` run would demand a re-ack.
    const REFORMATTED: &str = r#"
# frozen_string_literal: true

# Billing.
module Billing
    class Service < Base
        LIMIT = 10000
        KINDS = ["card", "bank",].freeze
        attr_reader(:repo)

        def self.build(repo:)
            new(repo: repo,)
        end

        # Charges once.
        def charge amount, key: nil
            if seen?(key) then
                return(:duplicate)
            end
            total = ((amount + fee)) * rate;
            items.each { |item|
                audit("charged #{item}", "once", 0Xab, 1E5)   # audit
            }
            repo.save({ :total => total, :"kind" => :card, }, [:a, :b])
        end

        def valid?() = true
    end
end
"#;

    /// Indexes `expr` in a file with a method before it and one after it.
    /// `None` means that the file was refused because of a heredoc name.
    fn around(expr: &str) -> Option<SymbolIndex> {
        let src = format!("def before\nend\n\ndef foo\n  {expr}\nend\n\ndef after\nend\n");
        match SymbolIndex::from_sources(&[("lib/a.rb", &src)]) {
            Ok(idx) => Some(idx),
            Err(err) => {
                assert_eq!(err.to_string(), HEREDOC_NAMES_TOO_LONG);
                None
            }
        }
    }

    fn heredocs(lengths: &[usize]) -> String {
        let names: Vec<String> = (b'A'..)
            .zip(lengths)
            .map(|(letter, len)| char::from(letter).to_string().repeat(*len))
            .collect();
        let bodies: Vec<String> = names.iter().map(|n| format!("text\n{n}")).collect();
        format!("x = [<<{}]\n{}", names.join(", <<"), bodies.join("\n"))
    }

    /// After a syntax error, the parser tries more than one reading of the
    /// rest. Here one reads `'c\n<<'` as a string, and another reads the `<<'`
    /// as a heredoc. The copy's tree shows only the first, so it can't clear
    /// any name in a file with a syntax error.
    #[test]
    fn ruby_text_after_a_syntax_error_can_still_be_a_heredoc() {
        let name = "A".repeat(300);
        let src = format!("class C\ndef zone(a = nil,\n  = nil, b'c\n<<'{name}");
        let err = SymbolIndex::from_sources(&[("lib/a.rb", &src)]).unwrap_err();
        assert_eq!(err.to_string(), HEREDOC_NAMES_TOO_LONG);
    }

    /// The scanner saves a name's length in one byte. With one character
    /// more than that holds, a C assertion stopped the process, so without
    /// the check this test doesn't fail: the whole test binary aborts.
    #[test]
    fn ruby_a_heredoc_name_that_the_scanner_cannot_save_is_refused() {
        for longest in [43, 255] {
            let idx = around(&heredocs(&[longest])).unwrap();
            assert!(idx.files_with_syntax_errors().is_empty(), "{longest}");
            unique(&idx, "after");
        }
        assert!(around(&heredocs(&[256])).is_none());
        assert!(around(&heredocs(&[1_019])).is_none());
        // Ruby reads this `<<` as a shift. The scanner reads it as a heredoc.
        assert!(around(&format!("'a'<<'{}'", "b ".repeat(200))).is_none());
        // No name here is too long, but together they don't fit the buffer.
        assert!(around(&heredocs(&[200, 200, 200, 200, 203])).is_none());
    }

    /// While someone types `<<'TEXT'`, the name is everything up to the next
    /// quote in the file, which is usually more than 255 characters away.
    #[test]
    fn ruby_a_half_typed_heredoc_name_is_refused() {
        let code = "  # some code here\n".repeat(16);
        for quote in ["'", "\"", "`"] {
            for start in ["<<", "<<-", "<<~"] {
                let expr = format!("x = {start}{quote}\n{code}  y = {quote}done{quote}");
                assert!(around(&expr).is_none(), "{start}{quote}");
            }
        }
        // The scanner drops a name that doesn't fit in its buffer, so a file
        // whose next quote is farther away is indexed.
        assert!(around(&format!("x = <<'{}'", " ".repeat(1_019))).is_none());
        assert!(around(&format!("x = <<'{}'", " ".repeat(1_020))).is_some());
    }

    /// Code that handles Ruby or shell syntax holds `"<<"` in strings and
    /// comments, such as `irb/ruby-lex.rb` and `rdoc/parser/ruby.rb`. Refusing
    /// those files would break every anchor into them.
    #[test]
    fn ruby_a_shift_operator_in_text_is_not_a_heredoc() {
        let code = "    1,\n".repeat(60);
        for text in [
            format!("ops = [\"<<\",\n{code}    \"z\"]"),
            format!("ops = ['<<',\n{code}    'z']"),
            format!("# it's the `<<' operator\n  ops = [\n{code}    'z']"),
            format!("ops = [/<<\"/,\n{code}    \"z\"]"),
            format!("ops = [<<~SH,\n    cat <<'\n  SH\n{code}    'z']"),
        ] {
            assert!(stops_scanner(&long_heredoc_names(&text)), "{text}");
            let idx = around(&text).unwrap();
            assert!(idx.files_with_syntax_errors().is_empty(), "{text}");
            unique(&idx, "after");
        }
        let data = format!("def foo\nend\n__END__\n<<'{}'\n", " ".repeat(300));
        unique(&index(&data), "foo");
        // The same text doesn't hide a real heredoc after it.
        let both = format!("ops = [\"<<\",\n{code}    \"z\"]\n  {}", heredocs(&[256]));
        assert!(around(&both).is_none());
    }

    #[test]
    fn ruby_formatting_and_comments_do_not_change_hashes() {
        for target in [
            "Billing",
            "Billing::Service",
            "Billing::Service::LIMIT",
            "Billing::Service::KINDS",
            "Billing::Service::repo",
            "Billing::Service::build",
            "Billing::Service::charge",
            "Billing::Service::valid?",
        ] {
            assert_eq!(
                hashes(BASE, target),
                hashes(REFORMATTED, target),
                "{target}"
            );
        }
    }

    /// Newlines end statements and leave no token, so the shape must be
    /// hashed for these to differ.
    #[test]
    fn ruby_statement_boundaries_and_precedence_are_not_formatting() {
        assert_ne!(body("foo\n  -1"), body("foo -1"));
        assert_ne!(body("(a + b) * c"), body("a + b * c"));
        assert_ne!(body("a.each do |x| end"), body("a.each do |x,| end"));
        assert_ne!(body("super()"), body("super"));
        // A statement that moves out of a block changes what runs.
        assert_ne!(
            body("if a\n    log\n    b\n  end"),
            body("if a\n    log\n  end\n  b")
        );
        // A modifier is its block form, but `begin ... end while` is not
        // `while ... end`: it runs its body once before the test.
        assert_eq!(body("b if a"), body("if a\n    b\n  end"));
        assert_ne!(body("b if a"), body("b unless a"));
        assert_eq!(body("b while a"), body("while a do\n    b\n  end"));
        assert_ne!(
            body("begin\n    b\n  end while a"),
            body("while a\n    begin\n      b\n    end\n  end")
        );
        // `&&` and `||` chains read the same through parentheses, but not
        // across operators.
        assert_eq!(body("a && (b && c)"), body("a && b && c"));
        assert_ne!(body("a && (b || c)"), body("a && b || c"));
        assert_ne!(body("a && b && c"), body("a && c && b"));
        assert_eq!(body("f?()"), body("f?"));
        assert_eq!(
            body("f do |x|\n    g\n  rescue E\n    h\n  end"),
            body("f { |x|\n    begin\n      g\n    rescue E\n      h\n    end\n  }")
        );
        assert_ne!(
            body("f do |x|\n    g\n  rescue E\n    h\n  end"),
            body("f do |x|\n    begin\n      g\n    end\n  rescue E\n    h\n  end")
        );
        assert_eq!(body("f { ; }"), body("f do\n  end"));
        // A hash argument and keyword arguments are not the same call.
        assert_ne!(body("f({ a: 1 })"), body("f(a: 1)"));
    }

    /// Quote style and escapes that stand for their own character are
    /// formatting, so the string's value must still reach the hash.
    #[test]
    fn ruby_change_inside_a_string_is_detected() {
        assert_ne!(body(r#""http://a/x""#), body(r#""http://a/y""#));
        assert_eq!(body(r#"'it\'s'"#), body(r#""it's""#));
        assert_eq!(body(r#"'a\\b'"#), body(r#""a\\b""#));
        assert_ne!(body(r#""it's""#), body(r#""its""#));
        // `'\n'` is a backslash and an `n`; `"\n"` is a newline.
        assert_ne!(body(r#"'\n'"#), body(r#""\n""#));
        assert_eq!(body(r#"'\n'"#), body(r#""\\n""#));
        // `#{}` interpolates only in a double-quoted string.
        assert_ne!(body(r#"'#{x}'"#), body(r##""#{x}""##));
        assert_eq!(body(r#"'#{x}'"#), body(r#""\#{x}""#));
        assert_ne!(body(r#""a#{x}b""#), body(r#""a#{x}c""#));
        assert_eq!(body("%q(a'b)"), body(r#""a'b""#));
        assert_ne!(body("%w[a b]"), body("%w[a c]"));
        assert_ne!(body("%w[a b]"), body("%i[a b]"));
        // A string key is not a symbol key.
        assert_ne!(body(r#"{ "a" => 1 }"#), body("{ a: 1 }"));
        assert_eq!(body(r#"{ "a-b": 1 }"#), body(r#"{ :"a-b" => 1 }"#));
        assert_eq!(body("{ x: }"), body("{ x: x }"));
        assert_ne!(body("{ x: }"), body("{ x: y }"));
        assert_eq!(body("017"), body("0o17"));
        assert_ne!(body("017"), body("17"));
    }

    /// RuboCop re-indents a heredoc with the code around it. A `<<~`
    /// heredoc strips that indentation, so it is formatting there and text
    /// everywhere else.
    #[test]
    fn ruby_heredoc_indentation_is_formatting_only_where_ruby_strips_it() {
        let heredoc = |open: &str, indent: &str, end: &str| {
            body(&format!(
                "x = {open}\n{indent}a #{{b}}\n{indent}  c\n{end}\n  x"
            ))
        };
        assert_eq!(
            heredoc("<<~EOS", "    ", "  EOS"),
            heredoc("<<~EOS", "        ", "      EOS")
        );
        assert_ne!(
            heredoc("<<-EOS", "    ", "  EOS"),
            heredoc("<<-EOS", "        ", "  EOS")
        );
        assert_eq!(
            heredoc("<<-EOS", "    ", "  EOS"),
            heredoc("<<-EOS", "    ", "EOS")
        );
        // RuboCop turns `<<-` into `<<~` and indents the text: same value.
        assert_eq!(
            body("x = <<-EOS\nab\n  cd\nEOS\n  x"),
            body("x = <<~EOS\n    ab\n      cd\n  EOS\n  x")
        );
        assert_ne!(
            body("x = <<-EOS\nab\n  cd\nEOS\n  x"),
            body("x = <<~EOS\n    ab\n    cd\n  EOS\n  x")
        );
        // Moving one line relative to the others changes the text.
        assert_ne!(
            heredoc("<<~EOS", "    ", "EOS"),
            body("x = <<~EOS\n    a #{b}\n    c\nEOS\n  x")
        );
        assert_ne!(
            body("x = <<~EOS\n  one\nEOS\n  x"),
            body("x = <<~EOS\n  two\nEOS\n  x")
        );
    }

    #[test]
    fn ruby_regex_delimiters_are_formatting() {
        assert_eq!(body(r"x =~ /^a\/b/i"), body(r"x =~ %r{^a/b}i"));
        assert_eq!(body(r"x =~ %r{^a/b}i"), body(r#"x =~ %r"^a/b"i"#));
        assert_ne!(body(r"x =~ /^a\/b/i"), body(r"x =~ /^a\/b/"));
        assert_ne!(body(r"x =~ /^a\/b/"), body(r"x =~ /^a\/c/"));
        assert_ne!(body(r"x =~ /a\d/"), body(r"x =~ /ad/"));
        // Whitespace is formatting in an extended pattern only.
        assert_eq!(
            body("x =~ /\n    a b # c\n    d/x"),
            body("x =~ %r{\n      a b # c\n      d}x")
        );
        assert_ne!(body("x =~ /a  b/"), body("x =~ /a b/"));
        assert_ne!(body("x =~ /a b/x"), body("x =~ /ab/x"));
    }

    /// The line-based extractor stopped reading a body after 200 lines.
    #[test]
    fn ruby_body_change_late_in_a_long_method_is_detected() {
        let make = |tail: &str| {
            let mut s = String::from("def long_method\n");
            for i in 0..400 {
                s.push_str(&format!("  a{i} = {i}\n"));
            }
            s.push_str(tail);
            s.push_str("\nend\n");
            s
        };
        let (a, b) = (
            hashes(&make("  1"), "long_method"),
            hashes(&make("  2"), "long_method"),
        );
        assert_eq!(a.0, b.0);
        assert_ne!(a.1, b.1);
    }

    #[test]
    fn ruby_declarations_are_named_by_module_and_class() {
        let idx = index(
            r#"
# def commented_out; end
VERSION = "1.0"

def helper
  def nested_is_not_api; end
  "def in_a_string; end"
end

module Billing
  RATE = 3

  class Service::Charge < Base
    attr_accessor :amount, "key"

    def self.call(*args) = new(*args).call

    class << self
      def build; end
    end

    def call; end

    private def secret; end
  end

  Point = Struct.new(:x, :y) do
    def dist; end
  end

  module Refundable
    extend ActiveSupport::Concern

    included do
      def refund; end
    end

    class_methods do
      def refundable?; end
    end
  end
end
"#,
        );
        let mut fqns: Vec<(&str, &str)> = idx
            .symbols()
            .iter()
            .map(|s| (s.fqn.as_str(), s.kind.as_str()))
            .collect();
        fqns.sort();
        assert_eq!(
            fqns,
            vec![
                ("Billing", "module"),
                ("Billing::Point", "const"),
                ("Billing::Point::dist", "method"),
                ("Billing::RATE", "const"),
                ("Billing::Refundable", "module"),
                ("Billing::Refundable::refund", "method"),
                ("Billing::Refundable::refundable?", "class_method"),
                ("Billing::Service::Charge", "class"),
                ("Billing::Service::Charge::amount", "attr"),
                ("Billing::Service::Charge::build", "class_method"),
                ("Billing::Service::Charge::call", "merged"),
                ("Billing::Service::Charge::key", "attr"),
                ("Billing::Service::Charge::secret", "method"),
                ("VERSION", "const"),
                ("helper", "fn"),
            ]
        );
    }

    /// Making a method private changes its API, so it is a signature change.
    #[test]
    fn ruby_visibility_is_part_of_a_method_signature() {
        let sig = |def: &str| hashes(&format!("class A\n  {def}\nend\n"), "A::secret").0;
        assert_ne!(sig("def secret; end"), sig("private def secret; end"));
    }

    /// A constant that a heredoc spells must drift when the heredoc's text
    /// changes, though the grammar puts the text after the statement.
    #[test]
    fn ruby_heredoc_text_belongs_to_its_constant() {
        let src = |text: &str| format!("class A\n  SQL = <<~EOS.freeze\n    {text}\n  EOS\nend\n");
        assert_ne!(
            hashes(&src("SELECT 1"), "A::SQL"),
            hashes(&src("SELECT 2"), "A::SQL")
        );
    }

    /// An endless method that returns a heredoc is that heredoc's text, so an
    /// edit to the text is a body change, though the grammar puts the text
    /// after the method.
    #[test]
    fn ruby_heredoc_text_belongs_to_its_endless_method() {
        for def in [
            "def sql = <<~EOS",
            "def self.sql = <<~EOS",
            "private def sql = <<~EOS",
        ] {
            let src = |text: &str| format!("class A\n  {def}\n    {text}\n  EOS\nend\n");
            assert_ne!(
                hashes(&src("SELECT 1"), "A::sql").1,
                hashes(&src("DELETE FROM t"), "A::sql").1,
                "{def}"
            );
        }
    }

    #[test]
    fn ruby_ambiguous_names_are_reported_and_resolved_by_qualifying() {
        let idx = SymbolIndex::from_sources(&[
            ("app/models/user.rb", "class User\n  def name; end\nend\n"),
            ("lib/legacy/user.rb", "class User\n  def name; end\nend\n"),
        ])
        .unwrap();
        assert!(matches!(
            idx.resolve("User::name"),
            Resolution::Ambiguous(_)
        ));
        assert_eq!(
            unique(&idx, "app/models/user.rb::User::name").file,
            std::path::Path::new("app/models/user.rb")
        );
    }

    const SPEC: &str = r##"
require "rails_helper"

RSpec.describe Billing::Service do
  let(:repo) { double }

  def helper; end

  describe "#charge" do
    it "rejects a duplicate key" do
      expect(service.charge(1, key: "k")).to eq(:duplicate)
    end

    context "when the card is declined" do
      it("raises") { expect { charge }.to raise_error(Declined) }
    end

    it { is_expected.to be_valid }
    it "is not written yet"
  end

  shared_examples "a charge" do
    it "is shared" do; end
  end
end
"##;

    const MINITEST: &str = r#"
class ServiceTest < ActiveSupport::TestCase
  setup do
    @service = Service.new
  end

  test "charges once" do
    assert @service.charge(1)
  end

  def test_refunds
    assert @service.refund(1)
  end

  def helper_not_a_test; end
end

class Helpers
  def test_not_in_a_test_class; end
end
"#;

    /// A `[[test:...]]` anchor must resolve to an example or a test method
    /// that RSpec or Minitest runs, and never to a group, a helper, a hook,
    /// or a `test_` method that no runner collects.
    #[test]
    fn ruby_test_anchors_resolve_only_to_tests() {
        let idx = SymbolIndex::from_sources(&[
            ("spec/billing/service_spec.rb", SPEC),
            ("test/service_test.rb", MINITEST),
            ("lib/billing/service.rb", "def test_connection; end\n"),
        ])
        .unwrap();
        let found = |t: &str| matches!(idx.resolve_test(t), Resolution::Unique(s) if s.is_test);
        assert!(found("#charge::rejects a duplicate key"));
        assert!(found(
            "Billing::Service::#charge::when the card is declined::raises"
        ));
        assert!(found("#charge::is not written yet"));
        assert!(found("ServiceTest"));
        assert!(found("ServiceTest::charges once"));
        assert!(found("ServiceTest::test_refunds"));
        for missing in [
            "Billing::Service",
            "#charge",
            "helper",
            "repo",
            "a charge::is shared",
            "ServiceTest::helper_not_a_test",
            "Helpers::test_not_in_a_test_class",
            "test_connection",
        ] {
            assert_eq!(idx.resolve_test(missing), Resolution::Missing, "{missing}");
        }
        // A describe group is not a symbol, so it never makes an anchor to
        // the class it describes ambiguous.
        assert_eq!(
            unique(&idx, "#charge::rejects a duplicate key").fqn,
            "Billing::Service::#charge::rejects a duplicate key"
        );
    }

    /// A method means what its class says: the superclass decides what
    /// `super` calls and what the method overrides. Changing the `class` line,
    /// or the line of a class around it, is a signature change on each
    /// member, while another member is not.
    #[test]
    fn ruby_a_member_signature_covers_its_class_line() {
        let src = r#"
class Billing < Base
  attr_reader :total
  LIMIT = 10
  Point = Struct.new(:x) do
    def dist; x; end
  end

  def charge(amount)
    amount * 2
  end

  class Line < Item
    def cost; 1; end
  end
end
"#;
        for target in [
            "Billing::total",
            "Billing::LIMIT",
            "Billing::Point::dist",
            "Billing::charge",
            "Billing::Line",
            "Billing::Line::cost",
        ] {
            let base = hashes(src, target);
            let rebased = hashes(&src.replace("< Base", "< Other"), target);
            assert_ne!(rebased.0, base.0, "{target}");
            assert_eq!(rebased.1, base.1, "{target}");
        }
        let line = hashes(src, "Billing::Line::cost");
        assert_ne!(
            hashes(&src.replace("< Item", "< Thing"), "Billing::Line::cost").0,
            line.0
        );
        let charge = hashes(src, "Billing::charge");
        assert_eq!(
            hashes(&src.replace("LIMIT = 10", "LIMIT = 20"), "Billing::charge"),
            charge
        );
        // The call that a `Struct.new` block belongs to is the class line of
        // the block's methods. The block's other methods are not.
        let dist = hashes(src, "Billing::Point::dist");
        let fields = hashes(
            &src.replace("Struct.new(:x)", "Struct.new(:y)"),
            "Billing::Point::dist",
        );
        assert_ne!(fields.0, dist.0);
        assert_eq!(fields.1, dist.1);
        assert_eq!(
            hashes(
                &src.replace("def dist; x; end", "def dist; x; end\n    def far; 2; end"),
                "Billing::Point::dist"
            ),
            dist
        );
        assert_ne!(
            hashes(&src.replace("Point =", "Spot ="), "Billing::Spot::dist").0,
            dist.0
        );
        let idx = index(src);
        let charge = unique(&idx, "Billing::charge");
        assert_eq!((charge.start_line, charge.end_line), (9, 11));

        let test = |src: &str| {
            let idx = SymbolIndex::from_sources(&[("test/service_test.rb", src)]).unwrap();
            let sym = unique(&idx, "ServiceTest::charges once");
            sym.sig_hash.clone()
        };
        assert_ne!(
            test(MINITEST),
            test(&MINITEST.replace("ActiveSupport::TestCase", "ActionDispatch::IntegrationTest"))
        );
    }

    /// Minitest runs only the public `test_` methods of a test class, so a
    /// private or protected one, whether a visibility call wraps its `def` or
    /// a bare `private` comes before it, is not a test.
    #[test]
    fn ruby_private_test_methods_are_not_tests() {
        let src = r"
class ServiceTest < Minitest::Test
  def test_public_first; end

  private def test_wrapped; end
  protected def test_wrapped_protected; end

  def test_public_second; end

  protected

  def test_after_protected; end

  public

  def test_public_again; end

  private

  def test_after_private; end
end
";
        let idx = SymbolIndex::from_sources(&[("test/service_test.rb", src)]).unwrap();
        let is_test = |t: &str| matches!(idx.resolve_test(t), Resolution::Unique(s) if s.is_test);
        for public in [
            "test_public_first",
            "test_public_second",
            "test_public_again",
        ] {
            assert!(is_test(&format!("ServiceTest::{public}")), "{public}");
        }
        for hidden in [
            "test_wrapped",
            "test_wrapped_protected",
            "test_after_protected",
            "test_after_private",
        ] {
            let target = format!("ServiceTest::{hidden}");
            assert_eq!(idx.resolve_test(&target), Resolution::Missing, "{hidden}");
            // Still a method, so a `[[sym:...]]` anchor finds it.
            assert!(!unique(&idx, &target).is_test, "{hidden}");
        }
    }

    /// Skipping an example, or the group around it, switches off the evidence
    /// that it gives, so it is a signature change. An edit to the example's
    /// code is a body change.
    #[test]
    fn ruby_skipping_a_test_is_a_signature_change() {
        let test = |src: &str| {
            let idx = SymbolIndex::from_sources(&[("spec/service_spec.rb", src)]).unwrap();
            let sym = unique(&idx, "rejects a duplicate key");
            (sym.sig_hash.clone(), sym.body_hash.clone())
        };
        let base = test(SPEC);
        let skipped = test(&SPEC.replace("it \"rejects", "xit \"rejects"));
        let group_skipped = test(&SPEC.replace("describe \"#charge\"", "xdescribe \"#charge\""));
        let tagged = test(&SPEC.replace(
            "it \"rejects a duplicate key\" do",
            "it \"rejects a duplicate key\", skip: true do",
        ));
        let gutted = test(&SPEC.replace("eq(:duplicate)", "eq(:ok)"));
        assert_ne!(base.0, skipped.0);
        assert_eq!(base.1, skipped.1);
        assert_ne!(base.0, group_skipped.0);
        assert_ne!(base.0, tagged.0);
        assert_eq!(base.0, gutted.0);
        assert_ne!(base.1, gutted.1);
    }
}
