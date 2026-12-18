//! Anchor verification: compares docs, code, and the lock, and reports every
//! difference. Nothing that `verify` cannot check is counted as verified.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::Path;

use ply_ast::{IndexStats, Resolution, SymbolIndex};
use serde::Serialize;

use crate::code_roots::{other_source_folders, root_source_files};
use crate::config::PlyConfig;
use crate::graph::KnowledgeGraph;
use crate::links::stale_links;
use crate::lock::{
    anchor_key, doc_text_hash, file_target, resolve_anchor, resolved_evidence, FileTarget, Lock,
    LockState, LOCK_PATH,
};
use crate::model::{Anchor, AnchorKind, Authority, DocKind, Document, Evidence};
use crate::render::{generated_line_ranges, hidden_regions, RegionState, ViewContext};
use crate::report::join_english;
use crate::rules::{HashRules, Standing};

/// Declared, and so ordered, from the most severe to the least.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    /// Reported, but never fails a check.
    Note,
}

#[derive(Debug, Clone, Serialize)]
pub struct Diagnostic {
    pub severity: Severity,
    pub code: &'static str,
    pub message: String,
    pub path: String,
    pub line: usize,
    pub help: Option<String>,
    /// ID of the doc this diagnostic belongs to, when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
    /// Canonical anchor key (for example `sym:Foo::bar` or `file:a.rs`), when applicable.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<String>,
}

/// The code of a lock record that differs from this build's hashes and that
/// other hash rules wrote, so that the difference proves nothing. It's a
/// warning at most, and never more severe than the drift that it might be.
pub const HASH_RULES_CHANGED: &str = "W_HASH_RULES_CHANGED";

/// The code of an anchor whose source text isn't what was acknowledged, when
/// other hash rules wrote its lock record. It might be a signature, a body, or
/// only formatting that changed, or only how much text the rules read for the
/// symbol. So it's a warning at most, and never more severe than the drift
/// that it might be.
pub const UNCLASSIFIED_DRIFT: &str = "W_UNCLASSIFIED_DRIFT";

/// The code of the warning that the check read no source file, although the
/// repository holds some.
pub const NO_CODE_READ: &str = "W_NO_CODE_READ";

/// The code of a `proto` or `table` anchor that isn't checked because the
/// index holds nothing of its kind. A build with the right code roots could
/// check it, so it's a warning, and `--strict` doesn't pass on it.
pub const UNCHECKED_ANCHOR: &str = "W_UNCHECKED_ANCHOR";

/// The code of an anchor whose kind has no resolver in this build. No setting
/// makes Ply check it, so it's a note.
pub const UNVERIFIED_ANCHOR: &str = "N_UNVERIFIED_ANCHOR";

/// The code of the one note on lock records that pass only because the source
/// text behind them is what was acknowledged: other hash rules wrote them, and
/// this build computes other hashes for the same text.
pub const OLDER_HASH_RULES: &str = "N_OLDER_HASH_RULES";

/// The code of a generated region in a binding doc that doesn't hold its
/// query's result. The doc's text hash leaves the region out, so no other
/// diagnostic notices an edit to it.
pub const STALE_REGION: &str = "W_STALE_REGION";

const OLDER_RULES_HELP: &str = "run `ply check` with the Ply build that wrote the lock; if it reports no drift, run `ply ack` with this build";
pub(crate) const NEWER_RULES_HELP: &str =
    "a newer Ply wrote the lock; upgrade this one instead of running `ply ack`";

