use std::path::Path;

use ply_ast::SymbolIndex;

use super::*;
use crate::lock::doc_text_hash;
use crate::parser::parse_document_str;
use crate::verify::STALE_REGION;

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

fn fixture_with_docs(sources: &[(&str, &str)], docs: &[(&str, &str)]) -> Fixture {
    let mut fx = Fixture::new(sources);
    let parsed = docs
        .iter()
        .map(|(path, raw)| parse_document_str(Path::new(path), raw).unwrap())
        .collect();
    fx.kg = KnowledgeGraph::from_documents(parsed).unwrap();
    fx
}

fn view(fx: &Fixture, q: &str) -> Vec<String> {
    run_query(&parse_query(q).unwrap(), &fx.cx()).unwrap()
}

/// Members sort by name, not declaration order, so reordering columns in a
/// migration or fields in a message doesn't rewrite the inventory.
#[test]
fn schema_view_lists_members_in_name_order() {
    let fx = Fixture::new(&[
        (
            "db/billing.sql",
            "CREATE TABLE billing.invoices (\n  id bigint PRIMARY KEY,\n  amount_cents bigint NOT NULL\n);\n",
        ),
        (
            "proto/billing.proto",
            "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice {\n  string id = 1;\n  int64 amount = 2;\n}\nmessage Empty {}\nservice Billing {\n  rpc Refund(Invoice) returns (Invoice);\n  rpc Charge(Invoice) returns (Invoice);\n}\n",
        ),
        ("src/billing.rs", CODE),
    ]);
    assert_eq!(
        view(&fx, "schema()")[2..],
        [
            "| `billing::invoices` | table | `amount_cents`, `id` | `db/billing.sql` |",
            "| `billing::v1::Billing` | service | `Charge`, `Refund` | `proto/billing.proto` |",
            "| `billing::v1::Empty` | message | none | `proto/billing.proto` |",
            "| `billing::v1::Invoice` | message | `amount`, `id` | `proto/billing.proto` |",
        ]
    );
    assert_eq!(view(&fx, "schema(path=db)").len(), 3);
    let err = run_query(&parse_query("schema(path=src)").unwrap(), &fx.cx()).unwrap_err();
    assert!(err.contains("matches no SQL table"), "{err}");
}

/// A doc covers a file through a resolved symbol anchor or through a file or
/// directory anchor; both must count, and a file with neither must show.
#[test]
fn coverage_view_joins_symbol_and_file_anchors() {
    let fx = fixture_with_docs(
        &[
            ("src/billing.rs", CODE),
            ("src/other.rs", "pub fn other() {}\n"),
            ("lib/unanchored.rs", "pub fn alone() {}\n"),
        ],
        &[
            ("docs/a.md", "# A\n\n[[sym:Billing::charge]]\n"),
            ("docs/b.md", "# B\n\n[[file:src]]\n"),
            (
                "docs/c.md",
                "---\nstatus: superseded\n---\n# C\n\n[[sym:alone]]\n",
            ),
            ("docs/d.md", "# D\n\n[[sym:no_such_symbol]]\n"),
        ],
    );
    assert_eq!(
        view(&fx, "coverage()")[2..],
        [
            "| `lib/unanchored.rs` | 1 | none |",
            "| `src/billing.rs` | 4 | `docs/a`, `docs/b` |",
            "| `src/other.rs` | 1 | `docs/b` |",
            "",
            "2 of 3 files have a doc that anchors them.",
        ]
    );
}

/// A `proto` or `table` anchor resolves to a declaration in a `.proto` or
/// `.sql` file, so that file counts as anchored, as it does for `sym`.
#[test]
fn coverage_view_counts_proto_and_table_anchors() {
    let fx = fixture_with_docs(
        &[
            (
                "api/billing.proto",
                "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { int64 amount_cents = 1; }\n",
            ),
            (
                "db/schema.sql",
                "CREATE TABLE billing.invoices (amount_cents bigint);\n",
            ),
        ],
        &[
            ("docs/a.md", "# A\n\n[[proto:billing.v1.Invoice]]\n"),
            ("docs/b.md", "# B\n\n[[table:billing.invoices.amount_cents]]\n"),
        ],
    );
    assert_eq!(
        view(&fx, "coverage()")[2..],
        [
            "| `api/billing.proto` | 2 | `docs/a` |",
            "| `db/schema.sql` | 2 | `docs/b` |",
            "",
            "2 of 2 files have a doc that anchors them.",
        ]
    );
}

