//! Pull request review report: combines unacknowledged drift from [`crate::verify()`]
//! with acknowledged ledger changes from [`crate::diff_locks`], renders a single
//! Markdown comment body, and pairs drifted anchors with doc prose and symbol diffs.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use ply_ast::{Resolution, SymbolIndex};
use serde::Serialize;

use crate::config_diff::{
    is_config_code, CONFIG_NOT_COMPARED, ROOT_REMOVED, SETTING_WEAKENED, SOURCE_RULE_WEAKENED,
};
use crate::graph::KnowledgeGraph;
use crate::links::{is_link_code, LINK_NO_CODE, LINK_NO_DOC, LINK_NO_SECTION, LINK_REMOVED};
use crate::lock::LockDiff;
use crate::model::{Anchor, Document, Evidence};
use crate::parser::{heading_level, DocOutline};
use crate::retired::RetiredDoc;
use crate::rule_edit::{mark_words, RuleEdit};
use crate::tracked::ChangedFiles;
use crate::verify::{
    Diagnostic, Report, Severity, HASH_RULES_CHANGED, NEWER_RULES_HELP, NO_CODE_READ, STALE_REGION,
    UNCHECKED_ANCHOR, UNCLASSIFIED_DRIFT,
};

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
    /// Like `advisory_drift`, for anchors whose hashes other hash rules wrote,
    /// so that the code might not have changed. Zero when an unacknowledged
    /// item already covers them.
    pub advisory_uncertain: usize,
    /// Like `advisory_drift`, for binding docs, where drift is a note only
    /// when a `[drift]` setting makes it one.
    pub binding_notes: usize,
    /// Like `advisory_uncertain`, for binding docs.
    pub binding_uncertain: usize,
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

/// Policy controlling when `ply diff` fails with a non-zero exit code.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FailOn {
    /// Never fail based on findings (report-only mode).
    #[default]
    None,
    /// Fail when any unacknowledged error is present (broken/ambiguous anchor, signature drift).
    Errors,
    /// Fail on any error, any unacknowledged warning that affects a binding doc
    /// (or a missing/legacy lock when binding docs exist), or any setting in
    /// `ply.toml` that checks less than at the base.
    Binding,
    /// Fail on any unacknowledged error or warning (matches `ply check --strict`).
    Strict,
}

/// Options for rendering Markdown PR comments and GitHub Job Summaries.
#[derive(Debug, Clone, Default)]
pub struct RenderOptions<'a> {
    /// Base URL for clickable file links, e.g. `https://github.com/owner/repo/blob/<sha>`.
    pub link_base: Option<&'a str>,
    /// Optional repository-relative subdirectory prefix (for monorepos running Ply
    /// below the git root), percent-encoded and joined between `link_base` and file paths.
    pub link_prefix: Option<&'a str>,
    /// Optional URL to the full GitHub Actions Job Summary, linked from the PR comment footer.
    pub summary_url: Option<&'a str>,
    /// Optional symbol index used to link code anchors to their `file:line` definition.
    pub syms: Option<&'a SymbolIndex>,
    /// When `true`, renders the expanded Job Summary view (paired rule-vs-code diffs
    /// and full link inventories) instead of the compact PR triage comment.
    pub include_evidence: bool,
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
    /// Evidence tier of every binding doc on head, by doc ID.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub binding_evidence: BTreeMap<String, Evidence>,
    pub evidence: Vec<DriftEvidence>,
    /// What changed in the text of each binding doc that was edited, removed,
    /// or written under other hash rules. [`build_pr_report`] leaves it empty,
    /// because the earlier text is in git and not in the lock.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rule_edits: Vec<RuleEdit>,
    /// The docs that the change takes out of force, binding docs first.
    /// [`build_pr_report`] leaves it empty, because the earlier docs are in git.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub retired: Vec<RetiredDoc>,
    /// Why Ply couldn't tell which docs the change retires, or `None` when it
    /// could. An empty `retired` means "none" only in the latter case.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retired_unknown: Option<String>,
    /// How much of the change the report covers, or `None` when the files
    /// couldn't be counted. [`build_pr_report`] leaves it `None`, because git
    /// lists the changed files.
    pub changed_files: Option<ChangedFiles>,
}

impl PrReport {
    /// True when the change neither left unacknowledged drift, nor accepted
    /// anything in the lock ledger, nor altered the set of binding docs, nor
    /// retired a doc, as far as Ply can tell.
    pub fn is_clean(&self) -> bool {
        self.unacknowledged.is_empty()
            && self.acknowledged.is_empty()
            && self.binding_added.is_empty()
            && self.binding_removed.is_empty()
            && self.retired.is_empty()
            && self.retired_unknown.is_none()
    }

    /// Returns `true` when this report satisfies the requested `fail_on` gate.
    pub fn passes(&self, fail_on: FailOn) -> bool {
        match fail_on {
            FailOn::None => true,
            FailOn::Errors => !self
                .unacknowledged
                .iter()
                .any(|item| item.severity == Severity::Error),
            FailOn::Binding => !self.unacknowledged.iter().any(|item| {
                item.severity == Severity::Error
                    || (item.is_binding && item.severity == Severity::Warning)
                    || is_config_code(item.code)
                    || (matches!(item.code, "W_NO_LOCK" | "W_LEGACY_LOCK")
                        && (!self.binding_evidence.is_empty() || !self.binding_removed.is_empty()))
            }),
            FailOn::Strict => self.unacknowledged.is_empty(),
        }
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
    // One Ply upgrade can leave hundreds of records that it can't compare, all
    // with one cause and one next step, so they are one item. It counts as
    // binding when any of the warnings among them belongs to a binding doc.
    let on_binding = |d: &Diagnostic| {
        d.doc.as_deref().is_some_and(|id| {
            verify_report.binding_docs.contains_key(id) || base_binding_docs.contains(id)
        })
    };
    let hash_rules_on_binding = verify_report
        .diagnostics
        .iter()
        .any(|d| d.code == HASH_RULES_CHANGED && d.severity == Severity::Warning && on_binding(d));
    let mut unacknowledged: Vec<UnacknowledgedItem> = verify_report
        .collapsed()
        .iter()
        .filter(|d| matches!(d.severity, Severity::Error | Severity::Warning))
        .map(|d| {
            let is_binding = (d.code == HASH_RULES_CHANGED && hash_rules_on_binding)
                || matches!(
                    d.code,
                    "W_BINDING_DOC_REMOVED" | "W_UNAPPROVED_SUPERSESSION"
                )
                || on_binding(d)
                || d.doc
                    .as_deref()
                    .is_some_and(|id| kg.docs.get(id).is_some_and(Document::is_binding));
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

    // Put weakened settings first, because they can hide everything after
    // them, then binding docs, then errors before warnings, then
    // deterministic order.
    unacknowledged.sort_by(|a, b| {
        is_config_code(b.code)
            .cmp(&is_config_code(a.code))
            .then_with(|| b.is_binding.cmp(&a.is_binding))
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
        + lock_diff.binding_removed.len()
        + lock_diff.rehashed.len();

    // `[drift]` in `ply.toml` can make drift on a binding doc a note, so a
    // note doesn't show that its doc is advisory.
    let (binding_drift, advisory_drift): (Vec<&Diagnostic>, Vec<&Diagnostic>) = verify_report
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Note && d.code.ends_with("_DRIFT"))
        .filter(|d| d.code != UNCLASSIFIED_DRIFT)
        .partition(|d| on_binding(d));

    // One warning lists every record without a text hash, so the notes among
    // them aren't counted again. `W_UNCLASSIFIED_DRIFT` is listed by anchor.
    let hash_rules_item = unacknowledged.iter().any(|i| i.code == HASH_RULES_CHANGED);
    let (binding_uncertain, advisory_uncertain): (Vec<&Diagnostic>, Vec<&Diagnostic>) =
        verify_report
            .diagnostics
            .iter()
            .filter(|d| match d.code {
                HASH_RULES_CHANGED => !hash_rules_item,
                UNCLASSIFIED_DRIFT => d.severity == Severity::Note,
                _ => false,
            })
            .partition(|d| on_binding(d));

    let counts = PrReportCounts {
        unacknowledged: unacknowledged.len(),
        acknowledgments,
        drift_acknowledged,
        binding_added: binding_added.len(),
        binding_removed: binding_removed.len(),
        advisory_drift: advisory_drift.len(),
        advisory_uncertain: advisory_uncertain.len(),
        binding_notes: binding_drift.len(),
        binding_uncertain: binding_uncertain.len(),
    };

    PrReport {
        base: base.to_string(),
        counts,
        unacknowledged,
        acknowledged: lock_diff,
        binding_added,
        binding_removed,
        binding_evidence: verify_report.binding_docs.clone(),
        evidence,
        rule_edits: Vec::new(),
        retired: Vec::new(),
        retired_unknown: None,
        changed_files: None,
    }
}

/// How many of the changed files Ply tracks, as a clause without a final
/// period. It says "code or rules in", because Ply compares the anchored
/// symbols of a file and not the rest of it.
pub fn tracked_files_clause(report: &PrReport) -> String {
    match report.changed_files {
        None => "Ply couldn't count the changed files that it tracks".to_string(),
        Some(ChangedFiles { total: 0, .. }) => "Git lists no changed files".to_string(),
        Some(ChangedFiles { total, tracked }) => format!(
            "Ply tracks code or rules in {tracked} of the {}",
            plural(total, "changed file", "changed files")
        ),
    }
}

/// Whether the change has files and Ply tracks none of them, so that a report
/// without findings means that nothing was compared, not that all is well.
fn tracks_no_changed_file(report: &PrReport) -> bool {
    matches!(report.changed_files, Some(ChangedFiles { total, tracked: 0 }) if total > 0)
}

/// [`tracked_files_clause`], and what a clean result leaves open when a changed
/// file holds anchored code: the change is in the rest of that file, which Ply
/// doesn't compare. A constant that an anchored function reads is in that rest,
/// so a change to it can break the doc's rule without a finding.
fn compared_clause(report: &PrReport) -> String {
    let tracked = tracked_files_clause(report);
    match report.changed_files {
        Some(ChangedFiles { tracked: 1.., .. }) => format!(
            "{tracked}, and it compares only the anchored parts. A change to something that they use, such as a constant, isn't reported"
        ),
        _ => tracked,
    }
}

/// The whole report when [`PrReport::is_clean`] holds. It says that no
/// anchored code changed only when no anchor drifted at all, and that no binding doc
/// drifted only when none did. It always says how many changed files Ply tracks.
pub fn clean_summary(report: &PrReport) -> String {
    let tracked = tracked_files_clause(report);
    match noted_drift_line(report) {
        None if tracks_no_changed_file(report) => format!(
            "no tracked files changed (0 unacknowledged, 0 acknowledgments). {tracked}, so this report says nothing about them."
        ),
        None => format!(
            "no anchored code or rules changed (0 unacknowledged, 0 acknowledgments). {}.",
            compared_clause(report)
        ),
        Some(line) if notes_on_binding(report) => format!(
            "nothing is reported above a note and nothing was acknowledged (0 unacknowledged, 0 acknowledgments). {line} {tracked}."
        ),
        Some(line) => format!(
            "no binding doc drifted and nothing was acknowledged (0 unacknowledged, 0 acknowledgments). {line} {tracked}."
        ),
    }
}

/// Says that Ply couldn't tell which docs the change retires, or `None` when
/// it could.
pub fn retired_unknown_line(report: &PrReport) -> Option<String> {
    let why = report.retired_unknown.as_ref()?;
    Some(format!(
        "Ply couldn't tell which docs this change retires: {why}."
    ))
}

/// Whether drift on a binding doc, or a difference that might be drift, is
/// only a note.
fn notes_on_binding(report: &PrReport) -> bool {
    report.counts.binding_notes > 0 || report.counts.binding_uncertain > 0
}

/// Says that records moved to other hash rules with nothing accepted in them,
/// or `None` when none did. The lock file shows each such record as changed, so
/// a reviewer needs to know why the report doesn't list them.
pub fn carried_over_line(diff: &LockDiff) -> Option<String> {
    let n = diff.carried_over;
    (n > 0).then(|| {
        format!(
            "The source text behind {} is unchanged, although {} hash rules changed.",
            plural(n, "lock record", "lock records"),
            if n == 1 { "its" } else { "their" },
        )
    })
}

/// What changed, or might have, under anchors where drift is a note, and how
/// many lock records only moved to other hash rules, or `None` when there is
/// nothing to say. Binding docs come first and are named as such.
pub fn noted_drift_line(report: &PrReport) -> Option<String> {
    let counts = &report.counts;
    let mut parts = Vec::new();
    for (n, docs, why) in [
        (
            counts.binding_notes,
            "binding",
            ", because `[drift]` in `ply.toml` says so",
        ),
        (counts.advisory_drift, "advisory", ""),
    ] {
        if n > 0 {
            parts.push(format!(
                "The code under {} in {docs} docs changed; `ply check` lists {} as {}{why}.",
                plural(n, "anchor", "anchors"),
                if n == 1 { "it" } else { "them" },
                if n == 1 { "a note" } else { "notes" },
            ));
        }
    }
    for (n, docs) in [
        (counts.binding_uncertain, "binding"),
        (counts.advisory_uncertain, "advisory"),
    ] {
        if n > 0 {
            parts.push(format!(
                "Ply can't tell whether the code under {} in {docs} docs changed, because other hash rules might have written the lock; `ply check` says so in a note.",
                plural(n, "anchor", "anchors"),
            ));
        }
    }
    parts.extend(carried_over_line(&report.acknowledged));
    (!parts.is_empty()).then(|| parts.join(" "))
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
/// of the line into Markdown, an autolink, or an `@mention` that notifies
/// someone. Every Markdown and HTML character is escaped, GFM extended
/// autolinks (`://`, `www.`) are neutralized, and a word joiner after each `@`
/// keeps GitHub from reading a mention. A word joiner before each `$` keeps it
/// from reading math, which a backslash doesn't prevent, and where `\phantom`
/// hides words. Characters that reorder the text around them become `\u{FFFD}`.
pub fn md_text(message: &str) -> String {
    let mut out = String::with_capacity(message.len());
    let chars: Vec<char> = message.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            c if c.is_control() => out.push(' '),
            '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' => out.push('\u{FFFD}'),
            '$' => out.push_str("\u{2060}$"),
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '@' => out.push_str("@\u{2060}"),
            ':' if chars.get(i + 1) == Some(&'/') && chars.get(i + 2) == Some(&'/') => {
                out.push_str("\\:");
            }
            '.' if i >= 3
                && chars[i - 3].eq_ignore_ascii_case(&'w')
                && chars[i - 2].eq_ignore_ascii_case(&'w')
                && chars[i - 1].eq_ignore_ascii_case(&'w') =>
            {
                out.push_str("\\.");
            }
            '\\' | '`' | '*' | '_' | '[' | ']' | '(' | ')' | '#' | '!' | '|' | '~' => {
                out.push('\\');
                out.push(c);
            }
            c => out.push(c),
        }
    }
    out
}

/// Escapes one line of untrusted prose for inclusion inside a Markdown blockquote
/// (`> ...`), additionally neutralizing leading list markers, horizontal rules,
/// and Setext underline characters (`-`, `+`, `=`, `1.`).
fn md_blockquote_line(line: &str) -> String {
    neutralize_block_marker(md_text(line))
}

/// Escapes the list marker, rule, or underline that `escaped`, a line that went
/// through [`md_text`], still starts with.
fn neutralize_block_marker(escaped: String) -> String {
    let trimmed = escaped.trim_start();
    if trimmed.is_empty() {
        return String::new();
    }
    let leading_ws_len = escaped.len() - trimmed.len();
    let ws = &escaped[..leading_ws_len];
    if let Some(first) = trimmed.chars().next() {
        if matches!(first, '-' | '+' | '=') {
            return format!("{ws}\\{trimmed}");
        }
    }
    let digit_count = trimmed.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count > 0 {
        let rest = &trimmed[digit_count..];
        if let Some(after) = rest.strip_prefix('.') {
            return format!("{ws}{}\\.{after}", &trimmed[..digit_count]);
        }
    }
    escaped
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

/// `value` as one inline code span safe inside a GitHub Flavored Markdown table cell.
///
/// Wraps `value` in a CommonMark backtick span via [`md_code`] (which keeps
/// Markdown syntax, HTML, and `@mentions` literal) and ensures every `|` is
/// preceded by an odd number of backslashes so it cannot split a GFM table cell.
pub fn md_table_code(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    let mut pending_backslashes = 0usize;
    for c in value.chars() {
        if c == '\\' {
            pending_backslashes += 1;
            continue;
        }
        if c == '|' {
            for _ in 0..(pending_backslashes * 2 + 1) {
                escaped.push('\\');
            }
            escaped.push('|');
        } else {
            for _ in 0..pending_backslashes {
                escaped.push('\\');
            }
            escaped.push(c);
        }
        pending_backslashes = 0;
    }
    for _ in 0..pending_backslashes {
        escaped.push('\\');
    }
    md_code(&escaped)
}

/// Validates a user- or CI-provided HTTP(S) URL so it cannot break out of a
/// Markdown link `[label](url)` or split a surrounding GFM table cell.
fn sanitize_url(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    if !(trimmed.starts_with("https://") || trimmed.starts_with("http://")) {
        return None;
    }
    if trimmed.chars().any(|c| {
        c.is_control()
            || c.is_whitespace()
            || matches!(
                c,
                '(' | ')' | '[' | ']' | '<' | '>' | '|' | '\\' | '"' | '\'' | '`'
            )
    }) {
        return None;
    }
    Some(trimmed)
}

/// Validates a `link_base` URL before appending `/{encoded_path}#L{line}`.
/// Rejects `?` and `#` so query strings or fragments in the base cannot
/// corrupt the constructed file URL.
fn sanitize_link_base(raw: &str) -> Option<&str> {
    let url = sanitize_url(raw)?;
    if url.contains('?') || url.contains('#') {
        return None;
    }
    Some(url)
}

/// Percent-encodes each path segment for a GitHub blob URL while preserving `/`.
/// Normalizes `.` segments and rejects empty paths, `..`, or control characters.
fn encode_rel_path(rel_path: &str) -> Option<String> {
    let normalized = rel_path.replace('\\', "/");
    let trimmed = normalized.trim_start_matches('/');
    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
        return None;
    }
    let mut encoded_segments: Vec<String> = Vec::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return None;
        }
        let mut enc = String::with_capacity(seg.len());
        for byte in seg.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
                enc.push(byte as char);
            } else {
                let _ = write!(enc, "%{byte:02X}");
            }
        }
        encoded_segments.push(enc);
    }
    if encoded_segments.is_empty() {
        return None;
    }
    Some(encoded_segments.join("/"))
}

