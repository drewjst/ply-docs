use std::path::Path;

use ply_ast::SymbolIndex;

use super::*;
use crate::lock::doc_text_hash;

const CODE: &str = "pub struct Billing;\nimpl Billing {\n    pub fn charge(&self) {}\n    pub fn refund(&self) {}\n}\n#[test]\nfn charges() {}\n";

struct Fixture {
    cfg: PlyConfig,
    kg: KnowledgeGraph,
    syms: SymbolIndex,
    lock: LockState,
}

impl Fixture {
    fn new(sources: &[(&str, &str)]) -> Self {
        Self {
            cfg: PlyConfig::default(),
            kg: KnowledgeGraph::from_documents(Vec::new()).unwrap(),
            syms: SymbolIndex::from_sources(sources).unwrap(),
            lock: LockState::Missing,
        }
    }

    fn cx(&self) -> ViewContext<'_> {
        ViewContext::new(Path::new("."), &self.cfg, &self.kg, &self.syms, &self.lock)
    }

    fn render(&self, raw: &str) -> Result<RenderedDoc, Vec<ViewError>> {
        render_doc(Path::new("docs/view.md"), raw, &self.cx())
    }
}

fn billing() -> Fixture {
    Fixture::new(&[
        ("src/billing.rs", CODE),
        ("src/other.rs", "pub fn other() {}\n"),
    ])
}

fn hash(raw: &str) -> String {
    doc_text_hash(&parse_document_str(Path::new("docs/invariants/x.md"), raw).unwrap())
}

fn query_doc(query: &str, region: &str) -> String {
    format!("---\nkind: invariant\n---\n# Billing\n\nPrices are fixed.\n\n```ply-graph\n{query}\n```\n\n{region}")
}

const PLAIN: &str = "---\nkind: invariant\n---\n# Billing\n\nEvery charge needs an idempotency key, [[sym:Billing::charge]].\n\n```rust\n<!-- ply:generated begin: inside a fence, so text -->\n```\n";

/// Prose wrapped in markers that no query owns.
const ORPHAN: &str = "---\nkind: invariant\n---\n# Billing\n\n<!-- ply:generated begin: edit the query above, then run ply render -->\n\nRefunds are never automatic.\n\n<!-- ply:generated end -->\n";

/// The hash exclusion must leave every doc without a paired region exactly as
/// it was, or every binding doc in every repository reports
/// `W_INTENT_CHANGED` on upgrade. The literals are what `doc_text_hash`
/// returned on `main` at d09d14f, before generated views existed.
#[test]
fn doc_without_a_region_keeps_its_main_hash() {
    assert_eq!(hash(PLAIN), "a0007d21ce8ff7ca");
    // Markers that pair with no query exclude nothing: wrapping prose in
    // comments must not hide it from the intent hash.
    assert_eq!(hash(ORPHAN), "895e8529fc73f397");
}

/// Generated text changes whenever the code changes. If it were hashed, every
/// such change would ask a human to acknowledge text that no human wrote.
#[test]
fn binding_doc_hash_ignores_generated_text_only() {
    let q = "symbols(path=\"src\")";
    let a = query_doc(q, &format!("{BEGIN_MARKER}\n\n| old |\n\n{END_MARKER}\n"));
    let b = query_doc(
        q,
        &format!("{BEGIN_MARKER}\n\n| new | rows |\n| more |\n\n{END_MARKER}\n"),
    );
    assert_eq!(hash(&a), hash(&b));

    // The query is intent: changing it is an intent change.
    let c = query_doc(
        "symbols(path=\"src/billing.rs\")",
        &format!("{BEGIN_MARKER}\n\n| old |\n\n{END_MARKER}\n"),
    );
    assert_ne!(hash(&a), hash(&c));

    // Prose after the region is still hashed.
    let d = format!("{a}\nRefunds are automatic.\n");
    assert_ne!(hash(&a), hash(&d));

    // An orphan region's text is hashed.
    let e = ORPHAN.replace("never", "always");
    assert_ne!(hash(ORPHAN), hash(&e));
}

