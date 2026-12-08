//! Pull request review report: combines unacknowledged drift from [`crate::verify()`]
//! with acknowledged ledger changes from [`crate::diff_locks`], renders a single
//! Markdown comment body, and pairs drifted anchors with doc prose and symbol diffs.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::Serialize;

use crate::graph::KnowledgeGraph;
use crate::lock::LockDiff;
use crate::model::{Anchor, Document};
use crate::verify::{Report, Severity};

/// Summary counts shown on the first line of the pull request report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PrReportCounts {
    pub unacknowledged: usize,
    pub acknowledgments: usize,
    pub drift_acknowledged: usize,
    pub binding_added: usize,
    pub binding_removed: usize,
}

/// One unacknowledged finding reported by [`crate::verify()`] on the head commit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UnacknowledgedItem {
    pub severity: Severity,
    pub code: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    pub is_binding: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
    pub path: String,
    pub line: usize,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub help: Option<String>,
}

/// Whether a drifted anchor is still unacknowledged or was accepted via `ply ack`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum DriftStatus {
    Unacknowledged,
    Acknowledged,
}

/// Paired evidence for one drifted anchor: the prose of the section holding the
/// anchor and the unified diff of the anchored symbol or file between base and head.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DriftEvidence {
    pub doc: String,
    pub doc_path: String,
    pub is_binding: bool,
    pub anchor: String,
    pub status: DriftStatus,
    pub kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub section_heading: Option<String>,
    pub section_text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub symbol_diff: Option<String>,
}

/// Combined pull request report for `ply diff <base>`.
#[derive(Debug, Clone, Serialize)]
pub struct PrReport {
    pub base: String,
    pub counts: PrReportCounts,
    pub unacknowledged: Vec<UnacknowledgedItem>,
    pub acknowledged: LockDiff,
    pub binding_added: Vec<String>,
    pub binding_removed: Vec<String>,
    pub evidence: Vec<DriftEvidence>,
}

impl PrReport {
    /// True when the change neither left unacknowledged drift nor altered the
    /// lock ledger or set of binding docs.
    pub fn is_clean(&self) -> bool {
        self.unacknowledged.is_empty()
            && self.acknowledged.is_empty()
            && self.binding_added.is_empty()
            && self.binding_removed.is_empty()
    }
}

/// Assembles a [`PrReport`] from the head verification report, the lock diff
/// against `base`, the set of binding doc IDs recorded at `base`, and paired
/// drift evidence.
pub fn build_pr_report(
    base: &str,
    kg: &KnowledgeGraph,
    verify_report: &Report,
    lock_diff: LockDiff,
    base_binding_docs: &BTreeSet<String>,
    evidence: Vec<DriftEvidence>,
) -> PrReport {
    let mut unacknowledged: Vec<UnacknowledgedItem> = verify_report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.severity, Severity::Error | Severity::Warning))
        .map(|d| {
            let is_binding = d.doc.as_deref().is_some_and(|id| {
                kg.docs
                    .get(id)
                    .map_or_else(|| base_binding_docs.contains(id), Document::is_binding)
            });
            UnacknowledgedItem {
                severity: d.severity,
                code: d.code,
                doc: d.doc.clone(),
                is_binding,
                anchor: d.anchor.clone(),
                path: d.path.clone(),
                line: d.line,
                message: d.message.clone(),
                help: d.help.clone(),
            }
        })
        .collect();

    // Put binding docs first, then errors before warnings, then deterministic order.
    unacknowledged.sort_by(|a, b| {
        b.is_binding
            .cmp(&a.is_binding)
            .then_with(|| severity_rank(a.severity).cmp(&severity_rank(b.severity)))
            .then_with(|| a.path.cmp(&b.path))
            .then_with(|| a.line.cmp(&b.line))
            .then_with(|| a.code.cmp(b.code))
    });

    let mut binding_added: Vec<String> = verify_report
        .binding_docs
        .keys()
        .filter(|id| !base_binding_docs.contains(*id))
        .cloned()
        .collect();
    binding_added.sort();

    let mut binding_removed: Vec<String> = base_binding_docs
        .iter()
        .filter(|id| !verify_report.binding_docs.contains_key(*id))
        .cloned()
        .collect();
    binding_removed.sort();

    let drift_acknowledged = lock_diff.reacked.len() + lock_diff.files_reacked.len();
    let acknowledgments = lock_diff.intent_changed.len()
        + drift_acknowledged
        + lock_diff.anchors_added.len()
        + lock_diff.anchors_removed.len();

    let counts = PrReportCounts {
        unacknowledged: unacknowledged.len(),
        acknowledgments,
        drift_acknowledged,
        binding_added: binding_added.len(),
        binding_removed: binding_removed.len(),
    };

    PrReport {
        base: base.to_string(),
        counts,
        unacknowledged,
        acknowledged: lock_diff,
        binding_added,
        binding_removed,
        evidence,
    }
}