/// Wraps an already-escaped Markdown `label_md` in a clickable link to
/// `rel_path` (with optional `link_prefix` and `#L<line>`) when `link_base`
/// is a valid HTTP(S) URL.
fn md_file_link(
    label_md: &str,
    opts: &RenderOptions<'_>,
    rel_path: &str,
    line: Option<usize>,
) -> String {
    let Some(base) = opts.link_base.and_then(sanitize_link_base) else {
        return label_md.to_string();
    };
    let Some(encoded_path) = encode_rel_path(rel_path) else {
        return label_md.to_string();
    };
    let base = base.trim_end_matches('/');
    let full_path = match opts.link_prefix.map(str::trim).filter(|p| !p.is_empty()) {
        Some(prefix) => {
            let Some(encoded_prefix) = encode_rel_path(prefix) else {
                return label_md.to_string();
            };
            format!("{encoded_prefix}/{encoded_path}")
        }
        None => encoded_path,
    };
    match line.filter(|l| *l > 0) {
        Some(l) => format!("[{label_md}]({base}/{full_path}#L{l})"),
        None => format!("[{label_md}]({base}/{full_path})"),
    }
}

/// Wraps `content` in a backtick code fence strictly longer than any contiguous
/// backtick run inside `content`, preventing repository diffs from closing the fence.
fn md_fenced_block(lang: &str, content: &str) -> String {
    let normalized = content.replace("\r\n", "\n").replace('\r', "\n");
    let body = normalized.trim_end_matches('\n');
    let longest_run = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_run.max(2) + 1);
    format!("{fence}{lang}\n{body}\n{fence}")
}

/// Extracts a concise single-line claim from the document line holding `anchor`.
///
/// Strips Markdown list/quote prefixes, unwraps `[[kind:target]]` syntax into
/// plain text, and returns `None` when the line contains no prose beyond the
/// anchor itself (for example a standalone `[[sym:charge]]` line or heading).
pub fn extract_anchor_claim(doc: &Document, anchor: &Anchor) -> Option<String> {
    let body_idx = anchor.line.checked_sub(doc.body_line_offset + 1)?;
    let raw_line = doc.body.lines().nth(body_idx)?.trim();
    if raw_line.is_empty() || heading_level(raw_line).is_some() {
        return None;
    }

    let stripped = strip_line_prefix(raw_line);
    let unwrapped = unwrap_anchor_brackets(stripped).replace('`', "");
    let collapsed: String = unwrapped.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed = collapsed.trim();
    if trimmed.is_empty() {
        return None;
    }

    // Skip trivial lines that only name the anchor target without stating a rule.
    let target_plain = anchor.target.trim();
    let without_punct = trimmed.trim_matches(|c: char| matches!(c, '.' | ':' | ';' | ',' | '`'));
    if without_punct.eq_ignore_ascii_case(target_plain)
        || without_punct.eq_ignore_ascii_case(&format!("{:?}:{}", anchor.kind, target_plain))
        || trimmed.split_whitespace().count() < 4
    {
        return None;
    }

    Some(truncate_claim(trimmed, 160))
}

fn strip_line_prefix(mut line: &str) -> &str {
    loop {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("> ") {
            line = rest;
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            line = rest;
            continue;
        }
        let digit_count = trimmed.bytes().take_while(u8::is_ascii_digit).count();
        if digit_count > 0 {
            let after_digits = &trimmed[digit_count..];
            if let Some(rest) = after_digits
                .strip_prefix(". ")
                .or_else(|| after_digits.strip_prefix(") "))
            {
                line = rest;
                continue;
            }
        }
        return trimmed;
    }
}

fn unwrap_anchor_brackets(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("[[") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("]]") else {
            out.push_str("[[");
            rest = after;
            break;
        };
        let inner = after[..end].trim();
        if let Some((prefix, target)) = inner.split_once(':') {
            let prefix = prefix.trim();
            let target = target.trim();
            if matches!(
                prefix,
                "sym" | "test" | "file" | "doc" | "route" | "proto" | "table" | "ext"
            ) && !target.is_empty()
            {
                out.push_str(target);
            } else {
                out.push_str(inner);
            }
        } else {
            out.push_str(inner);
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn truncate_claim(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let mut end_byte = 0;
    let mut last_space = None;
    for (count, (idx, ch)) in text.char_indices().enumerate() {
        if count >= max_chars {
            break;
        }
        end_byte = idx + ch.len_utf8();
        if ch.is_whitespace() {
            last_space = Some(idx);
        }
    }
    let cut = last_space
        .filter(|pos| *pos > end_byte / 2)
        .unwrap_or(end_byte);
    format!("{}…", text[..cut].trim_end())
}

pub(crate) fn join_english(parts: &[String]) -> String {
    match parts {
        [] => String::new(),
        [a] => a.clone(),
        [a, b] => format!("{a} and {b}"),
        many => {
            let head = many[..many.len() - 1].join(", ");
            let tail = &many[many.len() - 1];
            format!("{head}, and {tail}")
        }
    }
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
    }
}

fn evidence_label(ev: Evidence) -> &'static str {
    match ev {
        Evidence::Tested => "backed by tests",
        Evidence::Anchored => "anchored to code",
        Evidence::Prose => "prose only",
    }
}

fn doc_path_str(doc: &Document) -> String {
    doc.path.to_string_lossy().replace('\\', "/")
}

fn doc_title_display(kg: &KnowledgeGraph, doc_id: &str) -> String {
    match kg.docs.get(doc_id) {
        Some(doc) if !doc.title.trim().is_empty() => doc.title.trim().to_string(),
        _ => doc_id.to_string(),
    }
}

fn find_anchor_in_doc<'a>(doc: &'a Document, anchor_str: &str) -> Option<&'a Anchor> {
    doc.anchors
        .iter()
        .find(|a| crate::lock::anchor_key(a).as_deref() == Some(anchor_str) || a.raw == anchor_str)
}

fn resolve_anchor_location(
    anchor_str: &str,
    syms: Option<&SymbolIndex>,
) -> Option<(String, Option<usize>)> {
    if let Some(path) = anchor_str.strip_prefix("file:") {
        return encode_rel_path(path).map(|_| (path.replace('\\', "/"), None));
    }
    let syms = syms?;
    let anchor =
        crate::parser::parse_anchor_token(anchor_str, 0, None).filter(|a| a.kind.names_symbol())?;
    match crate::lock::resolve_anchor(syms, &anchor) {
        Resolution::Unique(sym) => Some((
            sym.file.to_string_lossy().replace('\\', "/"),
            Some(sym.start_line),
        )),
        _ => None,
    }
}

fn format_anchor_cell(
    anchor_str: &str,
    opts: &RenderOptions<'_>,
    in_table: bool,
    allow_link: bool,
) -> String {
    let code_fn = if in_table { md_table_code } else { md_code };
    let (display, suffix) = if let Some(target) = anchor_str.strip_prefix("sym:") {
        (target, "")
    } else if let Some(target) = anchor_str.strip_prefix("test:") {
        (target, " *(test)*")
    } else if let Some(target) = anchor_str.strip_prefix("file:") {
        (target, "")
    } else {
        (anchor_str, "")
    };
    let code = code_fn(display);
    let linked = if allow_link {
        match resolve_anchor_location(anchor_str, opts.syms) {
            Some((path, line)) => md_file_link(&code, opts, &path, line),
            None => code,
        }
    } else {
        code
    };
    format!("{linked}{suffix}")
}

fn format_doc_cell(
    kg: &KnowledgeGraph,
    doc_id: &str,
    line: Option<usize>,
    opts: &RenderOptions<'_>,
) -> String {
    if let Some(doc) = kg.docs.get(doc_id) {
        let title = doc_title_display(kg, doc_id);
        let bold_title = format!("**{}**", md_text(&title));
        let path = doc_path_str(doc);
        md_file_link(&bold_title, opts, &path, line)
    } else {
        md_table_code(doc_id)
    }
}

fn format_owners(kg: &KnowledgeGraph, doc_id: &str) -> String {
    let Some(doc) = kg.docs.get(doc_id) else {
        return "—".to_string();
    };
    if doc.owners.is_empty() {
        return "—".to_string();
    }
    doc.owners
        .iter()
        .map(|o| md_table_code(o))
        .collect::<Vec<_>>()
        .join(", ")
}

/// How an acknowledged anchor changed, as a phrase for a list or a table cell.
pub fn reack_change_phrase(r: &crate::lock::Reack, in_table: bool) -> String {
    let prev = r
        .retargeted_from
        .as_deref()
        .map(if in_table { md_table_code } else { md_code });
    if r.text_changed {
        let moved = prev.map(|prev| format!(", moved from {prev}"));
        return format!(
            "source text differs, under other hash rules{}",
            moved.unwrap_or_default()
        );
    }
    match (r.signature_changed, r.body_changed, &prev) {
        (true, true, Some(prev)) => format!("signature and body changed, moved from {prev}"),
        (true, true, None) => "signature and body changed".to_string(),
        (true, false, Some(prev)) => format!("signature changed, moved from {prev}"),
        (true, false, None) => "signature changed".to_string(),
        (false, true, Some(prev)) => format!("body changed, moved from {prev}"),
        (false, true, None) => "body changed".to_string(),
        (false, false, Some(prev)) => format!("moved from {prev}, code identical"),
        (false, false, None) => "moved, code identical".to_string(),
    }
}

fn unack_issue_label(code: &str) -> &'static str {
    match code {
        "E_BROKEN_ANCHOR" | "E_BROKEN_DOC_LINK" => "Broken link",
        "E_AMBIGUOUS_ANCHOR" => "Ambiguous link",
        "E_SIGNATURE_DRIFT" => "Signature changed",
        "W_INTENT_CHANGED" => "Rule edited",
        "W_BINDING_DOC_REMOVED" => "Rule removed",
        "W_UNAPPROVED_SUPERSESSION" => "Unapproved supersession",
        "W_INVALID_SUPERSESSION" => "Invalid supersession",
        "W_BODY_DRIFT" => "Unchecked code",
        "W_FILE_DRIFT" => "File changed",
        "W_ANCHOR_RETARGETED" => "Symbol moved",
        "W_UNLOCKED_DOC" | "W_UNLOCKED_ANCHOR" => "Not tracked yet",
        "W_STALE_LOCK_ENTRY" => "Link removed",
        "W_NO_LOCK" | "W_LEGACY_LOCK" => "Lock missing",
        UNCLASSIFIED_DRIFT => "Source text differs",
        HASH_RULES_CHANGED => "Can't compare",
        STALE_REGION => "Generated text differs",
        NO_CODE_READ => "No code read",
        UNCHECKED_ANCHOR => "Link not checked",
        SETTING_WEAKENED => "Check weakened",
        ROOT_REMOVED => "Folder not read",
        SOURCE_RULE_WEAKENED => "Path rule weakened",
        LINK_NO_DOC | LINK_NO_CODE | LINK_NO_SECTION => "Link matches nothing",
        LINK_REMOVED => "Context removed",
        CONFIG_NOT_COMPARED => "Can't compare settings",
        _ => "Needs review",
    }
}

/// Whether the item stands on a record that a newer Ply wrote. `ply ack`
/// refuses to replace one, so it can't be the next step.
fn needs_newer_ply(item: &UnacknowledgedItem) -> bool {
    item.help.as_deref() == Some(NEWER_RULES_HELP)
}

fn is_intent_both_changed(item: &UnacknowledgedItem) -> bool {
    item.code == "W_INTENT_CHANGED"
        && item
            .message
            .ends_with("both changed since they were acknowledged")
}

fn unack_what_happened(
    item: &UnacknowledgedItem,
    kg: &KnowledgeGraph,
    opts: &RenderOptions<'_>,
) -> String {
    let allow_link = !matches!(
        item.code,
        "E_BROKEN_ANCHOR"
            | "E_BROKEN_DOC_LINK"
            | "W_STALE_LOCK_ENTRY"
            | "W_UNAPPROVED_SUPERSESSION"
            | "W_INVALID_SUPERSESSION"
    );
    let anchor_fmt = item
        .anchor
        .as_deref()
        .map(|a| format_anchor_cell(a, opts, true, allow_link));
    match (item.code, anchor_fmt) {
        ("E_BROKEN_ANCHOR", Some(a))
            if item.message.ends_with(" not found")
                || item.message.ends_with(" does not exist") =>
        {
            format!("{a} no longer exists")
        }
        ("E_BROKEN_DOC_LINK", Some(a)) => format!("Referenced doc {a} not found"),
        ("E_SIGNATURE_DRIFT", Some(a)) => {
            format!("Signature of {a} changed since last check")
        }
        ("W_BODY_DRIFT", Some(a)) => format!("Body of {a} changed since last check"),
        ("W_FILE_DRIFT", Some(a)) => format!("Content of {a} changed since last check"),
        (UNCLASSIFIED_DRIFT, Some(a)) => format!(
            "The source text of {a} isn't what was last checked; another version of Ply wrote the lock, so this can be formatting, or a change in what Ply reads"
        ),
        ("W_ANCHOR_RETARGETED", Some(a)) => format!("{a} resolved to a moved symbol"),
        ("W_UNLOCKED_ANCHOR", Some(a)) => format!("{a} has no lock record yet"),
        ("W_STALE_LOCK_ENTRY", Some(a)) => format!("Link to {a} was removed from doc"),
        ("W_UNAPPROVED_SUPERSESSION", _) => match item.anchor.as_deref() {
            Some(target) => format!(
                "Non-binding doc declares `supersedes` targeting binding rule {}",
                format_doc_cell(kg, target, None, opts)
            ),
            None => md_text(&item.message),
        },
        ("W_INTENT_CHANGED", _) if is_intent_both_changed(item) => {
            "Binding rule wording and its anchored code both changed".to_string()
        }
        ("W_INTENT_CHANGED", _) => "Binding rule wording was edited since last check".to_string(),
        ("W_BINDING_DOC_REMOVED", _) => {
            "Binding rule was deleted or downgraded from binding".to_string()
        }
        ("W_UNLOCKED_DOC", _) => "New binding rule has no lock record yet".to_string(),
        _ => md_text(&item.message),
    }
}

fn unack_next_step(item: &UnacknowledgedItem) -> String {
    let ack_cmd = match item.doc.as_deref().filter(|id| is_safe_cli_doc_id(id)) {
        Some(id) => format!("`ply ack {id}`"),
        None => "`ply ack`".to_string(),
    };
    match item.code {
        "E_BROKEN_ANCHOR" | "E_AMBIGUOUS_ANCHOR" => item
            .help
            .as_deref()
            .map(md_text)
            .unwrap_or_else(|| "Update the link or restore the missing target".to_string()),
        "E_BROKEN_DOC_LINK" => "Update or restore the referenced doc".to_string(),
        UNCLASSIFIED_DRIFT if needs_newer_ply(item) => md_text(NEWER_RULES_HELP),
        "E_SIGNATURE_DRIFT" | "W_BODY_DRIFT" | "W_FILE_DRIFT" | UNCLASSIFIED_DRIFT => {
            if item.is_binding {
                format!("Confirm the binding rule still holds, then run {ack_cmd}")
            } else {
                format!("Confirm the doc is still accurate, then run {ack_cmd}")
            }
        }
        "W_INTENT_CHANGED" => {
            if is_intent_both_changed(item) {
                format!(
                    "Confirm the rule was not rewritten to fit the code (human approval required), then run {ack_cmd}"
                )
            } else {
                format!("Requires explicit human approval, then run {ack_cmd}")
            }
        }
        "W_BINDING_DOC_REMOVED" => {
            format!(
                "Removing or downgrading a binding rule needs human approval, then run {ack_cmd}"
            )
        }
        "W_UNAPPROVED_SUPERSESSION" => {
            "Remove `supersedes`, or get human approval to mark the binding rule `superseded_by` (cannot be cleared with `ply ack`)"
                .to_string()
        }
        "W_INVALID_SUPERSESSION" => {
            "Remove `supersedes` from the doc that can't retire the other one (cannot be cleared with `ply ack`)"
                .to_string()
        }
        "W_UNLOCKED_DOC" | "W_UNLOCKED_ANCHOR" => format!("Run {ack_cmd} to start tracking drift"),
        "W_STALE_LOCK_ENTRY" => {
            format!("If removing the link was intended, run {ack_cmd}")
        }
        "W_ANCHOR_RETARGETED" => format!("Run {ack_cmd} to record the move"),
        "W_NO_LOCK" | "W_LEGACY_LOCK" => {
            "Review anchored docs against the code, then run `ply ack`".to_string()
        }
        _ => item
            .help
            .as_deref()
            .map(md_text)
            .unwrap_or_else(|| format!("Review the change, then run {ack_cmd}")),
    }
}

fn is_safe_cli_doc_id(id: &str) -> bool {
    !id.is_empty()
        && !id.starts_with('-')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_' | '.'))
}

