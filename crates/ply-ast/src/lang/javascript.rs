//! The JavaScript adapter, for `.js`, `.jsx`, `.mjs`, and `.cjs` files.
//!
//! JavaScript is read with the TSX grammar from `tree-sitter-typescript`,
//! which parses JavaScript and JSX, and with the TypeScript adapter's walk,
//! names, tests, and normalization. A `.js` file in a React project holds JSX
//! as often as a `.jsx` file does, so every extension uses the TSX grammar.
//! A symbol's name is the file's path without its extension, as in
//! TypeScript: `src/billing/service.js` names its symbols
//! `src::billing::service::...`.
//!
//! On top of the TypeScript walk, the adapter indexes CommonJS exports at the
//! top level of a file: `exports.charge = ...` and `module.exports.charge = ...`
//! are a symbol named `charge`. An export whose value is another name, as in
//! `exports.charge = charge`, is an alias and not a symbol of its own: the
//! anchor resolves to the declaration of `charge`.

use std::path::Path;

use tree_sitter::Node;

use super::typescript::{self, function_value, wrapped_function};
use super::{add, flush, named, Collector, Language, Manifests, Normalization, Pending};

pub struct JavaScript;

impl Language for JavaScript {
    fn name(&self) -> &'static str {
        "JavaScript"
    }

    fn hash_rules(&self) -> u32 {
        1
    }

    fn extensions(&self) -> &'static [&'static str] {
        &["js", "jsx", "mjs", "cjs"]
    }

    fn grammar(&self, _ext: &str) -> tree_sitter::Language {
        tree_sitter_typescript::LANGUAGE_TSX.into()
    }

    fn normalization(&self) -> &'static Normalization {
        &typescript::NORMALIZATION
    }

    fn module_scope(&self, rel: &Path, _manifests: Option<&mut Manifests<'_>>) -> Vec<String> {
        typescript::path_scope(rel)
    }

    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>) {
        let mut pending = Vec::new();
        let mut cursor = root.walk();
        let children: Vec<Node<'_>> = root.named_children(&mut cursor).collect();
        for child in children {
            if !commonjs_export(child, cx, scope, &mut pending) {
                typescript::statement(child, cx, scope, &mut pending);
            }
        }
        flush(cx, pending);
    }
}

/// Handles `exports.name = value` and `module.exports.name = value`. Returns
/// `false` when `node` is not such a statement.
///
/// The declaration is the export target and the value without a function's
/// body. The body is the function's body, or else the value, as for a
/// `const`.
fn commonjs_export<'t>(
    node: Node<'t>,
    cx: &mut Collector<'_>,
    scope: &[String],
    pending: &mut Vec<Pending<'t>>,
) -> bool {
    if node.kind() != "expression_statement" {
        return false;
    }
    let Some(assignment) = node
        .named_child(0)
        .filter(|n| n.kind() == "assignment_expression")
    else {
        return false;
    };
    let (Some(left), Some(value)) = (
        assignment.child_by_field_name("left"),
        assignment.child_by_field_name("right"),
    ) else {
        return false;
    };
    let Some(name) = export_name(left, cx) else {
        return false;
    };
    // `exports.charge = charge` re-exports a declaration that is already a
    // symbol, and `exports.a = exports.b = f` is a chain whose value is
    // indexed under neither name.
    let mut inner = value;
    while inner.kind() == "parenthesized_expression" {
        match inner.named_child(0) {
            Some(child) => inner = child,
            None => return true,
        }
    }
    if matches!(
        inner.kind(),
        "identifier" | "member_expression" | "assignment_expression"
    ) {
        return true;
    }
    let function = function_value(Some(value));
    let (kind, declared, body) = match (function, wrapped_function(Some(value), cx.source())) {
        (Some(f), _) => ("fn", f, f.child_by_field_name("body").into_iter().collect()),
        (None, Some(f)) => (
            "const",
            value,
            f.child_by_field_name("body").into_iter().collect(),
        ),
        (None, None) => ("const", value, vec![value]),
    };
    add(
        pending,
        Pending {
            segments: named(scope, name),
            kinds: vec![kind],
            is_test: false,
            node,
            declaration: vec![left, declared],
            body,
            context: Vec::new(),
        },
    );
    true
}

/// The exported name when `left` is `exports.name` or `module.exports.name`.
fn export_name(left: Node<'_>, cx: &Collector<'_>) -> Option<String> {
    if left.kind() != "member_expression" {
        return None;
    }
    let property = left.child_by_field_name("property")?;
    if property.kind() != "property_identifier" {
        return None;
    }
    let object = left.child_by_field_name("object")?;
    let is_exports = match object.kind() {
        "identifier" => cx.text(object) == "exports",
        "member_expression" => {
            let base = object.child_by_field_name("object")?;
            let prop = object.child_by_field_name("property")?;
            base.kind() == "identifier" && cx.text(base) == "module" && cx.text(prop) == "exports"
        }
        _ => false,
    };
    is_exports.then(|| cx.text(property).to_string())
}

#[cfg(test)]
mod tests {
    use crate::{Resolution, SymbolIndex, SymbolRecord};