fn rules_help(rules: Option<&HashRules>) -> String {
    match HashRules::standing(rules) {
        Standing::Newer => NEWER_RULES_HELP,
        Standing::Older | Standing::Current => OLDER_RULES_HELP,
    }
    .to_string()
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct Report {
    pub diagnostics: Vec<Diagnostic>,
    /// Anchors that resolved to exactly one target.
    pub verified_anchors: usize,
    /// Anchors of a kind that Ply has no resolver for (`route`, `ext`).
    pub unverifiable_anchors: usize,
    /// Evidence tier of every binding doc, by doc ID.
    pub binding_docs: BTreeMap<String, Evidence>,
    /// How many source files the symbol index held, and how many of them
    /// came from the cache instead of being parsed.
    pub index: IndexStats,
}

impl Report {
    pub fn count(&self, severity: Severity) -> usize {
        self.diagnostics
            .iter()
            .filter(|d| d.severity == severity)
            .count()
    }

    pub fn has(&self, code: &str) -> bool {
        self.diagnostics.iter().any(|d| d.code == code)
    }

    /// The diagnostics as a person reads them: every
    /// [`HASH_RULES_CHANGED`] diagnostic is replaced by one summary.
    pub fn collapsed(&self) -> Vec<Diagnostic> {
        self.diagnostics
            .iter()
            .filter(|d| d.code != HASH_RULES_CHANGED)
            .cloned()
            .chain(self.hash_rules_summary())
            .collect()
    }

    /// One diagnostic for every [`HASH_RULES_CHANGED`] diagnostic, or `None`
    /// when there is none. One Ply upgrade can cause hundreds of them, all
    /// with the same cause and the same next step.
    fn hash_rules_summary(&self) -> Option<Diagnostic> {
        let all = || {
            self.diagnostics
                .iter()
                .filter(|d| d.code == HASH_RULES_CHANGED)
        };
        // A newer build's records can't be fixed by an ack, so that help wins.
        let help = all()
            .find(|d| d.help.as_deref() == Some(NEWER_RULES_HELP))
            .or_else(|| all().next())?
            .help
            .clone();
        let severity = all().map(|d| d.severity).min()?;
        let anchors = all().filter(|d| d.anchor.is_some()).count();
        let texts = all().count() - anchors;
        let docs: BTreeSet<&str> = all().filter_map(|d| d.doc.as_deref()).collect();
        let count = |n: usize, noun: &str| format!("{n} {noun}{}", if n == 1 { "" } else { "s" });
        let what = match (anchors, texts) {
            (_, 0) => format!(
                "the code behind {} in {}",
                count(anchors, "anchor"),
                count(docs.len(), "doc")
            ),
            (0, _) => format!("the text of {}", count(texts, "binding doc")),
            _ => format!(
                "the code behind {} or the text of {}",
                count(anchors, "anchor"),
                count(texts, "binding doc")
            ),
        };
        Some(Diagnostic {
            severity,
            code: HASH_RULES_CHANGED,
            message: format!(
                "Ply can't tell whether {what} changed: the hashes differ, but the lock doesn't show that the same hash rules wrote both"
            ),
            path: LOCK_PATH.to_string(),
            line: 0,
            help,
            doc: None,
            anchor: None,
        })
    }

    /// A check passes when it has no errors. In strict mode, warnings fail it too.
    pub fn passes(&self, strict: bool) -> bool {
        self.count(Severity::Error) == 0 && !(strict && self.count(Severity::Warning) > 0)
    }
}

/// Maps a `[drift]` setting to a severity. `off` disables the diagnostic. An
/// unrecognized value is treated as `error`, so a typo never disables a check.
pub(crate) fn configured(level: &str) -> Option<Severity> {
    match level.trim().to_ascii_lowercase().as_str() {
        "off" | "ignore" | "none" => None,
        "note" | "info" => Some(Severity::Note),
        "warn" | "warning" => Some(Severity::Warning),
        _ => Some(Severity::Error),
    }
}

/// Verifies every anchor in the graph against the symbol index and the lock.
pub fn verify(
    repo_root: &Path,
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    lock: &LockState,
    cfg: &PlyConfig,
) -> Report {
    let mut report = Report {
        index: syms.stats(),
        ..Report::default()
    };
    let empty = Lock::default();
    let (locked, have_lock) = match lock {
        LockState::Loaded(l) => (l, true),
        _ => (&empty, false),
    };

    let broken = configured(&cfg.drift.broken_anchor);
    let sig_drift = configured(&cfg.drift.signature_drift);
    let body_drift = configured(&cfg.drift.body_drift);
    let advisory_body_drift = configured(&cfg.drift.advisory_body_drift);
    let file_drift = configured(&cfg.drift.file_drift);

    // A `proto` or `table` anchor can be checked only when the index holds
    // something it can name.
    let checkable = Checkable {
        proto: syms.has_proto_targets(),
        table: syms.has_table_targets(),
    };

    // Every (doc, anchor) pair that a doc still declares, resolved or not.
    let mut declared: BTreeSet<(String, String)> = BTreeSet::new();
    let mut lockable = 0usize;
    // The rules of each record that passes only because its text is unchanged.
    let mut passed_by_text: Vec<Option<&HashRules>> = Vec::new();
    let inactive_docs = kg.effective_inactive_docs();

    for doc in kg.sorted_docs() {
        let path = doc.path.to_string_lossy().to_string();
        let mut seen: HashSet<String> = HashSet::new();
        let mut code_drifted = false;
        let mut code_might_have_drifted = false;
        let emit = |report: &mut Report,
                    severity: Option<Severity>,
                    code: &'static str,
                    line: usize,
                    anchor: Option<String>,
                    message: String,
                    help: Option<String>| {
            if let Some(severity) = severity {
                report.diagnostics.push(Diagnostic {
                    severity,
                    code,
                    message,
                    path: path.clone(),
                    line,
                    help,
                    doc: Some(doc.id.clone()),
                    anchor,
                });
            }
        };

        for sup in &doc.supersedes {
            if !kg.docs.contains_key(sup) {
                emit(
                    &mut report,
                    broken,
                    "E_BROKEN_DOC_LINK",
                    1,
                    Some(sup.clone()),
                    format!("referenced doc `{sup}` not found"),
                    None,
                );
            } else if sup == &doc.id {
                emit(
                    &mut report,
                    Some(Severity::Warning),
                    "W_INVALID_SUPERSESSION",
                    1,
                    Some(sup.clone()),
                    format!("doc `{}` declares `supersedes` targeting itself", doc.id),
                    Some(
                        "remove the self-reference, or set `status` to `deprecated` or `archived` to retire the doc"
                            .to_string(),
                    ),
                );
            } else if let Some(target) = kg.docs.get(sup) {
                if target.is_binding() && !doc.is_binding() {
                    emit(
                        &mut report,
                        Some(Severity::Warning),
                        "W_UNAPPROVED_SUPERSESSION",
                        1,
                        Some(sup.clone()),
                        format!(
                            "non-binding doc `{}` declares `supersedes: [{sup}]` targeting binding doc `{sup}`",
                            doc.id
                        ),
                        Some(
                            "retiring a binding doc requires updating the binding doc itself with human approval"
                                .to_string(),
                        ),
                    );
                } else if !inactive_docs.contains(target.id.as_str()) {
                    if doc.can_supersede() {
                        // Only a cycle keeps the target of a doc with standing
                        // active.
                        emit(
                            &mut report,
                            Some(Severity::Warning),
                            "W_INVALID_SUPERSESSION",
                            1,
                            Some(sup.clone()),
                            format!(
                                "`{}` and `{sup}` supersede each other, directly or through other docs, so neither retires the other",
                                doc.id
                            ),
                            Some(
                                "remove `supersedes` from the older doc".to_string(),
                            ),
                        );
                    } else if doc.is_inactive()
                        || doc.kind == DocKind::Scratch
                        || doc.authority == Authority::Ephemeral
                    {
                        emit(
                            &mut report,
                            Some(Severity::Warning),
                            "W_INVALID_SUPERSESSION",
                            1,
                            Some(sup.clone()),
                            format!(
                                "inactive or ephemeral doc `{}` declares `supersedes: [{sup}]` targeting active doc `{sup}`, so it has no effect",
                                doc.id
                            ),
                            Some(
                                "remove `supersedes`, or retire the target from an active, non-ephemeral doc"
                                    .to_string(),
                            ),
                        );
                    } else {
                        let status = format!("{:?}", doc.status).to_lowercase();
                        emit(
                            &mut report,
                            Some(Severity::Note),
                            "N_DRAFT_SUPERSESSION",
                            1,
                            Some(sup.clone()),
                            format!(
                                "`{}` is `{status}` and declares `supersedes: [{sup}]`; `{sup}` stays active until `{}` is accepted",
                                doc.id, doc.id
                            ),
                            None,
                        );
                    }
                }
            }
        }
        // An inactive doc too: its `kind` could be a misspelled `invariant`.
        if let Some(reason) = &doc.unread_frontmatter {
            emit(
                &mut report,
                Some(Severity::Note),
                "N_FRONTMATTER_NOT_READ",
                1,
                None,
                format!("Ply can't read this file's frontmatter, so it took the kind and status from the path: {reason}"),
                Some(
                    "if the frontmatter is for another tool, there is nothing to do; if it's for Ply, correct it"
                        .to_string(),
                ),
            );
        }
        if let Some(sup) = &doc.superseded_by {
            if !kg.docs.contains_key(sup) {
                emit(
                    &mut report,
                    broken,
                    "E_BROKEN_DOC_LINK",
                    1,
                    Some(sup.clone()),
                    format!("referenced doc `{sup}` not found"),
                    None,
                );
            }
        }

        if !inactive_docs.contains(doc.id.as_str()) {
            if let (Some(status), Some(rule)) = (doc.refused_status, &doc.rule) {
                let status = format!("{status:?}").to_lowercase();
                emit(
                    &mut report,
                    Some(Severity::Note),
                    "N_RULE_STATUS_NOT_APPLIED",
                    1,
                    None,
                    format!(
                        "`{}` is binding, so it stays active: the path rule `{rule}` sets `status = \"{status}\"`, and a rule cannot retire a binding doc",
                        doc.id
                    ),
                    Some(format!(
                        "to retire the doc, set `status: {status}` in its own frontmatter"
                    )),
                );
            }

            let mut unlocked_anchors = 0usize;
            for anchor in &doc.anchors {
                let dedup_key = anchor_key(anchor).unwrap_or_else(|| anchor.raw.clone());
                if !seen.insert(dedup_key) {
                    continue;
                }
                // A lock record means the anchor once resolved, so deleting the
                // last file of its kind breaks it rather than unchecks it.
                let recorded = doc.locked
                    && anchor_key(anchor)
                        .is_some_and(|key| locked.binds.contains_key(&(doc.id.clone(), key)));
                if let Some(unchecked) = checkable.unchecked(&anchor.kind).filter(|_| !recorded) {
                    report.unverifiable_anchors += 1;
                    // An unlocked doc, such as an in-flight change, can name a
                    // table or a message that doesn't exist yet.
                    let (severity, code) = match unchecked.help {
                        Some(_) if doc.locked => (Severity::Warning, UNCHECKED_ANCHOR),
                        _ => (Severity::Note, UNVERIFIED_ANCHOR),
                    };
                    emit(
                        &mut report,
                        Some(severity),
                        code,
                        anchor.line,
                        Some(anchor.raw.clone()),
                        format!("`{}` is not checked: {}", anchor.raw, unchecked.reason),
                        unchecked.help.map(str::to_string),
                    );
                    continue;
                }
                // An unlocked doc's code and file anchors are resolved, never
                // compared with the lock, and never errors: an in-flight
                // change often names code that doesn't exist yet.
                if !doc.locked {
                    if let Some(resolved) = check_unlocked_anchor(repo_root, syms, anchor) {
                        unlocked_anchors += 1;
                        match resolved {
                            Ok(()) => report.verified_anchors += 1,
                            Err(message) => emit(
                                &mut report,
                                Some(Severity::Note),
                                "N_UNRESOLVED_UNLOCKED_ANCHOR",
                                anchor.line,
                                anchor_key(anchor),
                                message,
                                Some(
                                    "the doc is unlocked, so this does not fail the check; fix the anchor before the doc moves to a locked path"
                                        .to_string(),
                                ),
                            ),
                        }
                        continue;
                    }
                }
                match anchor.kind {
                    AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
                        // `anchor_key` returns a key for every anchor that names a
                        // symbol, so this arm never skips. The `else` replaces a panic.
                        let Some(key) = anchor_key(anchor) else {
                            continue;
                        };
                        let lock_key = (doc.id.clone(), key.clone());
                        declared.insert(lock_key.clone());
                        lockable += 1;
                        let prev = locked.binds.get(&lock_key);
                        let (noun, nouns) = symbol_noun(&anchor.kind);

                        match resolve_anchor(syms, anchor) {
                            Resolution::Missing => {
                                let help = prev
                                    .and_then(|p| syms.find_by_body_hash(&p.body))
                                    .map(|c| {
                                        format!(
                                            "the acknowledged body matches `{}` ({}:{}); the {noun} might have been renamed",
                                            c.fqn,
                                            c.file.display(),
                                            c.line
                                        )
                                    })
                                    .or_else(|| wrong_kind_help(syms, anchor));
                                emit(
                                    &mut report,
                                    broken,
                                    "E_BROKEN_ANCHOR",
                                    anchor.line,
                                    Some(key.clone()),
                                    format!("{noun} `{}` not found", anchor.target),
                                    help,
                                );
                            }
                            Resolution::Ambiguous(candidates) => {
                                let names: Vec<String> = candidates
                                    .iter()
                                    .map(|c| {
                                        format!("`{}` ({}:{})", c.fqn, c.file.display(), c.line)
                                    })
                                    .collect();
                                emit(
                                    &mut report,
                                    broken,
                                    "E_AMBIGUOUS_ANCHOR",
                                    anchor.line,
                                    Some(key.clone()),
                                    format!(
                                        "`{}` matches {} {nouns}",
                                        anchor.target,
                                        candidates.len()
                                    ),
                                    Some(format!(
                                        "add leading path segments to pick one of: {}",
                                        names.join(", ")
                                    )),
                                );
                            }
                            Resolution::Unique(sym) => {
                                report.verified_anchors += 1;
                                if !have_lock {
                                    continue;
                                }
                                let Some(prev) = prev else {
                                    emit(
                                        &mut report,
                                        Some(Severity::Warning),
                                        "W_UNLOCKED_ANCHOR",
                                        anchor.line,
                                        Some(key.clone()),
                                        format!(
                                            "`{}` has no lock record, so drift on it is not tracked",
                                            anchor.raw
                                        ),
                                        Some("run `ply ack` to record it".to_string()),
                                    );
                                    continue;
                                };
                                let retargeted = (prev.symbol != sym.fqn)
                                    .then(|| format!(" (was `{}`, is `{}`)", prev.symbol, sym.fqn));
                                let sig_changed = prev.sig != sym.sig_hash;
                                let body_changed = prev.body != sym.body_hash;
                                let body_setting = if doc.is_binding() {
                                    body_drift
                                } else {
                                    advisory_body_drift
                                };
                                // Equal hashes prove that nothing changed under
                                // any rules. Different ones prove a change only
                                // when the same rules wrote both. Otherwise, the
                                // hash of the text decides, if the record has one.
                                if (sig_changed || body_changed)
                                    && HashRules::standing(prev.rules.as_ref()) != Standing::Current
                                {
                                    let rules = prev.rules.as_ref();
                                    // Either hash could hold a real change,
                                    // so the stricter setting decides.
                                    let possible = sig_drift
                                        .filter(|_| sig_changed)
                                        .into_iter()
                                        .chain(body_setting.filter(|_| body_changed))
                                        .min();
                                    let severity = possible.map(|s| s.max(Severity::Warning));
                                    match &prev.src {
                                        Some(src) if *src == sym.text_hash => {
                                            if severity.is_some() {
                                                passed_by_text.push(rules);
                                            }
                                        }
                                        Some(_) => {
                                            code_might_have_drifted = true;
                                            let help = match HashRules::standing(rules) {
                                                Standing::Newer => NEWER_RULES_HELP.to_string(),
                                                Standing::Older | Standing::Current => format!(
                                                    "review section {} of `{}`, then run `ply ack`",
                                                    anchor.section.as_deref().unwrap_or("(top)"),
                                                    doc.id
                                                ),
                                            };
                                            emit(
                                                &mut report,
                                                severity,
                                                UNCLASSIFIED_DRIFT,
                                                anchor.line,
                                                Some(key.clone()),
                                                format!(
                                                    "the source text that Ply reads for `{}` isn't what was acknowledged, and Ply can't tell a code change from formatting or from rules that read other text: {}",
                                                    anchor.target,
                                                    HashRules::mismatch(rules)
                                                ),
                                                Some(help),
                                            );
                                        }
                                        None => emit(
                                            &mut report,
                                            severity,
                                            HASH_RULES_CHANGED,
                                            anchor.line,
                                            Some(key.clone()),
                                            format!(
                                                "Ply can't tell whether `{}` changed: {}",
                                                anchor.target,
                                                HashRules::mismatch(rules)
                                            ),
                                            Some(rules_help(rules)),
                                        ),
                                    }
                                    if let Some(note) = retargeted {
                                        emit(
                                            &mut report,
                                            Some(Severity::Warning),
                                            "W_ANCHOR_RETARGETED",
                                            anchor.line,
                                            Some(key.clone()),
                                            format!(
                                                "`{}` resolves to a different {noun}{note}",
                                                anchor.target
                                            ),
                                            Some("run `ply ack` to record the move".to_string()),
                                        );
                                    }
                                    continue;
                                }
                                if sig_changed || body_changed {
                                    code_drifted = true;
                                }
                                if sig_changed && sig_drift.is_some() {
                                    emit(
                                        &mut report,
                                        sig_drift,
                                        "E_SIGNATURE_DRIFT",
                                        anchor.line,
                                        Some(key.clone()),
                                        format!(
                                            "signature of `{}` changed since it was acknowledged{}",
                                            anchor.target,
                                            retargeted.unwrap_or_default()
                                        ),
                                        Some(format!(
                                            "confirm `{}` still holds, then run `ply ack`",
                                            doc.id
                                        )),
                                    );
                                } else if body_changed {
                                    emit(
                                        &mut report,
                                        body_setting,
                                        "W_BODY_DRIFT",
                                        anchor.line,
                                        Some(key.clone()),
                                        format!(
                                            "implementation of `{}` changed since it was acknowledged{}",
                                            anchor.target,
                                            retargeted.unwrap_or_default()
                                        ),
                                        Some(format!(
                                            "review section {} of `{}`, then run `ply ack`",
                                            anchor.section.as_deref().unwrap_or("(top)"),
                                            doc.id
                                        )),
                                    );
                                } else if let Some(note) = retargeted {
                                    let detail = if sig_changed {
                                        "whose signature changed"
                                    } else {
                                        "with identical code"
                                    };
                                    emit(
                                        &mut report,
                                        Some(Severity::Warning),
                                        "W_ANCHOR_RETARGETED",
                                        anchor.line,
                                        Some(key.clone()),
                                        format!(
                                            "`{}` resolves to a different {noun} {detail}{note}",
                                            anchor.target
                                        ),
                                        Some("run `ply ack` to record the move".to_string()),
                                    );
                                }
                            }
                        }
                    }
                    AnchorKind::File => {
                        let Some(key) = anchor_key(anchor) else {
                            continue;
                        };
                        let lock_key = (doc.id.clone(), key.clone());
                        match file_target(repo_root, &anchor.target) {
                            FileTarget::Outside => {
                                declared.insert(lock_key.clone());
                                emit(
                                    &mut report,
                                    broken,
                                    "E_BROKEN_ANCHOR",
                                    anchor.line,
                                    Some(key.clone()),
                                    format!("file `{}` is outside the repository", anchor.target),
                                    Some(
                                        "use a path relative to the repository root, with no `..` and no symbolic link that leads out of the repository"
                                            .to_string(),
                                    ),
                                );
                            }
                            FileTarget::Missing => {
                                declared.insert(lock_key.clone());
                                emit(
                                    &mut report,
                                    broken,
                                    "E_BROKEN_ANCHOR",
                                    anchor.line,
                                    Some(key.clone()),
                                    format!("file `{}` does not exist", anchor.target),
                                    None,
                                );
                            }
                            FileTarget::Unreadable(reason) => {
                                declared.insert(lock_key.clone());
                                emit(
                                    &mut report,
                                    broken,
                                    "E_BROKEN_ANCHOR",
                                    anchor.line,
                                    Some(key.clone()),
                                    format!("file `{}` could not be read: {reason}", anchor.target),
                                    None,
                                );
                            }
                            FileTarget::Directory => {
                                report.verified_anchors += 1;
                                emit(
                                    &mut report,
                                    Some(Severity::Note),
                                    "N_DIRECTORY_NOT_HASHED",
                                    anchor.line,
                                    Some(key.clone()),
                                    format!(
                                        "`{}` names a directory: it is checked for existence, and changes inside it are not tracked",
                                        anchor.raw
                                    ),
                                    Some("anchor the files or symbols that the doc depends on".to_string()),
                                );
                            }
                            FileTarget::File(content) => {
                                declared.insert(lock_key.clone());
                                report.verified_anchors += 1;
                                lockable += 1;
                                if !have_lock {
                                    continue;
                                }
                                match locked.files.get(&lock_key) {
                                    None => emit(
                                        &mut report,
                                        Some(Severity::Warning),
                                        "W_UNLOCKED_ANCHOR",
                                        anchor.line,
                                        Some(key.clone()),
                                        format!(
                                            "`{}` has no lock record, so drift on it is not tracked",
                                            anchor.raw
                                        ),
                                        Some("run `ply ack` to record it".to_string()),
                                    ),
                                    Some(prev)
                                        if prev.content != content
                                            && HashRules::standing(prev.rules.as_ref())
                                                != Standing::Current =>
                                    {
                                        emit(
                                            &mut report,
                                            file_drift.map(|s| s.max(Severity::Warning)),
                                            HASH_RULES_CHANGED,
                                            anchor.line,
                                            Some(key.clone()),
                                            format!(
                                                "Ply can't tell whether `{}` changed: {}",
                                                anchor.target,
                                                HashRules::mismatch(prev.rules.as_ref())
                                            ),
                                            Some(rules_help(prev.rules.as_ref())),
                                        );
                                    }
                                    Some(prev) if prev.content != content => {
                                        code_drifted = true;
                                        emit(
                                            &mut report,
                                            file_drift,
                                            "W_FILE_DRIFT",
                                            anchor.line,
                                            Some(key.clone()),
                                            format!(
                                                "content of `{}` changed since it was acknowledged",
                                                anchor.target
                                            ),
                                            Some(format!(
                                                "review section {} of `{}`, then run `ply ack`",
                                                anchor.section.as_deref().unwrap_or("(top)"),
                                                doc.id
                                            )),
                                        );
                                    }
                                    Some(_) => {}
                                }
                            }
                        }
                    }
                    AnchorKind::Doc => {
                        if kg.docs.contains_key(&anchor.target) {
                            report.verified_anchors += 1;
                        } else {
                            emit(
                                &mut report,
                                broken,
                                "E_BROKEN_DOC_LINK",
                                anchor.line,
                                Some(anchor.raw.clone()),
                                format!("referenced doc `{}` not found", anchor.target),
                                None,
                            );
                        }
                    }
                    // Reported as not checked above.
                    AnchorKind::Route | AnchorKind::Ext => {}
                }
            }
            if unlocked_anchors > 0 {
                emit(
                    &mut report,
                    Some(Severity::Note),
                    "N_UNLOCKED_DOC",
                    1,
                    None,
                    format!(
                        "`{}` is unlocked by the path rule `{}`: its {unlocked_anchors} code and file {} checked to exist, and drift on them is not tracked",
                        doc.id,
                        doc.rule.as_deref().unwrap_or("(unknown)"),
                        if unlocked_anchors == 1 { "anchor is" } else { "anchors are" },
                    ),
                    Some(
                        "drift is tracked once the doc sits under a path with no `lock = false` rule, or its frontmatter makes it binding"
                            .to_string(),
                    ),
                );
            }
        }

        if !doc.is_binding() {
            continue;
        }
        report
            .binding_docs
            .insert(doc.id.clone(), resolved_evidence(repo_root, doc, syms));
        lockable += 1;
        if !have_lock {
            continue;
        }
        match locked.docs.get(&doc.id) {
            None => emit(
                &mut report,
                Some(Severity::Warning),
                "W_UNLOCKED_DOC",
                1,
                None,
                format!(
                    "binding doc `{}` has no lock record, so edits to it are not tracked",
                    doc.id
                ),
                Some("run `ply ack` to record it".to_string()),
            ),
            Some(record)
                if record.text != doc_text_hash(doc)
                    && HashRules::standing(record.rules.as_ref()) != Standing::Current =>
            {
                emit(
                    &mut report,
                    Some(Severity::Warning),
                    HASH_RULES_CHANGED,
                    1,
                    None,
                    format!(
                        "Ply can't tell whether the text of binding doc `{}` changed: {}",
                        doc.id,
                        HashRules::mismatch(record.rules.as_ref())
                    ),
                    Some(rules_help(record.rules.as_ref())),
                );
            }
            Some(record) if record.text != doc_text_hash(doc) => {
                let message = if code_drifted {
                    format!(
                        "binding doc `{}` and the code it anchors both changed since they were acknowledged",
                        doc.id
                    )
                } else if code_might_have_drifted {
                    format!(
                        "binding doc `{}` was edited since it was acknowledged, and the code it anchors might have changed too",
                        doc.id
                    )
                } else {
                    format!(
                        "binding doc `{}` was edited since it was acknowledged",
                        doc.id
                    )
                };
                let help = if code_drifted || code_might_have_drifted {
                    "confirm that the doc was not rewritten to match the code; a binding doc changes only with human approval"
                } else {
                    "a binding doc changes only with human approval; after approval, run `ply ack`"
                };
                emit(
                    &mut report,
                    Some(Severity::Warning),
                    "W_INTENT_CHANGED",
                    1,
                    None,
                    message,
                    Some(help.to_string()),
                );
            }
            Some(_) => {}
        }
    }

    if !passed_by_text.is_empty() {
        let newer = passed_by_text
            .iter()
            .any(|rules| HashRules::standing(*rules) == Standing::Newer);
        let count = passed_by_text.len();
        report.diagnostics.push(Diagnostic {
            severity: Severity::Note,
            code: OLDER_HASH_RULES,
            message: format!(
                "other hash rules wrote the lock {} of {count} {}, and the code behind {} is unchanged",
                if count == 1 { "record" } else { "records" },
                if count == 1 { "anchor" } else { "anchors" },
                if count == 1 { "it" } else { "them" },
            ),
            path: LOCK_PATH.to_string(),
            line: 0,
            help: Some(
                if newer {
                    NEWER_RULES_HELP
                } else {
                    "run `ply ack` to hash them again; until then, any edit to that code is drift that Ply can't classify"
                }
                .to_string(),
            ),
            doc: None,
            anchor: None,
        });
    }

    // Lock records that no doc declares any more. Removing an anchor or a
    // binding doc is a change to what the repo promises, so it is reported.
    for (doc, anchor) in locked.binds.keys().chain(locked.files.keys()) {
        if !declared.contains(&(doc.clone(), anchor.clone())) {
            report.diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                code: "W_STALE_LOCK_ENTRY",
                message: format!(
                    "`{doc}` no longer declares `{anchor}`, which is still in the lock"
                ),
                path: LOCK_PATH.to_string(),
                line: 0,
                help: Some("if removing the anchor was intended, run `ply ack`".to_string()),
                doc: Some(doc.clone()),
                anchor: Some(anchor.clone()),
            });
        }
    }
    for doc in locked.docs.keys() {
        if !report.binding_docs.contains_key(doc) {
            report.diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                code: "W_BINDING_DOC_REMOVED",
                message: format!(
                    "`{doc}` was binding when it was acknowledged and is now missing or no longer binding"
                ),
                path: LOCK_PATH.to_string(),
                line: 0,
                help: Some(
                    "removing or downgrading a binding doc needs human approval; after approval, run `ply ack`"
                        .to_string(),
                ),
                doc: Some(doc.clone()),
                anchor: None,
            });
        }
    }

    if lockable > 0 {
        let no_baseline = match lock {
            LockState::Missing => Some((
                "W_NO_LOCK",
                "no lock file exists, so drift and binding-doc edits are not tracked",
            )),
            LockState::Legacy => Some((
                "W_LEGACY_LOCK",
                "the lock is version 1, whose hashes are not comparable; nothing is tracked until it is rewritten",
            )),
            LockState::Loaded(_) => None,
        };
        if let Some((code, message)) = no_baseline {
            report.diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                code,
                message: message.to_string(),
                path: LOCK_PATH.to_string(),
                line: 0,
                help: Some(
                    "review the anchored docs against the code, then run `ply ack`".to_string(),
                ),
                doc: None,
                anchor: None,
            });
        }
    }

    // A link that matches nothing covers nothing, so it must not look like
    // coverage. A repository without a links file has no entry to report.
    report.diagnostics.extend(stale_links(repo_root, kg));
    push_stale_regions(&mut report, repo_root, kg, syms, lock, cfg);
    push_code_root_notes(&mut report, repo_root, cfg);
    push_no_code_read(&mut report, repo_root, syms, cfg);
    push_preset_root_notes(&mut report, repo_root, cfg);
    push_index_notes(&mut report, syms);

    report
}