struct ReportAnalysis<'a> {
    binding_docs: BTreeSet<&'a str>,
    removed_bindings: BTreeSet<&'a str>,
    added_bindings: BTreeSet<&'a str>,
    high_scrutiny_acked_docs: BTreeSet<&'a str>,
    unack_binding_alteration: bool,
    edited_with_code_docs: BTreeSet<&'a str>,
    edited_only_docs: BTreeSet<&'a str>,
    /// Binding docs whose earlier text hash can't be compared with the new
    /// one, so that an edit to the rule might be hidden there.
    rehashed_text_docs: BTreeSet<&'a str>,
    unapproved_supersession_count: usize,
    /// Items about `ply.toml` checking less than at the base.
    config_items: usize,
    /// Whether those items say only that Ply couldn't compare the settings.
    config_not_compared: bool,
    binding_anchors_removed_count: usize,
    /// Docs that were binding at the base and are out of force on the branch.
    retired_bindings: BTreeSet<&'a str>,
    binding_drift_docs: BTreeSet<&'a str>,
    ref_drift_docs: BTreeSet<&'a str>,
    /// Advisory docs outside `ref_drift_docs` whose code might have changed.
    ref_uncertain_docs: BTreeSet<&'a str>,
    ref_links_added_count: usize,
    ref_links_added_docs: BTreeSet<&'a str>,
    ref_links_removed_count: usize,
    ref_links_removed_docs: BTreeSet<&'a str>,
    binding_links_added_docs: BTreeSet<&'a str>,
}

impl<'a> ReportAnalysis<'a> {
    fn build(report: &'a PrReport, kg: &'a KnowledgeGraph) -> Self {
        let mut removed_bindings: BTreeSet<&'a str> = BTreeSet::new();
        for doc in &report.binding_removed {
            removed_bindings.insert(doc.as_str());
        }
        for doc in &report.acknowledged.binding_removed {
            removed_bindings.insert(doc.as_str());
        }
        for item in &report.unacknowledged {
            if item.code == "W_BINDING_DOC_REMOVED" {
                if let Some(doc) = item.doc.as_deref() {
                    removed_bindings.insert(doc);
                }
            }
        }

        let mut added_bindings: BTreeSet<&'a str> = BTreeSet::new();
        for doc in &report.binding_added {
            added_bindings.insert(doc.as_str());
        }
        for doc in &report.acknowledged.binding_added {
            added_bindings.insert(doc.as_str());
        }

        let mut binding_docs: BTreeSet<&'a str> = BTreeSet::new();
        for (id, doc) in &kg.docs {
            if doc.is_binding() {
                binding_docs.insert(id.as_str());
            }
        }
        for id in report.binding_evidence.keys() {
            binding_docs.insert(id.as_str());
        }
        binding_docs.extend(removed_bindings.iter().copied());
        binding_docs.extend(added_bindings.iter().copied());
        for doc in &report.acknowledged.intent_changed {
            binding_docs.insert(doc.as_str());
        }
        for item in &report.unacknowledged {
            if item.is_binding && item.code != "W_UNAPPROVED_SUPERSESSION" {
                if let Some(doc) = item.doc.as_deref() {
                    binding_docs.insert(doc);
                }
            }
        }

        let mut acked_code_drift_docs: BTreeSet<&'a str> = BTreeSet::new();
        for r in report
            .acknowledged
            .reacked
            .iter()
            .filter(|r| !r.text_changed)
        {
            acked_code_drift_docs.insert(r.doc.as_str());
        }
        for (doc, _) in &report.acknowledged.files_reacked {
            acked_code_drift_docs.insert(doc.as_str());
        }

        let mut high_scrutiny_acked_docs: BTreeSet<&'a str> = BTreeSet::new();
        for doc in &report.acknowledged.binding_removed {
            high_scrutiny_acked_docs.insert(doc.as_str());
        }
        // Include unacknowledged binding_removed that isn't already represented as a diagnostic.
        let unack_removed_docs: BTreeSet<&'a str> = report
            .unacknowledged
            .iter()
            .filter(|i| i.code == "W_BINDING_DOC_REMOVED")
            .filter_map(|i| i.doc.as_deref())
            .collect();
        for doc in &report.binding_removed {
            if !unack_removed_docs.contains(doc.as_str()) {
                high_scrutiny_acked_docs.insert(doc.as_str());
            }
        }

        let mut edited_with_code_docs: BTreeSet<&'a str> = BTreeSet::new();
        let mut edited_only_docs: BTreeSet<&'a str> = BTreeSet::new();
        for doc in &report.acknowledged.intent_changed {
            high_scrutiny_acked_docs.insert(doc.as_str());
            if acked_code_drift_docs.contains(doc.as_str()) {
                edited_with_code_docs.insert(doc.as_str());
            } else {
                edited_only_docs.insert(doc.as_str());
            }
        }
        for item in &report.unacknowledged {
            if item.code == "W_INTENT_CHANGED" {
                if let Some(doc) = item.doc.as_deref() {
                    if is_intent_both_changed(item) {
                        edited_only_docs.remove(doc);
                        edited_with_code_docs.insert(doc);
                    } else if !edited_with_code_docs.contains(doc) {
                        edited_only_docs.insert(doc);
                    }
                }
            }
        }

        let rehashed_text_docs: BTreeSet<&'a str> = report
            .acknowledged
            .rehashed
            .iter()
            .filter(|r| r.anchor.is_none())
            .map(|r| r.doc.as_str())
            .collect();

        let mut binding_anchors_removed_count = 0usize;
        let mut ref_links_removed_count = 0usize;
        let mut ref_links_removed_docs: BTreeSet<&'a str> = BTreeSet::new();
        for (doc, _) in &report.acknowledged.anchors_removed {
            if binding_docs.contains(doc.as_str()) {
                high_scrutiny_acked_docs.insert(doc.as_str());
                binding_anchors_removed_count += 1;
            } else {
                ref_links_removed_count += 1;
                ref_links_removed_docs.insert(doc.as_str());
            }
        }

        let unapproved_supersession_count = report
            .unacknowledged
            .iter()
            .filter(|i| i.code == "W_UNAPPROVED_SUPERSESSION")
            .count();

        let config_items = report
            .unacknowledged
            .iter()
            .filter(|i| is_config_code(i.code))
            .count();

        let config_not_compared = report
            .unacknowledged
            .iter()
            .any(|i| i.code == CONFIG_NOT_COMPARED);

        let unack_binding_alteration = report.unacknowledged.iter().any(|item| {
            matches!(
                item.code,
                "W_INTENT_CHANGED" | "W_BINDING_DOC_REMOVED" | "W_UNAPPROVED_SUPERSESSION"
            ) || (item.is_binding && item.code == "W_STALE_LOCK_ENTRY")
        });

        let mut binding_drift_docs: BTreeSet<&'a str> = BTreeSet::new();
        let mut ref_drift_docs: BTreeSet<&'a str> = BTreeSet::new();
        let mut ref_uncertain_docs: BTreeSet<&'a str> = BTreeSet::new();
        for r in &report.acknowledged.reacked {
            if binding_docs.contains(r.doc.as_str()) {
                binding_drift_docs.insert(r.doc.as_str());
            } else if r.text_changed {
                ref_uncertain_docs.insert(r.doc.as_str());
            } else {
                ref_drift_docs.insert(r.doc.as_str());
            }
        }
        for (doc, _) in &report.acknowledged.files_reacked {
            if binding_docs.contains(doc.as_str()) {
                binding_drift_docs.insert(doc.as_str());
            } else {
                ref_drift_docs.insert(doc.as_str());
            }
        }
        ref_uncertain_docs.retain(|doc| !ref_drift_docs.contains(doc));

        let mut ref_links_added_count = 0usize;
        let mut ref_links_added_docs: BTreeSet<&'a str> = BTreeSet::new();
        let mut binding_links_added_docs: BTreeSet<&'a str> = BTreeSet::new();
        for (doc, _) in &report.acknowledged.anchors_added {
            if binding_docs.contains(doc.as_str()) {
                binding_links_added_docs.insert(doc.as_str());
            } else {
                ref_links_added_count += 1;
                ref_links_added_docs.insert(doc.as_str());
            }
        }

        Self {
            binding_docs,
            removed_bindings,
            added_bindings,
            high_scrutiny_acked_docs,
            unack_binding_alteration,
            edited_with_code_docs,
            edited_only_docs,
            rehashed_text_docs,
            unapproved_supersession_count,
            config_items,
            config_not_compared,
            binding_anchors_removed_count,
            retired_bindings: (report.retired.iter())
                .filter(|r| r.is_binding)
                .map(|r| r.doc.as_str())
                .collect(),
            binding_drift_docs,
            ref_drift_docs,
            ref_uncertain_docs,
            ref_links_added_count,
            ref_links_added_docs,
            ref_links_removed_count,
            ref_links_removed_docs,
            binding_links_added_docs,
        }
    }

    /// Whether a binding rule was certainly edited, removed, downgraded, or
    /// retired.
    fn is_altered(&self) -> bool {
        !self.high_scrutiny_acked_docs.is_empty()
            || self.unack_binding_alteration
            || !self.retired_bindings.is_empty()
    }

    /// Whether a binding rule was altered or might have been.
    fn rules_at_risk(&self) -> bool {
        self.is_altered() || !self.rehashed_text_docs.is_empty()
    }

    fn is_caution(&self) -> bool {
        self.rules_at_risk() || self.config_items > 0
    }
}

/// Renders a [`PrReport`] as a single Markdown pull request comment body using
/// default options (no clickable file links or Job Summary link).
///
/// When nothing was touched, the output is a single line. Otherwise, the comment
/// opens with a plain-language GitHub Alert banner (`[!CAUTION]`, `[!WARNING]`,
/// or `[!NOTE]`), promotes unreviewed issues and binding rules to the top, and
/// collapses routine reference-doc and link updates inside `<details>` blocks.
pub fn render_pr_markdown(report: &PrReport, kg: &KnowledgeGraph) -> String {
    render_pr_markdown_with(report, kg, &RenderOptions::default())
}

/// Renders a [`PrReport`] as a GitHub Actions Job Summary (`GITHUB_STEP_SUMMARY`),
/// including expanded link lists and paired rule-vs-code diff evidence.
pub fn render_job_summary_markdown(
    report: &PrReport,
    kg: &KnowledgeGraph,
    opts: &RenderOptions<'_>,
) -> String {
    let summary_opts = RenderOptions {
        link_base: opts.link_base,
        link_prefix: opts.link_prefix,
        summary_url: None,
        syms: opts.syms,
        include_evidence: true,
    };
    render_pr_markdown_with(report, kg, &summary_opts)
}

/// Renders a [`PrReport`] as GitHub Flavored Markdown with the given [`RenderOptions`].
pub fn render_pr_markdown_with(
    report: &PrReport,
    kg: &KnowledgeGraph,
    opts: &RenderOptions<'_>,
) -> String {
    if report.is_clean() {
        return render_clean_markdown(report, opts);
    }

    let analysis = ReportAnalysis::build(report, kg);
    let mut out = String::new();

    render_alert_banner(&mut out, report, &analysis);
    render_unacknowledged_section(&mut out, report, kg, opts);
    render_retired_section(&mut out, report, kg, opts);
    render_high_scrutiny_section(&mut out, report, kg, &analysis, opts);
    render_rule_edits_section(&mut out, report, kg, opts);
    render_binding_spot_check_section(&mut out, report, kg, &analysis, opts);
    render_rehashed_section(&mut out, report, kg, &analysis, opts);
    render_reference_docs_section(&mut out, report, kg, &analysis, opts);
    render_doc_links_section(&mut out, report, kg, &analysis, opts);
    if opts.include_evidence {
        render_evidence_section(&mut out, report, kg, opts);
    }
    render_footer(&mut out, report, opts);

    out.trim_end().to_string()
}

fn render_clean_markdown(report: &PrReport, opts: &RenderOptions<'_>) -> String {
    let base = md_code(&report.base);
    let summary_link = if !opts.include_evidence {
        opts.summary_url
            .and_then(sanitize_url)
            .map(|url| format!(" · [Job summary]({url})"))
            .unwrap_or_default()
    } else {
        String::new()
    };

    let tracked = tracked_files_clause(report);

    if notes_on_binding(report) {
        let line = noted_drift_line(report).unwrap_or_default();
        return format!(
            "Ply: **Binding rules might be affected** — compared against {base}. {line} {tracked}.{summary_link}"
        );
    }
    if report.counts.advisory_uncertain > 0 || report.acknowledged.carried_over > 0 {
        let line = noted_drift_line(report).unwrap_or_default();
        return format!(
            "Ply: **No binding rules affected** — compared against {base}. {line} {tracked}.{summary_link}"
        );
    }
    // `scripts/action/pr-report.sh` reads the two bold phrases of a change
    // that touched nothing, to set `is-clean`.
    match report.counts.advisory_drift {
        0 if tracks_no_changed_file(report) => format!(
            "Ply: **No tracked files changed** — {tracked}, so this report says nothing about them (compared against {base}).{summary_link}"
        ),
        0 => format!(
            "Ply: **No anchored code changed** — {} (compared against {base}).{summary_link}",
            compared_clause(report)
        ),
        n => format!(
            "Ply: **No binding rules affected** — code under {} in advisory docs changed (`ply check` lists {} as {}; compared against {base}). {tracked}.{summary_link}",
            plural(n, "anchor", "anchors"),
            if n == 1 { "it" } else { "them" },
            if n == 1 { "a note" } else { "notes" },
        ),
    }
}

fn render_alert_banner(out: &mut String, report: &PrReport, a: &ReportAnalysis<'_>) {
    if a.is_caution() {
        let mut policy_parts = Vec::new();
        let removed_count = a.removed_bindings.len();
        if removed_count > 0 {
            policy_parts.push(format!(
                "{} removed or downgraded",
                plural(removed_count, "binding rule", "binding rules")
            ));
        }
        if !a.retired_bindings.is_empty() {
            policy_parts.push(format!(
                "{} retired",
                plural(a.retired_bindings.len(), "binding rule", "binding rules")
            ));
        }
        if !a.edited_with_code_docs.is_empty() {
            policy_parts.push(format!(
                "{} edited alongside code",
                plural(
                    a.edited_with_code_docs.len(),
                    "binding rule",
                    "binding rules"
                )
            ));
        }
        if !a.edited_only_docs.is_empty() {
            policy_parts.push(format!(
                "{} edited",
                plural(a.edited_only_docs.len(), "binding rule", "binding rules")
            ));
        }
        if !a.rehashed_text_docs.is_empty() {
            policy_parts.push(format!(
                "{} whose text Ply can't compare with the earlier version",
                plural(a.rehashed_text_docs.len(), "binding rule", "binding rules")
            ));
        }
        if a.unapproved_supersession_count > 0 {
            policy_parts.push(plural(
                a.unapproved_supersession_count,
                "unapproved supersession of a binding rule",
                "unapproved supersessions of binding rules",
            ));
        }
        let unack_binding_links_removed = report
            .unacknowledged
            .iter()
            .filter(|i| i.is_binding && i.code == "W_STALE_LOCK_ENTRY")
            .count();
        let total_links_removed = a.binding_anchors_removed_count + unack_binding_links_removed;
        if total_links_removed > 0 {
            policy_parts.push(format!(
                "{} removed from binding rules",
                plural(total_links_removed, "link", "links")
            ));
        }

        if a.config_items > 0 {
            policy_parts.push(if a.config_not_compared {
                "settings in `ply.toml` that Ply can't compare with the base".to_string()
            } else {
                format!(
                    "{} weakened in `ply.toml`",
                    plural(a.config_items, "setting", "settings")
                )
            });
        }

        let summary = join_english(&policy_parts);
        let altered = if a.is_altered() {
            "binding rules were altered"
        } else if a.rules_at_risk() {
            "binding rules might have been altered"
        } else if a.config_not_compared {
            "`ply.toml` might check less than the base"
        } else {
            "`ply.toml` checks less than the base"
        };
        let _ = writeln!(out, "> [!CAUTION]");
        if !report.unacknowledged.is_empty() {
            let needs_phrase = if report.counts.unacknowledged == 1 {
                "1 item needs review".to_string()
            } else {
                format!("{} items need review", report.counts.unacknowledged)
            };
            let _ = writeln!(
                out,
                "> **Ply: Pause and verify — {altered} and {needs_phrase}**"
            );
            if summary.is_empty() {
                let _ = writeln!(
                    out,
                    "> Confirm guardrails were not weakened and resolve unreviewed items before merging."
                );
            } else {
                let _ = writeln!(
                    out,
                    "> {}. Confirm guardrails were not weakened and resolve unreviewed items before merging.",
                    capitalize_first(&summary)
                );
            }
        } else {
            let _ = writeln!(out, "> **Ply: Pause and verify — {altered}**");
            if summary.is_empty() {
                let _ = writeln!(
                    out,
                    "> Even though `ply ack` was run, binding rules changed. Confirm guardrails were not weakened to make the change pass."
                );
            } else {
                let _ = writeln!(
                    out,
                    "> Even though `ply ack` was run, this change includes {summary}. Confirm guardrails were not weakened to make the change pass."
                );
            }
        }
    } else if !report.unacknowledged.is_empty() {
        let mut broken = 0usize;
        let mut sig = 0usize;
        let mut lock_missing = 0usize;
        let mut other_rules = false;
        let mut no_code_read = false;
        let mut unchecked_links = 0usize;
        let mut binding_items = 0usize;
        let mut ref_items = 0usize;

        for i in &report.unacknowledged {
            if matches!(
                i.code,
                "E_BROKEN_ANCHOR" | "E_AMBIGUOUS_ANCHOR" | "E_BROKEN_DOC_LINK"
            ) {
                broken += 1;
            } else if i.code == "E_SIGNATURE_DRIFT" {
                sig += 1;
            } else if matches!(i.code, "W_NO_LOCK" | "W_LEGACY_LOCK") {
                lock_missing += 1;
            } else if i.code == HASH_RULES_CHANGED {
                other_rules = true;
            } else if i.code == NO_CODE_READ {
                no_code_read = true;
            } else if i.code == UNCHECKED_ANCHOR {
                unchecked_links += 1;
            } else if i.is_binding {
                binding_items += 1;
            } else {
                ref_items += 1;
            }
        }

        let mut parts = Vec::new();
        if broken > 0 {
            parts.push(plural(broken, "broken link", "broken links"));
        }
        if sig > 0 {
            parts.push(plural(sig, "signature change", "signature changes"));
        }
        if binding_items > 0 {
            parts.push(format!(
                "{} on binding rules",
                plural(binding_items, "unreviewed change", "unreviewed changes")
            ));
        }
        if ref_items > 0 {
            parts.push(format!(
                "{} in reference docs",
                plural(ref_items, "unreviewed change", "unreviewed changes")
            ));
        }
        if lock_missing > 0 {
            parts.push("no usable lock baseline yet".to_string());
        }
        if other_rules {
            parts.push("a lock that another version of Ply wrote".to_string());
        }
        if unchecked_links > 0 {
            parts.push(format!(
                "{} that Ply didn't check",
                plural(unchecked_links, "link", "links")
            ));
        }
        if no_code_read {
            parts.push("no source file read".to_string());
        }

        let _ = writeln!(out, "> [!WARNING]");
        let _ = writeln!(
            out,
            "> **Ply: Needs review — {} may be out of sync**",
            plural(report.counts.unacknowledged, "item", "items")
        );
        let _ = writeln!(
            out,
            "> {}. Check whether the docs are stale or the code needs adjustment before merging.",
            capitalize_first(&join_english(&parts))
        );
    } else {
        let _ = writeln!(out, "> [!NOTE]");
        if !a.binding_drift_docs.is_empty() {
            let _ = writeln!(
                out,
                "> **Ply: {} touched (acknowledged by the author)**",
                plural(a.binding_drift_docs.len(), "binding rule", "binding rules")
            );
        } else if !a.added_bindings.is_empty() {
            let _ = writeln!(
                out,
                "> **Ply: {} added (acknowledged by the author)**",
                plural(
                    a.added_bindings.len(),
                    "new binding rule",
                    "new binding rules"
                )
            );
        } else if !a.binding_links_added_docs.is_empty() {
            let _ = writeln!(
                out,
                "> **Ply: {} updated with new code links (acknowledged by the author)**",
                plural(
                    a.binding_links_added_docs.len(),
                    "binding rule",
                    "binding rules"
                )
            );
        } else if !report.acknowledged.rehashed.is_empty() {
            let _ = writeln!(
                out,
                "> **Ply: {} written under new hash rules**",
                plural(
                    report.acknowledged.rehashed.len(),
                    "lock record",
                    "lock records"
                )
            );
        } else if notes_on_binding(report) || report.retired_unknown.is_some() {
            let _ = writeln!(out, "> **Ply: Binding rules might be affected**");
        } else if report.acknowledged.is_empty() {
            // Nothing in the lock changed, so there is no `ply ack` to name.
            let _ = writeln!(
                out,
                "> **Ply: No binding rules affected — {} retired**",
                plural(report.retired.len(), "reference doc", "reference docs")
            );
        } else {
            let _ = writeln!(
                out,
                "> **Ply: No binding rules affected — reference doc updates acknowledged by the author**"
            );
        }

        let mut extra = Vec::new();
        if !a.ref_drift_docs.is_empty() {
            // The change count is in the reference section's <summary>,
            // which renders whenever this line does.
            extra.push(format!(
                "{} had code changes",
                plural(a.ref_drift_docs.len(), "reference doc", "reference docs")
            ));
        }
        if !a.ref_uncertain_docs.is_empty() {
            extra.push(format!(
                "{} might have code changes",
                plural(
                    a.ref_uncertain_docs.len(),
                    "reference doc",
                    "reference docs"
                )
            ));
        }
        if a.ref_links_added_count > 0 {
            extra.push(format!(
                "{} added across {}",
                plural(a.ref_links_added_count, "new link", "new links"),
                plural(a.ref_links_added_docs.len(), "doc", "docs")
            ));
        }
        if a.ref_links_removed_count > 0 {
            extra.push(format!(
                "{} removed across {}",
                plural(a.ref_links_removed_count, "link", "links"),
                plural(a.ref_links_removed_docs.len(), "doc", "docs")
            ));
        }
        if !report.retired.is_empty() && !report.acknowledged.is_empty() {
            extra.push(format!(
                "{} retired",
                plural(report.retired.len(), "reference doc", "reference docs")
            ));
        }

        let mut body = String::from(if notes_on_binding(report) {
            "No broken links, no rule edits, and no unacknowledged drift above a note."
        } else {
            "No broken links, no rule edits, and no unacknowledged drift."
        });
        if !extra.is_empty() {
            let _ = write!(body, " {}.", capitalize_first(&join_english(&extra)));
        }
        if let Some(adv) = noted_drift_line(report) {
            let _ = write!(body, " {adv}");
        }
        let _ = writeln!(out, "> {body}");
        return;
    }

    if let Some(adv) = noted_drift_line(report) {
        let _ = writeln!(out, "> {adv}");
    }
}

