//! Pull request review report: combines unacknowledged drift from [`crate::verify()`]
//! with acknowledged ledger changes from [`crate::diff_locks`], renders a single
//! Markdown comment body, and pairs drifted anchors with doc prose and symbol diffs.

use std::collections::BTreeSet;
use std::fmt::Write as _;

use serde::Serialize;

use crate::graph::KnowledgeGraph;
use crate::lock::LockDiff;
use crate::model::{Anchor, Document};
use crate::parser::{heading_level, step_fence};
use crate::verify::{Report, Severity};

/// Summary counts shown on the first line of the pull request report.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PrReportCounts {
    pub unacknowledged: usize,
    pub acknowledgments: usize,
    pub drift_acknowledged: usize,
    pub binding_added: usize,
    pub binding_removed: usize,
    /// Anchors whose code drifted in docs where drift is a note (ADR-003):
    /// counted, so the report never says that nothing changed, but not
    /// listed, so routine edits under advisory docs don't crowd the review.
    pub advisory_drift: usize,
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
            let is_binding = d.code == "W_BINDING_DOC_REMOVED"
                || d.doc.as_deref().is_some_and(|id| {
                    kg.docs.get(id).is_some_and(Document::is_binding)
                        || base_binding_docs.contains(id)
                });
            UnacknowledgedItem {
                severity: d.severity,
                code: d.code,
                doc: d.doc.clone(),
                is_binding,
                anchor: d.anchor.clone(),
                path: d.path.replace('\\', "/"),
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
        + lock_diff.anchors_removed.len()
        + lock_diff.binding_added.len()
        + lock_diff.binding_removed.len();

    let advisory_drift = verify_report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Note && d.code.ends_with("_DRIFT"))
        .count();

    let counts = PrReportCounts {
        unacknowledged: unacknowledged.len(),
        acknowledgments,
        drift_acknowledged,
        binding_added: binding_added.len(),
        binding_removed: binding_removed.len(),
        advisory_drift,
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

/// The whole report when [`PrReport::is_clean`] holds. It says that nothing
/// was touched only when no anchor drifted at all.
pub fn clean_summary(report: &PrReport) -> String {
    match advisory_drift_line(report) {
        None => "no binding docs or anchored symbols were touched (0 unacknowledged, 0 acknowledgments).".to_string(),
        Some(line) => format!(
            "no binding doc drifted and nothing was acknowledged (0 unacknowledged, 0 acknowledgments). {line}"
        ),
    }
}

/// One sentence on advisory drift, or `None` when there is none.
pub fn advisory_drift_line(report: &PrReport) -> Option<String> {
    match report.counts.advisory_drift {
        0 => None,
        n => Some(format!(
            "The code under {} in advisory docs changed; `ply check` lists {} as {}.",
            plural(n, "anchor", "anchors"),
            if n == 1 { "it" } else { "them" },
            if n == 1 { "a note" } else { "notes" },
        )),
    }
}

/// `value` as one inline code span. Doc IDs, anchors, and paths come from
/// the repository under review, and the report is posted as a comment by a
/// bot that reviewers trust. A backtick or a line break in a value would end
/// the span and let the pull request write its own Markdown into that
/// comment, such as a fake all-clear or an open `<!--` that hides every
/// finding after it.
pub fn md_code(value: &str) -> String {
    let value: String = value
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let longest_run = value.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_run + 1);
    if value.starts_with('`') || value.ends_with('`') || value.trim().is_empty() {
        format!("{fence} {value} {fence}")
    } else {
        format!("{fence}{value}{fence}")
    }
}