/// The drift view reports what `ply check` reports, so it must move with the
/// lock: drift appears when the code changes and clears after `ply ack`.
#[test]
fn drift_view_follows_the_lock() {
    let docs = [
        ("docs/a.md", "# A\n\n[[sym:Billing::charge]]\n"),
        ("docs/b.md", "# B\n\nProse only.\n"),
    ];
    let acked = fixture_with_docs(&[("src/billing.rs", CODE)], &docs);
    let lock = crate::lock::build_lock(Path::new("."), &acked.kg, &acked.syms);

    let changed = CODE.replace(
        "pub fn charge(&self) {}",
        "pub fn charge(&self) { refund() }",
    );
    let mut fx = fixture_with_docs(&[("src/billing.rs", &changed)], &docs);
    fx.lock = LockState::Loaded(lock);
    assert_eq!(
        view(&fx, "drift(path=docs)")[2..],
        [
            "| `docs/a` | doc | advisory | anchored | `W_BODY_DRIFT` |",
            "| `docs/b` | doc | advisory | prose | none |",
        ]
    );

    fx.lock = LockState::Loaded(crate::lock::build_lock(Path::new("."), &fx.kg, &fx.syms));
    assert_eq!(
        view(&fx, "drift(path=docs/a.md)")[2..],
        ["| `docs/a` | doc | advisory | anchored | none |"]
    );
    let err = run_query(&parse_query("drift(kind=invariant)").unwrap(), &fx.cx()).unwrap_err();
    assert!(err.contains("matches no doc"), "{err}");
}

/// `ply ui` shows the working tree. A committed region that is out of date
/// must show the current result and say that it is stale, or the doc view
/// contradicts the graph beside it.
#[test]
fn preview_renders_regions_from_the_working_tree_and_marks_stale_ones() {
    let fx = billing();
    let current = fx
        .render(&query_doc("symbols(path=\"src/other.rs\")", ""))
        .unwrap()
        .rendered;
    let stale_region = format!("{BEGIN_MARKER}\n\n| old |\n\n{END_MARKER}\n");
    let raw = format!(
        "{current}\n```ply-graph\nsymbols(path=\"src/billing.rs\")\n```\n\n{stale_region}\n```ply-graph\nsymbols(path=\"src/other.rs\")\n```\n"
    );
    let preview = preview_doc(Path::new("docs/view.md"), &raw, &fx.cx());
    assert!(preview.errors.is_empty(), "{:?}", preview.errors);
    let states: Vec<&RegionState> = preview.regions.iter().map(|r| &r.state).collect();
    assert_eq!(
        states,
        [
            &RegionState::Current,
            &RegionState::Stale,
            &RegionState::Missing
        ]
    );
    assert!(!preview.body.contains("| old |"), "{}", preview.body);
    assert!(preview.body.contains("`billing::Billing::charge`"));
    assert!(
        !preview.body.starts_with("---"),
        "the body has no frontmatter"
    );
    // The preview is what `ply render` writes, after the frontmatter.
    let written = fx.render(&raw).unwrap().rendered;
    assert!(written.ends_with(&preview.body));
}

/// One failing query must not hide the other views, and its region must not
/// show the last committed result as if it were current.
#[test]
fn preview_empties_a_failing_region_and_renders_the_rest() {
    let fx = billing();
    let raw = format!(
        "# Views\n\n```ply-graph\nsymbols(path=\"src/missing.rs\")\n```\n\n{BEGIN_MARKER}\n\n| `billing::gone` | fn | `src/missing.rs` |\n\n{END_MARKER}\n\n```ply-graph\nsymbols(path=\"src/other.rs\")\n```\n"
    );
    assert!(fx.render(&raw).is_err(), "ply render refuses to write");
    let preview = preview_doc(Path::new("docs/view.md"), &raw, &fx.cx());
    assert!(matches!(
        &preview.regions[0].state,
        RegionState::Failed(m) if m.contains("matches no symbols")
    ));
    assert_eq!(preview.regions[0].line, 3);
    assert_eq!(preview.regions[1].state, RegionState::Missing);
    assert!(!preview.body.contains("billing::gone"), "{}", preview.body);
    assert!(preview.body.contains("`other::other`"));
}

/// Markers that don't pair can't be matched to a query, so the doc is shown
/// as committed and the problem is reported.
#[test]
fn preview_shows_a_doc_with_unpaired_markers_as_committed() {
    let fx = billing();
    let preview = preview_doc(Path::new("docs/view.md"), ORPHAN, &fx.cx());
    assert!(preview.regions.is_empty());
    assert_eq!(preview.errors.len(), 1);
    assert!(preview.body.contains("Refunds are never automatic."));
    assert!(
        preview.body.starts_with("# Billing"),
        "the body has no frontmatter: {}",
        preview.body
    );
}