fn render_unacknowledged_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    opts: &RenderOptions<'_>,
) {
    if report.unacknowledged.is_empty() {
        return;
    }

    let _ = writeln!(
        out,
        "\n#### Needs review ({})\n",
        report.unacknowledged.len()
    );
    let _ = writeln!(out, "| Issue | Rule / Doc | What happened | Next step |");
    let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");

    let mut ack_doc_ids: BTreeSet<&str> = BTreeSet::new();
    let mut needs_full_ack = false;
    let mut has_broken = false;
    let mut has_ackable = false;

    for item in &report.unacknowledged {
        if matches!(item.code, "W_NO_LOCK" | "W_LEGACY_LOCK") {
            needs_full_ack = true;
            has_ackable = true;
        } else if item.code == HASH_RULES_CHANGED || needs_newer_ply(item) {
            // The item's next step says whether to ack or to upgrade Ply.
        } else if is_config_code(item.code) || is_link_code(item.code) || item.code == STALE_REGION
        {
            // An ack writes only the lock, so it clears neither a setting, nor
            // an entry in the links file, nor a generated region.
        } else if matches!(item.code, NO_CODE_READ | UNCHECKED_ANCHOR) {
            // Only `code` in `ply.toml`, or an edit to the doc, clears these.
        } else if !matches!(
            item.code,
            "W_UNAPPROVED_SUPERSESSION" | "W_INVALID_SUPERSESSION"
        ) {
            has_ackable = true;
            if let Some(doc_id) = item.doc.as_deref() {
                ack_doc_ids.insert(doc_id);
            }
        }
        if matches!(
            item.code,
            "E_BROKEN_ANCHOR" | "E_AMBIGUOUS_ANCHOR" | "E_BROKEN_DOC_LINK"
        ) {
            has_broken = true;
        }

        let issue = unack_issue_label(item.code);
        let line_opt = (item.line > 0).then_some(item.line);

        let mut rule_cell = match item.doc.as_deref() {
            Some(doc_id) => format_doc_cell(kg, doc_id, line_opt, opts),
            None => md_table_code(&item.path),
        };

        let mut sub_parts = Vec::new();
        if item.doc.is_some() && !item.path.is_empty() {
            let loc = if item.line > 0 {
                format!("{}:{}", item.path, item.line)
            } else {
                item.path.clone()
            };
            sub_parts.push(md_table_code(&loc));
        }
        if item.is_binding && item.code != "W_UNAPPROVED_SUPERSESSION" {
            sub_parts.push("binding".to_string());
        }
        if let Some(doc_id) = item.doc.as_deref() {
            if let Some(doc) = kg.docs.get(doc_id) {
                if item.is_binding
                    && item.code != "W_UNAPPROVED_SUPERSESSION"
                    && !doc.owners.is_empty()
                {
                    sub_parts.push(format_owners(kg, doc_id));
                }
            }
        }
        if !sub_parts.is_empty() {
            let _ = write!(rule_cell, "<br><sub>{}</sub>", sub_parts.join(" · "));
        }

        if let (Some(doc_id), Some(anchor_str)) = (item.doc.as_deref(), item.anchor.as_deref()) {
            if let Some(doc) = kg.docs.get(doc_id) {
                if let Some(anchor) = find_anchor_in_doc(doc, anchor_str) {
                    if let Some(claim) = extract_anchor_claim(doc, anchor) {
                        let _ = write!(rule_cell, "<br><sub>*“{}”*</sub>", md_text(&claim));
                    }
                }
            }
        }

        let what = unack_what_happened(item, kg, opts);
        let next = unack_next_step(item);
        let _ = writeln!(out, "| **{issue}** | {rule_cell} | {what} | {next} |");
    }

    if has_ackable {
        let safe_ids: Vec<&str> = ack_doc_ids
            .iter()
            .copied()
            .filter(|id| is_safe_cli_doc_id(id))
            .collect();
        let cmd = if needs_full_ack
            || safe_ids.is_empty()
            || safe_ids.len() != ack_doc_ids.len()
            || safe_ids.len() > 6
        {
            "ply ack".to_string()
        } else {
            format!("ply ack {}", safe_ids.join(" "))
        };
        let _ = writeln!(out, "\n<details>");
        let _ = writeln!(
            out,
            "<summary>Command to record review after checking</summary>\n"
        );
        if has_broken {
            let _ = writeln!(
                out,
                "Fix broken or ambiguous links first, confirm the rules still hold, then run:\n"
            );
        }
        let _ = writeln!(out, "```bash\n{cmd}\n```");
        let _ = writeln!(out, "\n</details>");
    }
}

/// Every doc that the change takes out of force, with the edit that does it,
/// because that edit is often in another file.
fn render_retired_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    opts: &RenderOptions<'_>,
) {
    if let Some(line) = retired_unknown_line(report) {
        let _ = writeln!(out, "\n{}", md_text(&line));
    }
    if report.retired.is_empty() {
        return;
    }
    let _ = writeln!(out, "\n#### Docs retired ({})\n", report.retired.len());
    let _ = writeln!(
        out,
        "Agents no longer get these docs, and Ply no longer checks them for drift.\n"
    );
    let _ = writeln!(out, "| Doc | What retires it | Owners |");
    let _ = writeln!(out, "| :--- | :--- | :--- |");
    for retired in &report.retired {
        let mut cell = format_doc_cell(kg, &retired.doc, None, opts);
        let path = kg.docs.get(&retired.doc).map(doc_path_str);
        let _ = write!(
            cell,
            "<br><sub>{}{}</sub>",
            md_table_code(path.as_deref().unwrap_or(&retired.doc)),
            if retired.is_binding {
                " · binding"
            } else {
                ""
            },
        );
        let _ = writeln!(
            out,
            "| {cell} | {} | {} |",
            capitalize_first(&retired.cause.describe(md_table_code)),
            format_owners(kg, &retired.doc),
        );
    }
}

fn render_high_scrutiny_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    a: &ReportAnalysis<'_>,
    opts: &RenderOptions<'_>,
) {
    if a.high_scrutiny_acked_docs.is_empty() {
        return;
    }

    let _ = writeln!(
        out,
        "\n#### High-scrutiny binding rule changes ({})\n",
        a.high_scrutiny_acked_docs.len()
    );
    let _ = writeln!(out, "| Risk | Binding rule | What changed | Owners |");
    let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");

    let intent_set: BTreeSet<&str> = report
        .acknowledged
        .intent_changed
        .iter()
        .map(String::as_str)
        .collect();

    for &doc_id in &a.high_scrutiny_acked_docs {
        let is_removed = a.removed_bindings.contains(doc_id);
        let is_edited = intent_set.contains(doc_id);

        let reacked_items: Vec<&crate::lock::Reack> = report
            .acknowledged
            .reacked
            .iter()
            .filter(|r| r.doc == doc_id)
            .collect();
        let file_items: Vec<&str> = report
            .acknowledged
            .files_reacked
            .iter()
            .filter(|(d, _)| d == doc_id)
            .map(|(_, a)| a.as_str())
            .collect();
        let removed_anchors: Vec<&str> = report
            .acknowledged
            .anchors_removed
            .iter()
            .filter(|(d, _)| d == doc_id)
            .map(|(_, a)| a.as_str())
            .collect();
        let added_anchors: Vec<&str> = report
            .acknowledged
            .anchors_added
            .iter()
            .filter(|(d, _)| d == doc_id)
            .map(|(_, a)| a.as_str())
            .collect();
        let is_added = a.added_bindings.contains(doc_id) && !is_removed;

        let has_code_change =
            reacked_items.iter().any(|r| !r.text_changed) || !file_items.is_empty();
        let risk = if is_removed {
            "Rule downgraded / removed"
        } else if is_edited && has_code_change {
            "Rule + code edited"
        } else if is_edited {
            "Rule edited"
        } else {
            "Link removed"
        };

        let mut details = Vec::new();
        if is_removed {
            details.push("no longer marked `authority: binding`".to_string());
        }
        if is_added {
            details.push("added as a binding rule".to_string());
        }
        if is_edited {
            details.push("rule wording edited".to_string());
        }
        for r in &reacked_items {
            details.push(format!(
                "{} ({})",
                format_anchor_cell(&r.anchor, opts, true, true),
                reack_change_phrase(r, true)
            ));
        }
        for anchor in &file_items {
            details.push(format!(
                "{} (file content changed)",
                format_anchor_cell(anchor, opts, true, true)
            ));
        }
        if !removed_anchors.is_empty() {
            let formatted: Vec<String> = removed_anchors
                .iter()
                .map(|anc| format_anchor_cell(anc, opts, true, false))
                .collect();
            details.push(format!(
                "{} removed: {}",
                plural(removed_anchors.len(), "link", "links"),
                formatted.join(", ")
            ));
        }
        if !added_anchors.is_empty() {
            if added_anchors.len() <= 4 {
                let formatted: Vec<String> = added_anchors
                    .iter()
                    .map(|anc| format_anchor_cell(anc, opts, true, true))
                    .collect();
                details.push(format!(
                    "{} added: {}",
                    plural(added_anchors.len(), "link", "links"),
                    formatted.join(", ")
                ));
            } else {
                details.push(format!(
                    "{} added",
                    plural(added_anchors.len(), "link", "links")
                ));
            }
        }

        let first_anchor_line = kg.docs.get(doc_id).and_then(|doc| {
            reacked_items
                .first()
                .and_then(|r| find_anchor_in_doc(doc, &r.anchor))
                .map(|anc| anc.line)
        });
        let mut rule_cell = format_doc_cell(kg, doc_id, first_anchor_line, opts);
        if let Some(doc) = kg.docs.get(doc_id) {
            let _ = write!(
                rule_cell,
                "<br><sub>{}</sub>",
                md_table_code(&doc_path_str(doc))
            );
            if let Some(r) = reacked_items.first() {
                if let Some(anchor) = find_anchor_in_doc(doc, &r.anchor) {
                    if let Some(claim) = extract_anchor_claim(doc, anchor) {
                        let _ = write!(rule_cell, "<br><sub>*“{}”*</sub>", md_text(&claim));
                    }
                }
            }
        }

        let owners = format_owners(kg, doc_id);
        let what = capitalize_first(&join_english(&details));
        let _ = writeln!(out, "| **{risk}** | {rule_cell} | {what} | {owners} |");
    }
}

/// The edited passages of each binding doc, with the changed words marked, so
/// that the reviewer can judge the edit without looking for it.
fn render_rule_edits_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    opts: &RenderOptions<'_>,
) {
    // A comment holds 65,536 characters, and the tables need room too.
    const MAX_COMMENT_BYTES: usize = 24 * 1024;
    const MAX_SUMMARY_BYTES: usize = 256 * 1024;

    if report.rule_edits.is_empty() {
        return;
    }
    let base = md_code(&report.base);
    let mut room = if opts.include_evidence {
        MAX_SUMMARY_BYTES
    } else {
        MAX_COMMENT_BYTES
    };

    let edited: Vec<&RuleEdit> = report
        .rule_edits
        .iter()
        .filter(|edit| !edit.passages.is_empty())
        .collect();
    if !edited.is_empty() {
        let _ = writeln!(
            out,
            "\n#### Rule wording, before and after ({})\n",
            edited.len()
        );
        let _ = writeln!(
            out,
            "<sub>Compared with {base}: <del>removed words</del> and <ins><b>added words</b></ins>.</sub>"
        );
    }
    let mut passages_left_out = 0usize;
    let mut docs_left_out = 0usize;
    let mut docs_to_show = edited.len();
    for edit in edited {
        // Each rule gets an equal share of what is left, so that a long edit
        // to one rule can't push an edit to another out of the comment.
        let share = room / docs_to_show;
        docs_to_show -= 1;
        let mut chunk = format!("\n{}\n", rule_edit_title(kg, edit, opts));
        let mut shown = 0usize;
        for passage in &edit.passages {
            let label = if passage.after.trim().is_empty() {
                format!("Removed from line {}", passage.line)
            } else {
                format!("Line {}", passage.line)
            };
            let text = format!(
                "\n<sub>{label}</sub>\n\n> {}\n",
                neutralize_block_marker(mark_words(passage))
            );
            // Later passages might still fit, but a gap in the middle would
            // read as if nothing changed there.
            if chunk.len() + text.len() > share {
                break;
            }
            chunk.push_str(&text);
            shown += 1;
        }
        let left_out = edit.passages.len() - shown;
        passages_left_out += left_out;
        docs_left_out += usize::from(left_out > 0);
        if shown > 0 {
            room -= chunk.len();
            out.push_str(&chunk);
        }
    }
    if passages_left_out > 0 {
        let full = match opts.summary_url.and_then(sanitize_url) {
            Some(url) if !opts.include_evidence => format!("the [job summary]({url})"),
            _ => "the output of `ply diff <base> --json`".to_string(),
        };
        let _ = writeln!(
            out,
            "\n**{} in {} didn't fit here.** Read the rest in {full} before you approve.",
            plural(
                passages_left_out,
                "more edited passage",
                "more edited passages"
            ),
            plural(docs_left_out, "binding rule", "binding rules")
        );
    }

    let names = |edits: Vec<&RuleEdit>| {
        const MAX_NAMES: usize = 6;
        let mut names: Vec<String> = edits
            .iter()
            .take(MAX_NAMES)
            .map(|edit| rule_edit_title(kg, edit, opts))
            .collect();
        if edits.len() > MAX_NAMES {
            names.push(plural(edits.len() - MAX_NAMES, "more doc", "more docs"));
        }
        join_english(&names)
    };
    let (same, unknown): (Vec<&RuleEdit>, Vec<&RuleEdit>) = report
        .rule_edits
        .iter()
        .filter(|edit| edit.passages.is_empty())
        .partition(|edit| edit.compared);
    if !same.is_empty() {
        let _ = writeln!(
            out,
            "\nThis pull request doesn't change the wording of {}: the text is the same as on {base}.",
            names(same)
        );
    }
    if !unknown.is_empty() {
        let _ = writeln!(
            out,
            "\n**Ply found no earlier text on {base} for {}**, so it can't show what changed.",
            names(unknown)
        );
    }
}