/// Reports each generated region of a binding doc whose text isn't what
/// `ply render` writes. [`doc_text_hash`] leaves that text out, and agents read
/// it as part of the rule, so without this an edit to it passes the check.
/// A region in any other doc is left to `ply render --check`: its doc has no
/// text hash, so nothing claims that its text was checked.
fn push_stale_regions(
    report: &mut Report,
    repo_root: &Path,
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    lock: &LockState,
    cfg: &PlyConfig,
) {
    let inactive = kg.effective_inactive_docs();
    let docs: Vec<&Document> = kg
        .sorted_docs()
        .into_iter()
        .filter(|d| {
            d.is_binding()
                && !inactive.contains(d.id.as_str())
                && !generated_line_ranges(&d.body).is_empty()
        })
        .collect();
    if docs.is_empty() {
        return;
    }
    // A drift view reads this report. Giving it the one so far keeps it from
    // calling `verify` again, which would never end.
    let cx = ViewContext::with_report(repo_root, cfg, kg, syms, lock, report.clone());
    for doc in docs {
        for (line, state) in hidden_regions(doc, &cx) {
            let (message, help) = match state {
                RegionState::Current | RegionState::Missing => continue,
                RegionState::Stale => (
                    format!(
                        "the generated region after this query in binding doc `{}` isn't what `ply render` writes: the code changed, or someone edited the region",
                        doc.id
                    ),
                    "run `ply render` to rewrite the region; don't edit it by hand, and `ply ack` doesn't clear this",
                ),
                RegionState::Failed(err) => (
                    format!(
                        "the generated region after this query in binding doc `{}` can't be checked, because the query fails: {err}",
                        doc.id
                    ),
                    "fix the query, then run `ply render`; `ply ack` doesn't clear this",
                ),
            };
            report.diagnostics.push(Diagnostic {
                severity: Severity::Warning,
                code: STALE_REGION,
                message,
                path: doc.path.to_string_lossy().to_string(),
                line,
                help: Some(help.to_string()),
                doc: Some(doc.id.clone()),
                anchor: None,
            });
        }
    }
}

/// Notes each code root that `ply.toml` lists and that doesn't exist. Ply
/// indexes nothing under such a root, so without the note a repository whose
/// code sits elsewhere checks clean with no source files indexed. The default
/// roots are a guess about the layout, so a missing default isn't reported.
fn push_code_root_notes(report: &mut Report, repo_root: &Path, cfg: &PlyConfig) {
    if !cfg.project.code_is_explicit {
        return;
    }
    for root in &cfg.project.code {
        if repo_root.join(root).exists() {
            continue;
        }
        report.diagnostics.push(Diagnostic {
            severity: Severity::Note,
            code: "N_MISSING_CODE_ROOT",
            message: format!(
                "code root `{root}` does not exist, so no source files under it are indexed"
            ),
            path: "ply.toml".to_string(),
            line: 0,
            help: Some(
                "set `code` to the folders that hold your source files, or to [\".\"] for the whole repository"
                    .to_string(),
            ),
            doc: None,
            anchor: None,
        });
    }
}

/// Warns when no source file is indexed and the repository holds files that
/// Ply could index. Such a check compares no symbol with any doc, so its clean
/// result says nothing about the code, and `--strict` must not pass on it.
///
/// An empty `code` list in `ply.toml` says that leaving the code out is
/// intended, so it isn't reported. Neither is a repository where Ply finds no
/// file that it could index, because no code root would change the result.
fn push_no_code_read(report: &mut Report, repo_root: &Path, syms: &SymbolIndex, cfg: &PlyConfig) {
    let project = &cfg.project;
    if syms.total_files() > 0 || (project.code_is_explicit && project.code.is_empty()) {
        return;
    }
    // Nothing is indexed, so no folder is covered by a code root. A folder
    // that can't be listed holds nothing that this warning can name.
    let folders = other_source_folders(repo_root, &[], &project.docs).unwrap_or_default();
    let files = root_source_files(repo_root).unwrap_or_default();
    let found: Vec<String> = folders
        .iter()
        .map(|(name, count)| {
            let unit = if *count == 1 { "file" } else { "files" };
            format!("`{name}/` ({count} {unit})")
        })
        .chain(files.iter().map(|name| format!("`{name}`")))
        .collect();
    if found.is_empty() {
        return;
    }
    const SHOWN: usize = 5;
    let more = match found.len().saturating_sub(SHOWN) {
        0 => String::new(),
        n => format!(", and {n} more"),
    };
    let shown = &found[..found.len().min(SHOWN)];
    report.diagnostics.push(Diagnostic {
        severity: Severity::Warning,
        code: NO_CODE_READ,
        message: format!(
            "no code was checked: the code roots hold no source files, and these are outside them: {}{more}",
            shown.join(", ")
        ),
        path: "ply.toml".to_string(),
        line: 0,
        help: Some(
            "set `code` under `[project]` in ply.toml to the folders that hold your source files, or to [\".\"] for the whole repository; if your docs cite no code, set it to []"
                .to_string(),
        ),
        doc: None,
        anchor: None,
    });
}

/// Notes each preset whose folders a listed `docs` leaves out. The list is
/// exact, so Ply reads none of those docs, and a team that uses the preset's
/// tool would otherwise see a clean check and never learn why its specs are
/// absent.
fn push_preset_root_notes(report: &mut Report, repo_root: &Path, cfg: &PlyConfig) {
    if !cfg.project.docs_is_explicit {
        return;
    }
    for (preset, roots) in cfg.unlisted_presets(repo_root) {
        let list = |quote: char| {
            let quoted: Vec<String> = roots.iter().map(|r| format!("{quote}{r}{quote}")).collect();
            join_english(&quoted)
        };
        let (exist, them) = if roots.len() == 1 {
            ("exists", "it")
        } else {
            ("exist", "them")
        };
        // `presets = []` would turn off the presets of the tools that the team
        // does want Ply to read.
        let others: Vec<String> = cfg
            .sources
            .presets
            .iter()
            .filter(|p| **p != preset)
            .map(|p| format!("\"{}\"", p.name()))
            .collect();
        report.diagnostics.push(Diagnostic {
            severity: Severity::Note,
            code: "N_PRESET_ROOT_NOT_LISTED",
            message: format!(
                "{} {exist} and `docs` doesn't list {them}, so Ply reads no docs in {them}",
                list('`')
            ),
            path: "ply.toml".to_string(),
            line: 0,
            help: Some(format!(
                "add {} to `docs` in `[project]`, or turn off only the `{}` preset with `presets = [{}]` in `[sources]` to leave {them} out without this note",
                list('"'),
                preset.name(),
                others.join(", ")
            )),
            doc: None,
            anchor: None,
        });
    }
}

/// What an anchor that names a symbol names, in the singular and the plural,
/// for messages.
fn symbol_noun(kind: &AnchorKind) -> (&'static str, &'static str) {
    match kind {
        AnchorKind::Test => ("test", "tests"),
        AnchorKind::Proto => ("proto definition", "proto definitions"),
        AnchorKind::Table => ("table", "tables"),
        _ => ("symbol", "symbols"),
    }
}

/// Which anchor kinds this run can check.
struct Checkable {
    proto: bool,
    table: bool,
}

/// Why an anchor isn't checked, and how to get it checked, if a setting can.
struct Unchecked {
    reason: &'static str,
    help: Option<&'static str>,
}

impl Checkable {
    /// Why an anchor of `kind` is not checked, or `None` when it is. A
    /// repository can cite protobuf definitions or tables that it doesn't
    /// declare, such as a buf dependency or tables an ORM defines, so with
    /// nothing of that kind indexed, such an anchor is unchecked and not
    /// broken. It can also mean that `code` leaves the `.proto` or SQL folder
    /// out, so it has help, and it fails `--strict`.
    fn unchecked(&self, kind: &AnchorKind) -> Option<Unchecked> {
        match kind {
            AnchorKind::Route | AnchorKind::Ext => Some(Unchecked {
                reason: "this build has no resolver for that anchor kind",
                help: None,
            }),
            AnchorKind::Proto if !self.proto => Some(Unchecked {
                reason: "no indexed `.proto` file declares anything",
                help: Some(
                    "add the folder that holds your `.proto` files to `code` in ply.toml; if another repository declares this name, write it in backticks instead of as an anchor",
                ),
            }),
            AnchorKind::Table if !self.table => Some(Unchecked {
                reason: "no indexed SQL file declares a table, view, column, or constraint",
                help: Some(
                    "add the folder that holds your SQL files to `code` in ply.toml; if no SQL file in this repository declares this name, write it in backticks instead of as an anchor",
                ),
            }),
            _ => None,
        }
    }
}

/// Help for an anchor that names no symbol of its kind but names a symbol of
/// another, such as a `test` anchor that names a helper function, or a `table`
/// anchor that names a SQL function.
fn wrong_kind_help(syms: &SymbolIndex, anchor: &Anchor) -> Option<String> {
    let (name, help) = match anchor.kind {
        AnchorKind::Test => (anchor.target.clone(), "is not a test function"),
        AnchorKind::Proto => (
            ply_ast::dotted_name(&anchor.target),
            "is not declared in a `.proto` file, so a `sym` anchor names it",
        ),
        AnchorKind::Table => (
            ply_ast::dotted_name(&anchor.target),
            "is not a SQL table, view, column, or constraint, so a `sym` anchor names it",
        ),
        _ => return None,
    };
    (!matches!(syms.resolve(&name), Resolution::Missing))
        .then(|| format!("`{}` exists but {help}", anchor.target))
}

/// Resolves an anchor of an unlocked doc that names a symbol or a file: `Ok`
/// when it names exactly one target, `Err` with the reason when it doesn't,
/// and `None` for anchor kinds that the lock never records.
fn check_unlocked_anchor(
    repo_root: &Path,
    syms: &SymbolIndex,
    anchor: &Anchor,
) -> Option<Result<(), String>> {
    let target = &anchor.target;
    match anchor.kind {
        AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
            let (noun, nouns) = symbol_noun(&anchor.kind);
            Some(match resolve_anchor(syms, anchor) {
                Resolution::Unique(_) => Ok(()),
                Resolution::Missing => Err(format!("{noun} `{target}` not found")),
                Resolution::Ambiguous(candidates) => {
                    Err(format!("`{target}` matches {} {nouns}", candidates.len()))
                }
            })
        }
        AnchorKind::File => Some(match file_target(repo_root, target) {
            FileTarget::File(_) | FileTarget::Directory => Ok(()),
            FileTarget::Outside => Err(format!("file `{target}` is outside the repository")),
            FileTarget::Missing => Err(format!("file `{target}` does not exist")),
            FileTarget::Unreadable(reason) => {
                Err(format!("file `{target}` could not be read: {reason}"))
            }
        }),
        _ => None,
    }
}