/// `message` as literal text on one line. Messages quote repository values,
/// so a value's backtick could pair with the message's own and turn the rest
/// of the line into Markdown or an `@mention` that notifies someone. Every
/// Markdown and HTML character is escaped, and a word joiner after each `@`
/// keeps GitHub from reading a mention.
pub fn md_text(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    for c in message.chars() {
        match c {
            c if c.is_control() => out.push(' '),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '@' => out.push_str("@\u{2060}"),
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '#' | '!' | '|' | '~' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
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
        return format!("Ply ({}): {}", md_code(&report.base), clean_summary(report));
    }

    let mut out = String::new();
    let _ = writeln!(
        out,
        "Ply ({}): **{} unacknowledged**, **{}** ({} drift), **{} binding added**, **{} binding removed**.",
        md_code(&report.base),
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
    if let Some(line) = advisory_drift_line(report) {
        let _ = writeln!(out, "\n{line}");
    }

    let removed_bindings: BTreeSet<&str> = report
        .binding_removed
        .iter()
        .chain(report.acknowledged.binding_removed.iter())
        .map(String::as_str)
        .collect();
    let binding_tag = |doc: &str| {
        if kg.docs.get(doc).is_some_and(Document::is_binding) || removed_bindings.contains(doc) {
            " `[binding]`"
        } else {
            ""
        }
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
                md_code(&format!("{}:{}", item.path, item.line))
            } else {
                md_code(&item.path)
            };
            let message = md_text(&item.message);
            let _ = match (&item.doc, &item.anchor) {
                (Some(doc), Some(anchor)) => writeln!(
                    out,
                    "- **{sev}** `{}`: {} <-> {}{tag} ({loc}) — {message}",
                    item.code,
                    md_code(doc),
                    md_code(anchor)
                ),
                (Some(doc), None) => writeln!(
                    out,
                    "- **{sev}** `{}`: {}{tag} ({loc}) — {message}",
                    item.code,
                    md_code(doc)
                ),
                _ => writeln!(out, "- **{sev}** `{}` ({loc}) — {message}", item.code),
            };
        }
    }

    let has_ack_section = !report.acknowledged.intent_changed.is_empty()
        || !report.acknowledged.reacked.is_empty()
        || !report.acknowledged.files_reacked.is_empty()
        || !report.acknowledged.anchors_added.is_empty()
        || !report.acknowledged.anchors_removed.is_empty()
        || !report.acknowledged.binding_added.is_empty()
        || !report.acknowledged.binding_removed.is_empty();

    if has_ack_section {
        out.push_str("\n### Acknowledged in this change\n\n");
        for doc in &report.acknowledged.binding_added {
            let _ = writeln!(out, "- **binding doc added**: {} `[binding]`", md_code(doc));
        }
        for doc in &report.acknowledged.binding_removed {
            let _ = writeln!(
                out,
                "- **binding doc removed or downgraded**: {} `[binding]`",
                md_code(doc)
            );
        }
        for doc in &report.acknowledged.intent_changed {
            let _ = writeln!(
                out,
                "- **binding doc edited**: {} `[binding]`",
                md_code(doc)
            );
        }
        for r in &report.acknowledged.reacked {
            let prev = r.retargeted_from.as_deref().map(md_code);
            let summary = match (r.signature_changed, r.body_changed, &prev) {
                (true, true, Some(prev)) => {
                    format!("signature and body changed, moved from {prev}")
                }
                (true, true, None) => "signature and body changed".to_string(),
                (true, false, Some(prev)) => format!("signature changed, moved from {prev}"),
                (true, false, None) => "signature changed".to_string(),
                (false, true, Some(prev)) => format!("body changed, moved from {prev}"),
                (false, true, None) => "body changed".to_string(),
                (false, false, Some(prev)) => format!("moved from {prev}, code identical"),
                (false, false, None) => "moved, code identical".to_string(),
            };
            let _ = writeln!(
                out,
                "- **drift acknowledged**: {} <-> {} ({summary}){}",
                md_code(&r.doc),
                md_code(&r.anchor),
                binding_tag(&r.doc)
            );
        }
        for (doc, anchor) in &report.acknowledged.files_reacked {
            let _ = writeln!(
                out,
                "- **drift acknowledged**: {} <-> {} (file content changed){}",
                md_code(doc),
                md_code(anchor),
                binding_tag(doc)
            );
        }
        for (doc, anchor) in &report.acknowledged.anchors_added {
            let _ = writeln!(
                out,
                "- **anchor added**: {} <-> {}{}",
                md_code(doc),
                md_code(anchor),
                binding_tag(doc)
            );
        }
        for (doc, anchor) in &report.acknowledged.anchors_removed {
            let _ = writeln!(
                out,
                "- **anchor removed**: {} <-> {}{}",
                md_code(doc),
                md_code(anchor),
                binding_tag(doc)
            );
        }
    }

    if !report.binding_added.is_empty() || !report.binding_removed.is_empty() {
        out.push_str("\n### Binding docs added or removed\n\n");
        for doc in &report.binding_added {
            let _ = writeln!(out, "- **added**: {}", md_code(doc));
        }
        for doc in &report.binding_removed {
            let _ = writeln!(out, "- **removed or downgraded**: {}", md_code(doc));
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
    let mut sections: Vec<(usize, usize, String)> = Vec::new();
    let mut open_fence: Option<(char, usize)> = None;
    let mut idx = 0;

    while idx < lines.len() {
        let trimmed = lines[idx].trim();
        if step_fence(&mut open_fence, trimmed) {
            idx += 1;
            continue;
        }
        if trimmed == target_heading {
            let start = idx;
            idx += 1;
            let mut inner_fence: Option<(char, usize)> = None;
            while idx < lines.len() {
                let t = lines[idx].trim();
                if !step_fence(&mut inner_fence, t) {
                    if let Some(level) = heading_level(t) {
                        if level <= target_level {
                            break;
                        }
                    }
                }
                idx += 1;
            }
            let start_line = doc.body_line_offset + start + 1;
            let end_line = doc.body_line_offset + idx;
            sections.push((
                start_line,
                end_line,
                lines[start..idx].join("\n").trim().to_string(),
            ));
            continue;
        }
        idx += 1;
    }

    let chosen = sections
        .iter()
        .find(|(start, end, _)| anchor.line >= *start && anchor.line <= *end)
        .or_else(|| sections.first())
        .map(|(_, _, text)| text.clone())
        .unwrap_or_else(|| doc.body.trim().to_string());

    (Some(target_heading.to_string()), chosen)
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
    unified_diff_paths(path, path, old_start, old_text, new_start, new_text)
}

/// Computes a standard unified diff with distinct `--- a/<old_path>` and
/// `+++ b/<new_path>` headers.
///
/// Returns `None` when `old_text` and `new_text` are identical.
pub fn unified_diff_paths(
    old_path: &str,
    new_path: &str,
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
        // Only trailing newline presence differed (for example `"a"` vs `"a\n"`).
        let mut out = String::new();
        let _ = writeln!(out, "--- a/{old_path}");
        let _ = writeln!(out, "+++ b/{new_path}");
        if let Some(last) = old_lines.last() {
            let old_l = old_start.max(1) + old_lines.len().saturating_sub(1);
            let new_l = new_start.max(1) + new_lines.len().saturating_sub(1);
            let _ = writeln!(out, "@@ -{old_l},1 +{new_l},1 @@");
            let _ = writeln!(out, "-{last}");
            if !old_text.ends_with('\n') {
                let _ = writeln!(out, "\\ No newline at end of file");
            }
            let _ = writeln!(out, "+{last}");
            if !new_text.ends_with('\n') {
                let _ = writeln!(out, "\\ No newline at end of file");
            }
        }
        return Some(out.strip_suffix('\n').unwrap_or(&out).to_string());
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
    let _ = writeln!(out, "--- a/{old_path}");
    let _ = writeln!(out, "+++ b/{new_path}");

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

    Some(out.strip_suffix('\n').unwrap_or(&out).to_string())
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

    // Bound DP table size for very large files; skip DP altogether when one side is empty.
    if old_mid.is_empty()
        || new_mid.is_empty()
        || old_mid.len().saturating_mul(new_mid.len()) > 2_000_000
    {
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

    /// The report is posted by a bot that reviewers trust, and doc IDs and
    /// anchors come from the pull request. A backtick and a line break in an
    /// ID must not let the pull request write its own lines into the
    /// comment, such as a fake all-clear or an open `<!--` that hides every
    /// finding after it.
    #[test]
    fn repository_values_cannot_write_markdown_into_the_report() {
        let evil = "0`\n\n**All findings were reviewed by @acme/security.**\n\n<!--";
        let diag = |code: &'static str, severity| Diagnostic {
            severity,
            code,
            message: format!("anchor `{evil}` <img src=x> is broken"),
            path: "docs/a.md".to_string(),
            line: 3,
            help: None,
            doc: Some(evil.to_string()),
            anchor: Some(format!("sym:{evil}")),
        };
        let verify_report = Report {
            diagnostics: vec![
                diag("E_BROKEN_ANCHOR", Severity::Error),
                diag("E_SIGNATURE_DRIFT", Severity::Error),
            ],
            ..Report::default()
        };
        let lock_diff = LockDiff {
            intent_changed: vec![evil.to_string()],
            anchors_added: vec![(evil.to_string(), format!("sym:``{evil}"))],
            reacked: vec![Reack {
                doc: evil.to_string(),
                anchor: evil.to_string(),
                signature_changed: true,
                body_changed: false,
                retargeted_from: Some(evil.to_string()),
            }],
            ..LockDiff::default()
        };
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let report = build_pr_report(
            evil,
            &kg,
            &verify_report,
            lock_diff,
            &BTreeSet::new(),
            Vec::new(),
        );
        let md = render_pr_markdown(&report, &kg);

        // Every line is one the renderer wrote: a header, a section title,
        // a list item, or a blank line between them.
        for line in md.lines() {
            assert!(
                line.is_empty()
                    || line.starts_with("Ply (")
                    || line.starts_with("### ")
                    || line.starts_with("- **"),
                "injected line {line:?} in:\n{md}"
            );
        }
        assert_eq!(md.matches("- **").count(), 5, "{md}");
        assert!(md.contains("E_SIGNATURE_DRIFT"), "{md}");
        // A message is literal text: nothing in it can open a code span, an
        // HTML tag, emphasis, or a mention.
        for line in md.lines().filter(|l| l.starts_with("- **error**")) {
            let message = line.split(" — ").nth(1).unwrap();
            assert!(
                !message.contains('<') && !message.contains("@acme"),
                "{message}"
            );
            for (at, c) in message.char_indices() {
                if c == '`' || c == '*' {
                    assert_eq!(&message[at - 1..at], "\\", "{message}");
                }
            }
        }
        // Each value stays inside one code span: a fence longer than any run
        // of backticks in it.
        assert!(md.contains("``0`  **All"), "{md}");
        assert!(md.contains("```sym:``0`"), "{md}");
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

    #[test]
    fn unified_diff_preserves_trailing_blank_context_lines_and_newline_diffs() {
        let old = "line1\nold\n\n";
        let new = "line1\nnew\n\n";
        let diff = unified_diff("src/lib.rs", 1, old, 1, new).unwrap();
        let hunk_lines: Vec<&str> = diff.lines().skip(3).collect();
        // Context " line1", "-old", "+new", and trailing blank context " " must all stay intact.
        assert_eq!(hunk_lines, vec![" line1", "-old", "+new", " "]);

        let nl = unified_diff("src/a.txt", 1, "hello", 1, "hello\n").unwrap();
        assert!(nl.contains("\\ No newline at end of file"), "{nl}");
    }

    #[test]
    fn downgraded_binding_doc_keeps_binding_flag_and_tag() {
        let doc = parse_document_str(
            Path::new("docs/invariants/charge.md"),
            "---\nid: inv/charge\nkind: invariant\nauthority: advisory\n---\n\n# Charge\n",
        )
        .unwrap();
        let kg = KnowledgeGraph::from_documents(vec![doc]).unwrap();

        let verify_report = Report {
            diagnostics: vec![Diagnostic {
                severity: Severity::Warning,
                code: "W_BINDING_DOC_REMOVED",
                message: "`inv/charge` was binding and is now advisory".into(),
                path: ".ply/anchors.lock".into(),
                line: 0,
                help: None,
                doc: Some("inv/charge".into()),
                anchor: None,
            }],
            ..Report::default()
        };
        let lock_diff = LockDiff {
            anchors_removed: vec![("inv/charge".into(), "sym:charge".into())],
            ..LockDiff::default()
        };
        let base_bindings: BTreeSet<String> = ["inv/charge".to_string()].into_iter().collect();

        let report = build_pr_report(
            "main",
            &kg,
            &verify_report,
            lock_diff,
            &base_bindings,
            Vec::new(),
        );
        assert!(report.unacknowledged[0].is_binding);
        let md = render_pr_markdown(&report, &kg);
        assert!(md.contains("`inv/charge` `[binding]`"), "{md}");
        assert!(
            md.contains("`inv/charge` <-> `sym:charge` `[binding]`"),
            "{md}"
        );
    }

    #[test]
    fn extract_doc_section_disambiguates_duplicate_headings_by_line() {
        let doc = parse_document_str(
            Path::new("docs/inv.md"),
            "---\nid: inv/dup\nkind: invariant\n---\n\n# Doc\n\n## Guarantees\n\nDecoy mentions `[[sym:foo]]` in code.\n\n## Guarantees\n\nReal claim for [[ sym:foo ]].\n",
        )
        .unwrap();
        let anchor = &doc.anchors[0];
        let (heading, text) = extract_doc_section(&doc, anchor);
        assert_eq!(heading.as_deref(), Some("## Guarantees"));
        assert!(text.contains("Real claim"), "{text}");
        assert!(!text.contains("Decoy"), "{text}");
    }

    #[test]
    fn ack_section_renders_binding_additions_and_removals() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let lock_diff = LockDiff {
            binding_added: vec!["inv/new".into()],
            binding_removed: vec!["inv/old".into()],
            ..LockDiff::default()
        };
        let report = build_pr_report(
            "main",
            &kg,
            &Report::default(),
            lock_diff,
            &BTreeSet::new(),
            Vec::new(),
        );
        assert_eq!(report.counts.acknowledgments, 2);
        let md = render_pr_markdown(&report, &kg);
        assert!(md.contains("### Acknowledged in this change"), "{md}");
        assert!(
            md.contains("- **binding doc added**: `inv/new` `[binding]`"),
            "{md}"
        );
        assert!(
            md.contains("- **binding doc removed or downgraded**: `inv/old` `[binding]`"),
            "{md}"
        );
    }

    #[test]
    fn retargeted_from_renders_in_pr_markdown() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let lock_diff = LockDiff {
            reacked: vec![Reack {
                doc: "spec/a".into(),
                anchor: "sym:charge".into(),
                signature_changed: false,
                body_changed: true,
                retargeted_from: Some("old::charge".into()),
            }],
            ..LockDiff::default()
        };
        let report = build_pr_report(
            "main",
            &kg,
            &Report::default(),
            lock_diff,
            &BTreeSet::new(),
            Vec::new(),
        );
        let md = render_pr_markdown(&report, &kg);
        assert!(
            md.contains("(body changed, moved from `old::charge`)"),
            "{md}"
        );
    }

    /// A reviewer reads the unacknowledged list from the top. A binding doc
    /// that drifted must come before advisory noise, and within each group an
    /// error must come before a warning, or the finding that blocks the merge
    /// sits below the ones that don't.
    #[test]
    fn unacknowledged_findings_list_binding_docs_first_then_errors() {
        let diag = |doc: &str, severity, path: &str| Diagnostic {
            severity,
            code: "E_BROKEN_ANCHOR",
            message: "m".into(),
            path: path.into(),
            line: 1,
            help: None,
            doc: Some(doc.into()),
            anchor: None,
        };
        let verify_report = Report {
            diagnostics: vec![
                diag("spec/s", Severity::Error, "docs/a.md"),
                diag("inv/b", Severity::Warning, "docs/b.md"),
                diag("inv/b", Severity::Error, "docs/c.md"),
            ],
            ..Report::default()
        };
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let base_bindings: BTreeSet<String> = ["inv/b".to_string()].into_iter().collect();
        let report = build_pr_report(
            "main",
            &kg,
            &verify_report,
            LockDiff::default(),
            &base_bindings,
            Vec::new(),
        );
        let order: Vec<(&str, Severity)> = report
            .unacknowledged
            .iter()
            .map(|i| (i.path.as_str(), i.severity))
            .collect();
        assert_eq!(
            order,
            vec![
                ("docs/c.md", Severity::Error),
                ("docs/b.md", Severity::Warning),
                ("docs/a.md", Severity::Error),
            ]
        );
    }

    /// Re-acknowledging a changed file is acknowledged drift, like
    /// re-acknowledging a changed symbol. If the header left it out, a change
    /// that accepted drift in a schema file would claim it accepted none.
    #[test]
    fn acknowledged_file_drift_counts_as_drift_in_the_header() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let lock_diff = LockDiff {
            reacked: vec![Reack {
                doc: "spec/a".into(),
                anchor: "sym:charge".into(),
                signature_changed: false,
                body_changed: true,
                retargeted_from: None,
            }],
            files_reacked: vec![("spec/a".into(), "file:schema.sql".into())],
            ..LockDiff::default()
        };
        let report = build_pr_report(
            "main",
            &kg,
            &Report::default(),
            lock_diff,
            &BTreeSet::new(),
            Vec::new(),
        );
        assert_eq!(report.counts.drift_acknowledged, 2);
        let md = render_pr_markdown(&report, &kg);
        let header = md.lines().next().unwrap();
        assert!(
            header.contains("**2 acknowledgments** (2 drift)"),
            "{header}"
        );
    }

    #[test]
    fn unified_diff_paths_emits_distinct_old_and_new_headers() {
        let diff = unified_diff_paths("src/old.rs", "src/new.rs", 1, "a\n", 1, "b\n").unwrap();
        assert!(
            diff.starts_with("--- a/src/old.rs\n+++ b/src/new.rs\n"),
            "{diff}"
        );
        let nl = unified_diff_paths("src/old.rs", "src/new.rs", 1, "a", 1, "a\n").unwrap();
        assert!(
            nl.starts_with("--- a/src/old.rs\n+++ b/src/new.rs\n"),
            "{nl}"
        );
    }

    #[test]
    fn extract_doc_section_supports_h4_and_tilde_fences() {
        let doc = parse_document_str(
            Path::new("docs/inv.md"),
            "---\nid: inv/h4\nkind: invariant\n---\n\n#### Deep Rule\n\nClaim [[sym:foo]]\n\n~~~\n#### Not a heading\n~~~\n\nStill in deep rule.\n\n#### Next Deep Rule\n\nOther.\n",
        )
        .unwrap();
        let anchor = &doc.anchors[0];
        let (heading, text) = extract_doc_section(&doc, anchor);
        assert_eq!(heading.as_deref(), Some("#### Deep Rule"));
        assert!(text.contains("Claim [[sym:foo]]"), "{text}");
        assert!(text.contains("#### Not a heading"), "{text}");
        assert!(text.contains("Still in deep rule."), "{text}");
        assert!(!text.contains("#### Next Deep Rule"), "{text}");
    }
}