#[test]
fn render_inserts_a_region_and_is_idempotent() {
    let fx = billing();
    let raw = query_doc("symbols(path=\"src/billing.rs\")", "Trailing prose.\n");
    let first = fx.render(&raw).unwrap();
    assert_eq!(first.stale.len(), 1);
    assert_eq!(first.stale[0].staleness, Staleness::Missing);
    assert!(first.rendered.contains(
        "| `billing::Billing` | struct | `src/billing.rs` |\n| `billing::Billing::charge` | fn | `src/billing.rs` |"
    ), "{}", first.rendered);
    assert!(
        !first.rendered.contains("charges"),
        "tests are excluded by default"
    );
    assert!(first
        .rendered
        .contains(&format!("{END_MARKER}\n\nTrailing prose.\n")));

    let second = fx.render(&first.rendered).unwrap();
    assert!(!second.changed(), "a second render must change no byte");
    assert!(second.stale.is_empty());
}

#[test]
fn render_keeps_crlf_line_endings() {
    let fx = billing();
    let raw = "# Billing\r\n\r\n```ply-graph\r\nsymbols(path=\"src/other.rs\")\r\n```\r\n";
    let first = fx.render(raw).unwrap();
    assert!(
        !first.rendered.replace("\r\n", "").contains('\n'),
        "{:?}",
        first.rendered
    );
    assert!(!fx.render(&first.rendered).unwrap().changed());
}

#[test]
fn symbols_view_filters() {
    let fx = billing();
    let rows = |q: &str| run_query(&parse_query(q).unwrap(), &fx.cx()).unwrap()[2..].to_vec();
    assert_eq!(
        rows("symbols(module=\"billing::Billing\", kind=fn)"),
        vec![
            "| `billing::Billing::charge` | fn | `src/billing.rs` |",
            "| `billing::Billing::refund` | fn | `src/billing.rs` |",
        ]
    );
    assert_eq!(
        rows("symbols(path=src, name=\"ref*\")"),
        vec!["| `billing::Billing::refund` | fn | `src/billing.rs` |"]
    );
    assert_eq!(
        rows("symbols(tests=only)"),
        vec!["| `billing::charges` | fn | `src/billing.rs` |"]
    );
    assert_eq!(rows("symbols(path=[\"src/other.rs\"])").len(), 1);
}

/// A typo in a path must not render an empty table that looks like an answer.
#[test]
fn empty_inventory_is_an_error() {
    let fx = billing();
    let raw = query_doc("symbols(path=\"src/biling.rs\")", "");
    let errors = fx.render(&raw).unwrap_err();
    assert_eq!(errors.len(), 1);
    assert!(
        errors[0].message.contains("matches no symbols"),
        "{errors:?}"
    );
}

/// Every malformed query is an error at the fence's line in the file,
/// counting the frontmatter, never a skipped block.
#[test]
fn malformed_query_fails_with_path_and_line() {
    let fx = billing();
    // `query_doc` puts the fence on line 8: three frontmatter lines, then
    // the title, a blank, the prose, and a blank.
    for (query, expect) in [
        ("", "the block is empty"),
        ("callers(sym:charge, depth=2)", "is not built"),
        ("symbol(path=src)", "unknown view `symbol`"),
        ("symbols(paths=src)", "has no argument `paths`"),
        ("symbols(path=src, path=lib)", "given twice"),
        ("symbols(path=src", "found the end of the query"),
        ("symbols(path=src) symbols()", "a block holds one query"),
        ("symbols(path=\"src)", "not closed"),
        ("symbols(tests=maybe)", "must be one of"),
        ("symbols(module=[a, b])", "takes one value"),
        ("symbols(kind=[])", "empty list"),
    ] {
        let errors = fx.render(&query_doc(query, "")).unwrap_err();
        assert_eq!(errors.len(), 1, "{query}: {errors:?}");
        assert_eq!(errors[0].path, "docs/view.md");
        assert_eq!(errors[0].line, 8, "{query}");
        assert!(
            errors[0].message.contains(expect),
            "{query}: {}",
            errors[0].message
        );
    }
}

