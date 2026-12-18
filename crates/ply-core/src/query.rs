//! The answers that `ply check --json`, `ply diff --json`, and the MCP server
//! give, so that a command and the tool of the same name can't disagree.
//!
//! [`CheckOutput`] and [`DiffOutput`] wrap a report in an envelope with a
//! version and a verdict. The command prints the envelope whole. The server
//! prints a view of it: fewer diagnostics, a page of them, and no evidence,
//! unless the caller asks for more. `passed` and the counts always describe
//! the whole report, so a view can't turn a failure into a pass.
//!
//! The fields can change until the wire-seam contract of `docs/ROADMAP.md` is
//! frozen. [`SCHEMA_VERSION`] changes when a field goes away or changes its
//! meaning, and not when one is added.

use std::collections::BTreeSet;
use std::path::Path;

use anyhow::Result;
use ply_ast::SymbolIndex;
use serde::Serialize;

use crate::bundle::{omitted_line, slice_block, Printed};
use crate::config::PlyConfig;
use crate::graph::{CompiledContext, ContextSlice, KnowledgeGraph};
use crate::lock::load_lock;
use crate::parser::sha256_short;
use crate::report::{FailOn, PrReport, UnacknowledgedItem};
use crate::verify::{verify, Report, Severity};

/// The version of [`CheckOutput`] and [`DiffOutput`].
pub const SCHEMA_VERSION: u32 = 1;

/// The most items that a view lists when the caller doesn't say.
pub const DEFAULT_LIMIT: usize = 100;

/// What `ply check` reads and finds.
pub struct Checked {
    pub kg: KnowledgeGraph,
    pub syms: SymbolIndex,
    pub report: Report,
}

/// Reads the docs, the code, and the lock under `root`, and verifies every
/// anchor. `ply check` and the server's `ply_check` both start here.
///
/// # Errors
///
/// Settings, docs, or a lock that Ply can't read are errors.
pub fn check(root: &Path) -> Result<Checked> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let lock = load_lock(root)?;
    let report = verify(root, &kg, &syms, &lock, &cfg);
    Ok(Checked { kg, syms, report })
}

/// A part of a list: `limit` items after the first `offset`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Page {
    pub offset: usize,
    pub limit: usize,
}

impl Default for Page {
    fn default() -> Self {
        Self {
            offset: 0,
            limit: DEFAULT_LIMIT,
        }
    }
}

/// What a view of an envelope leaves out. The command prints no view, so its
/// output has no such field.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct View {
    /// Whether the diagnostics that one cause explains are one diagnostic,
    /// as `ply check` prints them. Only in a view of [`CheckOutput`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collapsed: Option<bool>,
    /// Whether `evidence` was built. `false` means that the list is empty
    /// because nobody asked for it. Only in a view of [`DiffOutput`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_evidence: Option<bool>,
    /// The least severe item that the view lists.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_severity: Option<Severity>,
    pub offset: usize,
    pub limit: usize,
    /// The items that pass `min_severity`, before the page is cut.
    pub matched: usize,
    /// The items in the list. Fewer than `matched` means that there is
    /// another page.
    pub returned: usize,
}

/// Keeps the items that are at least as severe as `min`, and then the page.
/// Returns how many items passed `min`.
fn cut<T>(
    items: &mut Vec<T>,
    severity: impl Fn(&T) -> Severity,
    min: Option<Severity>,
    page: Page,
) -> usize {
    // `Severity` orders the most severe first.
    items.retain(|item| min.is_none_or(|min| severity(item) <= min));
    let matched = items.len();
    items.drain(..page.offset.min(matched));
    items.truncate(page.limit);
    matched
}

/// How the server shows a [`CheckOutput`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CheckView {
    pub collapsed: bool,
    pub min_severity: Option<Severity>,
    pub page: Page,
}

impl Default for CheckView {
    fn default() -> Self {
        Self {
            collapsed: true,
            min_severity: None,
            page: Page::default(),
        }
    }
}