    fn index_at(path: &str, src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[(path, src)]).unwrap()
    }

    fn unique<'a>(idx: &'a SymbolIndex, target: &str) -> &'a SymbolRecord {
        match idx.resolve(target) {
            Resolution::Unique(s) => s,
            other => panic!("expected `{target}` to resolve uniquely, got {other:?}"),
        }
    }

    fn hashes_at(path: &str, src: &str, target: &str) -> (String, String) {
        let idx = index_at(path, src);
        let sym = unique(&idx, target);
        (sym.sig_hash.clone(), sym.body_hash.clone())
    }

    fn hashes(src: &str, target: &str) -> (String, String) {
        hashes_at("src/billing.js", src, target)
    }

    fn fqns(idx: &SymbolIndex) -> Vec<(&str, &str)> {
        idx.symbols()
            .iter()
            .map(|s| (s.fqn.as_str(), s.kind.as_str()))
            .collect()
    }

    /// Before this adapter, every JavaScript file was reported as unindexed,
    /// so a `[[sym:...]]` anchor into one could never resolve. Each extension
    /// must index, and a `.js` file can hold JSX, as React projects write it.
    #[test]
    fn javascript_declarations_are_named_by_file_and_class() {
        let src = r#"
export function charge(amount) { return amount + 1; }
export class Ledger {
  #entries = [];
  static create() { return new Ledger(); }
  record(entry) { this.#entries.push(entry); }
}
export const Badge = ({ label }) => <span className="badge">{label}</span>;
const LIMIT = 3, handler = async (e) => e;
export default function () {}
"#;
        for path in [
            "web/src/api.js",
            "web/src/api.jsx",
            "web/src/api.mjs",
            "web/src/api.cjs",
        ] {
            let idx = index_at(path, src);
            assert!(idx.files_with_syntax_errors().is_empty(), "{path}");
            assert_eq!(
                fqns(&idx),
                vec![
                    ("web::src::api::charge", "fn"),
                    ("web::src::api::Ledger", "class"),
                    ("web::src::api::Ledger::#entries", "field"),
                    ("web::src::api::Ledger::create", "method"),
                    ("web::src::api::Ledger::record", "method"),
                    ("web::src::api::Badge", "fn"),
                    ("web::src::api::LIMIT", "const"),
                    ("web::src::api::handler", "fn"),
                    ("web::src::api::default", "fn"),
                ],
                "{path}"
            );
        }
        // `index.js` takes its directory's name, as `index.ts` does.
        let idx = index_at("lib/billing/index.js", "export function charge() {}");
        assert_eq!(unique(&idx, "billing::charge").fqn, "lib::billing::charge");
    }

    /// A CommonJS module exports by assignment. Without these symbols, the
    /// public API of a `.cjs` file, or of a Node package written before ES
    /// modules, could not be anchored.
    #[test]
    fn javascript_commonjs_exports_are_symbols() {
        let src = r#"
function charge(amount) { return amount + 1; }
exports.refund = function (id) { return id; };
module.exports.retry = (n) => n * 2;
exports.VERSION = "1.2.0";
exports.charge = charge;
exports.a = exports.b = charge;
module.exports = { charge };
other.exports.skipped = 1;
"#;
        let idx = index_at("lib/billing.cjs", src);
        assert_eq!(
            fqns(&idx),
            vec![
                ("lib::billing::charge", "fn"),
                ("lib::billing::refund", "fn"),
                ("lib::billing::retry", "fn"),
                ("lib::billing::VERSION", "const"),
            ]
        );
        // The body of an exported function is its body, not its signature.
        let body = |b: &str| hashes(&format!("exports.f = function (a) {{ return {b}; }};"), "f");
        let (one, two) = (body("a"), body("a + 1"));
        assert_eq!(one.0, two.0);
        assert_ne!(one.1, two.1);
        assert_ne!(
            hashes("exports.f = function (a) {};", "f").0,
            hashes("exports.f = function (a, b) {};", "f").0
        );
        assert_ne!(
            hashes(r#"exports.V = "1";"#, "V").1,
            hashes(r#"exports.V = "2";"#, "V").1
        );
    }

    const TESTS: &str = r#"
function helper() {}

describe("billing", () => {
  beforeEach(() => {});

  it("charges once", async () => {
    expect(await charge(1)).toBe(2);
  });

  context("with a coupon", function () {
    specify("discounts the total", function () {});
  });
});

test("standalone", () => {});
"#;

    /// Jest, Mocha, and Vitest declare tests with the same calls in
    /// JavaScript as in TypeScript. A `[[test:...]]` anchor must resolve to a
    /// test call and never to a helper or a hook.
    #[test]
    fn javascript_test_anchors_resolve_only_to_tests() {
        let idx = index_at("test/billing.test.js", TESTS);
        let found = |t: &str| matches!(idx.resolve_test(t), Resolution::Unique(s) if s.is_test);
        assert!(found("billing::charges once"));
        assert!(found("with a coupon::discounts the total"));
        assert!(found("standalone"));
        assert_eq!(idx.resolve_test("helper"), Resolution::Missing);
        assert_eq!(idx.resolve_test("beforeEach"), Resolution::Missing);
        assert_eq!(
            unique(&idx, "billing::charges once").fqn,
            "test::billing.test::billing::charges once"
        );
    }

    /// Skipping a test switches off the evidence it gives, so it is a
    /// signature change. An edit to the test's code is a body change.
    #[test]
    fn javascript_skipping_a_test_is_a_signature_change() {
        let at = |src: &str| hashes_at("test/billing.test.js", src, "billing::charges once");
        let base = at(TESTS);
        let skipped = at(&TESTS.replace("  it(\"charges", "  it.skip(\"charges"));
        let gutted = at(&TESTS.replace(".toBe(2)", ".toBe(3)"));
        assert_ne!(base.0, skipped.0);
        assert_eq!(base.1, skipped.1);
        assert_eq!(base.0, gutted.0);
        assert_ne!(base.1, gutted.1);
    }

    const BASE: &str = r#"
export class BillingService {
  retries = 3;
  async charge(amount, opts = {}) {
    const total = (amount + fee) * rate;
    const kind = "card";
    return this.repo.save({ "total": total, kind }, (r) => r.id, new Audit);
  }
}
exports.LIMIT = 1.50;
exports.refund = function (id) {
  return api.post('/refunds', { id: id });
};
"#;

    /// What prettier changes, written the other way. If any of these
    /// registered as drift, every prettier run would demand a re-ack.
    const REFORMATTED: &str = r#"
// The billing entry point.
export class BillingService {
  retries = (3)
  /** Charges the card. */
  async charge(
    amount,
    opts = {},
  ) {
    const total = ((amount + fee)) * rate
    const kind = 'card'
    return this.repo.save({ total: total, kind, }, r => r.id, new Audit())
  }
}
exports.LIMIT = 1.5
exports.refund = function (id) {
  return api.post("/refunds", { id: id, }) // POST
}
"#;

    #[test]
    fn javascript_formatting_and_comments_do_not_change_hashes() {
        for target in [
            "BillingService",
            "BillingService::charge",
            "BillingService::retries",
            "LIMIT",
            "refund",
        ] {
            assert_eq!(
                hashes(BASE, target),
                hashes(REFORMATTED, target),
                "{target}"
            );
        }
    }

    /// Dropping parentheses and semicolons is safe only because the tree's
    /// shape is hashed, as in TypeScript.
    #[test]
    fn javascript_precedence_and_statement_boundaries_are_not_formatting() {
        let body = |b: &str| hashes(&format!("export function f(a, b, c) {{\n{b}\n}}"), "f").1;
        assert_ne!(body("return (a + b) * c;"), body("return a + b * c;"));
        assert_ne!(body("x = b;\n(c);"), body("x = b\n(c)"));
        assert_ne!(body("if (a) b();"), body("if (a); b();"));
    }

    /// Any edit inside a string, a template, or JSX is code, and an edit late
    /// in a long function is detected.
    #[test]
    fn javascript_body_changes_are_detected() {
        let body = |s: &str| hashes(&format!("export const url = () => {s};"), "url").1;
        assert_ne!(
            body(r#""http://example.com/a""#),
            body(r#""http://example.com/b""#)
        );
        assert_ne!(body("`a${x}b`"), body("`a${x}c`"));
        assert_ne!(
            body(r#"<a href="/a">{x}</a>"#),
            body(r#"<a href="/b">{x}</a>"#)
        );
        let make = |tail: &str| {
            let mut s = String::from("export function longFn() {\n");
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

    /// A build that compiles `billing.ts` to `billing.js` next to it gives
    /// both files the same names. The anchor is reported as ambiguous and is
    /// resolved by qualifying it with a file path.
    #[test]
    fn javascript_ambiguous_names_are_reported_and_resolved_by_qualifying() {
        let idx = SymbolIndex::from_sources(&[
            ("src/billing.ts", "export function charge(a: number) {}"),
            ("src/billing.js", "export function charge(a) {}"),
        ])
        .unwrap();
        assert!(matches!(idx.resolve("charge"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(
            unique(&idx, "src/billing.js::charge").file,
            std::path::PathBuf::from("src/billing.js")
        );
    }

    /// JavaScript shares the TypeScript rules: a method's signature covers its
    /// class header, and the body of an export that wraps a function is that
    /// function's body.
    #[test]
    fn javascript_class_headers_and_wrapped_functions() {
        let src = "class Repo extends Base {\n  find(id) {\n    return id;\n  }\n}\nexports.Button = memo((props) => {\n  return props.a;\n});\n";
        let find = hashes(src, "Repo::find");
        let rebased = hashes(&src.replace("Base", "Other"), "Repo::find");
        assert_ne!(rebased.0, find.0);
        assert_eq!(rebased.1, find.1);

        let button = hashes(src, "Button");
        let body = hashes(&src.replace("props.a", "props.b"), "Button");
        assert_eq!(body.0, button.0);
        assert_ne!(body.1, button.1);
        let wrapper = hashes(&src.replace("memo(", "observer("), "Button");
        assert_ne!(wrapper.0, button.0);
        assert_eq!(wrapper.1, button.1);
    }
}