#[test]
fn unpaired_marker_is_an_error() {
    let fx = billing();
    let q = "```ply-graph\nsymbols(path=src)\n```\n";
    for (raw, line, expect) in [
        (ORPHAN.to_string(), 6, "no `ply-graph` query"),
        (format!("{q}\n{BEGIN_MARKER}\n| x |\n"), 5, "no end marker"),
        (format!("# T\n\n{END_MARKER}\n"), 3, "no begin marker"),
        (
            format!("{q}\nProse between.\n\n{BEGIN_MARKER}\n{END_MARKER}\n"),
            7,
            "no `ply-graph` query",
        ),
        ("```ply-graph\nsymbols()\n".to_string(), 1, "not closed"),
    ] {
        let errors = fx.render(&raw).unwrap_err();
        assert!(
            errors
                .iter()
                .any(|e| e.line == line && e.message.contains(expect)),
            "{raw}\n{errors:?}"
        );
    }
}

/// `ply render` replaces a region by position, so the scanner and the parser
/// must agree on which blocks are queries and where they start.
#[test]
fn region_scanner_agrees_with_the_parser() {
    let texts = [
        query_doc("symbols(path=src)", ""),
        "````markdown\n```ply-graph\nsymbols()\n```\n````\n\n~~~\n```ply-graph\n~~~\n```ply-graph\nsymbols(\n  path=src,\n)\n```\n\n```ply-graph\nschema()\n```\n".to_string(),
        "---\nid: x\n---\n``` ply-graph\nnot a query block\n```\n```ply-graphs\nx\n```\n".to_string(),
    ];
    for raw in texts {
        let doc = parse_document_str(Path::new("docs/x.md"), &raw).unwrap();
        let lines: Vec<&str> = doc.body.split_inclusive('\n').collect();
        let scanned: Vec<(String, usize)> = scan(&lines)
            .blocks
            .iter()
            .map(|b| (b.query.clone(), doc.body_line_offset + b.fence + 1))
            .collect();
        let parsed: Vec<(String, usize)> = doc
            .query_blocks
            .iter()
            .map(|q| (q.query.clone(), q.line))
            .collect();
        assert_eq!(scanned, parsed, "{raw}");
    }
}

#[test]
fn glob_matches_star_only() {
    assert!(glob_matches("cmd_*", "cmd_render"));
    assert!(glob_matches("*_drift", "body_drift"));
    assert!(glob_matches("a*b*c", "axxbyyc"));
    assert!(!glob_matches("a*b*c", "axxc"));
    assert!(!glob_matches("cmd_*", "run"));
    assert!(glob_matches("exact", "exact"));
    assert!(!glob_matches("exact", "exactly"));
}

#[test]
fn code_cells_escape_pipes_and_backticks() {
    assert_eq!(code("a|b"), "`a\\|b`");
    assert_eq!(code("a`b"), "``a`b``");
    assert_eq!(code("`x"), "`` `x ``");
}

/// A region is machine output, so an anchor in it would be a binding that no
/// human wrote and that the next `ply render` deletes. Anchors in an orphan
/// region still count, because its text is prose.
#[test]
fn anchors_inside_a_region_are_ignored() {
    let raw = query_doc(
        "symbols(path=src)",
        &format!("{BEGIN_MARKER}\n\n| [[sym:Billing::refund]] |\n\n{END_MARKER}\n\nAfter: [[sym:Billing::charge]].\n"),
    );
    let doc = parse_document_str(Path::new("docs/x.md"), &raw).unwrap();
    let targets: Vec<&str> = doc.anchors.iter().map(|a| a.target.as_str()).collect();
    assert_eq!(targets, vec!["Billing::charge"]);

    let orphan = ORPHAN.replace("Refunds", "[[sym:Billing::refund]]");
    let doc = parse_document_str(Path::new("docs/x.md"), &orphan).unwrap();
    assert_eq!(doc.anchors.len(), 1);
}