/// The verdict of `ply check` and its report.
#[derive(Debug, Clone, Serialize)]
pub struct CheckOutput {
    pub schema_version: u32,
    /// Whether the check passes: it has no error, and under `strict` no
    /// warning. A view doesn't change it.
    pub passed: bool,
    /// Whether warnings fail the check.
    pub strict: bool,
    #[serde(flatten)]
    pub report: Report,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<View>,
}

impl CheckOutput {
    pub fn new(report: Report, strict: bool) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            passed: report.passes(strict),
            strict,
            report,
            view: None,
        }
    }

    /// The same verdict with the diagnostics that `view` selects.
    #[must_use]
    pub fn viewed(mut self, view: CheckView) -> Self {
        if view.collapsed {
            self.report.diagnostics = self.report.collapsed();
        }
        let matched = cut(
            &mut self.report.diagnostics,
            |d| d.severity,
            view.min_severity,
            view.page,
        );
        self.view = Some(View {
            collapsed: Some(view.collapsed),
            include_evidence: None,
            min_severity: view.min_severity,
            offset: view.page.offset,
            limit: view.page.limit,
            matched,
            returned: self.report.diagnostics.len(),
        });
        self
    }
}

/// How the server shows a [`DiffOutput`]. `include_evidence` records whether
/// the report was built with evidence, which the caller of
/// [`DiffOutput::viewed`] decided before it built the report.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DiffView {
    pub include_evidence: bool,
    pub min_severity: Option<Severity>,
    pub page: Page,
}

/// The name of a gate, as `--fail-on` spells it.
pub fn fail_on_name(fail_on: FailOn) -> &'static str {
    match fail_on {
        FailOn::None => "none",
        FailOn::Errors => "errors",
        FailOn::Binding => "binding",
        FailOn::Strict => "strict",
    }
}

/// The verdict of `ply diff <base>` and its report.
#[derive(Debug, Clone, Serialize)]
pub struct DiffOutput {
    pub schema_version: u32,
    /// Whether the report passes the gate in `fail_on`. With `none`, every
    /// report passes, so read `counts` too. A view doesn't change it.
    pub passed: bool,
    /// The gate: `none`, `errors`, `binding`, or `strict`.
    pub fail_on: &'static str,
    #[serde(flatten)]
    pub report: PrReport,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub view: Option<View>,
}

impl DiffOutput {
    pub fn new(report: PrReport, fail_on: FailOn) -> Self {
        Self {
            schema_version: SCHEMA_VERSION,
            passed: report.passes(fail_on),
            fail_on: fail_on_name(fail_on),
            report,
            view: None,
        }
    }

    /// The same verdict with the unacknowledged items that `view` selects,
    /// and the evidence for them.
    ///
    /// Evidence is the longest part of a report, so it follows the page: the
    /// evidence for an item comes with the item. Evidence that pairs with no
    /// unacknowledged item, such as that of an acknowledged change, comes
    /// with the first page. A view that shows every item shows every piece.
    #[must_use]
    pub fn viewed(mut self, view: DiffView) -> Self {
        let anchors = |items: &[UnacknowledgedItem]| -> BTreeSet<(String, String)> {
            (items.iter())
                .filter_map(|item| Some((item.doc.clone()?, item.anchor.clone()?)))
                .collect()
        };
        let all = anchors(&self.report.unacknowledged);
        let matched = cut(
            &mut self.report.unacknowledged,
            |item| item.severity,
            view.min_severity,
            view.page,
        );
        let shown = anchors(&self.report.unacknowledged);
        self.report.evidence.retain(|evidence| {
            let anchor = (evidence.doc.clone(), evidence.anchor.clone());
            if all.contains(&anchor) {
                shown.contains(&anchor)
            } else {
                view.page.offset == 0
            }
        });
        self.view = Some(View {
            collapsed: None,
            include_evidence: Some(view.include_evidence),
            min_severity: view.min_severity,
            offset: view.page.offset,
            limit: view.page.limit,
            matched,
            returned: self.report.unacknowledged.len(),
        });
        self
    }
}