fn rule_edit_title(kg: &KnowledgeGraph, edit: &RuleEdit, opts: &RenderOptions<'_>) -> String {
    if kg.docs.contains_key(&edit.doc) {
        format_doc_cell(kg, &edit.doc, None, opts)
    } else {
        format!("{} (deleted)", md_code(&edit.doc_path))
    }
}

fn render_binding_spot_check_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    a: &ReportAnalysis<'_>,
    opts: &RenderOptions<'_>,
) {
    let mut rows: Vec<(String, String, &'static str)> = Vec::new();
    let mut has_drift_rows = false;
    let unack_unlocked_docs: BTreeSet<&str> = report
        .unacknowledged
        .iter()
        .filter(|i| i.code == "W_UNLOCKED_DOC")
        .filter_map(|i| i.doc.as_deref())
        .collect();

    // 1. Acknowledged code/file drift on binding docs (excluding ones already in High-scrutiny).
    for r in &report.acknowledged.reacked {
        let doc_id = r.doc.as_str();
        if !a.binding_docs.contains(doc_id) || a.high_scrutiny_acked_docs.contains(doc_id) {
            continue;
        }
        let doc = kg.docs.get(doc_id);
        let anchor = doc.and_then(|d| find_anchor_in_doc(d, &r.anchor));
        let line_opt = anchor.map(|anc| anc.line);
        let rule_cell = build_binding_rule_cell(report, kg, doc_id, line_opt, anchor, opts);
        let what = format!(
            "{} ({})",
            format_anchor_cell(&r.anchor, opts, true, true),
            reack_change_phrase(r, true)
        );
        rows.push((rule_cell, what, "Author reviewed"));
        has_drift_rows = true;
    }

    for (doc_id, anchor_str) in &report.acknowledged.files_reacked {
        let doc_id = doc_id.as_str();
        if !a.binding_docs.contains(doc_id) || a.high_scrutiny_acked_docs.contains(doc_id) {
            continue;
        }
        let doc = kg.docs.get(doc_id);
        let anchor = doc.and_then(|d| find_anchor_in_doc(d, anchor_str));
        let line_opt = anchor.map(|anc| anc.line);
        let rule_cell = build_binding_rule_cell(report, kg, doc_id, line_opt, anchor, opts);
        let what = format!(
            "{} (file content changed)",
            format_anchor_cell(anchor_str, opts, true, true)
        );
        rows.push((rule_cell, what, "Author reviewed"));
        has_drift_rows = true;
    }

    // 2. Newly added binding docs (not already listed as unacknowledged W_UNLOCKED_DOC
    //    or subsequently removed/downgraded).
    let mut handled_added_anchors: BTreeSet<&str> = BTreeSet::new();
    for &doc_id in &a.added_bindings {
        if unack_unlocked_docs.contains(doc_id)
            || a.high_scrutiny_acked_docs.contains(doc_id)
            || a.removed_bindings.contains(doc_id)
        {
            continue;
        }
        let added_count = report
            .acknowledged
            .anchors_added
            .iter()
            .filter(|(d, _)| d == doc_id)
            .count();
        handled_added_anchors.insert(doc_id);
        let rule_cell = build_binding_rule_cell(report, kg, doc_id, None, None, opts);
        let what = if added_count > 0 {
            format!(
                "Added as a binding rule ({})",
                plural(added_count, "link", "links")
            )
        } else {
            "Added as a binding rule".to_string()
        };
        rows.push((rule_cell, what, "New binding rule"));
    }

    // 3. New links added to existing binding docs (not already covered above).
    let mut added_by_binding_doc: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (doc_id, anchor_str) in &report.acknowledged.anchors_added {
        let doc_id = doc_id.as_str();
        if a.binding_docs.contains(doc_id)
            && !handled_added_anchors.contains(doc_id)
            && !a.high_scrutiny_acked_docs.contains(doc_id)
            && !a.removed_bindings.contains(doc_id)
        {
            added_by_binding_doc
                .entry(doc_id)
                .or_default()
                .push(anchor_str.as_str());
        }
    }
    for (doc_id, anchors) in added_by_binding_doc {
        let rule_cell = build_binding_rule_cell(report, kg, doc_id, None, None, opts);
        let what = if anchors.len() <= 4 {
            let list: Vec<String> = anchors
                .iter()
                .map(|anc| format_anchor_cell(anc, opts, true, true))
                .collect();
            format!(
                "Added {}: {}",
                plural(anchors.len(), "link", "links"),
                list.join(", ")
            )
        } else {
            format!("Added {}", plural(anchors.len(), "link", "links"))
        };
        rows.push((rule_cell, what, "Author reviewed"));
    }

    if rows.is_empty() {
        return;
    }

    let heading = if has_drift_rows {
        "Binding rules to spot-check"
    } else {
        "Binding rules affected"
    };
    let _ = writeln!(out, "\n#### {heading} ({})\n", rows.len());
    let _ = writeln!(out, "| Rule | What changed | Status |");
    let _ = writeln!(out, "| :--- | :--- | :--- |");
    for (rule_cell, what, status) in rows {
        let _ = writeln!(out, "| {rule_cell} | {what} | {status} |");
    }
}

fn build_binding_rule_cell(
    report: &PrReport,
    kg: &KnowledgeGraph,
    doc_id: &str,
    line_opt: Option<usize>,
    anchor: Option<&Anchor>,
    opts: &RenderOptions<'_>,
) -> String {
    let mut cell = format_doc_cell(kg, doc_id, line_opt, opts);
    let mut sub_parts = Vec::new();
    if let Some(doc) = kg.docs.get(doc_id) {
        let path = doc_path_str(doc);
        let loc = match line_opt.filter(|l| *l > 0) {
            Some(l) => format!("{path}:{l}"),
            None => path,
        };
        sub_parts.push(md_table_code(&loc));
    }
    if let Some(ev) = report.binding_evidence.get(doc_id) {
        sub_parts.push(evidence_label(*ev).to_string());
    }
    if !sub_parts.is_empty() {
        let _ = write!(cell, "<br><sub>{}</sub>", sub_parts.join(" · "));
    }
    if let (Some(doc), Some(anc)) = (kg.docs.get(doc_id), anchor) {
        if let Some(claim) = extract_anchor_claim(doc, anc) {
            let _ = write!(cell, "<br><sub>*“{}”*</sub>", md_text(&claim));
        }
    }
    cell
}

/// The records that changed together with their hash rules. Ply can't say
/// whether the code behind them changed too, so the section says that instead
/// of listing them with the drift that the author acknowledged.
fn render_rehashed_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    a: &ReportAnalysis<'_>,
    opts: &RenderOptions<'_>,
) {
    let rehashed = &report.acknowledged.rehashed;
    if rehashed.is_empty() {
        return;
    }
    let mut by_doc: BTreeMap<&str, usize> = BTreeMap::new();
    for r in rehashed {
        *by_doc.entry(r.doc.as_str()).or_default() += 1;
    }
    let _ = writeln!(
        out,
        "\n#### Written under new hash rules ({})\n",
        rehashed.len()
    );
    let _ = writeln!(
        out,
        "This change replaced lock records that other hash rules wrote, or that didn't name their rules, which happens when Ply is upgraded. Ply can't tell whether the code or text behind them changed too. If this pull request also changes code, review that code against these docs.\n"
    );
    let _ = writeln!(out, "| Document | Records |");
    let _ = writeln!(out, "| :--- | :--- |");
    for (doc_id, count) in by_doc {
        let binding = if a.binding_docs.contains(doc_id) {
            "<br><sub>binding</sub>"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "| {}{binding} | {count} |",
            format_doc_cell(kg, doc_id, None, opts)
        );
    }
}

fn render_reference_docs_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    a: &ReportAnalysis<'_>,
    opts: &RenderOptions<'_>,
) {
    let mut by_doc: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    let mut certain = true;
    for r in &report.acknowledged.reacked {
        if !a.binding_docs.contains(r.doc.as_str()) {
            certain &= !r.text_changed;
            by_doc.entry(r.doc.as_str()).or_default().push((
                format_anchor_cell(&r.anchor, opts, true, true),
                reack_change_phrase(r, true),
            ));
        }
    }
    for (doc_id, anchor_str) in &report.acknowledged.files_reacked {
        if !a.binding_docs.contains(doc_id.as_str()) {
            by_doc.entry(doc_id.as_str()).or_default().push((
                format_anchor_cell(anchor_str, opts, true, true),
                "file content changed".to_string(),
            ));
        }
    }
    if by_doc.is_empty() {
        return;
    }

    let doc_count = by_doc.len();
    let change_count: usize = by_doc.values().map(Vec::len).sum();
    let open = opts.include_evidence
        || (report.unacknowledged.is_empty()
            && a.high_scrutiny_acked_docs.is_empty()
            && a.binding_drift_docs.is_empty()
            && a.added_bindings.is_empty()
            && doc_count <= 8);

    let tag = if open { "<details open>" } else { "<details>" };
    let _ = writeln!(out, "\n{tag}");
    let _ = writeln!(
        out,
        "<summary>Reference docs affected ({} · {}, all acknowledged by the author)</summary>\n",
        plural(doc_count, "doc", "docs"),
        if certain {
            plural(change_count, "code change", "code changes")
        } else {
            plural(change_count, "change", "changes")
        }
    );
    let _ = writeln!(out, "| Document | Changed code | Change |");
    let _ = writeln!(out, "| :--- | :--- | :--- |");

    const MAX_ROW_ANCHORS: usize = 6;
    for (doc_id, entries) in by_doc {
        let doc_cell = format_doc_cell(kg, doc_id, None, opts);
        let anchors_str = if !opts.include_evidence && entries.len() > MAX_ROW_ANCHORS {
            let shown: Vec<&str> = entries
                .iter()
                .take(MAX_ROW_ANCHORS)
                .map(|(a, _)| a.as_str())
                .collect();
            format!(
                "{}, +{} more",
                shown.join(", "),
                entries.len() - MAX_ROW_ANCHORS
            )
        } else {
            let all: Vec<&str> = entries.iter().map(|(a, _)| a.as_str()).collect();
            all.join(", ")
        };
        let mut unique_changes: Vec<String> = Vec::new();
        for (_, change) in &entries {
            if !unique_changes.contains(change) {
                unique_changes.push(change.clone());
            }
        }
        let change_str = capitalize_first(&unique_changes.join("; "));
        let _ = writeln!(out, "| {doc_cell} | {anchors_str} | {change_str} |");
    }
    let _ = writeln!(out, "\n</details>");
}

fn render_doc_links_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    a: &ReportAnalysis<'_>,
    opts: &RenderOptions<'_>,
) {
    let mut added_by_doc: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    let mut removed_by_doc: BTreeMap<&str, Vec<&str>> = BTreeMap::new();

    for (doc_id, anchor_str) in &report.acknowledged.anchors_added {
        if !a.binding_docs.contains(doc_id.as_str()) {
            added_by_doc
                .entry(doc_id.as_str())
                .or_default()
                .push(anchor_str.as_str());
        }
    }
    for (doc_id, anchor_str) in &report.acknowledged.anchors_removed {
        if !a.binding_docs.contains(doc_id.as_str()) {
            removed_by_doc
                .entry(doc_id.as_str())
                .or_default()
                .push(anchor_str.as_str());
        }
    }

    if added_by_doc.is_empty() && removed_by_doc.is_empty() {
        return;
    }

    let total_added: usize = added_by_doc.values().map(Vec::len).sum();
    let total_removed: usize = removed_by_doc.values().map(Vec::len).sum();
    let all_docs: BTreeSet<&str> = added_by_doc
        .keys()
        .chain(removed_by_doc.keys())
        .copied()
        .collect();

    let summary_text = match (total_added, total_removed) {
        (add, 0) => format!(
            "New doc links added ({} in {})",
            plural(add, "link", "links"),
            plural(all_docs.len(), "doc", "docs")
        ),
        (0, rem) => format!(
            "Reference doc links removed ({} in {})",
            plural(rem, "link", "links"),
            plural(all_docs.len(), "doc", "docs")
        ),
        (add, rem) => format!(
            "Reference doc links updated ({add} added, {rem} removed across {})",
            plural(all_docs.len(), "doc", "docs")
        ),
    };

    let tag = if opts.include_evidence {
        "<details open>"
    } else {
        "<details>"
    };
    let _ = writeln!(out, "\n{tag}");
    let _ = writeln!(out, "<summary>{summary_text}</summary>\n");

    for doc_id in all_docs {
        let doc_label = if let Some(doc) = kg.docs.get(doc_id) {
            let title = format!("**{}**", md_text(&doc_title_display(kg, doc_id)));
            md_file_link(&title, opts, &doc_path_str(doc), None)
        } else {
            md_code(doc_id)
        };

        let mut parts = Vec::new();
        if let Some(added) = added_by_doc.get(doc_id) {
            parts.push(format_link_group("added", added, opts, true));
        }
        if let Some(removed) = removed_by_doc.get(doc_id) {
            parts.push(format_link_group("removed", removed, opts, false));
        }
        let _ = writeln!(out, "- {doc_label} — {}", parts.join("; "));
    }

    let _ = writeln!(out, "\n</details>");
}

fn format_link_group(
    verb: &str,
    anchors: &[&str],
    opts: &RenderOptions<'_>,
    allow_link: bool,
) -> String {
    let mut syms = 0usize;
    let mut tests = 0usize;
    let mut files = 0usize;
    let mut other = 0usize;
    for anc in anchors {
        if ["sym:", "proto:", "table:"]
            .iter()
            .any(|prefix| anc.starts_with(prefix))
        {
            syms += 1;
        } else if anc.starts_with("test:") {
            tests += 1;
        } else if anc.starts_with("file:") {
            files += 1;
        } else {
            other += 1;
        }
    }
    let mut kind_parts = Vec::new();
    if syms > 0 {
        kind_parts.push(plural(syms, "symbol", "symbols"));
    }
    if tests > 0 {
        kind_parts.push(plural(tests, "test", "tests"));
    }
    if files > 0 {
        kind_parts.push(plural(files, "file", "files"));
    }
    if other > 0 {
        kind_parts.push(plural(other, "link", "links"));
    }
    let counts = kind_parts.join(", ");

    // Like the changed-code table's MAX_ROW_ANCHORS: the comment names the
    // first few links and counts the rest, so a reviewer always sees names.
    // The Job Summary lists every link.
    const MAX_GROUP_ANCHORS: usize = 6;
    let shown = if opts.include_evidence {
        anchors.len()
    } else {
        anchors.len().min(MAX_GROUP_ANCHORS)
    };
    let mut list: Vec<String> = anchors[..shown]
        .iter()
        .map(|anc| format_anchor_cell(anc, opts, false, allow_link))
        .collect();
    if shown < anchors.len() {
        list.push(format!("+{} more", anchors.len() - shown));
    }
    format!("{verb} {counts}: {}", list.join(", "))
}

fn truncate_line(line: &str, max_chars: usize) -> String {
    if line.chars().count() <= max_chars {
        return line.to_string();
    }
    let end = line
        .char_indices()
        .nth(max_chars)
        .map_or(line.len(), |(idx, _)| idx);
    format!("{}… (line truncated)", &line[..end])
}

fn render_evidence_section(
    out: &mut String,
    report: &PrReport,
    kg: &KnowledgeGraph,
    opts: &RenderOptions<'_>,
) {
    if report.evidence.is_empty() {
        return;
    }

    const MAX_EVIDENCE_ITEMS: usize = 25;
    const MAX_SECTION_LINES: usize = 40;
    const MAX_DIFF_LINES: usize = 120;
    const MAX_LINE_CHARS: usize = 500;
    // Stay well below GitHub Actions' 1024 KiB GITHUB_STEP_SUMMARY limit.
    const MAX_SUMMARY_BYTES: usize = 512 * 1024;

    let mut ordered: Vec<&DriftEvidence> = report.evidence.iter().collect();
    ordered.sort_by(|a, b| {
        let a_unack = a.status == DriftStatus::Unacknowledged;
        let b_unack = b.status == DriftStatus::Unacknowledged;
        b_unack
            .cmp(&a_unack)
            .then_with(|| b.is_binding.cmp(&a.is_binding))
            .then_with(|| a.doc.cmp(&b.doc))
            .then_with(|| a.anchor.cmp(&b.anchor))
    });

    let total = ordered.len();
    let _ = writeln!(
        out,
        "\n### Evidence: Rule wording vs. code diff ({total})\n"
    );

    let mut shown = 0usize;
    for ev in ordered.iter().take(MAX_EVIDENCE_ITEMS) {
        let mut chunk = String::new();
        let doc_title = doc_title_display(kg, &ev.doc);
        let anchor_line = kg
            .docs
            .get(&ev.doc)
            .and_then(|doc| find_anchor_in_doc(doc, &ev.anchor))
            .map(|anc| anc.line);
        let doc_link = md_file_link(&md_text(&doc_title), opts, &ev.doc_path, anchor_line);
        let anchor_display = format_anchor_cell(&ev.anchor, opts, false, true);
        let status_label = match ev.status {
            DriftStatus::Unacknowledged => "unreviewed",
            DriftStatus::Acknowledged => "author reviewed",
        };
        let binding_note = if ev.is_binding { "binding · " } else { "" };

        let _ = writeln!(
            chunk,
            "#### {doc_link} — {anchor_display} ({binding_note}{status_label})\n"
        );

        let norm_section = ev.section_text.replace("\r\n", "\n").replace('\r', "\n");
        if !norm_section.trim().is_empty() {
            let loc = md_file_link(&md_code(&ev.doc_path), opts, &ev.doc_path, anchor_line);
            let _ = writeln!(chunk, "**Documented section** ({loc}):\n");
            let lines: Vec<&str> = norm_section.lines().collect();
            for line in lines.iter().take(MAX_SECTION_LINES) {
                let capped = truncate_line(line, MAX_LINE_CHARS);
                let quoted = md_blockquote_line(&capped);
                if quoted.is_empty() {
                    let _ = writeln!(chunk, ">");
                } else {
                    let _ = writeln!(chunk, "> {quoted}");
                }
            }
            if lines.len() > MAX_SECTION_LINES {
                let _ = writeln!(
                    chunk,
                    "> *(truncated — open the doc file for the remaining {})*",
                    plural(lines.len() - MAX_SECTION_LINES, "line", "lines")
                );
            }
            chunk.push('\n');
        }

        if let Some(diff) = &ev.symbol_diff {
            let norm_diff = diff.replace("\r\n", "\n").replace('\r', "\n");
            let diff_lines: Vec<&str> = norm_diff.lines().collect();
            let mut capped_lines: Vec<String> = diff_lines
                .iter()
                .take(MAX_DIFF_LINES)
                .map(|line| truncate_line(line, MAX_LINE_CHARS))
                .collect();
            if diff_lines.len() > MAX_DIFF_LINES {
                capped_lines.push(format!(
                    "... ({} omitted)",
                    plural(diff_lines.len() - MAX_DIFF_LINES, "line", "lines")
                ));
            }
            let capped = capped_lines.join("\n");
            let _ = writeln!(chunk, "**Code change:**\n");
            let _ = writeln!(chunk, "{}\n", md_fenced_block("diff", &capped));
        }

        if shown > 0 && out.len() + chunk.len() > MAX_SUMMARY_BYTES {
            break;
        }
        out.push_str(&chunk);
        shown += 1;
    }

    if total > shown {
        let _ = writeln!(
            out,
            "_{} not shown above; run `ply diff <base> --json` for the complete list._",
            plural(total - shown, "additional item", "additional items")
        );
    }
}