/// A doc that doesn't parse has no body to tell apart from its frontmatter,
/// so the preview holds the whole file. [`DocPreview::body`] says so, because
/// a reader that took this text for a body would show the frontmatter.
#[test]
fn preview_of_a_doc_that_does_not_parse_holds_the_whole_file() {
    let fx = billing();
    let raw = "---\nkind: [unclosed\n---\n# Views\n\n```ply-graph\nsymbols(path=\"src/billing.rs\")\n```\n";
    let preview = preview_doc(Path::new("docs/view.md"), raw, &fx.cx());
    assert_eq!(preview.body, raw);
    assert!(preview.regions.is_empty());
    assert_eq!(preview.errors.len(), 1, "{:?}", preview.errors);
    assert_eq!(preview.errors[0].line, 1);
}

/// The codes that `ply check` reports on `docs/rule.md` when the doc holds
/// `region` after `query`, and `kind` is its frontmatter kind.
fn region_codes(kind: &str, query: &str, region: &str) -> Vec<(&'static str, usize, String)> {
    let doc = format!("---\nkind: {kind}\n---\n# Rule\n\n```ply-graph\n{query}\n```\n\n{region}");
    let mut fx = fixture_with_docs(&[("src/billing.rs", CODE)], &[("docs/rule.md", &doc)]);
    fx.lock = LockState::Loaded(crate::lock::build_lock(Path::new("."), &fx.kg, &fx.syms));
    let report = crate::verify(Path::new("."), &fx.kg, &fx.syms, &fx.lock, &fx.cfg);
    report
        .diagnostics
        .into_iter()
        .map(|d| (d.code, d.line, d.message))
        .collect()
}

/// The region that `ply render` writes after `query` in `docs/rule.md`.
fn rendered_region(kind: &str, query: &str) -> String {
    let doc = format!("---\nkind: {kind}\n---\n# Rule\n\n```ply-graph\n{query}\n```\n");
    let fx = fixture_with_docs(&[("src/billing.rs", CODE)], &[("docs/rule.md", &doc)]);
    let out = render_doc(Path::new("docs/rule.md"), &doc, &fx.cx()).unwrap();
    out.rendered[out.rendered.find(BEGIN_MARKER).unwrap()..].to_string()
}

/// The intent hash of a binding doc leaves its regions out, and an agent reads
/// them as part of the rule. `ply check` is the only check that some
/// repositories run, so an edit that the hash can't see must fail it there.
/// A region whose query fails can hold any text, so it counts too. An
/// advisory doc claims no such check, so it stays with `ply render --check`.
#[test]
fn an_edited_region_fails_ply_check_only_in_a_binding_doc() {
    let query = "symbols(path=src, kind=[fn, method])";
    for kind in ["invariant", "contract"] {
        let current = rendered_region(kind, query);
        assert!(current.contains("charge"), "{current}");
        assert!(region_codes(kind, query, &current).is_empty());

        let edited = current.replace("charge", "charge_twice");
        let found = region_codes(kind, query, &edited);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].0, found[0].1), (STALE_REGION, 6));

        let found = region_codes(kind, "symbols(path=gone)", &edited);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!(found[0].0, STALE_REGION);
        assert!(found[0].2.contains("matches no symbol"), "{found:?}");

        // Nothing is hidden from the hash here, so `ply check` adds nothing.
        assert!(region_codes(kind, query, "").is_empty());
        let unrendered = format!("{current}\n```ply-graph\nsymbols(path=gone)\n```\n");
        assert!(region_codes(kind, query, &unrendered).is_empty());
    }
    let edited = rendered_region("spec", query).replace("charge", "charge_twice");
    assert!(region_codes("spec", query, &edited).is_empty());
}

/// A drift view lists what `ply check` reports, and `ply check` now runs the
/// view. The two must not call each other forever, and the view must not list
/// its own staleness: rendering it would then change the text it lists, and
/// no committed region would ever pass.
#[test]
fn a_drift_view_in_a_binding_doc_settles_after_one_render() {
    let query = "drift(path=docs)";
    let region = rendered_region("invariant", query).replace("none", "`W_BODY_DRIFT`");
    let stale = region_codes("invariant", query, &region);
    assert_eq!(stale.len(), 1, "{stale:?}");

    let doc =
        format!("---\nkind: invariant\n---\n# Rule\n\n```ply-graph\n{query}\n```\n\n{region}");
    let mut fx = fixture_with_docs(&[("src/billing.rs", CODE)], &[("docs/rule.md", &doc)]);
    fx.lock = LockState::Loaded(crate::lock::build_lock(Path::new("."), &fx.kg, &fx.syms));
    let out = render_doc(Path::new("docs/rule.md"), &doc, &fx.cx()).unwrap();
    assert!(!out.rendered.contains(STALE_REGION), "{}", out.rendered);
    let settled = &out.rendered[out.rendered.find(BEGIN_MARKER).unwrap()..];
    assert!(region_codes("invariant", query, settled).is_empty());
}