/// One doc of a bundle, and the hash of its text there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DocHash {
    pub path: String,
    pub hash: String,
    /// Whether the bundle leaves the text out because the caller has it.
    pub left_out: bool,
}

/// The hash of a doc's text in a bundle. A partial doc holds other sections
/// for other files, so its hash differs from one bundle to another.
fn doc_hash(slice: &ContextSlice) -> String {
    sha256_short(&format!("{}\0{}", slice.path, slice.body))
}

/// Takes the text of each doc whose hash is in `seen` out of `compiled`, and
/// returns the hash of every doc there.
///
/// A caller that keeps the hashes from one bundle and passes them with its
/// next request gets each doc's text once, and the server keeps no state.
/// The doc's header stays, because it says that the doc governs the files. A
/// doc that changed has another hash, so its new text is delivered, and a doc
/// that is shorter than the note in its place is delivered again.
///
/// The budget was spent before this runs: text that is left out doesn't make
/// room for a doc that didn't fit.
pub fn leave_out_seen(compiled: &mut CompiledContext, seen: &[String]) -> Vec<DocHash> {
    let seen: BTreeSet<&str> = seen.iter().map(String::as_str).collect();
    let mut hashes = Vec::with_capacity(compiled.slices.len());
    for slice in &mut compiled.slices {
        let hash = doc_hash(slice);
        let note =
            format!("The text is the one with hash `{hash}`, which you have. It's left out.");
        // A doc that is shorter than the note is cheaper to send again.
        let left_out = seen.contains(hash.as_str()) && slice.body.len() > note.len();
        if left_out {
            slice.approx_tokens = (note.len() / 4).max(1);
            slice.body = note;
        }
        hashes.push(DocHash {
            path: slice.path.clone(),
            hash,
            left_out,
        });
    }
    if hashes.iter().any(|doc| doc.left_out) {
        let printed = Printed {
            blocks: compiled.slices.iter().map(|s| slice_block(s).len()).sum(),
            partial: compiled.slices.iter().any(|s| s.partial),
            omitted: compiled.omitted.iter().map(|d| omitted_line(d).len()).sum(),
        };
        compiled.measure(printed);
    }
    hashes
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use super::*;
    use crate::graph::Coverage;
    use crate::lock::LockDiff;
    use crate::model::{Authority, DocKind, DocStatus, Evidence};
    use crate::report::{DriftEvidence, DriftStatus, PrReportCounts};
    use crate::verify::{Diagnostic, HASH_RULES_CHANGED};

    fn diagnostic(severity: Severity, code: &'static str) -> Diagnostic {
        Diagnostic {
            severity,
            code,
            message: format!("{code} message"),
            path: "docs/a.md".to_string(),
            line: 1,
            help: None,
            doc: Some("inv/a".to_string()),
            anchor: Some("sym:a".to_string()),
        }
    }

    fn report(diagnostics: Vec<Diagnostic>) -> Report {
        Report {
            diagnostics,
            ..Report::default()
        }
    }

    fn json(value: &impl Serialize) -> serde_json::Value {
        serde_json::to_value(value).unwrap()
    }

    /// Scripts and the eval's graders read `diagnostics` and the counts at the
    /// top of `ply check --json`. The envelope adds fields there and moves
    /// none, so they keep working, and the command's output has no `view`.
    #[test]
    fn the_check_envelope_adds_a_version_and_a_verdict_to_the_report() {
        let plain = report(vec![diagnostic(Severity::Warning, "W_BODY_DRIFT")]);
        let before = json(&plain);
        let after = json(&CheckOutput::new(plain, true));
        let mut expected = before.as_object().unwrap().clone();
        expected.insert("schema_version".to_string(), SCHEMA_VERSION.into());
        expected.insert("passed".to_string(), false.into());
        expected.insert("strict".to_string(), true.into());
        assert_eq!(after, serde_json::Value::Object(expected));
    }

    /// An agent that asks only for errors must still learn that the strict
    /// check fails on a warning. If the verdict followed the view, a filter
    /// would turn a failing check into a passing one.
    #[test]
    fn a_view_of_a_check_keeps_the_verdict_of_the_whole_report() {
        let warnings = report(vec![
            diagnostic(Severity::Warning, "W_BODY_DRIFT"),
            diagnostic(Severity::Note, "N_UNVERIFIED_ANCHOR"),
        ]);
        let viewed = CheckOutput::new(warnings, true).viewed(CheckView {
            min_severity: Some(Severity::Error),
            ..CheckView::default()
        });
        assert!(viewed.report.diagnostics.is_empty());
        assert!(!viewed.passed);
        let view = viewed.view.unwrap();
        assert_eq!((view.matched, view.returned), (0, 0));
    }

    /// `min_severity` names the least severe item to list, so `warning`
    /// keeps errors and warnings. A page says how many items matched, so the
    /// caller knows that there is more to ask for.
    #[test]
    fn a_view_of_a_check_filters_by_severity_and_then_cuts_the_page() {
        let mixed = report(vec![
            diagnostic(Severity::Note, "N_ONE"),
            diagnostic(Severity::Error, "E_TWO"),
            diagnostic(Severity::Warning, "W_THREE"),
            diagnostic(Severity::Error, "E_FOUR"),
        ]);
        let codes = |min, offset, limit| {
            let out = CheckOutput::new(mixed.clone(), false).viewed(CheckView {
                collapsed: false,
                min_severity: min,
                page: Page { offset, limit },
            });
            let view = out.view.unwrap();
            let codes: Vec<&str> = out.report.diagnostics.iter().map(|d| d.code).collect();
            (codes, view.matched, view.returned)
        };
        assert_eq!(
            codes(Some(Severity::Warning), 0, 10),
            (vec!["E_TWO", "W_THREE", "E_FOUR"], 3, 3)
        );
        assert_eq!(
            codes(Some(Severity::Warning), 1, 1),
            (vec!["W_THREE"], 3, 1)
        );
        assert_eq!(codes(None, 3, 10), (vec!["E_FOUR"], 4, 1));
        assert_eq!(codes(None, 9, 10), (vec![], 4, 0));
    }

    /// One upgrade of Ply can leave hundreds of records with the same
    /// question. The server's default shows them as `ply check` prints them,
    /// as one, and `collapsed: false` lists each, as `--json` does.
    #[test]
    fn a_collapsed_view_shows_one_diagnostic_for_one_cause() {
        let upgraded = report(vec![
            diagnostic(Severity::Warning, HASH_RULES_CHANGED),
            diagnostic(Severity::Warning, HASH_RULES_CHANGED),
            diagnostic(Severity::Warning, "W_BODY_DRIFT"),
        ]);
        let count = |collapsed| {
            let view = CheckView {
                collapsed,
                ..CheckView::default()
            };
            let out = CheckOutput::new(upgraded.clone(), false).viewed(view);
            out.report.diagnostics.len()
        };
        assert_eq!((count(true), count(false)), (2, 3));
    }

    fn item(severity: Severity, code: &'static str) -> UnacknowledgedItem {
        UnacknowledgedItem {
            severity,
            code,
            doc: None,
            is_binding: false,
            anchor: None,
            path: "docs/a.md".to_string(),
            line: 1,
            message: String::new(),
            help: None,
        }
    }

    fn pr_report(unacknowledged: Vec<UnacknowledgedItem>) -> PrReport {
        PrReport {
            base: "main".to_string(),
            counts: PrReportCounts {
                unacknowledged: unacknowledged.len(),
                ..PrReportCounts::default()
            },
            unacknowledged,
            acknowledged: LockDiff::default(),
            binding_added: Vec::new(),
            binding_removed: Vec::new(),
            binding_evidence: BTreeMap::new(),
            evidence: Vec::new(),
            rule_edits: Vec::new(),
            retired: Vec::new(),
            retired_unknown: None,
            changed_files: None,
        }
    }

    /// The gate and the counts describe the change, not the page. A caller
    /// that pages through the items, or filters them, must get the same
    /// verdict on every page.
    #[test]
    fn a_view_of_a_diff_keeps_the_gate_and_the_counts() {
        let drifted = pr_report(vec![
            item(Severity::Warning, "W_BODY_DRIFT"),
            item(Severity::Error, "E_SIGNATURE_DRIFT"),
        ]);
        let whole = DiffOutput::new(drifted, FailOn::Errors);
        assert_eq!((whole.passed, whole.fail_on), (false, "errors"));

        let viewed = whole.viewed(DiffView {
            include_evidence: false,
            min_severity: Some(Severity::Error),
            page: Page {
                offset: 1,
                limit: 5,
            },
        });
        assert!(viewed.report.unacknowledged.is_empty());
        assert!(!viewed.passed);
        assert_eq!(viewed.report.counts.unacknowledged, 2);
        let view = viewed.view.unwrap();
        assert_eq!(
            (view.matched, view.returned, view.include_evidence),
            (1, 0, Some(false))
        );
    }

    /// Evidence is the longest part of a diff report. If a page of one item
    /// came with the evidence for every item, `limit` wouldn't bound the
    /// answer, and each page would repeat all of it.
    #[test]
    fn the_evidence_of_a_diff_follows_the_page() {
        let on = |anchor: &str, severity| UnacknowledgedItem {
            doc: Some("inv/fee".to_string()),
            anchor: Some(anchor.to_string()),
            ..item(severity, "W_BODY_DRIFT")
        };
        let evidence = |anchor: &str, status| DriftEvidence {
            doc: "inv/fee".to_string(),
            doc_path: "docs/fee.md".to_string(),
            is_binding: true,
            anchor: anchor.to_string(),
            status,
            kind: "body".to_string(),
            section_heading: None,
            section_text: String::new(),
            symbol_diff: None,
        };
        let mut report = pr_report(vec![
            on("sym:a", Severity::Error),
            on("sym:b", Severity::Warning),
        ]);
        report.evidence = vec![
            evidence("sym:a", DriftStatus::Unacknowledged),
            evidence("sym:b", DriftStatus::Unacknowledged),
            evidence("sym:c", DriftStatus::Acknowledged),
        ];
        let page = |offset, limit| -> Vec<String> {
            let view = DiffView {
                include_evidence: true,
                min_severity: None,
                page: Page { offset, limit },
            };
            let viewed = DiffOutput::new(report.clone(), FailOn::None).viewed(view);
            (viewed.report.evidence.iter())
                .map(|evidence| evidence.anchor.clone())
                .collect()
        };
        assert_eq!(page(0, 1), ["sym:a", "sym:c"]);
        assert_eq!(page(1, 1), ["sym:b"]);
        // A view of every item is what the command prints.
        assert_eq!(page(0, 10), ["sym:a", "sym:b", "sym:c"]);
        assert_eq!(page(2, 10), Vec::<String>::new());
    }

    /// With the default gate every report passes, so the envelope names the
    /// gate. A reader that sees only `passed: true` would take drift for none.
    #[test]
    fn a_diff_envelope_names_the_gate_that_it_passed() {
        let drifted = pr_report(vec![item(Severity::Error, "E_SIGNATURE_DRIFT")]);
        let out = json(&DiffOutput::new(drifted, FailOn::None));
        assert_eq!(out["passed"], true);
        assert_eq!(out["fail_on"], "none");
        assert_eq!(out["schema_version"], SCHEMA_VERSION);
        assert_eq!(out["counts"]["unacknowledged"], 1);
        assert!(out.get("view").is_none());
    }

    fn slice(path: &str, body: &str) -> ContextSlice {
        ContextSlice {
            doc_id: path.to_string(),
            path: path.to_string(),
            title: "T".to_string(),
            kind: DocKind::Invariant,
            status: DocStatus::Active,
            current: true,
            authority: Authority::Binding,
            editable_by_agent: false,
            evidence: Evidence::Anchored,
            reason: String::new(),
            relevance: Vec::new(),
            approx_tokens: body.len() / 4,
            body: body.to_string(),
            partial: false,
            doc_tokens: body.len() / 4,
            sections: Vec::new(),
            dropped_sections: Vec::new(),
        }
    }

    fn bundle(slices: Vec<ContextSlice>) -> CompiledContext {
        let mut compiled = CompiledContext {
            target_paths: vec!["src/a.rs".to_string()],
            token_budget: 6000,
            tokens_used: 0,
            over_budget: false,
            naive_repo_doc_tokens: 0,
            pruned_inactive_docs: 0,
            excluded_docs: 0,
            selected_change: None,
            coverage: Coverage {
                targets: Vec::new(),
                current_docs: slices.len(),
                unlinked_docs: 0,
            },
            slices,
            omitted: Vec::new(),
        };
        compiled.tokens_used = compiled.markdown().len() / 4;
        compiled
    }

    /// An agent that edits three files of one module gets the module's rule
    /// three times. With the hash of the first bundle it gets the text once,
    /// and still sees that the rule governs each file. A rule that changed
    /// in between must arrive again, or the agent would follow the old text.
    #[test]
    fn a_doc_that_the_caller_has_is_left_out_until_its_text_changes() {
        let rule = "# Rule\n\nThe fee is flat, and nothing may change it. A refund returns it in \
            full, and a partial refund returns the same share of it.";
        let other = "# Other\n\nRefunds return the fee.";
        let fresh = || {
            bundle(vec![
                slice("docs/rule.md", rule),
                slice("docs/other.md", other),
            ])
        };

        let mut first = fresh();
        let hashes = leave_out_seen(&mut first, &[]);
        assert!(hashes.iter().all(|doc| !doc.left_out));
        assert_eq!(first.markdown(), fresh().markdown());

        let mut second = fresh();
        let again = leave_out_seen(&mut second, &[hashes[0].hash.clone()]);
        let text = second.markdown();
        assert!(!text.contains("The fee is flat"), "{text}");
        assert!(
            text.contains("`docs/rule.md`") && text.contains("Binding"),
            "{text}"
        );
        assert!(text.contains("Refunds return the fee"), "{text}");
        assert_eq!(again[0].hash, hashes[0].hash);
        assert_eq!((again[0].left_out, again[1].left_out), (true, false));
        // The first line states the size of what is printed, and so does the
        // doc's own count, which `format: json` shows.
        assert_eq!(second.tokens_used, text.len() / 4);
        assert!(second.tokens_used < first.tokens_used);
        let left_out = &second.slices[0];
        assert_eq!(left_out.approx_tokens, left_out.body.len() / 4);

        let mut edited = bundle(vec![slice("docs/rule.md", &rule.replace("flat", "2%"))]);
        let changed = leave_out_seen(&mut edited, &[hashes[0].hash.clone()]);
        assert!(!changed[0].left_out);
        assert!(edited.markdown().contains("The fee is 2%"));

        // The note that replaces a text is longer than this doc.
        let mut short = fresh();
        let kept = leave_out_seen(&mut short, &[hashes[1].hash.clone()]);
        assert!(!kept[1].left_out);
        assert!(short.markdown().contains("Refunds return the fee"));
    }

    /// Two docs with the same text are two docs. The hash of one must not
    /// leave out the other, whose header may name another authority.
    #[test]
    fn the_hash_of_one_doc_does_not_leave_out_another_with_the_same_text() {
        let text = "# Same\n\n".to_string() + &"The same rule. ".repeat(8);
        let mut compiled = bundle(vec![slice("docs/a.md", &text), slice("docs/b.md", &text)]);
        let first = doc_hash(&compiled.slices[0]);
        let hashes = leave_out_seen(&mut compiled, &[first]);
        assert_eq!((hashes[0].left_out, hashes[1].left_out), (true, false));
    }
}