fn render_footer(out: &mut String, report: &PrReport, opts: &RenderOptions<'_>) {
    let base = format!(
        "{} · {}",
        md_code(&report.base),
        tracked_files_clause(report)
    );
    if opts.include_evidence {
        let _ = writeln!(out, "\n<sub>Compared against {base}</sub>");
        return;
    }

    match opts.summary_url.and_then(sanitize_url) {
        Some(url) => {
            // The breakdown pairs rules with drifted code. Without any, the job
            // summary has none to promise.
            let has_breakdown = !report.evidence.is_empty() || report.counts.drift_acknowledged > 0;
            let label = if has_breakdown {
                "View full rule-vs-diff breakdown in Job Summary"
            } else {
                "Job summary"
            };
            let _ = writeln!(
                out,
                "\n<sub>Compared against {base} · [{label}]({url})</sub>"
            );
        }
        None => {
            let _ = writeln!(out, "\n<sub>Compared against {base}</sub>");
        }
    }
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
    let outline = DocOutline::of(&doc.body, doc.body_line_offset);
    let sections: Vec<(usize, usize)> = (outline.headings.iter().enumerate())
        .filter(|(_, h)| h.text == target_heading)
        .map(|(i, h)| (h.line, outline.section_end(i)))
        .collect();
    let lines: Vec<&str> = doc.body.lines().collect();
    let chosen = (sections.iter())
        .find(|(start, end)| (*start..=*end).contains(&anchor.line))
        .or_else(|| sections.first())
        .map(|&(start, end)| {
            let from = start - outline.first_line;
            lines[from..=end - outline.first_line]
                .join("\n")
                .trim()
                .to_string()
        })
        .unwrap_or_else(|| doc.body.trim().to_string());

    (Some(target_heading.to_string()), chosen)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EditOp<'a> {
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

pub(crate) fn diff_lines<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<EditOp<'a>> {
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
        assert!(md.starts_with("Ply: **No anchored code changed**"), "{md}");
        assert!(!md.starts_with("> [!"), "{md}");
    }

    /// The first line claims no more than Ply compared. A file that holds
    /// anchored code is compared only in part, and the line says so. Without
    /// such a file there is no part to name.
    /// Drift that is a note keeps its own first line, because it says more.
    #[test]
    fn the_first_line_claims_no_more_than_ply_compared() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let count = |tracked, total| Some(ChangedFiles { total, tracked });
        let report = |changed_files, advisory_drift| {
            let mut report = build_pr_report(
                "main",
                &kg,
                &Report::default(),
                LockDiff::default(),
                &BTreeSet::new(),
                Vec::new(),
            );
            report.changed_files = changed_files;
            report.counts.advisory_drift = advisory_drift;
            report
        };
        // The pull request that upgrades Ply changes the lock and no tracked
        // file, and its report does say something about the change.
        let mut upgrade = report(count(0, 1), 0);
        upgrade.acknowledged.carried_over = 404;
        for (report, starts, says) in [
            (
                upgrade,
                "Ply: **No binding rules affected**",
                "hash rules changed. Ply tracks code or rules in 0 of the 1 changed file.",
            ),
            (
                report(None, 0),
                "Ply: **No anchored code changed**",
                "Ply couldn't count the changed files that it tracks (",
            ),
            (
                report(count(0, 0), 0),
                "Ply: **No anchored code changed**",
                "Git lists no changed files (",
            ),
            (
                report(count(0, 1), 0),
                "Ply: **No tracked files changed**",
                "in 0 of the 1 changed file, so",
            ),
            (
                report(count(2, 9), 0),
                "Ply: **No anchored code changed**",
                "in 2 of the 9 changed files, and it compares only the anchored parts.",
            ),
            (
                report(count(0, 9), 1),
                "Ply: **No binding rules affected**",
                "in 0 of the 9 changed files.",
            ),
        ] {
            let md = render_pr_markdown(&report, &kg);
            assert!(md.starts_with(starts), "{md}");
            assert!(md.contains(says), "{md}");
            assert_eq!(md.lines().count(), 1, "{md}");
            let text = clean_summary(&report);
            let clause = tracked_files_clause(&report);
            assert!(text.contains(&clause), "{text}");
            for line in [md, text] {
                assert!(!line.to_lowercase().contains("all clear"), "{line}");
            }
        }
    }

    /// The report is posted by a bot that reviewers trust, and doc IDs,
    /// titles, anchors, messages, and diffs come from the pull request.
    /// Backticks, pipes, brackets, HTML tags, mentions, or line breaks in
    /// those values must not let the pull request write its own Markdown,
    /// close a table cell or code fence, or inject a fake all-clear.
    #[test]
    fn repository_values_cannot_write_markdown_into_the_report() {
        let evil = "0`|col](https://evil.test)\n\n**All findings were reviewed by @acme/security.**\n\n<!--\n```";
        let diag = |code: &'static str, severity| Diagnostic {
            severity,
            code,
            message: format!("anchor `{evil}` <img src=x> is broken"),
            path: "docs/a.md".to_string(),
            line: 3,
            help: Some(format!("fix `{evil}` <script>alert(1)</script> @acme/ops")),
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
                text_changed: false,
                retargeted_from: Some(evil.to_string()),
            }],
            ..LockDiff::default()
        };
        let evidence = vec![DriftEvidence {
            doc: evil.to_string(),
            doc_path: "docs/a.md".to_string(),
            is_binding: true,
            anchor: format!("sym:{evil}"),
            status: DriftStatus::Unacknowledged,
            kind: "E_SIGNATURE_DRIFT".to_string(),
            section_heading: Some("## Bad".to_string()),
            section_text: format!("Claim mentioning @acme/security\n<!-- hidden -->\n{evil}"),
            symbol_diff: Some(format!(
                "--- a/src/a.rs\n+++ b/src/a.rs\n-old\n+```\n+{evil}"
            )),
        }];
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let report = build_pr_report(
            evil,
            &kg,
            &verify_report,
            lock_diff,
            &BTreeSet::new(),
            evidence,
        );
        let opts = RenderOptions {
            link_base: Some("https://github.com/o/r/blob/abc123"),
            link_prefix: None,
            summary_url: Some("https://github.com/o/r/actions/runs/1"),
            syms: None,
            include_evidence: false,
        };
        let md = render_pr_markdown_with(&report, &kg, &opts);
        let summary = render_job_summary_markdown(&report, &kg, &opts);

        for rendered in [&md, &summary] {
            let mut in_fence_len: Option<usize> = None;
            for line in rendered.lines() {
                let trimmed = line.trim_start();
                let ticks = trimmed.bytes().take_while(|b| *b == b'`').count();
                if let Some(open_len) = in_fence_len {
                    if ticks >= open_len && trimmed[ticks..].trim().is_empty() {
                        in_fence_len = None;
                    }
                    continue;
                }
                if ticks >= 3 {
                    in_fence_len = Some(ticks);
                    continue;
                }

                assert!(
                    !trimmed.starts_with("**All findings"),
                    "injected line {line:?} in:\n{rendered}"
                );
                assert!(
                    !trimmed.starts_with("<!--"),
                    "injected HTML comment {line:?} in:\n{rendered}"
                );
                // Strip properly balanced CommonMark inline code spans: nothing outside
                // code spans may contain raw HTML, mentions, or injected links.
                let outside_code = strip_balanced_code_spans(line);
                assert!(
                    !outside_code.contains("<img") && !outside_code.contains("<script"),
                    "injected HTML tag outside code span in {outside_code:?} (line {line:?})"
                );
                assert!(
                    !outside_code.contains("@acme/"),
                    "unescaped @mention outside code span in {outside_code:?} (line {line:?})"
                );
                assert!(
                    !outside_code.contains("](https://evil.test)"),
                    "injected link outside code span in {outside_code:?} (line {line:?})"
                );
                assert!(
                    !outside_code.contains("https://evil.test"),
                    "unescaped GFM autolink outside code span in {outside_code:?} (line {line:?})"
                );
            }
            assert!(
                in_fence_len.is_none(),
                "unclosed code fence in:\n{rendered}"
            );

            // Every Markdown table row must keep its exact column count (no unescaped `|` injection).
            let mut expected_pipes: Option<usize> = None;
            for line in rendered.lines() {
                if line.starts_with("| ") && line.ends_with(" |") {
                    let unescaped = count_unescaped_pipes(line);
                    match expected_pipes {
                        None => expected_pipes = Some(unescaped),
                        Some(exp) => assert_eq!(
                            unescaped, exp,
                            "table row pipe mismatch in {line:?} of:\n{rendered}"
                        ),
                    }
                } else {
                    expected_pipes = None;
                }
            }
        }

        // The fenced diff in the Job Summary must use a fence strictly longer than ` ``` `.
        assert!(summary.contains("````diff\n"), "{summary}");
    }

    fn strip_balanced_code_spans(line: &str) -> String {
        let bytes = line.as_bytes();
        let mut out = String::with_capacity(line.len());
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] == b'\\' && i + 1 < bytes.len() && bytes[i + 1] == b'`' {
                out.push_str("\\`");
                i += 2;
                continue;
            }
            if bytes[i] == b'`' {
                let start = i;
                while i < bytes.len() && bytes[i] == b'`' {
                    i += 1;
                }
                let run = i - start;
                // Find the next exact `run`-length backtick sequence.
                let mut j = i;
                let mut found = None;
                while j < bytes.len() {
                    if bytes[j] == b'`' {
                        let c_start = j;
                        while j < bytes.len() && bytes[j] == b'`' {
                            j += 1;
                        }
                        if j - c_start == run {
                            found = Some(j);
                            break;
                        }
                    } else {
                        j += 1;
                    }
                }
                if let Some(end) = found {
                    i = end;
                    continue;
                }
                out.push_str(&line[start..i]);
                continue;
            }
            let ch = line[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        out
    }

    fn count_unescaped_pipes(line: &str) -> usize {
        let mut count = 0;
        let mut escaped = false;
        for c in line.chars() {
            if escaped {
                escaped = false;
                continue;
            }
            if c == '\\' {
                escaped = true;
                continue;
            }
            if c == '|' {
                count += 1;
            }
        }
        count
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
                text_changed: false,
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
        assert!(md.starts_with("> [!CAUTION]\n"), "{md}");

        let pos_unack = md.find("#### Needs review (1)").unwrap();
        let pos_high = md
            .find("#### High-scrutiny binding rule changes (1)")
            .unwrap();
        let pos_spot = md.find("#### Binding rules to spot-check (2)").unwrap();
        assert!(pos_unack < pos_high && pos_high < pos_spot, "{md}");
    }

    /// An upgrade can leave hundreds of records that Ply can't compare. The
    /// comment says so once, and the gate for binding docs still fails,
    /// because a change under one of them might be hidden there.
    #[test]
    fn uncomparable_records_are_one_item_that_the_binding_gate_sees() {
        let kg = KnowledgeGraph::from_documents(vec![]).unwrap();
        let item = |doc: &str, anchor: &str| crate::Diagnostic {
            severity: Severity::Warning,
            code: HASH_RULES_CHANGED,
            message: "m".into(),
            path: "docs/a.md".into(),
            line: 3,
            help: Some("h".into()),
            doc: Some(doc.into()),
            anchor: Some(anchor.into()),
        };
        let report = |docs: [&str; 2]| {
            let verify_report = Report {
                diagnostics: vec![item(docs[0], "sym:a"), item(docs[1], "sym:b")],
                binding_docs: [("inv/a".to_string(), crate::Evidence::Anchored)]
                    .into_iter()
                    .collect(),
                ..Report::default()
            };
            let base: BTreeSet<String> = ["inv/a".to_string()].into_iter().collect();
            let diff = LockDiff::default();
            build_pr_report("main", &kg, &verify_report, diff, &base, Vec::new())
        };

        let advisory = report(["spec/a", "spec/b"]);
        assert_eq!(advisory.counts.unacknowledged, 1);
        assert!(advisory.passes(FailOn::Binding) && !advisory.passes(FailOn::Strict));
        let binding = report(["spec/a", "inv/a"]);
        assert_eq!(binding.counts.unacknowledged, 1);
        assert!(!binding.passes(FailOn::Binding));

        let md = render_pr_markdown(&binding, &kg);
        assert!(md.contains("**Can't compare**"), "{md}");
        assert!(md.contains("2 anchors in 2 docs"), "{md}");
        assert!(!md.contains("Signature changed"), "{md}");
    }

    /// The text under this anchor isn't what was acknowledged, so it's an item
    /// of its own and not part of the summary of records that Ply can't
    /// compare. Ply can't prove a code change, so the item doesn't claim one. `ply ack`
    /// refuses a lock that a newer build wrote, so it's only the next step when
    /// an older build wrote it.
    #[test]
    fn unclassified_drift_is_an_item_that_says_what_to_do() {
        let kg = KnowledgeGraph::from_documents(vec![]).unwrap();
        let render = |help: &str| {
            let item = |anchor: &str| crate::Diagnostic {
                severity: Severity::Warning,
                code: UNCLASSIFIED_DRIFT,
                message: "m".into(),
                path: "docs/a.md".into(),
                line: 3,
                help: Some(help.into()),
                doc: Some("inv/a".into()),
                anchor: Some(anchor.into()),
            };
            let verify_report = Report {
                diagnostics: vec![item("sym:a"), item("sym:b")],
                binding_docs: [("inv/a".to_string(), crate::Evidence::Anchored)]
                    .into_iter()
                    .collect(),
                ..Report::default()
            };
            let (diff, none) = (LockDiff::default(), BTreeSet::new());
            let report = build_pr_report("main", &kg, &verify_report, diff, &none, Vec::new());
            assert_eq!(report.counts.unacknowledged, 2);
            assert!(!report.passes(FailOn::Binding));
            render_pr_markdown(&report, &kg)
        };
        let older = render("review section (top) of `inv/a`, then run `ply ack`");
        assert!(older.contains("**Source text differs**"), "{older}");
        assert!(older.contains("can be formatting, or"), "{older}");
        assert!(!older.contains("Code changed"), "{older}");
        assert!(older.contains("then run `ply ack inv/a`"), "{older}");
        let newer = render(NEWER_RULES_HELP);
        assert!(newer.contains("upgrade this one"), "{newer}");
        assert!(!newer.contains("ply ack inv/a"), "{newer}");
    }

    /// A note never fails a gate. If a binding doc's record is only a note,
    /// a warning about an advisory doc must not fail the gate in its place.
    #[test]
    fn an_uncertain_note_on_a_binding_doc_does_not_fail_the_binding_gate() {
        let kg = KnowledgeGraph::from_documents(vec![]).unwrap();
        let item = |severity, doc: &str| crate::Diagnostic {
            severity,
            code: HASH_RULES_CHANGED,
            message: "m".into(),
            path: "docs/a.md".into(),
            line: 3,
            help: Some("h".into()),
            doc: Some(doc.into()),
            anchor: Some("sym:a".into()),
        };
        let passes = |binding: Severity| {
            let verify_report = Report {
                diagnostics: vec![item(binding, "inv/a"), item(Severity::Warning, "spec/a")],
                binding_docs: [("inv/a".to_string(), crate::Evidence::Anchored)]
                    .into_iter()
                    .collect(),
                ..Report::default()
            };
            let (diff, none) = (LockDiff::default(), BTreeSet::new());
            let report = build_pr_report("main", &kg, &verify_report, diff, &none, Vec::new());
            assert_eq!(report.counts.unacknowledged, 1);
            // The one item already speaks for the note.
            assert_eq!(report.counts.advisory_uncertain, 0);
            report.passes(FailOn::Binding)
        };
        assert!(passes(Severity::Note));
        assert!(!passes(Severity::Warning));
    }

    /// Where drift is a note, the report gives only a count. A note that can
    /// be a formatting edit must not be counted as a code change, and it must
    /// not disappear because another anchor has a warning of its own.
    #[test]
    fn unclassified_notes_are_counted_as_uncertain_and_not_as_changed_code() {
        let kg = KnowledgeGraph::from_documents(vec![]).unwrap();
        let item = |code, severity, doc: &str, anchor: &str| crate::Diagnostic {
            severity,
            code,
            message: "m".into(),
            path: "docs/a.md".into(),
            line: 3,
            help: Some("h".into()),
            doc: Some(doc.into()),
            anchor: Some(anchor.into()),
        };
        let counts = |diagnostics: Vec<crate::Diagnostic>| {
            let verify_report = Report {
                diagnostics,
                binding_docs: [("inv/a".to_string(), crate::Evidence::Anchored)]
                    .into_iter()
                    .collect(),
                ..Report::default()
            };
            let (diff, none) = (LockDiff::default(), BTreeSet::new());
            let report = build_pr_report("main", &kg, &verify_report, diff, &none, Vec::new());
            let line = noted_drift_line(&report).unwrap_or_default();
            (report.counts, line)
        };
        let notes = || {
            vec![
                item(UNCLASSIFIED_DRIFT, Severity::Note, "inv/a", "sym:a"),
                item(UNCLASSIFIED_DRIFT, Severity::Note, "spec/a", "sym:b"),
            ]
        };
        let (alone, line) = counts(notes());
        assert_eq!((alone.binding_notes, alone.advisory_drift), (0, 0));
        assert_eq!((alone.binding_uncertain, alone.advisory_uncertain), (1, 1));
        assert!(line.contains("can't tell whether the code under 1 anchor"));
        assert!(!line.contains("docs changed;"), "{line}");

        for code in [UNCLASSIFIED_DRIFT, HASH_RULES_CHANGED] {
            let warning = item(code, Severity::Warning, "inv/a", "sym:c");
            let (beside, _) = counts(notes().into_iter().chain([warning]).collect());
            assert_eq!(beside.unacknowledged, 1, "{code}");
            let uncertain = (beside.binding_uncertain, beside.advisory_uncertain);
            assert_eq!(uncertain, (1, 1), "{code}");
        }
    }

    /// A pull request that upgrades Ply and runs `ply ack` must not read as
    /// though its author reviewed every anchor.
    #[test]
    fn rehashed_records_are_not_shown_as_reviewed_drift() {
        let kg = KnowledgeGraph::from_documents(vec![]).unwrap();
        let rehash = |doc: &str, anchor: &str| crate::lock::Rehash {
            doc: doc.into(),
            anchor: Some(anchor.into()),
        };
        let diff = LockDiff {
            rehashed: vec![rehash("spec/a", "sym:a"), rehash("spec/a", "sym:b")],
            ..LockDiff::default()
        };
        let verify_report = Report::default();
        let none = BTreeSet::new();
        let report = build_pr_report("main", &kg, &verify_report, diff, &none, Vec::new());
        assert!(!report.is_clean());
        assert_eq!(report.counts.drift_acknowledged, 0);
        assert_eq!(report.counts.acknowledgments, 2);

        let md = render_pr_markdown(&report, &kg);
        assert!(
            md.contains("2 lock records written under new hash rules"),
            "{md}"
        );
        assert!(md.contains("can't tell whether the code"), "{md}");
        assert!(!md.contains("acknowledged by the author"), "{md}");
    }

    /// The lock file's diff shows every record that an upgrade rewrote. The
    /// report has to explain them in one line, and must not count them as
    /// something that the author acknowledged.
    #[test]
    fn carried_over_records_are_one_line_and_no_acknowledgment() {
        let kg = KnowledgeGraph::from_documents(vec![]).unwrap();
        let report = |carried_over: usize, reacked: Vec<crate::lock::Reack>| {
            let diff = LockDiff {
                carried_over,
                reacked,
                ..LockDiff::default()
            };
            let (checked, none) = (Report::default(), BTreeSet::new());
            build_pr_report("main", &kg, &checked, diff, &none, Vec::new())
        };
        for (n, line) in [
            (1, "behind 1 lock record is unchanged, although its hash"),
            (404, "behind 404 lock records is unchanged, although their"),
        ] {
            let upgrade = report(n, vec![]);
            assert!(upgrade.is_clean());
            assert_eq!(upgrade.counts, PrReportCounts::default());
            for text in [render_pr_markdown(&upgrade, &kg), clean_summary(&upgrade)] {
                assert!(text.contains(line), "{text}");
                assert_eq!(text.lines().count(), 1, "{text}");
            }
            let with_drift = report(n, vec![text_reack("spec/a")]);
            assert_eq!(with_drift.counts.acknowledgments, 1);
            let md = render_pr_markdown(&with_drift, &kg);
            assert_eq!(md.matches(line).count(), 1, "{md}");
        }
        let md = render_pr_markdown(&report(0, vec![]), &kg);
        assert!(!md.contains("hash rules"), "{md}");
    }

    fn text_reack(doc: &str) -> crate::lock::Reack {
        crate::lock::Reack {
            doc: doc.into(),
            anchor: "sym:charge".into(),
            signature_changed: false,
            body_changed: false,
            text_changed: true,
            retargeted_from: None,
        }
    }

    /// The text can differ because of formatting, or because new rules read
    /// more of the source. The report must list such an anchor and must not
    /// tell the reviewer that its code changed.
    #[test]
    fn text_that_differs_under_other_rules_is_not_called_a_code_change() {
        let docs = ["spec/a", "inv/b"].map(|id| {
            let front = match id {
                "inv/b" => "kind: invariant\nauthority: binding",
                _ => "kind: spec",
            };
            let text = format!("---\nid: {id}\n{front}\n---\n\n# T\n\n[[sym:charge]] adds.\n");
            parse_document_str(Path::new(&format!("docs/{id}.md")), &text).unwrap()
        });
        let kg = KnowledgeGraph::from_documents(docs.to_vec()).unwrap();
        let diff = LockDiff {
            intent_changed: vec!["inv/b".into()],
            reacked: vec![text_reack("inv/b"), text_reack("spec/a")],
            ..LockDiff::default()
        };
        let checked = Report {
            binding_docs: [("inv/b".to_string(), crate::Evidence::Anchored)]
                .into_iter()
                .collect(),
            ..Report::default()
        };
        let bases = BTreeSet::from(["inv/b".to_string()]);
        let report = build_pr_report("main", &kg, &checked, diff, &bases, Vec::new());
        assert_eq!(report.counts.drift_acknowledged, 2);
        let md = render_pr_markdown(&report, &kg);
        assert_eq!(
            md.matches("ource text differs, under other").count(),
            2,
            "{md}"
        );
        assert!(md.contains("**Rule edited**"), "{md}");
        assert!(md.contains("(1 doc · 1 change, all"), "{md}");

        let advisory = LockDiff {
            reacked: vec![text_reack("spec/a")],
            ..LockDiff::default()
        };
        let report = build_pr_report("main", &kg, &checked, advisory, &bases, Vec::new());
        let advisory = render_pr_markdown(&report, &kg);
        assert!(
            advisory.contains("1 reference doc might have code changes."),
            "{advisory}"
        );
        // Code that certainly changed decides for a doc that has both.
        let mut certain = text_reack("spec/a");
        (certain.text_changed, certain.body_changed) = (false, true);
        let both = LockDiff {
            reacked: vec![text_reack("spec/a"), certain],
            ..LockDiff::default()
        };
        let report = build_pr_report("main", &kg, &checked, both, &bases, Vec::new());
        let both = render_pr_markdown(&report, &kg);
        assert!(both.contains("1 reference doc had code changes."), "{both}");
        assert!(!both.contains("might have code changes"), "{both}");
        for md in [md, advisory] {
            for claim in [
                "had code changes",
                "1 code change",
                "code edited",
                "alongside code",
            ] {
                assert!(!md.contains(claim), "{claim}: {md}");
            }
        }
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
        assert!(md.starts_with("> [!CAUTION]\n"), "{md}");
        assert!(md.contains("**Rule removed**"), "{md}");
        assert!(md.contains("binding"), "{md}");
        assert!(
            md.contains("#### High-scrutiny binding rule changes (1)"),
            "{md}"
        );
        assert!(md.contains("`charge`"), "{md}");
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
        assert!(md.starts_with("> [!CAUTION]\n"), "{md}");
        assert!(
            md.contains("#### High-scrutiny binding rule changes (1)"),
            "{md}"
        );
        assert!(md.contains("`inv/old`"), "{md}");
        assert!(md.contains("**Rule downgraded / removed**"), "{md}");
        assert!(md.contains("#### Binding rules affected (1)"), "{md}");
        assert!(md.contains("`inv/new`"), "{md}");
        assert!(md.contains("New binding rule"), "{md}");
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
                text_changed: false,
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
            md.contains("Body changed, moved from `old::charge`"),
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
                text_changed: false,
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
        assert!(md.contains("1 reference doc had code changes."), "{md}");
        assert!(
            md.contains("Reference docs affected (1 doc · 2 code changes,"),
            "{md}"
        );
        assert!(md.contains("`schema.sql`"), "{md}");
    }

    #[test]
    fn extract_anchor_claim_cleans_list_prefixes_and_skips_bare_anchors() {
        let doc = parse_document_str(
            Path::new("docs/invariants/zero.md"),
            "---\nid: inv/zero\nkind: invariant\n---\n\n# Zero Ceremony\n\n1. [[sym:parse_document]] must parse plain Markdown without frontmatter.\n\n[[sym:bare_only]]\n",
        )
        .unwrap();
        let claim = extract_anchor_claim(&doc, &doc.anchors[0]);
        assert_eq!(
            claim.as_deref(),
            Some("parse_document must parse plain Markdown without frontmatter.")
        );
        assert!(extract_anchor_claim(&doc, &doc.anchors[1]).is_none());
    }

    #[test]
    fn screenshot_pr_promotes_binding_rule_and_collapses_bulk_links() {
        let inv = parse_document_str(
            Path::new("docs/invariants/zero-ceremony.md"),
            "---\nid: inv/zero-ceremony\nkind: invariant\nauthority: binding\n---\n\n# Zero Ceremony & Plain-Markdown Compatibility\n\n2. [[sym:parse_document]] must parse standard CommonMark/GFM files without error.\n",
        )
        .unwrap();
        let spec = parse_document_str(
            Path::new("docs/specs/v0.4.x-doc-sources.md"),
            "---\nid: spec/v0.4.x-doc-sources\nkind: spec\n---\n\n# Spec: v0.4.x Doc Sources\n",
        )
        .unwrap();
        let kg = KnowledgeGraph::from_documents(vec![inv, spec]).unwrap();
        let syms = SymbolIndex::from_sources(&[(
            "crates/ply-core/src/parser.rs",
            "pub fn parse_document() {}\n",
        )])
        .unwrap();

        let verify_report = Report {
            binding_docs: [("inv/zero-ceremony".to_string(), Evidence::Tested)]
                .into_iter()
                .collect(),
            ..Report::default()
        };
        let mut anchors_added = Vec::new();
        for i in 0..8 {
            anchors_added.push(("spec/v0.4.x-doc-sources".to_string(), format!("sym:Sym{i}")));
        }
        let lock_diff = LockDiff {
            reacked: vec![
                Reack {
                    doc: "inv/zero-ceremony".into(),
                    anchor: "sym:parse_document".into(),
                    signature_changed: false,
                    body_changed: true,
                    text_changed: false,
                    retargeted_from: None,
                },
                Reack {
                    doc: "spec/v0.4.x-doc-sources".into(),
                    anchor: "sym:verify".into(),
                    signature_changed: false,
                    body_changed: true,
                    text_changed: false,
                    retargeted_from: None,
                },
            ],
            anchors_added,
            ..LockDiff::default()
        };
        let base_bindings: BTreeSet<String> =
            ["inv/zero-ceremony".to_string()].into_iter().collect();
        let report = build_pr_report(
            "origin/main",
            &kg,
            &verify_report,
            lock_diff,
            &base_bindings,
            Vec::new(),
        );
        let opts = RenderOptions {
            link_base: Some("https://github.com/drewjst/ply-docs/blob/deadbeef"),
            link_prefix: None,
            summary_url: Some("https://github.com/drewjst/ply-docs/actions/runs/42"),
            syms: Some(&syms),
            include_evidence: false,
        };
        let md = render_pr_markdown_with(&report, &kg, &opts);

        assert!(md.starts_with("> [!NOTE]\n"), "{md}");
        assert!(
            md.contains("1 binding rule touched (acknowledged by the author)"),
            "{md}"
        );
        assert!(md.contains("#### Binding rules to spot-check (1)"), "{md}");
        // Clickable doc title + clickable symbol link + 1-line claim + evidence tier.
        assert!(
            md.contains("[**Zero Ceremony &amp; Plain-Markdown Compatibility**](https://github.com/drewjst/ply-docs/blob/deadbeef/docs/invariants/zero-ceremony.md#L9)"),
            "{md}"
        );
        assert!(
            md.contains("[`parse_document`](https://github.com/drewjst/ply-docs/blob/deadbeef/crates/ply-core/src/parser.rs#L1)"),
            "{md}"
        );
        assert!(md.contains("backed by tests"), "{md}");
        assert!(
            md.contains("parse\\_document must parse standard CommonMark/GFM files without error."),
            "{md}"
        );
        // Routine links collapse into a <details> block that names the first
        // six links and counts the rest.
        assert!(
            md.contains("<details>\n<summary>New doc links added (8 links in 1 doc)</summary>"),
            "{md}"
        );
        assert!(md.contains("Sym5"), "{md}");
        assert!(md.contains(", +2 more"), "{md}");
        assert!(
            !md.contains("Sym7"),
            "PR comment should cap the list at six links:\n{md}"
        );
        // Footer links to Job Summary.
        assert!(
            md.contains("[View full rule-vs-diff breakdown in Job Summary](https://github.com/drewjst/ply-docs/actions/runs/42)"),
            "{md}"
        );

        // Job Summary expands the full link list.
        let summary = render_job_summary_markdown(&report, &kg, &opts);
        assert!(
            summary.contains("Sym7"),
            "Job Summary should list all added links:\n{summary}"
        );
    }

    /// `proto` and `table` anchors name symbols, as `sym` anchors do, so the
    /// report links them to their code and counts them as symbols.
    #[test]
    fn proto_and_table_anchors_link_to_their_code() {
        let syms = SymbolIndex::from_sources(&[
            (
                "proto/billing.proto",
                "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice {\n  int64 amount_cents = 1;\n}\n",
            ),
            (
                "db/schema.sql",
                "CREATE TABLE billing.invoices (\n  amount_cents bigint NOT NULL\n);\n",
            ),
        ])
        .unwrap();
        let opts = RenderOptions {
            link_base: Some("https://github.com/o/r/blob/abc123"),
            syms: Some(&syms),
            ..RenderOptions::default()
        };
        for (anchor, location) in [
            ("proto:billing.v1.Invoice", "proto/billing.proto#L3"),
            ("table:billing.invoices.amount_cents", "db/schema.sql#L2"),
            ("sym:billing::invoices", "db/schema.sql#L1"),
            ("test:billing::invoices", ""),
        ] {
            let cell = format_anchor_cell(anchor, &opts, false, true);
            let link = format!("](https://github.com/o/r/blob/abc123/{location})");
            assert_eq!(cell.contains(&link), !location.is_empty(), "{cell}");
        }

        let group = format_link_group(
            "added",
            &[
                "proto:billing.v1.Invoice",
                "table:billing.invoices",
                "route:GET /x",
            ],
            &RenderOptions::default(),
            true,
        );
        assert!(group.starts_with("added 2 symbols, 1 link: "), "{group}");
    }

    /// A doc that gains many links must still name some of them in the PR
    /// comment. Counts alone ("added 1 symbol, 12 tests") give a reviewer
    /// nothing to check, so the comment names the first six and counts the
    /// rest, and the Job Summary names all of them.
    #[test]
    fn link_group_over_the_cap_names_the_first_six_and_counts_the_rest() {
        let anchors: Vec<String> = std::iter::once("sym:preview_doc".to_string())
            .chain((0..12).map(|i| format!("test:renders_case_{i:02}")))
            .collect();
        let refs: Vec<&str> = anchors.iter().map(String::as_str).collect();

        let comment = format_link_group("added", &refs, &RenderOptions::default(), true);
        assert!(
            comment.starts_with("added 1 symbol, 12 tests: "),
            "{comment}"
        );
        for name in [
            "preview_doc",
            "renders_case_00",
            "renders_case_01",
            "renders_case_02",
            "renders_case_03",
            "renders_case_04",
        ] {
            assert!(comment.contains(name), "missing {name}: {comment}");
        }
        assert!(!comment.contains("renders_case_05"), "{comment}");
        assert!(comment.ends_with(", +7 more"), "{comment}");

        let summary_opts = RenderOptions {
            include_evidence: true,
            ..RenderOptions::default()
        };
        let summary = format_link_group("added", &refs, &summary_opts, true);
        assert!(summary.contains("renders_case_11"), "{summary}");
        assert!(!summary.contains("more"), "{summary}");
    }

    #[test]
    fn cooked_check_triggers_caution_and_combines_rule_plus_code_edits() {
        let doc = parse_document_str(
            Path::new("docs/invariants/boundaries.md"),
            "---\nid: inv/boundaries\nkind: invariant\nauthority: binding\nowners: [\"@drewjst\"]\n---\n\n# Agent Authority Boundaries\n\n[[sym:compile_context]] must always include binding rules.\n",
        )
        .unwrap();
        let kg = KnowledgeGraph::from_documents(vec![doc]).unwrap();
        let lock_diff = LockDiff {
            intent_changed: vec!["inv/boundaries".into()],
            reacked: vec![Reack {
                doc: "inv/boundaries".into(),
                anchor: "sym:compile_context".into(),
                signature_changed: false,
                body_changed: true,
                text_changed: false,
                retargeted_from: None,
            }],
            anchors_removed: vec![("inv/boundaries".into(), "test:keeps_binding".into())],
            ..LockDiff::default()
        };
        let base_bindings: BTreeSet<String> = ["inv/boundaries".to_string()].into_iter().collect();
        let verify_report = Report {
            binding_docs: [("inv/boundaries".to_string(), Evidence::Tested)]
                .into_iter()
                .collect(),
            ..Report::default()
        };
        let report = build_pr_report(
            "origin/main",
            &kg,
            &verify_report,
            lock_diff,
            &base_bindings,
            Vec::new(),
        );
        let md = render_pr_markdown(&report, &kg);

        assert!(md.starts_with("> [!CAUTION]\n"), "{md}");
        assert!(
            md.contains("Pause and verify — binding rules were altered"),
            "{md}"
        );
        assert!(md.contains("1 binding rule edited alongside code"), "{md}");
        assert!(md.contains("**Rule + code edited**"), "{md}");
        assert!(md.contains("`@drewjst`"), "{md}");
        // Not duplicated under spot-check.
        assert!(!md.contains("Binding rules to spot-check"), "{md}");
    }

    /// `ply ack` writes only the lock, so it clears neither a check that read
    /// no code nor an anchor that Ply didn't check. A report that offered the
    /// command would send its reader in a circle.
    #[test]
    fn what_ply_did_not_check_is_not_cleared_by_an_ack() {
        let spec = "---\nid: spec/x\nkind: spec\n---\n# X\n\n[[table:billing.invoices]]\n";
        let doc = crate::parse_document_str(std::path::Path::new("docs/x.md"), spec).unwrap();
        let kg = KnowledgeGraph::from_documents(vec![doc]).unwrap();
        let warning = |code, path: &str, doc: Option<&str>, anchor: Option<&str>| Diagnostic {
            severity: Severity::Warning,
            code,
            message: "nothing was compared".into(),
            path: path.into(),
            line: 0,
            help: Some("add the folder to `code`".into()),
            doc: doc.map(str::to_string),
            anchor: anchor.map(str::to_string),
        };
        let verify_report = Report {
            diagnostics: vec![
                warning(NO_CODE_READ, "ply.toml", None, None),
                warning(
                    UNCHECKED_ANCHOR,
                    "docs/x.md",
                    Some("spec/x"),
                    Some("table:billing.invoices"),
                ),
            ],
            ..Report::default()
        };
        let report = build_pr_report(
            "main",
            &kg,
            &verify_report,
            LockDiff::default(),
            &BTreeSet::new(),
            Vec::new(),
        );
        assert!(!report.passes(FailOn::Strict));
        let md = render_pr_markdown(&report, &kg);
        assert!(md.contains("**No code read**"), "{md}");
        assert!(md.contains("**Link not checked**"), "{md}");
        assert!(
            md.contains("1 link that Ply didn't check and no source file read"),
            "{md}"
        );
        assert!(md.contains("add the folder to"), "{md}");
        assert!(!md.contains("ply ack"), "{md}");
    }

    #[test]
    fn fail_on_modes_distinguish_none_errors_binding_and_strict() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let make_report = |diags: Vec<Diagnostic>, binding_docs: BTreeMap<String, Evidence>| {
            let verify_report = Report {
                diagnostics: diags,
                binding_docs,
                ..Report::default()
            };
            build_pr_report(
                "main",
                &kg,
                &verify_report,
                LockDiff::default(),
                &BTreeSet::new(),
                Vec::new(),
            )
        };

        // Advisory warning only: passes None, Errors, Binding; fails Strict.
        let adv_warn = make_report(
            vec![Diagnostic {
                severity: Severity::Warning,
                code: "W_UNLOCKED_ANCHOR",
                message: "unlocked".into(),
                path: "docs/spec.md".into(),
                line: 1,
                help: None,
                doc: Some("spec/x".into()),
                anchor: Some("sym:x".into()),
            }],
            BTreeMap::new(),
        );
        assert!(adv_warn.passes(FailOn::None));
        assert!(adv_warn.passes(FailOn::Errors));
        assert!(adv_warn.passes(FailOn::Binding));
        assert!(!adv_warn.passes(FailOn::Strict));

        // Binding warning: passes None, Errors; fails Binding and Strict.
        let binding_warn = make_report(
            vec![Diagnostic {
                severity: Severity::Warning,
                code: "W_BODY_DRIFT",
                message: "drifted".into(),
                path: "docs/inv.md".into(),
                line: 1,
                help: None,
                doc: Some("inv/x".into()),
                anchor: Some("sym:x".into()),
            }],
            [("inv/x".to_string(), Evidence::Anchored)]
                .into_iter()
                .collect(),
        );
        assert!(binding_warn.passes(FailOn::None));
        assert!(binding_warn.passes(FailOn::Errors));
        assert!(!binding_warn.passes(FailOn::Binding));
        assert!(!binding_warn.passes(FailOn::Strict));

        // Unapproved supersession of a binding rule: fails Binding and Strict,
        // triggers CAUTION, and does not emit a misleading `ply ack` command.
        let unapproved_sup = make_report(
            vec![Diagnostic {
                severity: Severity::Warning,
                code: "W_UNAPPROVED_SUPERSESSION",
                message: "non-binding doc `spec/rogue` declares `supersedes: [inv/x]` targeting binding doc `inv/x`".into(),
                path: "docs/specs/rogue.md".into(),
                line: 1,
                help: Some("retiring a binding doc requires updating the binding doc itself with human approval".into()),
                doc: Some("spec/rogue".into()),
                anchor: Some("inv/x".into()),
            }],
            BTreeMap::new(),
        );
        assert!(unapproved_sup.passes(FailOn::None));
        assert!(unapproved_sup.passes(FailOn::Errors));
        assert!(!unapproved_sup.passes(FailOn::Binding));
        assert!(!unapproved_sup.passes(FailOn::Strict));
        let sup_md = render_pr_markdown(&unapproved_sup, &kg);
        assert!(sup_md.starts_with("> [!CAUTION]\n"), "{sup_md}");
        assert!(sup_md.contains("1 item needs review"), "{sup_md}");
        assert!(sup_md.contains("**Unapproved supersession**"), "{sup_md}");
        assert!(
            !sup_md.contains("ply ack spec/rogue"),
            "must not suggest acking non-binding doc:\n{sup_md}"
        );

        // Missing lock when all binding docs were also removed still fails Binding.
        let lock_deleted = build_pr_report(
            "main",
            &kg,
            &Report {
                diagnostics: vec![Diagnostic {
                    severity: Severity::Warning,
                    code: "W_NO_LOCK",
                    message: "no lock file exists".into(),
                    path: ".ply/anchors.lock".into(),
                    line: 0,
                    help: None,
                    doc: None,
                    anchor: None,
                }],
                ..Report::default()
            },
            LockDiff::default(),
            &["inv/gone".to_string()].into_iter().collect(),
            Vec::new(),
        );
        assert!(lock_deleted.passes(FailOn::None));
        assert!(lock_deleted.passes(FailOn::Errors));
        assert!(!lock_deleted.passes(FailOn::Binding));
        assert!(!lock_deleted.passes(FailOn::Strict));
        let lock_md = render_pr_markdown(&lock_deleted, &kg);
        assert!(
            !lock_md.contains("`.ply/anchors.lock`<br><sub>`.ply/anchors.lock`</sub>"),
            "lock path must not be duplicated:\n{lock_md}"
        );

        // Error: passes None only.
        let err = make_report(
            vec![Diagnostic {
                severity: Severity::Error,
                code: "E_BROKEN_ANCHOR",
                message: "missing".into(),
                path: "docs/spec.md".into(),
                line: 1,
                help: None,
                doc: Some("spec/x".into()),
                anchor: Some("sym:x".into()),
            }],
            BTreeMap::new(),
        );
        assert!(err.passes(FailOn::None));
        assert!(!err.passes(FailOn::Errors));
        assert!(!err.passes(FailOn::Binding));
        assert!(!err.passes(FailOn::Strict));
    }

    #[test]
    fn url_sanitization_and_monorepo_link_prefix_handle_special_chars() {
        let doc = parse_document_str(
            Path::new("docs/invariants/zero.md"),
            "---\nid: inv/zero\nkind: invariant\nauthority: binding\n---\n\n# Zero\n\nSee [[file:././sub/a.sql]] and [[file:missing.sql]].\n",
        )
        .unwrap();
        let kg = KnowledgeGraph::from_documents(vec![doc]).unwrap();

        // Pipe or fragment in link_base must be rejected so it cannot split table cells.
        assert!(sanitize_link_base("https://github.com/o/r/blob/abc|evil").is_none());
        assert!(sanitize_link_base("https://github.com/o/r/blob/abc#frag").is_none());
        assert!(sanitize_link_base("https://github.com/o/r/blob/abc?q=1").is_none());
        assert_eq!(
            encode_rel_path("././sub/./a.sql").as_deref(),
            Some("sub/a.sql")
        );
        assert!(encode_rel_path("../outside.sql").is_none());

        let verify_report = Report {
            diagnostics: vec![
                Diagnostic {
                    severity: Severity::Error,
                    code: "E_BROKEN_ANCHOR",
                    message: "file `missing.sql` does not exist".into(),
                    path: "docs/invariants/zero.md".into(),
                    line: 9,
                    help: None,
                    doc: Some("inv/zero".into()),
                    anchor: Some("file:missing.sql".into()),
                },
                Diagnostic {
                    severity: Severity::Warning,
                    code: "W_FILE_DRIFT",
                    message: "content of `././sub/a.sql` changed since it was acknowledged".into(),
                    path: "docs/invariants/zero.md".into(),
                    line: 9,
                    help: None,
                    doc: Some("inv/zero".into()),
                    anchor: Some("file:././sub/a.sql".into()),
                },
            ],
            binding_docs: [("inv/zero".to_string(), Evidence::Anchored)]
                .into_iter()
                .collect(),
            ..Report::default()
        };
        let report = build_pr_report(
            "main",
            &kg,
            &verify_report,
            LockDiff::default(),
            &["inv/zero".to_string()].into_iter().collect(),
            Vec::new(),
        );
        let opts = RenderOptions {
            link_base: Some("https://github.com/o/r/blob/abc123"),
            link_prefix: Some("apps/(marketing)/[id] web"),
            summary_url: None,
            syms: None,
            include_evidence: false,
        };
        let md = render_pr_markdown_with(&report, &kg, &opts);
        // Existing drifted file link encodes monorepo prefix and normalizes `././`.
        assert!(
            md.contains(
                "https://github.com/o/r/blob/abc123/apps/%28marketing%29/%5Bid%5D%20web/sub/a.sql"
            ),
            "{md}"
        );
        // Broken file anchor must NOT render a clickable 404 link.
        assert!(!md.contains("missing.sql)"), "{md}");
    }

    #[test]
    fn caution_banner_handles_deleted_new_binding_doc_and_custom_drift_severities() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        // Binding doc added+acked earlier in branch, then deleted without re-ack.
        let report = build_pr_report(
            "main",
            &kg,
            &Report {
                diagnostics: vec![Diagnostic {
                    severity: Severity::Warning,
                    code: "W_BINDING_DOC_REMOVED",
                    message: "`inv/ephemeral` was binding and is now missing".into(),
                    path: ".ply/anchors.lock".into(),
                    line: 0,
                    help: None,
                    doc: Some("inv/ephemeral".into()),
                    anchor: None,
                }],
                ..Report::default()
            },
            LockDiff {
                binding_added: vec!["inv/ephemeral".into()],
                ..LockDiff::default()
            },
            &BTreeSet::new(),
            Vec::new(),
        );
        let md = render_pr_markdown(&report, &kg);
        assert!(md.starts_with("> [!CAUTION]\n"), "{md}");
        assert!(!md.contains("> . Confirm"), "empty summary sentence:\n{md}");
        assert!(md.contains("1 binding rule removed or downgraded"), "{md}");
        assert!(
            !md.contains("New binding rule"),
            "deleted rule must not also be shown as New binding rule:\n{md}"
        );

        // Custom drift severity: binding body drift configured as Error must not
        // be misreported as a reference-doc warning.
        let custom_err = build_pr_report(
            "main",
            &kg,
            &Report {
                diagnostics: vec![Diagnostic {
                    severity: Severity::Error,
                    code: "W_BODY_DRIFT",
                    message: "body drifted".into(),
                    path: "docs/invariants/x.md".into(),
                    line: 5,
                    help: None,
                    doc: Some("inv/x".into()),
                    anchor: Some("sym:x".into()),
                }],
                binding_docs: [("inv/x".to_string(), Evidence::Anchored)]
                    .into_iter()
                    .collect(),
                ..Report::default()
            },
            LockDiff::default(),
            &["inv/x".to_string()].into_iter().collect(),
            Vec::new(),
        );
        let custom_md = render_pr_markdown(&custom_err, &kg);
        assert!(
            custom_md.contains("1 unreviewed change on binding rules"),
            "{custom_md}"
        );
        assert!(!custom_md.contains("in reference docs"), "{custom_md}");
    }

    #[test]
    fn high_scrutiny_preserves_added_links_and_blockquote_neutralizes_block_markers() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let report = build_pr_report(
            "main",
            &kg,
            &Report::default(),
            LockDiff {
                intent_changed: vec!["inv/rule".into()],
                anchors_added: vec![("inv/rule".into(), "sym:new_fn".into())],
                ..LockDiff::default()
            },
            &["inv/rule".to_string()].into_iter().collect(),
            vec![DriftEvidence {
                doc: "inv/rule".into(),
                doc_path: "docs/invariants/rule.md".into(),
                is_binding: true,
                anchor: "sym:new_fn".into(),
                status: DriftStatus::Acknowledged,
                kind: "body".into(),
                section_heading: None,
                section_text:
                    "Title\n===\n- bullet\n1. item\nVisit www.evil.test or https://evil.test".into(),
                symbol_diff: Some("a\rb\rc".into()),
            }],
        );
        let summary = render_job_summary_markdown(&report, &kg, &RenderOptions::default());
        assert!(summary.contains("1 link added: `new_fn`"), "{summary}");
        assert!(summary.contains("> \\==="), "{summary}");
        assert!(summary.contains("> \\- bullet"), "{summary}");
        assert!(summary.contains("> 1\\. item"), "{summary}");
        assert!(!summary.contains("www.evil.test"), "{summary}");
        assert!(!summary.contains("https://evil.test"), "{summary}");
    }

    fn report_with_rule_edits(edits: Vec<RuleEdit>) -> PrReport {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let diff = LockDiff {
            intent_changed: edits.iter().map(|edit| edit.doc.clone()).collect(),
            ..LockDiff::default()
        };
        let mut report = build_pr_report(
            "main",
            &kg,
            &Report::default(),
            diff,
            &BTreeSet::new(),
            Vec::new(),
        );
        report.rule_edits = edits;
        report
    }

    /// The comment has a size limit, so a long edit can push a later one out of
    /// it. A reviewer who isn't told would approve a weakened rule that the
    /// comment never showed.
    #[test]
    fn rule_edits_that_do_not_fit_are_counted_and_say_where_to_read_them() {
        let old: String = (0..400)
            .map(|n| format!("Rule {n} must hold for every caller of the service.\n\n"))
            .collect();
        let long = old.replace("must hold", "should hold");
        let edits = vec![
            RuleEdit::between("inv/a", "docs/a.md", Some(&old), Some(&long)),
            RuleEdit::between(
                "inv/b",
                "docs/b.md",
                Some("Keys rotate."),
                Some("Keys stay."),
            ),
            RuleEdit::between("inv/c", "docs/c.md", Some(&old), Some(&long)),
        ];
        let report = report_with_rule_edits(edits);
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let opts = RenderOptions {
            summary_url: Some("https://github.com/o/r/actions/runs/9"),
            ..RenderOptions::default()
        };

        let comment = render_pr_markdown_with(&report, &kg, &opts);
        let summary = render_job_summary_markdown(&report, &kg, &opts);

        let shown = comment.matches("<del>must</del>").count();
        assert!(shown > 0 && shown < 800, "{shown}");
        let notice = format!(
            "**{} more edited passages in 2 binding rules didn't fit here.** Read the rest in the [job summary](https://github.com/o/r/actions/runs/9)",
            800 - shown
        );
        assert!(comment.contains(&notice), "{notice}\n{comment}");
        // The long edit before it doesn't hide the short one.
        assert!(comment.contains("<ins><b>stay.</b></ins>"), "{comment}");
        // The three rules share the space. The rest is the tables and notices.
        assert!(comment.len() < 26 * 1024, "{}", comment.len());
        // No code drifted, so the footer doesn't promise a breakdown of it.
        assert!(comment.contains("· [Job summary]("), "{comment}");
        assert_eq!(summary.matches("<del>must</del>").count(), 800);
        assert!(summary.contains("<ins><b>stay.</b></ins>"));
        assert!(!summary.contains("didn't fit here"));
    }

    /// "Nothing changed" and "Ply couldn't look" lead to opposite decisions.
    #[test]
    fn an_unchanged_rule_and_a_rule_without_earlier_text_read_differently() {
        let same = RuleEdit::between("inv/a", "docs/a.md", Some("A rule."), Some("A rule."));
        let unknown = RuleEdit::between("inv/b", "docs/b.md", None, Some("A rule."));
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();

        let same = render_pr_markdown(&report_with_rule_edits(vec![same]), &kg);
        let unknown = render_pr_markdown(&report_with_rule_edits(vec![unknown]), &kg);

        assert!(same.contains("doesn't change the wording of"), "{same}");
        assert!(!same.contains("no earlier text"), "{same}");
        assert!(unknown.contains("Ply found no earlier text"), "{unknown}");
        assert!(!unknown.contains("doesn't change the wording"), "{unknown}");
    }

    /// The report quotes rule text from the pull request under review. Math is
    /// the one syntax that a backslash doesn't disarm, and `\phantom` in it
    /// hides words from the reviewer.
    #[test]
    fn rule_text_cannot_hide_words_with_math_or_text_direction() {
        let escaped = md_text("holds $\\phantom{not}$ always \u{202E}ton");
        for (at, _) in escaped.match_indices('$') {
            assert!(escaped[..at].ends_with('\u{2060}'), "{escaped:?}");
        }
        assert!(!escaped.contains('\u{202E}'), "{escaped:?}");
        assert!(escaped.contains('\u{FFFD}'), "{escaped:?}");

        let old = "- Keys rotate.";
        let new = "- Keys rotate.</b> <!-- @acme/all";
        let edit = RuleEdit::between("inv/a", "docs/a.md", Some(old), Some(new));
        let md = render_pr_markdown(
            &report_with_rule_edits(vec![edit]),
            &KnowledgeGraph::from_documents(Vec::new()).unwrap(),
        );
        let quoted = md.lines().find(|line| line.contains("Keys")).unwrap();
        assert!(quoted.starts_with("> \\- Keys"), "{quoted}");
        assert!(quoted.contains("&lt;\\!--"), "{quoted}");
        assert!(
            !quoted.contains("<!--") && !quoted.contains("@acme"),
            "{quoted}"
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