fn severity_rank(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 0,
        Severity::Warning => 1,
        Severity::Note => 2,
    }
}

fn plural(n: usize, singular: &str, plural: &str) -> String {
    if n == 1 {
        format!("1 {singular}")
    } else {
        format!("{n} {plural}")
    }
}

/// Renders a [`PrReport`] as a single Markdown pull request comment body.
///
/// When nothing was touched, the output is a single line. Otherwise, the first
/// line gives the counts and is followed by up to three sections in order:
/// `Unacknowledged`, `Acknowledged in this change`, and `Binding docs added or removed`.
pub fn render_pr_markdown(report: &PrReport, kg: &KnowledgeGraph) -> String {
    if report.is_clean() {
        return format!(
            "Ply (`{}`): no binding docs or anchored symbols were touched (0 unacknowledged, 0 acknowledgments).",
            report.base
        );
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "Ply (`{}`): **{} unacknowledged**, **{}** ({} drift), **{} binding added**, **{} binding removed**.",
        report.base,
        report.counts.unacknowledged,
        plural(
            report.counts.acknowledgments,
            "acknowledgment",
            "acknowledgments"
        ),
        report.counts.drift_acknowledged,
        report.counts.binding_added,
        report.counts.binding_removed,
    );

    let binding_tag = |doc: &str| match kg.docs.get(doc) {
        Some(d) if d.is_binding() => " `[binding]`",
        _ => "",
    };

    if !report.unacknowledged.is_empty() {
        out.push_str("\n### Unacknowledged\n\n");
        for item in &report.unacknowledged {
            let sev = match item.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Note => "note",
            };
            let tag = if item.is_binding { " `[binding]`" } else { "" };
            let loc = if item.line > 0 {
                format!("`{}:{}`", item.path, item.line)
            } else {
                format!("`{}`", item.path)
            };
            let _ = match (&item.doc, &item.anchor) {
                (Some(doc), Some(anchor)) => writeln!(
                    out,
                    "- **{sev}** `{}`: `{doc}` <-> `{anchor}`{tag} ({loc}) — {}",
                    item.code, item.message
                ),
                (Some(doc), None) => writeln!(
                    out,
                    "- **{sev}** `{}`: `{doc}`{tag} ({loc}) — {}",
                    item.code, item.message
                ),
                _ => writeln!(
                    out,
                    "- **{sev}** `{}` ({loc}) — {}",
                    item.code, item.message
                ),
            };
        }
    }

    let has_ack_section = !report.acknowledged.intent_changed.is_empty()
        || !report.acknowledged.reacked.is_empty()
        || !report.acknowledged.files_reacked.is_empty()
        || !report.acknowledged.anchors_added.is_empty()
        || !report.acknowledged.anchors_removed.is_empty();

    if has_ack_section {
        out.push_str("\n### Acknowledged in this change\n\n");
        for doc in &report.acknowledged.intent_changed {
            let _ = writeln!(out, "- **binding doc edited**: `{doc}` `[binding]`");
        }
        for r in &report.acknowledged.reacked {
            let what = match (r.signature_changed, r.body_changed) {
                (true, true) => "signature and body changed",
                (true, false) => "signature changed",
                (false, true) => "body changed",
                (false, false) => "moved, code identical",
            };
            let _ = writeln!(
                out,
                "- **drift acknowledged**: `{}` <-> `{}` ({what}){}",
                r.doc,
                r.anchor,
                binding_tag(&r.doc)
            );
        }
        for (doc, anchor) in &report.acknowledged.files_reacked {
            let _ = writeln!(
                out,
                "- **drift acknowledged**: `{doc}` <-> `{anchor}` (file content changed){}",
                binding_tag(doc)
            );
        }
        for (doc, anchor) in &report.acknowledged.anchors_added {
            let _ = writeln!(
                out,
                "- **anchor added**: `{doc}` <-> `{anchor}`{}",
                binding_tag(doc)
            );
        }
        for (doc, anchor) in &report.acknowledged.anchors_removed {
            let _ = writeln!(
                out,
                "- **anchor removed**: `{doc}` <-> `{anchor}`{}",
                binding_tag(doc)
            );
        }
    }

    if !report.binding_added.is_empty() || !report.binding_removed.is_empty() {
        out.push_str("\n### Binding docs added or removed\n\n");
        for doc in &report.binding_added {
            let _ = writeln!(out, "- **added**: `{doc}`");
        }
        for doc in &report.binding_removed {
            let _ = writeln!(out, "- **removed or downgraded**: `{doc}`");
        }
    }

    out.trim_end().to_string()
}