fn push_index_notes(report: &mut Report, syms: &SymbolIndex) {
    let unsupported = syms.unsupported_files();
    if !unsupported.is_empty() {
        let total: usize = unsupported.values().sum();
        let by_ext: Vec<String> = unsupported
            .iter()
            .map(|(ext, n)| format!("{n} .{ext}"))
            .collect();
        report.diagnostics.push(Diagnostic {
            severity: Severity::Note,
            code: "N_UNINDEXED_SOURCES",
            message: format!(
                "{total} source files are not indexed ({}); this build indexes {}, so `sym` and `test` anchors into those files cannot resolve, and `file` anchors still track them",
                by_ext.join(", "),
                ply_ast::supported_languages().join(", ")
            ),
            path: String::new(),
            line: 0,
            help: None,
            doc: None,
            anchor: None,
        });
    }

    let syntax_errors = syms.files_with_syntax_errors();
    if !syntax_errors.is_empty() {
        let shown: Vec<String> = syntax_errors
            .iter()
            .take(5)
            .map(|p| p.display().to_string())
            .collect();
        let more = syntax_errors.len().saturating_sub(shown.len());
        let more = if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        };
        let noun = if syntax_errors.len() == 1 {
            "file contains"
        } else {
            "files contain"
        };
        report.diagnostics.push(Diagnostic {
            severity: Severity::Note,
            code: "N_SYNTAX_ERRORS",
            message: format!(
                "{} indexed {noun} a syntax error ({}{more}); a symbol near an error can be missing or hash differently",
                syntax_errors.len(),
                shown.join(", ")
            ),
            path: String::new(),
            line: 0,
            help: None,
            doc: None,
            anchor: None,
        });
    }

    let unreadable = syms.unreadable_files();
    if !unreadable.is_empty() {
        let shown: Vec<String> = unreadable
            .iter()
            .take(5)
            .map(|(p, reason)| format!("{} ({reason})", p.display()))
            .collect();
        let more = unreadable.len().saturating_sub(shown.len());
        let more = if more > 0 {
            format!(", and {more} more")
        } else {
            String::new()
        };
        let noun = if unreadable.len() == 1 {
            "file could"
        } else {
            "files could"
        };
        report.diagnostics.push(Diagnostic {
            severity: Severity::Note,
            code: "N_UNREADABLE_SOURCES",
            message: format!(
                "{} source {noun} not be read ({}{more}); `sym`, `test`, `proto`, and `table` anchors into those files cannot resolve, and `file` anchors still track them",
                unreadable.len(),
                shown.join(", ")
            ),
            path: String::new(),
            line: 0,
            help: None,
            doc: None,
            anchor: None,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lock::build_lock;
    use crate::parser::parse_document_str;

    const INVARIANT: &str = "---\nid: inv/idempotent\nkind: invariant\n---\n# Idempotent writes\n\n[[sym:Billing::charge]] must persist the key first.\n";
    const CODE: &str = "pub struct Billing;\nimpl Billing {\n    pub fn charge(&self, amount: u64) -> u64 { amount }\n}\n";

    fn graph(docs: &[(&str, &str)]) -> KnowledgeGraph {
        let docs = docs
            .iter()
            .map(|(path, raw)| parse_document_str(Path::new(path), raw).unwrap())
            .collect();
        KnowledgeGraph::from_documents(docs).unwrap()
    }

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("src/billing.rs", src)]).unwrap()
    }

    fn acked(docs: &[(&str, &str)], src: &str) -> LockState {
        LockState::Loaded(build_lock(
            Path::new("/nonexistent"),
            &graph(docs),
            &index(src),
        ))
    }

    fn run(docs: &[(&str, &str)], src: &str, lock: &LockState) -> Report {
        verify(
            Path::new("/nonexistent"),
            &graph(docs),
            &index(src),
            lock,
            &PlyConfig::default(),
        )
    }

    const DOCS: &[(&str, &str)] = &[("docs/invariants/idempotent.md", INVARIANT)];

    /// `lock` as a build whose rules are all at `version` would have written
    /// it, or as a build from before records named their rules. No record
    /// holds the hash of its source text, as in a lock older than version 5.
    fn written_by(lock: &LockState, version: Option<u32>) -> LockState {
        let LockState::Loaded(lock) = lock else {
            panic!("no lock to rewrite");
        };
        let rules = |name: &str| version.map(|v| format!("{name}-{v}").parse().unwrap());
        let mut lock = lock.clone();
        lock.docs.values_mut().for_each(|r| r.rules = rules("doc"));
        for record in lock.binds.values_mut() {
            record.rules = rules("rust");
            record.src = None;
        }
        lock.files
            .values_mut()
            .for_each(|r| r.rules = rules("file"));
        LockState::Loaded(lock)
    }

    /// `lock` as a build at another version of the rules would have written it
    /// for the same code, when the new rules change every hash. `src` doesn't
    /// depend on the rules, so it stays.
    fn rehashed_by(lock: &LockState, version: u32) -> LockState {
        let LockState::Loaded(lock) = lock else {
            panic!("no lock to rewrite");
        };
        let mut lock = lock.clone();
        for record in lock.binds.values_mut() {
            record.rules = Some(format!("rust-{version}").parse().unwrap());
            record.sig = format!("{version} {}", record.sig);
            record.body = format!("{version} {}", record.body);
        }
        LockState::Loaded(lock)
    }

    /// The code and the docs of the tests about `src`: two `impl` blocks, a
    /// function outside them, and one anchor to each.
    const SCOPES: &str = "pub struct A;\npub struct B;\nimpl A {\n    pub fn one(&self) -> u8 { 1 }\n}\nimpl B {\n    pub fn two(&self) -> u8 { 2 }\n}\npub fn free() {}\n";
    const SCOPE_DOCS: &[(&str, &str)] = &[(
        "docs/i.md",
        "---\nid: inv/i\nkind: invariant\n---\n# I\n\n[[sym:A::one]] [[sym:B::two]] [[sym:free]]\n",
    )];

    /// Every upgrade that changes the hash rules once failed `--strict` in
    /// every repository until someone ran `ply ack`, and nothing showed
    /// whether that ack accepted a change. The text shows it, so unchanged
    /// code passes, and one note says that the records are due for new hashes.
    #[test]
    fn unchanged_text_is_verified_under_any_rules() {
        for (version, help) in [(0, "run `ply ack`"), (99, "upgrade this one")] {
            let lock = rehashed_by(&acked(SCOPE_DOCS, SCOPES), version);
            let report = run(SCOPE_DOCS, SCOPES, &lock);
            let [note] = report.diagnostics.as_slice() else {
                panic!("{:#?}", report.diagnostics);
            };
            assert_eq!(
                (note.code, note.severity, note.path.as_str()),
                (OLDER_HASH_RULES, Severity::Note, LOCK_PATH)
            );
            assert!(note.message.contains("of 3 anchors"), "{}", note.message);
            assert!(note.help.as_deref().unwrap().contains(help), "{note:?}");
            assert!(report.passes(true));
        }
        // Without other rules there is nothing to say.
        let report = run(SCOPE_DOCS, SCOPES, &acked(SCOPE_DOCS, SCOPES));
        assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    }

    /// If an edit made during an upgrade passed, or were lost in a summary of
    /// hundreds of records, nobody would review it. A member's signature
    /// depends on its `impl` header, which is outside the member's own lines.
    #[test]
    fn changed_text_under_other_rules_is_reported_on_its_anchor() {
        let acked = acked(SCOPE_DOCS, SCOPES);
        let edits = [
            ("{ 1 }", "{ 3 }", "sym:A::one"),
            ("impl B {", "#[cfg(unix)]\nimpl B {", "sym:B::two"),
            ("pub fn free() {}", "pub fn free(a: u8) {}", "sym:free"),
            // Only formatting, which Ply can't know under other rules.
            ("{ 2 }", "{  2  }", "sym:B::two"),
        ];
        for version in [0, 99] {
            let lock = rehashed_by(&acked, version);
            for (from, to, anchor) in edits {
                let changed = SCOPES.replacen(from, to, 1);
                assert_ne!(changed, SCOPES);
                let report = run(SCOPE_DOCS, &changed, &lock);
                let found: Vec<(&str, Option<&str>)> = report
                    .diagnostics
                    .iter()
                    .map(|d| (d.code, d.anchor.as_deref()))
                    .collect();
                assert_eq!(
                    found,
                    [(UNCLASSIFIED_DRIFT, Some(anchor)), (OLDER_HASH_RULES, None)],
                    "{to}"
                );
                let help = report.diagnostics[0].help.as_deref().unwrap();
                // `ply ack` refuses a lock that a newer build wrote.
                assert_eq!(help == NEWER_RULES_HELP, version == 99, "{help}");
                assert!(report.diagnostics[1].message.contains("of 2 anchors"));
                assert!(report.passes(false) && !report.passes(true));
            }
        }
        // Under its own rules, the build still knows what kind of change it is.
        let signature = SCOPES.replace("pub fn free()", "pub fn free(a: u8)");
        assert!(run(SCOPE_DOCS, &signature, &acked).has("E_SIGNATURE_DRIFT"));
        let formatted = SCOPES.replace("{ 2 }", "{  2  }");
        let report = run(SCOPE_DOCS, &formatted, &acked);
        assert!(report.diagnostics.is_empty(), "{:#?}", report.diagnostics);
    }

    /// New rules can read more text for a symbol than the rules that wrote its
    /// record, as when they began to cover the header of an `impl`. Nobody
    /// touched the code then. Its anchors need a review, and a message that
    /// calls the code changed sends the reviewer to look for an edit that
    /// doesn't exist.
    #[test]
    fn rules_that_read_other_text_are_not_reported_as_a_code_change() {
        let LockState::Loaded(mut lock) = rehashed_by(&acked(SCOPE_DOCS, SCOPES), 0) else {
            panic!("no lock to rewrite");
        };
        for record in lock.binds.values_mut() {
            record.src = Some("the hash of less text".into());
        }
        let report = run(SCOPE_DOCS, SCOPES, &LockState::Loaded(lock));
        assert_eq!(report.diagnostics.len(), 3, "{:#?}", report.diagnostics);
        for found in &report.diagnostics {
            assert_eq!(found.code, UNCLASSIFIED_DRIFT);
            assert!(!found.message.contains("changed"), "{}", found.message);
            assert!(found.message.contains("rules that read other text"));
        }
    }

    /// Ply can't say which kind of drift this is, so it can't matter more than
    /// the kinds that it might be. A setting that turns them off turns off the
    /// note about unchanged text too: those records pass whatever their text.
    #[test]
    fn unclassified_drift_is_never_more_severe_than_the_drift_it_stands_for() {
        let invariant = SCOPE_DOCS[0].1;
        let spec = invariant.replace("kind: invariant", "kind: spec");
        let changed = SCOPES.replace("pub fn free() {}", "pub fn free(a: u8) { drop(a) }");
        let levels = [
            ("error", Some(Severity::Warning)),
            ("warn", Some(Severity::Warning)),
            ("note", Some(Severity::Note)),
            ("off", None),
        ];
        for (raw, advisory) in [(invariant, false), (spec.as_str(), true)] {
            let docs: &[(&str, &str)] = &[("docs/i.md", raw)];
            let lock = rehashed_by(&acked(docs, SCOPES), 0);
            for (signature, _) in levels {
                for (body, _) in levels {
                    let mut cfg = PlyConfig::default();
                    cfg.drift.signature_drift = signature.into();
                    if advisory {
                        cfg.drift.advisory_body_drift = body.into();
                    } else {
                        cfg.drift.body_drift = body.into();
                    }
                    let root = Path::new("/nonexistent");
                    let report = verify(root, &graph(docs), &index(&changed), &lock, &cfg);
                    let found = report
                        .diagnostics
                        .iter()
                        .find(|d| d.code == UNCLASSIFIED_DRIFT)
                        .map(|d| d.severity);
                    // The stricter of the two, and at most a warning.
                    let expected = levels
                        .iter()
                        .find(|(level, _)| [signature, body].contains(level))
                        .and_then(|(_, severity)| *severity);
                    assert_eq!(found, expected, "{signature} {body} {advisory}");
                    assert_eq!(
                        report.has(OLDER_HASH_RULES),
                        (signature, body) != ("off", "off")
                    );
                }
            }
        }
    }

    /// The same text under another name is another symbol, and the doc might
    /// have meant the first one.
    #[test]
    fn a_moved_anchor_with_unchanged_text_is_still_reported() {
        let docs: &[(&str, &str)] = &[(
            "docs/c.md",
            "---\nid: inv/c\nkind: invariant\n---\n# C\n\n[[sym:charge]]\n",
        )];
        let lock = rehashed_by(&acked(docs, "pub fn charge() {}\n"), 0);
        let report = run(docs, "pub mod b { pub fn charge() {} }\n", &lock);
        let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code).collect();
        assert_eq!(codes, ["W_ANCHOR_RETARGETED", OLDER_HASH_RULES]);
    }

    /// A Ply upgrade once reported 186 signature errors on a commit that the
    /// previous build passed. When other rules wrote a record, a different
    /// hash doesn't show that the code changed, so Ply must not say that it
    /// did. It must not pass either: the code might have changed.
    #[test]
    fn a_hash_from_other_rules_is_uncertain_not_drift() {
        let changed = CODE.replace("amount: u64", "amount: u32");
        let acked = acked(DOCS, CODE);
        for version in [None, Some(0), Some(99)] {
            let report = run(DOCS, &changed, &written_by(&acked, version));
            let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code).collect();
            assert_eq!(codes, [HASH_RULES_CHANGED], "{version:?}");
            assert_eq!(
                report.diagnostics[0].anchor.as_deref(),
                Some("sym:Billing::charge")
            );
            assert!(report.passes(false) && !report.passes(true), "{version:?}");
        }
        assert!(run(DOCS, &changed, &acked).has("E_SIGNATURE_DRIFT"));
    }

    /// An upgrade that leaves a record's hashes as they were must cost
    /// nothing, or every new adapter version would fail every repository.
    #[test]
    fn equal_hashes_are_clean_under_any_rules() {
        for version in [None, Some(0), Some(99)] {
            let report = run(DOCS, CODE, &written_by(&acked(DOCS, CODE), version));
            assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
            assert!(report.hash_rules_summary().is_none());
        }
    }

    /// The text of a binding doc and the content of a file are hashed by rules
    /// of their own, so an upgrade can't accuse someone of editing either.
    #[test]
    fn doc_text_and_file_records_follow_the_same_rule() {
        let root = std::env::temp_dir().join(format!("ply-hash-rules-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("a.yml"), "a: 1\n").unwrap();
        let raw = "---\nid: inv/f\nkind: invariant\n---\n# F\n\nSee [[file:a.yml]].\n";
        let edited = raw.replace("See", "Read");
        let check = |raw: &str, lock: &LockState| {
            let kg = graph(&[("docs/f.md", raw)]);
            verify(&root, &kg, &index(CODE), lock, &PlyConfig::default())
        };
        let kg = graph(&[("docs/f.md", raw)]);
        let lock = LockState::Loaded(build_lock(&root, &kg, &index(CODE)));
        std::fs::write(root.join("a.yml"), "a: 2\n").unwrap();
        let same_rules = check(&edited, &lock);
        let other_rules = check(&edited, &written_by(&lock, Some(0)));
        let mut cfg = PlyConfig::default();
        cfg.drift.file_drift = "off".into();
        let old = written_by(&lock, Some(0));
        let file_drift_off = verify(&root, &kg, &index(CODE), &old, &cfg);
        std::fs::remove_dir_all(&root).unwrap();

        assert!(same_rules.has("W_FILE_DRIFT") && same_rules.has("W_INTENT_CHANGED"));
        let found: Vec<(&str, Option<&str>)> = other_rules
            .diagnostics
            .iter()
            .map(|d| (d.code, d.anchor.as_deref()))
            .collect();
        assert_eq!(
            found,
            [
                (HASH_RULES_CHANGED, Some("file:a.yml")),
                (HASH_RULES_CHANGED, None)
            ]
        );
        assert!(file_drift_off.diagnostics.is_empty());
    }

    /// A setting that turns a kind of drift off also turns off the question
    /// whether that drift happened.
    #[test]
    fn drift_that_is_off_stays_off_under_other_rules() {
        let body = CODE.replace("{ amount }", "{ amount + 1 }");
        let lock = written_by(&acked(DOCS, CODE), Some(0));
        let mut cfg = PlyConfig::default();
        cfg.drift.body_drift = "off".into();
        let check = |src: &str, cfg: &PlyConfig| {
            let root = Path::new("/nonexistent");
            verify(root, &graph(DOCS), &index(src), &lock, cfg)
        };
        assert!(!check(&body, &cfg).has(HASH_RULES_CHANGED));
        assert!(check(&body, &PlyConfig::default()).has(HASH_RULES_CHANGED));
        let signature = CODE.replace("amount: u64", "amount: u32");
        assert!(check(&signature, &cfg).has(HASH_RULES_CHANGED));
    }

    /// A doubt about drift can't matter more than the drift itself. If it did,
    /// an upgrade would fail `ply check --strict` over a body edit behind an
    /// advisory doc, which ADR-003 makes a note.
    #[test]
    fn uncertain_drift_is_never_more_severe_than_the_drift_it_stands_for() {
        let root = std::env::temp_dir().join(format!("ply-hash-cap-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let file = root.join("a.yml");
        let doc = |kind: &str, anchor: &str| {
            format!("---\nid: {kind}/x\nkind: {kind}\n---\n# X\n\n[[{anchor}]]\n")
        };
        let signature = CODE.replace("amount: u64", "amount: u32");
        let body = CODE.replace("{ amount }", "{ amount + 1 }");
        let (sym, yml) = ("sym:Billing::charge", "file:a.yml");
        type Set = fn(&mut PlyConfig, String);
        let cases: [(&str, &str, &str, Set); 4] = [
            ("spec", sym, &signature, |c, v| c.drift.signature_drift = v),
            ("invariant", sym, &body, |c, v| c.drift.body_drift = v),
            ("spec", sym, &body, |c, v| c.drift.advisory_body_drift = v),
            ("spec", yml, CODE, |c, v| c.drift.file_drift = v),
        ];
        let levels = [
            ("error", Some(Severity::Error), Some(Severity::Warning)),
            ("warn", Some(Severity::Warning), Some(Severity::Warning)),
            ("note", Some(Severity::Note), Some(Severity::Note)),
            ("off", None, None),
        ];
        let mut found = Vec::new();
        for (kind, anchor, code, set) in cases {
            for (level, proven, uncertain) in levels {
                let raw = doc(kind, anchor);
                let kg = graph(&[("docs/x.md", &raw)]);
                std::fs::write(&file, "a: 1\n").unwrap();
                let lock = LockState::Loaded(build_lock(&root, &kg, &index(CODE)));
                std::fs::write(&file, "a: 2\n").unwrap();
                let mut cfg = PlyConfig::default();
                set(&mut cfg, level.to_string());
                let severity = |lock: &LockState| {
                    let report = verify(&root, &kg, &index(code), lock, &cfg);
                    assert!(report.diagnostics.len() < 2, "{:?}", report.diagnostics);
                    report.diagnostics.first().map(|d| d.severity)
                };
                let got = (severity(&lock), severity(&written_by(&lock, None)));
                found.push((anchor, level, got, (proven, uncertain)));
            }
        }
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(found.len(), 16);
        for (anchor, level, got, expected) in found {
            assert_eq!(got, expected, "{anchor} at {level}");
        }
    }

    /// When both hashes differ, either could hold the real change, so the
    /// stricter of the two settings decides.
    #[test]
    fn uncertain_drift_takes_the_stricter_setting_when_both_hashes_differ() {
        let both = CODE
            .replace("amount: u64", "amount: u32")
            .replace("{ amount }", "{ amount + 1 }");
        let lock = written_by(&acked(DOCS, CODE), None);
        for (signature, body) in [("note", "warn"), ("warn", "note")] {
            let mut cfg = PlyConfig::default();
            cfg.drift.signature_drift = signature.into();
            cfg.drift.body_drift = body.into();
            let root = Path::new("/nonexistent");
            let report = verify(root, &graph(DOCS), &index(&both), &lock, &cfg);
            let found: Vec<_> = report.diagnostics.iter().map(|d| d.severity).collect();
            assert_eq!(found, [Severity::Warning], "{signature} {body}");
        }
    }

    /// The one item that stands for every record must fail `--strict` when any
    /// record does, and must not when none does.
    #[test]
    fn the_hash_rules_summary_is_as_severe_as_its_worst_record() {
        let spec = "---\nid: spec/b\nkind: spec\n---\n# B\n\n[[sym:Billing::charge]]\n";
        let changed = CODE.replace("{ amount }", "{ amount + 1 }");
        let check = |docs: &[(&str, &str)]| {
            let report = run(docs, &changed, &written_by(&acked(docs, CODE), None));
            let shown: Vec<_> = report.collapsed().iter().map(|d| d.severity).collect();
            (shown, report.passes(true))
        };
        let advisory = ("docs/b.md", spec);
        assert_eq!(check(&[advisory]), (vec![Severity::Note], true));
        assert_eq!(
            check(&[advisory, DOCS[0]]),
            (vec![Severity::Warning], false)
        );
    }

    /// Hundreds of anchors can share this one cause. A list of them would hide
    /// the findings that are about the change under review.
    #[test]
    fn collapsed_diagnostics_hold_one_item_for_every_uncertain_record() {
        let raw = "---\nid: spec/b\nkind: spec\n---\n# B\n\n[[sym:Billing::charge]] [[sym:gone]]\n";
        let docs: &[(&str, &str)] = &[DOCS[0], ("docs/b.md", raw)];
        let changed = CODE.replace("amount: u64", "amount: u32");
        let report = run(docs, &changed, &written_by(&acked(docs, CODE), Some(0)));
        let codes = |diags: &[Diagnostic]| diags.iter().map(|d| d.code).collect::<Vec<_>>();
        assert_eq!(report.diagnostics.len(), 3);
        assert_eq!(
            codes(&report.collapsed()),
            ["E_BROKEN_ANCHOR", HASH_RULES_CHANGED]
        );
    }

    /// The symbol's name doesn't depend on a hash, so an anchor that points at
    /// another symbol is still reported.
    #[test]
    fn a_moved_anchor_is_reported_under_other_rules() {
        let raw = "---\nid: inv/c\nkind: invariant\n---\n# C\n\n[[sym:charge]]\n";
        let docs: &[(&str, &str)] = &[("docs/c.md", raw)];
        let lock = written_by(&acked(docs, "pub fn charge() {}\n"), Some(0));
        let report = run(docs, "pub mod b { pub fn charge(a: u8) {} }\n", &lock);
        assert!(report.has(HASH_RULES_CHANGED));
        assert!(report.has("W_ANCHOR_RETARGETED"));
    }

    /// An ack by the older build would undo the newer build's hashes for
    /// everyone, so the advice depends on which build is behind.
    #[test]
    fn the_hash_rules_summary_says_which_build_to_use() {
        let changed = CODE.replace("{ amount }", "{ amount + 1 }");
        let summary = |version| {
            let lock = written_by(&acked(DOCS, CODE), version);
            run(DOCS, &changed, &lock).hash_rules_summary().unwrap()
        };
        assert!(summary(Some(0)).message.contains("1 anchor in 1 doc "));
        assert_eq!(summary(None).help.as_deref(), Some(OLDER_RULES_HELP));
        assert_eq!(summary(Some(0)).help.as_deref(), Some(OLDER_RULES_HELP));
        assert_eq!(summary(Some(99)).help.as_deref(), Some(NEWER_RULES_HELP));
    }

    #[test]
    fn acknowledged_state_is_clean() {
        let report = run(DOCS, CODE, &acked(DOCS, CODE));
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.verified_anchors, 1);
        assert!(report.passes(true));
    }

    /// A body change might break the invariant without touching the signature.
    /// It must reach a reviewer, and it must fail a strict check.
    #[test]
    fn body_change_is_a_warning_that_fails_strict_mode() {
        let changed = CODE.replace("{ amount }", "{ amount + 1 }");
        let report = run(DOCS, &changed, &acked(DOCS, CODE));
        assert!(report.has("W_BODY_DRIFT"));
        assert!(!report.has("E_SIGNATURE_DRIFT"));
        assert!(report.passes(false));
        assert!(!report.passes(true));
    }

    /// A hand edit, or a merge that kept both sides of a conflict in the lock,
    /// can leave two records for one anchor: the one that was acknowledged and
    /// one that holds the current hashes. Reading either one decides the check
    /// by the order of the lines, and reading the current one passes drift that
    /// nobody acknowledged. So the lock is refused in either order, and the
    /// error says which lines to delete and which doc to acknowledge again.
    #[test]
    fn a_second_record_for_an_anchor_is_refused_in_either_order() {
        let drifted = CODE.replace("{ amount }", "{ amount + 1 }");
        let stale = acked(DOCS, CODE);
        let current = acked(DOCS, &drifted);
        // The stale record reports the drift, and the current one would hide it.
        assert!(!run(DOCS, &drifted, &stale).passes(true));
        assert!(run(DOCS, &drifted, &current).passes(true));

        let lines = |state: &LockState| -> Vec<String> {
            let LockState::Loaded(lock) = state else {
                panic!("no lock");
            };
            lock.render().unwrap().lines().map(str::to_string).collect()
        };
        let is_bind = |line: &String| line.starts_with("{\"bind\"");
        let stale = lines(&stale);
        let at = stale.iter().position(is_bind).unwrap();
        let hiding = lines(&current).into_iter().find(is_bind).unwrap();
        for (order, insert_at) in [("before", at), ("after", at + 1)] {
            let mut text = stale.clone();
            text.insert(insert_at, hiding.clone());
            let text = text.join("\n");
            let err = crate::lock::parse_lock(&text)
                .map(|_| ())
                .expect_err(&format!("a current record {order} the stale one: {text}"));
            assert_eq!(
                format!("{err:#}"),
                format!(
                    "lines {} and {} hold records for anchor `sym:Billing::charge` of doc `inv/idempotent`, so Ply can't tell which one was acknowledged; delete those lines, review the doc, and run `ply ack inv/idempotent`",
                    at + 1,
                    at + 2
                ),
                "{order}"
            );
        }
    }

    #[test]
    fn signature_change_is_an_error() {
        let changed = CODE.replace("amount: u64", "amount: u32");
        let report = run(DOCS, &changed, &acked(DOCS, CODE));
        assert!(report.has("E_SIGNATURE_DRIFT"));
        assert!(!report.passes(false));
    }

    #[test]
    fn missing_symbol_is_an_error_with_a_rename_hint() {
        let renamed = CODE.replace("pub fn charge", "pub fn charge_card");
        let report = run(DOCS, &renamed, &acked(DOCS, CODE));
        let diag = report
            .diagnostics
            .iter()
            .find(|d| d.code == "E_BROKEN_ANCHOR")
            .expect("broken anchor");
        assert!(diag
            .help
            .as_deref()
            .unwrap()
            .contains("Billing::charge_card"));
        assert_eq!(report.verified_anchors, 0);
    }

    /// Before this check, an anchor that was added without `ply ack` had no
    /// baseline and could never report drift, and CI stayed green.
    #[test]
    fn anchor_without_a_lock_record_is_reported() {
        let two_anchors = INVARIANT.replace("must persist", "and [[sym:Billing]] must persist");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &two_anchors)];
        let lock = match acked(DOCS, CODE) {
            LockState::Loaded(mut l) => {
                // Keep the doc record current so that only the anchor is unlocked.
                l.docs = build_lock(Path::new("/nonexistent"), &graph(docs), &index(CODE)).docs;
                LockState::Loaded(l)
            }
            other => other,
        };
        let report = run(docs, CODE, &lock);
        assert!(report.has("W_UNLOCKED_ANCHOR"));
        assert!(!report.passes(true));
    }

    /// Deleting the anchor is the cheapest way to make drift disappear. The
    /// lock still remembers the anchor, so the deletion is visible.
    #[test]
    fn removing_an_anchor_leaves_a_stale_lock_entry_that_is_reported() {
        let lock = acked(DOCS, CODE);
        let without_anchor = INVARIANT.replace("[[sym:Billing::charge]]", "The charge call");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &without_anchor)];
        let changed = CODE.replace("amount: u64", "amount: u32");
        let report = run(docs, &changed, &lock);
        assert!(report.has("W_STALE_LOCK_ENTRY"));
        assert!(report.has("W_INTENT_CHANGED"));
        assert!(!report.passes(true));
    }

    /// Rule 2 of the architecture: agents must not rewrite intent to match the
    /// code. An edit to a binding doc is reported until a human acknowledges it.
    #[test]
    fn editing_a_binding_doc_is_reported_as_an_intent_change() {
        let weakened = INVARIANT.replace("must persist", "should try to persist");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &weakened)];
        let report = run(docs, CODE, &acked(DOCS, CODE));
        assert!(report.has("W_INTENT_CHANGED"));
        assert!(!report.passes(true));

        let rewrapped = INVARIANT.replace("must persist", "must\npersist");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &rewrapped)];
        assert!(run(docs, CODE, &acked(DOCS, CODE)).diagnostics.is_empty());
    }

    /// `compile_context` drops every doc that names a successor. Setting
    /// `superseded_by` therefore retires a binding doc just as an edit to its
    /// status does, and it must be reported the same way.
    #[test]
    fn marking_a_binding_doc_as_superseded_is_an_intent_change() {
        let retired =
            INVARIANT.replace("kind: invariant", "kind: invariant\nsuperseded_by: adr/999");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &retired)];
        let report = run(docs, CODE, &acked(DOCS, CODE));
        assert!(report.has("W_INTENT_CHANGED"), "{:?}", report.diagnostics);
        assert!(!report.passes(true));
    }

    /// `compile_context` also drops every doc that a doc `supersedes`. A
    /// binding doc that gains `supersedes:` silently takes another doc out of
    /// every agent's context, so it must be reported like any other change to
    /// what the binding doc claims.
    #[test]
    fn a_binding_doc_that_starts_superseding_another_is_an_intent_change() {
        let spec = "---\nid: spec/x\nkind: spec\n---\n# X\n";
        let retiring =
            INVARIANT.replace("kind: invariant", "kind: invariant\nsupersedes: [spec/x]");
        let before: &[(&str, &str)] = &[DOCS[0], ("docs/specs/x.md", spec)];
        let after: &[(&str, &str)] = &[
            ("docs/invariants/idempotent.md", &retiring),
            ("docs/specs/x.md", spec),
        ];
        let report = run(after, CODE, &acked(before, CODE));
        assert!(report.has("W_INTENT_CHANGED"), "{:?}", report.diagnostics);
        assert!(!report.passes(true));
    }

    #[test]
    fn code_and_binding_doc_changing_together_is_called_out() {
        let weakened = INVARIANT.replace("must persist", "may persist");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &weakened)];
        let changed = CODE.replace("{ amount }", "{ 0 }");
        let report = run(docs, &changed, &acked(DOCS, CODE));
        let diag = report
            .diagnostics
            .iter()
            .find(|d| d.code == "W_INTENT_CHANGED")
            .unwrap();
        assert!(diag.message.contains("both changed"));
    }

    /// Under other rules, the same two edits still call for the same care, and
    /// a formatting edit looks like a code change. The message must ask for
    /// the review and must not accuse the author of changing the code.
    #[test]
    fn a_doc_edit_beside_unclassified_drift_is_called_out_as_uncertain() {
        let weakened = INVARIANT.replace("must persist", "may persist");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &weakened)];
        let lock = rehashed_by(&acked(DOCS, CODE), 0);
        let intent = |code: &str| {
            let report = run(docs, code, &lock);
            let found = report
                .diagnostics
                .into_iter()
                .find(|d| d.code == "W_INTENT_CHANGED")
                .unwrap();
            (found.message, found.help.unwrap())
        };
        let (formatted, changed) = ("{  amount  }", "{ 0 }");
        for body in [formatted, changed] {
            let code = CODE.replace("{ amount }", body);
            assert_ne!(code, CODE);
            let (message, help) = intent(&code);
            assert!(message.contains("might have changed too"), "{message}");
            assert!(!message.contains("both changed"), "{message}");
            assert!(help.contains("not rewritten to match the code"), "{help}");
        }
        // The text shows that this code didn't change.
        let (message, help) = intent(CODE);
        assert!(!message.contains("might have changed"), "{message}");
        assert!(!help.contains("not rewritten"), "{help}");
    }

    #[test]
    fn downgrading_or_deleting_a_binding_doc_is_reported() {
        let lock = acked(DOCS, CODE);
        let downgraded =
            INVARIANT.replace("kind: invariant", "kind: invariant\nauthority: advisory");
        let docs: &[(&str, &str)] = &[("docs/invariants/idempotent.md", &downgraded)];
        assert!(run(docs, CODE, &lock).has("W_BINDING_DOC_REMOVED"));
        assert!(run(&[], CODE, &lock).has("W_BINDING_DOC_REMOVED"));
    }

    /// An editor of an advisory doc owes nobody an acknowledgment.
    #[test]
    fn editing_an_advisory_doc_is_not_an_intent_change() {
        let spec = "---\nid: spec/x\nkind: spec\n---\n# X\n\nSee [[sym:Billing::charge]].\n";
        let docs: &[(&str, &str)] = &[("docs/specs/x.md", spec)];
        let lock = acked(docs, CODE);
        let edited = spec.replace("See", "Refer to");
        let docs: &[(&str, &str)] = &[("docs/specs/x.md", &edited)];
        assert!(run(docs, CODE, &lock).diagnostics.is_empty());
    }

    /// Anchor kinds without a resolver were once skipped and the check still
    /// printed a clean result. They are counted and reported as unchecked.
    #[test]
    fn anchor_kinds_without_a_resolver_are_reported_not_counted_as_verified() {
        let doc = "---\nid: spec/api\nkind: spec\n---\n# API\n\n[[route:POST /v1/charges]] and [[ext:billing::contract/x]].\n";
        let docs: &[(&str, &str)] = &[("docs/specs/api.md", doc)];
        let report = run(docs, CODE, &acked(docs, CODE));
        assert_eq!(report.verified_anchors, 0);
        assert_eq!(report.unverifiable_anchors, 2);
        assert!(report.has("N_UNVERIFIED_ANCHOR"));
        assert!(report.passes(true));
    }

    /// A test anchor is the strongest evidence a doc can cite, so it must point
    /// at a real test. Editing that test is drift like any other.
    #[test]
    fn test_anchors_must_resolve_to_tests_and_are_drift_tracked() {
        let code = "pub fn charge() {}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn rejects_duplicate_key() { assert!(true); }\n}\n";
        let good = "---\nid: inv/t\nkind: invariant\n---\n# T\n\nEnforced by [[test:tests::rejects_duplicate_key]].\n";
        let docs: &[(&str, &str)] = &[("docs/invariants/t.md", good)];
        let lock = acked(docs, code);
        let report = run(docs, code, &lock);
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert_eq!(report.binding_docs["inv/t"], Evidence::Tested);

        let gutted = code.replace("assert!(true);", "");
        assert!(run(docs, &gutted, &lock).has("W_BODY_DRIFT"));

        let bad = good.replace("test:tests::rejects_duplicate_key", "test:charge");
        let docs: &[(&str, &str)] = &[("docs/invariants/t.md", &bad)];
        let report = run(docs, code, &LockState::Missing);
        let diag = report
            .diagnostics
            .iter()
            .find(|d| d.code == "E_BROKEN_ANCHOR")
            .unwrap();
        assert!(diag
            .help
            .as_deref()
            .unwrap()
            .contains("not a test function"));
        // A citation that does not resolve to a test is not evidence.
        assert_eq!(report.binding_docs["inv/t"], Evidence::Prose);
    }

    /// A file anchor that leaves the repository would count as verified on a
    /// machine where the path happens to exist, and fail on every other one.
    #[test]
    fn file_anchors_outside_the_repository_are_broken() {
        let root = std::env::temp_dir();
        let inside = root.join(format!("ply-verify-test-{}", std::process::id()));
        std::fs::write(&inside, "").unwrap();
        let name = inside.file_name().unwrap().to_string_lossy().to_string();
        let doc = format!(
            "---\nid: spec/f\nkind: spec\n---\n# F\n\n[[file:{name}]] [[file:{}]] [[file:../]] [[file:sub/../{name}]]\n",
            inside.display()
        );
        let docs: &[(&str, &str)] = &[("docs/specs/f.md", &doc)];
        let report = verify(
            &root,
            &graph(docs),
            &index(CODE),
            &LockState::Missing,
            &PlyConfig::default(),
        );
        std::fs::remove_file(&inside).unwrap();

        assert_eq!(report.verified_anchors, 1, "{:?}", report.diagnostics);
        let outside = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "E_BROKEN_ANCHOR" && d.message.contains("outside"))
            .count();
        assert_eq!(outside, 3);
    }

    /// `route` and `ext` anchors are never resolved, so a binding doc that
    /// cites only those is backed by its prose alone. Grading it `anchored`
    /// would tell a reviewer that Ply checks a claim it can't check. A
    /// `proto` or `table` anchor is evidence only when it resolves, as a `sym`
    /// anchor is: one that names nothing is broken. When the index holds
    /// nothing of its kind, as in a repository whose protobuf definitions are
    /// a dependency or whose tables an ORM defines, it is not checked.
    #[test]
    fn unverifiable_anchors_are_not_evidence() {
        let cites = |id: &str, anchor: &str| {
            format!("---\nid: {id}\nkind: invariant\n---\n# {id}\n\nSee [[{anchor}]].\n")
        };
        let route = cites("inv/route", "route:POST /v1/charges");
        let ext = cites("inv/ext", "ext:billing::contract/x");
        let proto = cites("inv/proto", "proto:billing.v1.RefundRequest");
        let table = cites("inv/table", "table:public.invoices");
        let docs: &[(&str, &str)] = &[
            ("docs/invariants/route.md", &route),
            ("docs/invariants/ext.md", &ext),
            ("docs/invariants/proto.md", &proto),
            ("docs/invariants/table.md", &table),
        ];
        let check = |syms: &SymbolIndex| {
            let report = verify(
                Path::new("/nonexistent"),
                &graph(docs),
                syms,
                &LockState::Missing,
                &PlyConfig::default(),
            );
            for id in ["inv/route", "inv/ext", "inv/proto", "inv/table"] {
                assert_eq!(report.binding_docs[id], Evidence::Prose, "{id}");
            }
            let broken: Vec<String> = report
                .diagnostics
                .iter()
                .filter(|d| d.code == "E_BROKEN_ANCHOR")
                .filter_map(|d| d.anchor.clone())
                .collect();
            (report.unverifiable_anchors, broken)
        };

        // Rust code alone: nothing that a `proto` or `table` anchor names.
        assert_eq!(check(&index(CODE)), (4, Vec::new()));
        // A `.proto` file and a SQL function, but no SQL table.
        let no_tables = SymbolIndex::from_sources(&[
            ("proto/billing.proto", CHARGES_PROTO),
            (
                "db/fees.sql",
                "CREATE FUNCTION billing.add_fee(amount bigint) RETURNS bigint LANGUAGE sql AS $$ SELECT amount + 30 $$;\n",
            ),
        ])
        .unwrap();
        assert_eq!(
            check(&no_tables),
            (3, vec!["proto:billing.v1.RefundRequest".to_string()])
        );
        // Both kinds indexed: names that match nothing are broken.
        assert_eq!(
            check(&proto_and_sql(CHARGES_PROTO, CHARGES_SQL)),
            (
                2,
                vec![
                    "proto:billing.v1.RefundRequest".to_string(),
                    "table:public.invoices".to_string()
                ]
            )
        );
    }

    /// A repository whose `migrations/` folder isn't a code root passed
    /// `--strict` with a note, so a team believed that Ply tracked its tables.
    /// A setting can make such an anchor checkable, so it fails `--strict`. No
    /// setting makes a `route` anchor checkable, so that one stays a note.
    #[test]
    fn unchecked_proto_and_table_anchors_fail_strict() {
        for (anchor, code, strict) in [
            ("proto:billing.v1.Invoice", UNCHECKED_ANCHOR, false),
            ("table:billing.invoices", UNCHECKED_ANCHOR, false),
            ("route:POST /v1/charges", UNVERIFIED_ANCHOR, true),
        ] {
            let doc = format!("---\nid: spec/api\nkind: spec\n---\n# API\n\n[[{anchor}]]\n");
            let docs: &[(&str, &str)] = &[("docs/specs/api.md", &doc)];
            let report = run(docs, CODE, &acked(docs, CODE));
            let codes: Vec<&str> = report.diagnostics.iter().map(|d| d.code).collect();
            assert_eq!(codes, [code], "{anchor}");
            assert!(report.passes(false), "{anchor}");
            assert_eq!(report.passes(true), strict, "{anchor}");
            assert_eq!(report.verified_anchors, 0, "{anchor}");
        }
    }

    /// A Go repository with its code in `cmd/` and `internal/` and no
    /// `ply.toml` passed `--strict` although Ply had read none of it. A check
    /// that read nothing proves nothing, so it must not look like a clean one.
    #[test]
    fn a_check_that_reads_no_code_fails_strict() {
        let defaults = "";
        let wrong = "[project]\ncode = [\"src\", \"app/missing\"]\n";
        let right = "[project]\ncode = [\"app\"]\n";
        let none = "[project]\ncode = []\n";
        // The files, the `ply.toml`, and what the warning names, if it's given.
        let cases: &[(&[&str], &str, Option<&str>)] = &[
            (
                &["app/a.py", "app/b.py"],
                defaults,
                Some("`app/` (2 files)"),
            ),
            (&["app/a.py"], wrong, Some("`app/` (1 file)")),
            (&["main.go"], defaults, Some("`main.go`")),
            (&["app/a.py"], right, None),
            (&["app/a.py"], none, None),
            // Some code was read, so the check isn't empty.
            (&["src/a.py", "app/a.py"], defaults, None),
            // No code root would change these results.
            (&["docs/a.md"], defaults, None),
            (&["app/Main.kt"], defaults, None),
            (&[".eslintrc.js"], defaults, None),
        ];
        for (n, (files, raw, named)) in cases.iter().enumerate() {
            let root =
                std::env::temp_dir().join(format!("ply-verify-no-code-{n}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&root);
            for file in *files {
                let path = root.join(file);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(path, "").unwrap();
            }
            let cfg: PlyConfig = toml::from_str(raw).unwrap();
            let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
            let report = verify(&root, &graph(&[]), &syms, &LockState::Missing, &cfg);
            std::fs::remove_dir_all(&root).unwrap();

            let found = report.diagnostics.iter().find(|d| d.code == NO_CODE_READ);
            assert_eq!(found.is_some(), named.is_some(), "{files:?} {raw:?}");
            assert_eq!(report.passes(true), named.is_none(), "{files:?} {raw:?}");
            assert!(report.passes(false), "{files:?} {raw:?}");
            if let (Some(found), Some(named)) = (found, named) {
                assert!(found.message.contains(named), "{}", found.message);
            }
        }
    }

    const CHARGES_PROTO: &str = "syntax = \"proto3\";\npackage billing.v1;\nmessage ChargeRequest {\n  string idempotency_key = 1;\n  int64 amount_cents = 2;\n}\n";
    const CHARGES_SQL: &str = "CREATE TABLE billing.charges (\n  idempotency_key text PRIMARY KEY,\n  amount_cents bigint NOT NULL\n);\nCREATE FUNCTION billing.add_fee(amount bigint) RETURNS bigint LANGUAGE sql AS $$ SELECT amount + 30 $$;\n";

    fn proto_and_sql(proto: &str, sql: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[
            ("proto/billing.proto", proto),
            ("db/schema.sql", sql),
            ("src/billing.rs", CODE),
        ])
        .unwrap()
    }

    /// `proto` and `table` anchors name a protobuf definition and a SQL
    /// table as those languages write them, and Ply tracks them as it tracks
    /// a `sym` anchor: the lock records the symbol's hashes, a changed field
    /// or column is signature drift, an anchor with no lock record is
    /// reported, and a resolved anchor is evidence.
    #[test]
    fn proto_and_table_anchors_are_locked_and_drift_tracked() {
        let contract = "---\nid: contract/charges\nkind: contract\n---\n# Charges\n\n[[proto:billing.v1.ChargeRequest]] carries the key, and [[table:billing.charges.idempotency_key]] stores it once.\n";
        let docs: &[(&str, &str)] = &[("docs/contracts/charges.md", contract)];
        let check = |proto: &str, sql: &str, lock: &LockState| {
            verify(
                Path::new("/nonexistent"),
                &graph(docs),
                &proto_and_sql(proto, sql),
                lock,
                &PlyConfig::default(),
            )
        };
        let lock = build_lock(
            Path::new("/nonexistent"),
            &graph(docs),
            &proto_and_sql(CHARGES_PROTO, CHARGES_SQL),
        );
        let symbols: Vec<(&str, &str)> = lock
            .binds
            .values()
            .map(|b| (b.anchor.as_str(), b.symbol.as_str()))
            .collect();
        assert_eq!(
            symbols,
            [
                (
                    "proto:billing.v1.ChargeRequest",
                    "billing::v1::ChargeRequest"
                ),
                (
                    "table:billing.charges.idempotency_key",
                    "billing::charges::idempotency_key"
                ),
            ]
        );
        let lock = LockState::Loaded(lock);

        let clean = check(CHARGES_PROTO, CHARGES_SQL, &lock);
        assert!(clean.diagnostics.is_empty(), "{:?}", clean.diagnostics);
        assert_eq!(clean.verified_anchors, 2);
        assert_eq!(clean.unverifiable_anchors, 0);
        assert_eq!(clean.binding_docs["contract/charges"], Evidence::Anchored);

        let drifted = |report: &Report| -> Vec<(&str, String)> {
            report
                .diagnostics
                .iter()
                .map(|d| (d.code, d.anchor.clone().unwrap_or_default()))
                .collect()
        };
        let renumbered = CHARGES_PROTO.replace("idempotency_key = 1", "idempotency_key = 3");
        assert_eq!(
            drifted(&check(&renumbered, CHARGES_SQL, &lock)),
            [(
                "E_SIGNATURE_DRIFT",
                "proto:billing.v1.ChargeRequest".to_string()
            )]
        );
        let retyped = CHARGES_SQL.replace("idempotency_key text", "idempotency_key uuid");
        assert_eq!(
            drifted(&check(CHARGES_PROTO, &retyped, &lock)),
            [(
                "E_SIGNATURE_DRIFT",
                "table:billing.charges.idempotency_key".to_string()
            )]
        );
        let unlocked = check(
            CHARGES_PROTO,
            CHARGES_SQL,
            &LockState::Loaded(Lock::default()),
        );
        assert_eq!(
            unlocked
                .diagnostics
                .iter()
                .filter(|d| d.code == "W_UNLOCKED_ANCHOR")
                .count(),
            2
        );
    }

    /// Deleting the last `.proto` file or SQL table that a locked anchor
    /// names breaks the anchor, as deleting a Rust function does. The
    /// not-checked note is for a repository that never declared the kind, and
    /// a lock record shows that this one did. As a note, the anchor passed
    /// `ply check`, and the stale-lock warning's `ply ack` dropped the record.
    #[test]
    fn deleting_the_last_proto_or_table_behind_a_locked_anchor_breaks_it() {
        let contract = "---\nid: contract/charges\nkind: contract\n---\n# Charges\n\n[[proto:billing.v1.ChargeRequest]] carries the key, and [[table:billing.charges]] stores it.\n";
        let docs: &[(&str, &str)] = &[("docs/contracts/charges.md", contract)];
        let lock = build_lock(
            Path::new("/nonexistent"),
            &graph(docs),
            &proto_and_sql(CHARGES_PROTO, CHARGES_SQL),
        );
        assert_eq!(lock.binds.len(), 2);
        let report = verify(
            Path::new("/nonexistent"),
            &graph(docs),
            &index(CODE),
            &LockState::Loaded(lock),
            &PlyConfig::default(),
        );
        let found: Vec<(&str, String)> = report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.anchor.clone().unwrap_or_default()))
            .collect();
        assert_eq!(
            found,
            [
                (
                    "E_BROKEN_ANCHOR",
                    "proto:billing.v1.ChargeRequest".to_string()
                ),
                ("E_BROKEN_ANCHOR", "table:billing.charges".to_string()),
            ]
        );
        assert_eq!(report.unverifiable_anchors, 0);
        assert!(!report.passes(false));

        // An unlocked doc never reads the lock, so a record left from before
        // it was unlocked doesn't make the anchor checkable.
        let mut unlocked = parse_document_str(Path::new(docs[0].0), docs[0].1).unwrap();
        unlocked.locked = false;
        let report = verify(
            Path::new("/nonexistent"),
            &KnowledgeGraph::from_documents(vec![unlocked]).unwrap(),
            &index(CODE),
            &LockState::Loaded(build_lock(
                Path::new("/nonexistent"),
                &graph(docs),
                &proto_and_sql(CHARGES_PROTO, CHARGES_SQL),
            )),
            &PlyConfig::default(),
        );
        assert_eq!(report.unverifiable_anchors, 2);
        assert!(!report.has("N_UNRESOLVED_UNLOCKED_ANCHOR"));
        // An in-flight change can name a table that doesn't exist yet.
        assert!(!report.has(UNCHECKED_ANCHOR), "{:?}", report.diagnostics);
    }

    /// An unlocked doc's `proto` and `table` anchors are resolved as its `sym`
    /// anchors are: one that names a definition counts as verified, and one
    /// that names nothing yet is a note, never an error.
    #[test]
    fn unlocked_proto_and_table_anchors_are_resolved_without_errors() {
        let raw = "# Design\n\n[[proto:billing.v1.ChargeRequest]] stays, and [[table:billing.refunds]] is new.\n";
        let mut design = parse_document_str(Path::new("docs/specs/design.md"), raw).unwrap();
        design.locked = false;
        let report = verify(
            Path::new("/nonexistent"),
            &KnowledgeGraph::from_documents(vec![design]).unwrap(),
            &proto_and_sql(CHARGES_PROTO, CHARGES_SQL),
            &LockState::Missing,
            &PlyConfig::default(),
        );
        let found: Vec<(&str, &str)> = report
            .diagnostics
            .iter()
            .map(|d| (d.code, d.message.as_str()))
            .filter(|(code, _)| *code != "N_UNLOCKED_DOC")
            .collect();
        assert_eq!(
            found,
            [(
                "N_UNRESOLVED_UNLOCKED_ANCHOR",
                "table `billing.refunds` not found"
            )]
        );
        assert_eq!(report.verified_anchors, 1);
        assert!(report.passes(true));
    }

    /// A `proto` or `table` anchor that names a symbol of another kind, such
    /// as a Rust type or a SQL function, is broken, and the help says that the
    /// name exists and which anchor names it.
    #[test]
    fn proto_and_table_anchors_that_name_another_kind_say_so() {
        let doc = "---\nid: spec/charges\nkind: spec\n---\n# Charges\n\n[[proto:Billing]] and [[table:billing.add_fee]].\n";
        let docs: &[(&str, &str)] = &[("docs/specs/charges.md", doc)];
        let report = verify(
            Path::new("/nonexistent"),
            &graph(docs),
            &proto_and_sql(CHARGES_PROTO, CHARGES_SQL),
            &LockState::Missing,
            &PlyConfig::default(),
        );
        let broken: Vec<(&str, &str)> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "E_BROKEN_ANCHOR")
            .map(|d| (d.message.as_str(), d.help.as_deref().unwrap_or("")))
            .collect();
        assert_eq!(
            broken,
            [
                (
                    "proto definition `Billing` not found",
                    "`Billing` exists but is not declared in a `.proto` file, so a `sym` anchor names it"
                ),
                (
                    "table `billing.add_fee` not found",
                    "`billing.add_fee` exists but is not a SQL table, view, column, or constraint, so a `sym` anchor names it"
                ),
            ]
        );
    }

    /// The evidence tier tells a reviewer and an agent how far to trust a
    /// binding doc. A doc whose only citation is a file that was deleted, or a
    /// path outside the repository, is backed by its prose alone, and labeling
    /// it `anchored` would claim a check that no longer happens.
    #[test]
    fn file_anchors_count_as_evidence_only_when_the_file_exists() {
        let root = std::env::temp_dir().join(format!("ply-file-evidence-{}", std::process::id()));
        std::fs::create_dir_all(root.join("migrations")).unwrap();
        std::fs::write(
            root.join("migrations/001_init.sql"),
            "CREATE TABLE t (k TEXT);\n",
        )
        .unwrap();
        let cites = |id: &str, target: &str| {
            format!("---\nid: {id}\nkind: invariant\n---\n# {id}\n\nSee [[file:{target}]].\n")
        };
        let file = cites("inv/file", "migrations/001_init.sql");
        let dir = cites("inv/dir", "migrations");
        let deleted = cites("inv/deleted", "migrations/002_gone.sql");
        let outside = cites("inv/outside", "../ply-file-evidence-elsewhere.sql");
        let docs: &[(&str, &str)] = &[
            ("docs/invariants/file.md", &file),
            ("docs/invariants/dir.md", &dir),
            ("docs/invariants/deleted.md", &deleted),
            ("docs/invariants/outside.md", &outside),
        ];
        let report = verify(
            &root,
            &graph(docs),
            &index(CODE),
            &LockState::Missing,
            &PlyConfig::default(),
        );
        std::fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.binding_docs["inv/file"], Evidence::Anchored);
        assert_eq!(report.binding_docs["inv/dir"], Evidence::Anchored);
        assert_eq!(report.binding_docs["inv/deleted"], Evidence::Prose);
        assert_eq!(report.binding_docs["inv/outside"], Evidence::Prose);
    }

    /// A symbolic link inside the repository that points out of it would make
    /// the anchor verify against, and `ply ack` commit a hash of, a file that
    /// the commit does not contain. That file differs from machine to machine,
    /// and no reviewer of the commit can see it. A link that stays inside the
    /// repository resolves to content in the same commit, so it still verifies,
    /// even when the repository root itself sits under a link, as the
    /// temporary directory does on macOS.
    #[cfg(unix)]
    #[test]
    fn file_anchors_through_symlinks_must_stay_in_the_repository() {
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("ply-symlink-{}", std::process::id()));
        let repo = base.join("repo");
        let outside = base.join("outside");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("secret.txt"), "not in the commit\n").unwrap();
        std::fs::write(repo.join("real.txt"), "in the commit\n").unwrap();
        symlink("../outside/secret.txt", repo.join("escape.txt")).unwrap();
        symlink(&outside, repo.join("vendor")).unwrap();
        symlink("real.txt", repo.join("alias.txt")).unwrap();
        let doc = "---\nid: inv/l\nkind: invariant\n---\n# L\n\n[[file:escape.txt]] [[file:vendor/secret.txt]] [[file:alias.txt]]\n";
        let docs: &[(&str, &str)] = &[("docs/invariants/l.md", doc)];
        let report = verify(
            &repo,
            &graph(docs),
            &index(CODE),
            &LockState::Missing,
            &PlyConfig::default(),
        );
        let lock = build_lock(&repo, &graph(docs), &index(CODE));
        std::fs::remove_dir_all(&base).unwrap();

        let outside_errors: Vec<&str> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "E_BROKEN_ANCHOR" && d.message.contains("outside the repository"))
            .map(|d| d.message.as_str())
            .collect();
        assert_eq!(outside_errors.len(), 2, "{:?}", report.diagnostics);
        assert_eq!(report.verified_anchors, 1, "{:?}", report.diagnostics);
        let locked: Vec<&str> = lock.files.keys().map(|(_, a)| a.as_str()).collect();
        assert_eq!(locked, vec!["file:alias.txt"]);
    }

    /// A file anchor is the only drift signal for a language without a
    /// grammar, so an edit to the file must be reported, and acknowledging it
    /// must clear the report. Before v0.2.x, a file anchor checked only that the
    /// file existed, and any edit to it passed.
    #[test]
    fn file_content_change_is_drift_until_acknowledged() {
        let root = std::env::temp_dir().join(format!("ply-file-drift-{}", std::process::id()));
        std::fs::create_dir_all(root.join("migrations")).unwrap();
        let sql = root.join("migrations/001_init.sql");
        std::fs::write(&sql, "CREATE TABLE charges (key TEXT UNIQUE);\n").unwrap();
        let doc = "---\nid: inv/m\nkind: invariant\n---\n# M\n\nKeys are unique: [[file:migrations/001_init.sql]].\n\nSchema lives in [[file:migrations]].\n";
        let docs: &[(&str, &str)] = &[("docs/invariants/m.md", doc)];
        let check = |lock: &LockState| {
            verify(
                &root,
                &graph(docs),
                &index(CODE),
                lock,
                &PlyConfig::default(),
            )
        };

        let unlocked = check(&LockState::Loaded(Lock::default()));
        let acked = LockState::Loaded(build_lock(&root, &graph(docs), &index(CODE)));
        let clean = check(&acked);
        std::fs::write(&sql, "CREATE TABLE charges (key TEXT);\n").unwrap();
        let drifted = check(&acked);
        let reacked_lock = LockState::Loaded(build_lock(&root, &graph(docs), &index(CODE)));
        let reacked = check(&reacked_lock);
        // The same content checked out with CRLF line endings is not drift.
        std::fs::write(&sql, "CREATE TABLE charges (key TEXT);\r\n").unwrap();
        let crlf = check(&reacked_lock);
        std::fs::remove_file(&sql).unwrap();
        let deleted = check(&acked);
        std::fs::remove_dir_all(&root).unwrap();

        assert!(
            unlocked.has("W_UNLOCKED_ANCHOR"),
            "{:?}",
            unlocked.diagnostics
        );
        // The directory anchor is verified but untracked, and says so.
        assert!(clean.has("N_DIRECTORY_NOT_HASHED"));
        assert!(clean.passes(true), "{:?}", clean.diagnostics);
        assert_eq!(clean.verified_anchors, 2);
        assert!(drifted.has("W_FILE_DRIFT"));
        assert!(!drifted.passes(true));
        assert!(crlf.passes(true), "{:?}", crlf.diagnostics);
        assert!(reacked.passes(true), "{:?}", reacked.diagnostics);
        assert!(deleted.has("E_BROKEN_ANCHOR"));
        // The lock record of a deleted file is not stale: the doc still declares it.
        assert!(!deleted.has("W_STALE_LOCK_ENTRY"));
    }

    /// A citation that matches two tests names neither, so it backs nothing.
    #[test]
    fn an_ambiguous_test_citation_is_not_evidence() {
        let code = "#[cfg(test)]\nmod a {\n    #[test]\n    fn dup() {}\n}\n#[cfg(test)]\nmod b {\n    #[test]\n    fn dup() {}\n}\n";
        let doc = "---\nid: inv/t\nkind: invariant\n---\n# T\n\nEnforced by [[test:dup]].\n";
        let docs: &[(&str, &str)] = &[("docs/invariants/t.md", doc)];
        let report = run(docs, code, &LockState::Missing);
        assert!(report.has("E_AMBIGUOUS_ANCHOR"));
        assert_eq!(report.binding_docs["inv/t"], Evidence::Prose);
    }

    #[test]
    fn ambiguous_anchor_is_an_error_that_lists_the_candidates() {
        let code = "pub mod a { pub fn load() {} }\npub mod b { pub fn load() {} }\n";
        let doc = "---\nid: spec/l\nkind: spec\n---\n# L\n\n[[sym:load]]\n";
        let docs: &[(&str, &str)] = &[("docs/specs/l.md", doc)];
        let report = run(docs, code, &LockState::Missing);
        let diag = report
            .diagnostics
            .iter()
            .find(|d| d.code == "E_AMBIGUOUS_ANCHOR")
            .unwrap();
        let help = diag.help.as_deref().unwrap();
        assert!(help.contains("a::load") && help.contains("b::load"));
    }

    /// An anchor that matches two symbols checks neither, so drift in the
    /// one the doc meant goes unseen. It fails the check like a broken
    /// anchor, at the severity `broken_anchor` sets; as a note, CI would pass
    /// while the doc guards nothing.
    #[test]
    fn an_ambiguous_anchor_fails_the_check_at_the_broken_anchor_severity() {
        let code = "pub mod a { pub fn load() {} }\npub mod b { pub fn load() {} }\n";
        let doc = "---\nid: spec/l\nkind: spec\n---\n# L\n\n[[sym:load]]\n";
        let docs: &[(&str, &str)] = &[("docs/specs/l.md", doc)];
        let severity = |cfg: &PlyConfig| {
            let report = verify(
                Path::new("/nonexistent"),
                &graph(docs),
                &index(code),
                &LockState::Missing,
                cfg,
            );
            report
                .diagnostics
                .iter()
                .find(|d| d.code == "E_AMBIGUOUS_ANCHOR")
                .unwrap()
                .severity
        };
        let mut cfg = PlyConfig::default();
        assert_eq!(severity(&cfg), Severity::Error);
        cfg.drift.broken_anchor = "warn".into();
        assert_eq!(severity(&cfg), Severity::Warning);
    }

    #[test]
    fn missing_or_legacy_lock_is_a_warning_when_there_is_something_to_track() {
        assert!(run(DOCS, CODE, &LockState::Missing).has("W_NO_LOCK"));
        assert!(run(DOCS, CODE, &LockState::Legacy).has("W_LEGACY_LOCK"));
        let plain: &[(&str, &str)] = &[("docs/guide.md", "# Guide\n")];
        assert!(run(plain, CODE, &LockState::Missing).diagnostics.is_empty());
    }

    #[test]
    fn drift_severity_follows_the_config_and_typos_fail_closed() {
        let changed = CODE.replace("{ amount }", "{ amount + 1 }");
        let mut cfg = PlyConfig::default();
        cfg.drift.body_drift = "off".into();
        let quiet = verify(
            Path::new("/nonexistent"),
            &graph(DOCS),
            &index(&changed),
            &acked(DOCS, CODE),
            &cfg,
        );
        assert!(quiet.diagnostics.is_empty());

        cfg.drift.body_drift = "wran".into();
        let typo = verify(
            Path::new("/nonexistent"),
            &graph(DOCS),
            &index(&changed),
            &acked(DOCS, CODE),
            &cfg,
        );
        assert_eq!(typo.count(Severity::Error), 1);
    }

    #[test]
    fn signature_drift_off_still_reports_body_drift() {
        let changed = CODE
            .replace("amount: u64", "amount: u32")
            .replace("{ amount }", "{ amount + 1 }");
        let mut cfg = PlyConfig::default();
        cfg.drift.signature_drift = "off".into();
        let report = verify(
            Path::new("/nonexistent"),
            &graph(DOCS),
            &index(&changed),
            &acked(DOCS, CODE),
            &cfg,
        );
        assert!(!report.has("E_SIGNATURE_DRIFT"));
        assert!(report.has("W_BODY_DRIFT"), "{:?}", report.diagnostics);
        assert!(!report.passes(true));
    }

    #[test]
    fn locked_file_replaced_by_directory_emits_stale_lock_entry() {
        let root = std::env::temp_dir().join(format!("ply-file-to-dir-{}", std::process::id()));
        let target = root.join("artifact");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&target, "v1\n").unwrap();

        let doc = "---\nid: inv/f\nkind: invariant\n---\n# F\n\n[[file:artifact]]\n";
        let docs: &[(&str, &str)] = &[("docs/invariants/f.md", doc)];
        let lock = LockState::Loaded(build_lock(&root, &graph(docs), &index(CODE)));

        std::fs::remove_file(&target).unwrap();
        std::fs::create_dir_all(&target).unwrap();
        let report = verify(
            &root,
            &graph(docs),
            &index(CODE),
            &lock,
            &PlyConfig::default(),
        );
        std::fs::remove_dir_all(&root).unwrap();

        assert!(
            report.has("N_DIRECTORY_NOT_HASHED"),
            "{:?}",
            report.diagnostics
        );
        assert!(report.has("W_STALE_LOCK_ENTRY"), "{:?}", report.diagnostics);
    }

    #[test]
    fn inactive_doc_skips_anchor_verification_once_acked() {
        let retired = "---\nid: inv/retired\nkind: invariant\nstatus: superseded\nsuperseded_by: adr/new\n---\n# Retired\n\n[[sym:MissingSymbol]]\n";
        let replacement = "---\nid: adr/new\nkind: adr\n---\n# New\n";
        let docs: &[(&str, &str)] = &[
            ("docs/invariants/retired.md", retired),
            ("docs/adrs/new.md", replacement),
        ];
        let lock = LockState::Loaded(build_lock(
            Path::new("/nonexistent"),
            &graph(docs),
            &index(CODE),
        ));
        let report = verify(
            Path::new("/nonexistent"),
            &graph(docs),
            &index(CODE),
            &lock,
            &PlyConfig::default(),
        );
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
        assert!(report.binding_docs.contains_key("inv/retired"));
    }

    #[test]
    fn dangling_supersedes_or_superseded_by_emits_broken_doc_link() {
        let adr_a = "---\nid: adr/a\nkind: adr\nsupersedes:\n  - adr/missing\n---\n# A\n";
        let adr_b = "---\nid: adr/b\nkind: adr\nsuperseded_by: adr/ghost\n---\n# B\n";
        let docs: &[(&str, &str)] = &[("docs/adrs/a.md", adr_a), ("docs/adrs/b.md", adr_b)];
        let report = run(docs, CODE, &LockState::Missing);
        let broken: Vec<&Diagnostic> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "E_BROKEN_DOC_LINK")
            .collect();
        assert_eq!(broken.len(), 2, "{:?}", report.diagnostics);
    }

    #[test]
    fn non_binding_supersedes_targeting_binding_doc_emits_unapproved_supersession() {
        let inv = "---\nid: inv/rule\nkind: invariant\n---\n# Rule\n";
        let adr = "---\nid: adr/override\nkind: adr\nsupersedes:\n  - inv/rule\n---\n# Override\n";
        let docs: &[(&str, &str)] = &[
            ("docs/invariants/rule.md", inv),
            ("docs/adrs/override.md", adr),
        ];
        let lock = acked(docs, CODE);
        let report = run(docs, CODE, &lock);
        assert!(
            report.has("W_UNAPPROVED_SUPERSESSION"),
            "{:?}",
            report.diagnostics
        );
        assert!(!report.passes(true));
    }

    /// A binding doc that supersedes another binding doc needs no extra
    /// warning: the new doc is binding, so adding it already goes through
    /// human review. Flagging it as unapproved would fail every strict check
    /// that replaces one rule with another.
    #[test]
    fn a_binding_doc_may_supersede_another_binding_doc() {
        let old = "---\nid: inv/rule\nkind: invariant\n---\n# Rule\n";
        let new =
            "---\nid: inv/rule-v2\nkind: invariant\nsupersedes:\n  - inv/rule\n---\n# Rule v2\n";
        let docs: &[(&str, &str)] = &[
            ("docs/invariants/rule.md", old),
            ("docs/invariants/rule-v2.md", new),
        ];
        let report = run(docs, CODE, &acked(docs, CODE));
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    /// One-way `supersedes` retires the target across verification and locking,
    /// matching `compile_context`, so broken anchors in a superseded doc stop
    /// failing checks once acknowledged.
    #[test]
    fn one_way_supersedes_skips_anchor_verification_and_lock_records() {
        let old = "---\nid: spec/old\nkind: spec\n---\n# Old\n\n[[sym:MissingSymbol]]\n";
        let new = "---\nid: adr/new\nkind: adr\nsupersedes:\n  - spec/old\n---\n# New\n";
        let docs: &[(&str, &str)] = &[("docs/specs/old.md", old), ("docs/adrs/new.md", new)];
        let lock = build_lock(Path::new("/nonexistent"), &graph(docs), &index(CODE));
        assert!(lock.binds.is_empty());
        let report = run(docs, CODE, &LockState::Loaded(lock));
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    /// Inactive, scratch, ephemeral, or self-referencing docs emit
    /// `W_INVALID_SUPERSESSION` when they declare `supersedes` against an
    /// active target, while drafts and proposals emit a non-blocking note so
    /// strict checks still pass until they are accepted.
    #[test]
    fn invalid_and_draft_supersessions_are_reported_at_matching_severity() {
        let live = "---\nid: spec/live\nkind: spec\n---\n# Live\n\n[[sym:Billing::charge]]\n";
        for (name, extra) in [
            ("scratch", "kind: scratch\nsupersedes: [spec/live]\n"),
            ("view", "kind: view\nsupersedes: [spec/live]\n"),
            (
                "archived",
                "kind: adr\nstatus: archived\nsupersedes: [spec/live]\n",
            ),
            ("self", "kind: spec\nsupersedes: [other/x]\n"),
        ] {
            let other = format!("---\nid: other/x\n{extra}---\n# Other\n");
            let docs: &[(&str, &str)] = &[("docs/specs/live.md", live), ("docs/other.md", &other)];
            let report = run(docs, CODE, &acked(docs, CODE));
            assert!(
                report.has("W_INVALID_SUPERSESSION"),
                "{name}: {:?}",
                report.diagnostics
            );
            assert!(!report.passes(true), "{name}");
        }

        for status in ["draft", "proposed"] {
            let draft = format!(
                "---\nid: spec/next\nkind: spec\nstatus: {status}\nsupersedes: [spec/live]\n---\n# Next\n"
            );
            let docs: &[(&str, &str)] =
                &[("docs/specs/live.md", live), ("docs/specs/next.md", &draft)];
            let report = run(docs, CODE, &acked(docs, CODE));
            assert!(
                report.has("N_DRAFT_SUPERSESSION"),
                "{status}: {:?}",
                report.diagnostics
            );
            assert!(report.passes(true), "{status}: {:?}", report.diagnostics);
        }

        // Docs that supersede each other both stay checked, and each is
        // reported, so a cycle can't take a broken anchor out of the check.
        let a = "---\nid: inv/a\nkind: invariant\nsupersedes: [inv/b]\n---\n# A\n\n[[sym:MissingSymbol]]\n";
        let b = "---\nid: inv/b\nkind: invariant\nsupersedes: [inv/a]\n---\n# B\n";
        let docs: &[(&str, &str)] = &[("docs/a.md", a), ("docs/b.md", b)];
        let report = run(docs, CODE, &acked(docs, CODE));
        let reported: Vec<_> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "W_INVALID_SUPERSESSION")
            .filter_map(|d| d.doc.as_deref())
            .collect();
        assert_eq!(reported, ["inv/a", "inv/b"]);
        assert!(report.has("E_BROKEN_ANCHOR"), "{:?}", report.diagnostics);

        // Valid historical chain `v3 -> v2 (superseded) -> v1` emits no warning.
        let v1 = "---\nid: adr/v1\nkind: adr\n---\n# V1\n";
        let v2 = "---\nid: adr/v2\nkind: adr\nstatus: superseded\nsuperseded_by: adr/v3\nsupersedes: [adr/v1]\n---\n# V2\n";
        let v3 = "---\nid: adr/v3\nkind: adr\nsupersedes: [adr/v2]\n---\n# V3\n";
        let docs: &[(&str, &str)] = &[
            ("docs/adrs/v1.md", v1),
            ("docs/adrs/v2.md", v2),
            ("docs/adrs/v3.md", v3),
        ];
        let report = run(docs, CODE, &acked(docs, CODE));
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    /// Flipping `export` or changing `version` on a binding contract alters the
    /// published contract surface, so `verify` must report `W_INTENT_CHANGED`.
    #[test]
    fn changing_export_or_version_on_binding_doc_emits_intent_changed() {
        let base = "---\nid: contract/pay\nkind: contract\n---\n# Pay\n";
        let lock = acked(&[("docs/pay.md", base)], CODE);

        let exported = "---\nid: contract/pay\nkind: contract\nexport: true\n---\n# Pay\n";
        let report = run(&[("docs/pay.md", exported)], CODE, &lock);
        assert!(report.has("W_INTENT_CHANGED"), "{:?}", report.diagnostics);

        let lock_exported = acked(&[("docs/pay.md", exported)], CODE);
        let versioned =
            "---\nid: contract/pay\nkind: contract\nexport: true\nversion: \"2.0.0\"\n---\n# Pay\n";
        let report = run(&[("docs/pay.md", versioned)], CODE, &lock_exported);
        assert!(report.has("W_INTENT_CHANGED"), "{:?}", report.diagnostics);
    }

    /// A doc often cites the same symbol in several places. One broken
    /// symbol is one problem: a diagnostic per mention would inflate the
    /// count and bury other findings under copies.
    #[test]
    fn an_anchor_cited_twice_in_one_doc_is_reported_once() {
        let doc = "---\nid: spec/s\nkind: spec\n---\n# S\n\n[[sym:Billing::gone]] and again [[sym: Billing::gone ]].\n";
        let docs: &[(&str, &str)] = &[("docs/specs/s.md", doc)];
        let report = run(docs, CODE, &LockState::Missing);
        assert_eq!(report.count(Severity::Error), 1, "{:?}", report.diagnostics);
    }

    #[test]
    fn unindexed_and_unreadable_source_files_are_reported_as_notes() {
        let root =
            std::env::temp_dir().join(format!("ply-verify-index-notes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/App.java"), "class App {}\n").unwrap();
        std::fs::write(root.join("src/bad.rs"), [0xff, 0xfe, 0x00, 0x61]).unwrap();
        std::fs::write(root.join("src/good.rs"), "pub fn good() {}\n").unwrap();

        let syms = SymbolIndex::build_from_repo(&root, &["src".to_string()]).unwrap();
        let doc = "---\nid: spec/notes\nkind: spec\n---\n# Notes\n\n[[sym:good]]\n";
        let docs: &[(&str, &str)] = &[("docs/specs/notes.md", doc)];
        let lock = LockState::Loaded(build_lock(&root, &graph(docs), &syms));
        let report = verify(&root, &graph(docs), &syms, &lock, &PlyConfig::default());
        std::fs::remove_dir_all(&root).unwrap();

        assert!(
            report.has("N_UNINDEXED_SOURCES"),
            "{:?}",
            report.diagnostics
        );
        assert!(
            report.has("N_UNREADABLE_SOURCES"),
            "{:?}",
            report.diagnostics
        );
        assert!(report.passes(true), "{:?}", report.diagnostics);
    }

    /// A Go module with its code at the root, checked with the code roots
    /// that an older `ply init` wrote, indexed nothing and passed with no
    /// diagnostic. A code root that `ply.toml` lists and that doesn't exist
    /// must be named, without failing `--strict`. The default roots are a
    /// guess, so when `ply.toml` is absent or doesn't list `code`, a missing
    /// default stays silent and a repository with no `ply.toml` checks as it
    /// did before.
    #[test]
    fn code_roots_that_ply_toml_lists_and_that_do_not_exist_are_noted() {
        let root =
            std::env::temp_dir().join(format!("ply-verify-code-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        let notes = |cfg: &PlyConfig| -> (Vec<String>, bool) {
            let report = verify(&root, &graph(&[]), &index(""), &LockState::Missing, cfg);
            let missing = report
                .diagnostics
                .iter()
                .filter(|d| d.code == "N_MISSING_CODE_ROOT")
                .map(|d| {
                    assert_eq!(d.severity, Severity::Note);
                    assert_eq!(d.path, "ply.toml");
                    d.message.clone()
                })
                .collect();
            (missing, report.passes(true))
        };
        let parsed = |raw: &str| -> PlyConfig { toml::from_str(raw).unwrap() };

        let (listed, strict_passes) =
            notes(&parsed("[project]\ncode = [\"src\", \"lib\", \"cmd\"]\n"));
        assert_eq!(listed.len(), 2, "{listed:?}");
        assert!(listed[0].contains("`lib`"), "{listed:?}");
        assert!(listed[1].contains("`cmd`"), "{listed:?}");
        assert!(strict_passes);

        let (listed, _) = notes(&parsed("[project]\ncode = [\"crates\", \"packages\"]\n"));
        assert_eq!(listed.len(), 2, "{listed:?}");

        assert_eq!(
            notes(&parsed("[project]\ncode = [\"src\"]\n")).0,
            Vec::<String>::new()
        );
        assert_eq!(
            notes(&parsed("[project]\nname = \"x\"\n")).0,
            Vec::<String>::new()
        );
        assert_eq!(notes(&PlyConfig::default()).0, Vec::<String>::new());
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// `ply check --json` says how many files came from the cache, so a CI
    /// job can tell whether the cache it keeps is doing anything.
    #[test]
    fn check_json_reports_how_many_files_came_from_the_cache() {
        let root = std::env::temp_dir().join(format!("ply-verify-cache-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/a.rs"), "pub fn a() {}\n").unwrap();
        std::fs::write(root.join("src/b.rs"), "pub fn b() {}\npub fn c() {}\n").unwrap();
        // Beside the repository: Ply never uses a cache inside it.
        let cache_dir = root.with_file_name(format!("ply-verify-cache-{}-dir", std::process::id()));
        let options = ply_ast::IndexOptions {
            cache: Some(ply_ast::CacheConfig {
                dir: cache_dir.clone(),
                program: "ply".to_string(),
                fingerprint: "test".to_string(),
            }),
            threads: 1,
        };
        let index_json = || {
            let syms = SymbolIndex::build_with(&root, &["src".to_string()], &options).unwrap();
            let lock = LockState::Loaded(build_lock(&root, &graph(&[]), &syms));
            let report = verify(&root, &graph(&[]), &syms, &lock, &PlyConfig::default());
            serde_json::to_value(&report).unwrap()["index"].clone()
        };
        let cold = index_json();
        std::fs::write(root.join("src/b.rs"), "pub fn b() {}\n").unwrap();
        let warm = index_json();
        std::fs::remove_dir_all(&root).unwrap();
        let _ = std::fs::remove_dir_all(&cache_dir);

        assert_eq!(
            cold,
            serde_json::json!({"files": 2, "symbols": 3, "files_cached": 0, "files_parsed": 2})
        );
        assert_eq!(
            warm,
            serde_json::json!({"files": 2, "symbols": 2, "files_cached": 1, "files_parsed": 1})
        );
    }

    #[test]
    fn non_binding_body_drift_defaults_to_note_while_binding_stays_warning() {
        let code = "pub struct Billing;\nimpl Billing {\n    pub fn charge(&self, amount: u64) -> u64 { amount }\n    pub fn refund(&self, amount: u64) -> u64 { amount }\n}\n";
        let inv = "---\nid: inv/idempotent\nkind: invariant\n---\n# Idempotent\n\n[[sym:Billing::charge]]\n";
        let spec = "---\nid: spec/refunds\nkind: spec\n---\n# Refunds\n\n[[sym:Billing::refund]]\n";
        let docs: &[(&str, &str)] = &[
            ("docs/invariants/idempotent.md", inv),
            ("docs/specs/refunds.md", spec),
        ];
        let lock = acked(docs, code);
        let changed = code.replace("{ amount }", "{ amount + 1 }");
        let report = run(docs, &changed, &lock);

        let spec_diag = report
            .diagnostics
            .iter()
            .find(|d| d.doc.as_deref() == Some("spec/refunds") && d.code == "W_BODY_DRIFT")
            .expect("spec body drift");
        assert_eq!(spec_diag.severity, Severity::Note);

        let inv_diag = report
            .diagnostics
            .iter()
            .find(|d| d.doc.as_deref() == Some("inv/idempotent") && d.code == "W_BODY_DRIFT")
            .expect("invariant body drift");
        assert_eq!(inv_diag.severity, Severity::Warning);
        assert!(!report.passes(true));

        let spec_only: &[(&str, &str)] = &[("docs/specs/refunds.md", spec)];
        let spec_lock = acked(spec_only, code);
        let default_spec = run(spec_only, &changed, &spec_lock);
        assert!(default_spec.has("W_BODY_DRIFT"));
        assert!(default_spec.passes(true), "{:?}", default_spec.diagnostics);

        let mut cfg = PlyConfig::default();
        cfg.drift.advisory_body_drift = "warn".into();
        let strict_spec = verify(
            Path::new("/nonexistent"),
            &graph(spec_only),
            &index(&changed),
            &spec_lock,
            &cfg,
        );
        let strict_diag = strict_spec
            .diagnostics
            .iter()
            .find(|d| d.code == "W_BODY_DRIFT")
            .expect("warn body drift");
        assert_eq!(strict_diag.severity, Severity::Warning);
        assert!(!strict_spec.passes(true));
    }

    #[test]
    fn binding_body_drift_stays_warning_even_when_tested() {
        let code = "pub fn charge(amount: u64) -> u64 { amount }\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn rejects_duplicate_key() { assert!(true); }\n}\n";
        let doc = "---\nid: inv/tested\nkind: invariant\n---\n# Tested\n\n[[sym:charge]] is enforced by [[test:tests::rejects_duplicate_key]].\n";
        let docs: &[(&str, &str)] = &[("docs/invariants/tested.md", doc)];
        let lock = acked(docs, code);
        let changed = code.replace("{ amount }", "{ amount + 1 }");
        let report = run(docs, &changed, &lock);

        assert_eq!(report.binding_docs["inv/tested"], Evidence::Tested);
        let drift: Vec<&Diagnostic> = report
            .diagnostics
            .iter()
            .filter(|d| d.code == "W_BODY_DRIFT")
            .collect();
        assert_eq!(drift.len(), 1, "{:?}", report.diagnostics);
        assert_eq!(drift[0].severity, Severity::Warning);
        assert_eq!(drift[0].anchor.as_deref(), Some("sym:charge"));
        assert!(!report.passes(true));
    }
}