/// Extracts the Markdown section of `doc` that holds `anchor`.
///
/// If the anchor lives under a `#`/`##`/`###` heading, returns that heading and
/// the lines up to the next heading of the same or higher level. Otherwise
/// returns the document body.
pub fn extract_doc_section(doc: &Document, anchor: &Anchor) -> (Option<String>, String) {
    let Some(target_heading) = anchor.section.as_deref() else {
        return (None, doc.body.trim().to_string());
    };
    let target_level = heading_level(target_heading).unwrap_or(1);

    let lines: Vec<&str> = doc.body.lines().collect();
    let mut sections: Vec<String> = Vec::new();
    let mut in_fence = false;
    let mut idx = 0;

    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            idx += 1;
            continue;
        }
        if !in_fence && trimmed == target_heading {
            let start = idx;
            idx += 1;
            let mut inner_fence = false;
            while idx < lines.len() {
                let t = lines[idx].trim();
                if t.starts_with("```") {
                    inner_fence = !inner_fence;
                } else if !inner_fence {
                    if let Some(level) = heading_level(t) {
                        if level <= target_level {
                            break;
                        }
                    }
                }
                idx += 1;
            }
            sections.push(lines[start..idx].join("\n").trim().to_string());
            continue;
        }
        idx += 1;
    }

    let needle = format!("[[{}]]", anchor.raw);
    let chosen = sections
        .iter()
        .find(|s| s.contains(&needle))
        .or_else(|| sections.first())
        .cloned()
        .unwrap_or_else(|| doc.body.trim().to_string());

    (Some(target_heading.to_string()), chosen)
}

fn heading_level(trimmed: &str) -> Option<usize> {
    if trimmed.starts_with("# ") {
        Some(1)
    } else if trimmed.starts_with("## ") {
        Some(2)
    } else if trimmed.starts_with("### ") {
        Some(3)
    } else {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EditOp<'a> {
    Context(&'a str),
    Delete(&'a str),
    Insert(&'a str),
}

/// Computes a standard unified diff between `old_text` (starting at 1-based line
/// `old_start`) and `new_text` (starting at 1-based line `new_start`).
///
/// Returns `None` when the texts are identical.
pub fn unified_diff(
    path: &str,
    old_start: usize,
    old_text: &str,
    new_start: usize,
    new_text: &str,
) -> Option<String> {
    if old_text == new_text {
        return None;
    }

    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    let ops = diff_lines(&old_lines, &new_lines);
    if !ops
        .iter()
        .any(|op| matches!(op, EditOp::Delete(_) | EditOp::Insert(_)))
    {
        return None;
    }

    const CONTEXT: usize = 3;
    let changed: Vec<usize> = ops
        .iter()
        .enumerate()
        .filter_map(|(i, op)| (!matches!(op, EditOp::Context(_))).then_some(i))
        .collect();

    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for idx in changed {
        let start = idx.saturating_sub(CONTEXT);
        let end = (idx + CONTEXT + 1).min(ops.len());
        if let Some(last) = ranges.last_mut() {
            if start <= last.1 {
                last.1 = end;
                continue;
            }
        }
        ranges.push((start, end));
    }

    let mut out = String::new();
    let _ = writeln!(out, "--- a/{path}");
    let _ = writeln!(out, "+++ b/{path}");

    // Track 1-based old/new line numbers before each op.
    let mut old_line_at = Vec::with_capacity(ops.len() + 1);
    let mut new_line_at = Vec::with_capacity(ops.len() + 1);
    let mut cur_old = old_start.max(1);
    let mut cur_new = new_start.max(1);
    for op in &ops {
        old_line_at.push(cur_old);
        new_line_at.push(cur_new);
        match op {
            EditOp::Context(_) => {
                cur_old += 1;
                cur_new += 1;
            }
            EditOp::Delete(_) => cur_old += 1,
            EditOp::Insert(_) => cur_new += 1,
        }
    }
    old_line_at.push(cur_old);
    new_line_at.push(cur_new);

    for (start, end) in ranges {
        let hunk = &ops[start..end];
        let old_count = hunk
            .iter()
            .filter(|op| matches!(op, EditOp::Context(_) | EditOp::Delete(_)))
            .count();
        let new_count = hunk
            .iter()
            .filter(|op| matches!(op, EditOp::Context(_) | EditOp::Insert(_)))
            .count();
        let hunk_old_start = if old_count == 0 {
            old_line_at[start].saturating_sub(1)
        } else {
            old_line_at[start]
        };
        let hunk_new_start = if new_count == 0 {
            new_line_at[start].saturating_sub(1)
        } else {
            new_line_at[start]
        };
        let _ = writeln!(
            out,
            "@@ -{hunk_old_start},{old_count} +{hunk_new_start},{new_count} @@"
        );
        for op in hunk {
            match op {
                EditOp::Context(line) => {
                    let _ = writeln!(out, " {line}");
                }
                EditOp::Delete(line) => {
                    let _ = writeln!(out, "-{line}");
                }
                EditOp::Insert(line) => {
                    let _ = writeln!(out, "+{line}");
                }
            }
        }
    }

    Some(out.trim_end().to_string())
}

fn diff_lines<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<EditOp<'a>> {
    // Strip common prefix and suffix before running DP to keep memory tiny.
    let prefix = old
        .iter()
        .zip(new.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let old_rem = &old[prefix..];
    let new_rem = &new[prefix..];
    let suffix = old_rem
        .iter()
        .rev()
        .zip(new_rem.iter().rev())
        .take_while(|(a, b)| a == b)
        .count();

    let old_mid = &old_rem[..old_rem.len() - suffix];
    let new_mid = &new_rem[..new_rem.len() - suffix];

    let mut ops = Vec::with_capacity(old.len() + new.len());
    for line in &old[..prefix] {
        ops.push(EditOp::Context(line));
    }

    // Bound DP table size for very large files; fall back to delete-then-insert.
    if old_mid.len().saturating_mul(new_mid.len()) > 2_000_000 {
        for line in old_mid {
            ops.push(EditOp::Delete(line));
        }
        for line in new_mid {
            ops.push(EditOp::Insert(line));
        }
    } else {
        let rows = old_mid.len() + 1;
        let cols = new_mid.len() + 1;
        let mut dp = vec![0u32; rows * cols];
        for i in (0..old_mid.len()).rev() {
            for j in (0..new_mid.len()).rev() {
                dp[i * cols + j] = if old_mid[i] == new_mid[j] {
                    dp[(i + 1) * cols + (j + 1)] + 1
                } else {
                    dp[(i + 1) * cols + j].max(dp[i * cols + (j + 1)])
                };
            }
        }

        let mut i = 0;
        let mut j = 0;
        while i < old_mid.len() && j < new_mid.len() {
            if old_mid[i] == new_mid[j] {
                ops.push(EditOp::Context(old_mid[i]));
                i += 1;
                j += 1;
            } else if dp[(i + 1) * cols + j] >= dp[i * cols + (j + 1)] {
                ops.push(EditOp::Delete(old_mid[i]));
                i += 1;
            } else {
                ops.push(EditOp::Insert(new_mid[j]));
                j += 1;
            }
        }
        while i < old_mid.len() {
            ops.push(EditOp::Delete(old_mid[i]));
            i += 1;
        }
        while j < new_mid.len() {
            ops.push(EditOp::Insert(new_mid[j]));
            j += 1;
        }
    }

    for line in &old_rem[old_rem.len() - suffix..] {
        ops.push(EditOp::Context(line));
    }

    ops
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::lock::Reack;
    use crate::parser::parse_document_str;
    use crate::verify::Diagnostic;

    #[test]
    fn clean_report_renders_in_one_line() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let report = build_pr_report(
            "origin/main",
            &kg,
            &Report::default(),
            LockDiff::default(),
            &BTreeSet::new(),
            Vec::new(),
        );
        assert!(report.is_clean());
        let md = render_pr_markdown(&report, &kg);
        assert_eq!(
            md.lines().count(),
            1,
            "clean report must be one line:\n{md}"
        );
        assert!(md.contains("no binding docs or anchored symbols were touched"));
    }

    #[test]
    fn markdown_orders_sections_and_counts_acknowledgments() {
        let doc = parse_document_str(
            Path::new("docs/invariants/charge.md"),
            "---\nid: inv/charge\nkind: invariant\nauthority: binding\n---\n\n# Charge\n\n[[sym:charge]]\n",
        )
        .unwrap();
        let kg = KnowledgeGraph::from_documents(vec![doc]).unwrap();

        let verify_report = Report {
            diagnostics: vec![Diagnostic {
                severity: Severity::Warning,
                code: "W_BODY_DRIFT",
                message: "implementation of `charge` changed since it was acknowledged".into(),
                path: "docs/invariants/charge.md".into(),
                line: 9,
                help: None,
                doc: Some("inv/charge".into()),
                anchor: Some("sym:charge".into()),
            }],
            binding_docs: [("inv/charge".to_string(), crate::Evidence::Anchored)]
                .into_iter()
                .collect(),
            ..Report::default()
        };

        let lock_diff = LockDiff {
            reacked: vec![Reack {
                doc: "inv/charge".into(),
                anchor: "sym:charge".into(),
                signature_changed: false,
                body_changed: true,
                retargeted_from: None,
            }],
            ..LockDiff::default()
        };

        let base_bindings: BTreeSet<String> = ["inv/old".to_string()].into_iter().collect();
        let report = build_pr_report(
            "main",
            &kg,
            &verify_report,
            lock_diff,
            &base_bindings,
            Vec::new(),
        );

        assert_eq!(report.counts.unacknowledged, 1);
        assert_eq!(report.counts.acknowledgments, 1);
        assert_eq!(report.counts.binding_added, 1);
        assert_eq!(report.counts.binding_removed, 1);

        let md = render_pr_markdown(&report, &kg);
        let first_line = md.lines().next().unwrap();
        assert!(first_line.contains("1 unacknowledged"), "{first_line}");
        assert!(first_line.contains("1 acknowledgment"), "{first_line}");

        let pos_unack = md.find("### Unacknowledged").unwrap();
        let pos_ack = md.find("### Acknowledged in this change").unwrap();
        let pos_bind = md.find("### Binding docs added or removed").unwrap();
        assert!(pos_unack < pos_ack && pos_ack < pos_bind);
    }

    #[test]
    fn extract_doc_section_returns_only_enclosing_section() {
        let doc = parse_document_str(
            Path::new("docs/inv.md"),
            "---\nid: inv/test\nkind: invariant\n---\n\n# Title\n\nIntro.\n\n## First\n\nAlpha [[sym:foo]]\n\n```sh\n# not a heading\n```\n\nStill first.\n\n## Second\n\nBeta.\n",
        )
        .unwrap();
        let anchor = &doc.anchors[0];
        let (heading, text) = extract_doc_section(&doc, anchor);
        assert_eq!(heading.as_deref(), Some("## First"));
        assert!(text.contains("Alpha [[sym:foo]]"));
        assert!(text.contains("# not a heading"));
        assert!(text.contains("Still first."));
        assert!(!text.contains("## Second"));
    }

    #[test]
    fn unified_diff_reports_hunk_with_line_numbers() {
        let old = "fn charge() -> u32 {\n    let fee = 1;\n    fee\n}";
        let new = "fn charge() -> u32 {\n    let fee = 2;\n    fee + 1\n}";
        let diff = unified_diff("src/billing.rs", 10, old, 12, new).unwrap();
        assert!(diff.contains("--- a/src/billing.rs"), "{diff}");
        assert!(diff.contains("+++ b/src/billing.rs"), "{diff}");
        assert!(diff.contains("@@ -10,4 +12,4 @@"), "{diff}");
        assert!(diff.contains("-    let fee = 1;"), "{diff}");
        assert!(diff.contains("+    let fee = 2;"), "{diff}");
        assert!(unified_diff("src/billing.rs", 10, old, 10, old).is_none());
    }
}
