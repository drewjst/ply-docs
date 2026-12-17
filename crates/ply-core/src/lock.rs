//! The anchor lock: a committed ledger of what was agreed.
//!
//! The lock holds three kinds of record:
//!
//! - A `doc` record for every binding doc, with a hash of the doc's text.
//! - A `bind` record for every `[[sym:...]]` and `[[test:...]]` anchor, with
//!   the hashes of the symbol that the anchor resolved to.
//! - A `bind` record with a `content` hash for every `[[file:...]]` anchor
//!   that names a file. This gives every language, and every file that is not
//!   code, coarse drift detection.
//!
//! Every record names the [`HashRules`] that wrote its hashes, so that a Ply
//! upgrade that changes a hash isn't mistaken for a change to the code. A
//! record of a symbol also holds `src`, a hash of the source text itself, which
//! shows after such an upgrade whether the code changed.
//!
//! Together they say which text was reviewed against which code. `ply ack` is
//! the only command that writes the lock, so the lock's git diff is the list of
//! everything that a change re-acknowledged.
//!
//! The file is JSON Lines, sorted, with one record per line, so that two
//! branches that touch different anchors merge without a conflict. Each binding
//! doc and each anchor has one record, and [`parse_lock`] refuses a lock that
//! holds more than one for the same key: see [`DuplicateRecord`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::ops::RangeInclusive;
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use ply_ast::{Resolution, SymbolIndex};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::graph::KnowledgeGraph;
use crate::model::{Anchor, AnchorKind, Document, Evidence};
use crate::rules::{HashRules, Standing};

pub const LOCK_PATH: &str = ".ply/anchors.lock";
/// The version that `ply ack` writes. Version 3 added file records, version 4
/// added the hash rules of each record, and version 5 added `src`. A build that
/// reads only version 4 would ignore `src` and drop it from every record on its
/// next `ply ack`, so the version makes it stop instead.
pub const LOCK_VERSION: u32 = 5;
/// The versions that `parse_lock` reads. A version 2 lock has no file records,
/// a version 2 or 3 lock doesn't name its hash rules, and only version 5 has
/// `src`. Every other field means the same thing in version 5, so all of them
/// load without loss.
const READABLE_VERSIONS: RangeInclusive<u32> = 2..=LOCK_VERSION;

/// The acknowledged text of a binding doc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocRecord {
    /// The hash from [`doc_text_hash`].
    pub text: String,
    /// The rules that wrote `text`. `None` in a lock older than version 4.
    pub rules: Option<HashRules>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BindRecord {
    /// ID of the doc that holds the anchor.
    #[serde(rename = "bind")]
    pub doc: String,
    /// The anchor as written, for example `sym:KnowledgeGraph::compile_context`.
    pub anchor: String,
    /// Fully qualified name of the symbol that the anchor resolved to.
    pub symbol: String,
    pub sig: String,
    pub body: String,
    /// The rules that wrote `symbol`, `sig`, and `body`. `None` in a lock
    /// older than version 4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<HashRules>,
    /// The hash of the acknowledged source text, from
    /// [`ply_ast::SymbolRecord::text_hash`]. `sig` and `body` are what `rules`
    /// make of that text. `None` in a lock older than version 5.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub src: Option<String>,
}

/// The acknowledged content of the file that a `[[file:...]]` anchor names.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileRecord {
    /// ID of the doc that holds the anchor.
    #[serde(rename = "bind")]
    pub doc: String,
    /// The anchor as written, for example `file:migrations/001_init.sql`.
    pub anchor: String,
    /// The hash from [`file_content_hash`].
    pub content: String,
    /// The rules that wrote `content`. `None` in a lock older than version 4.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rules: Option<HashRules>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Lock {
    /// The record of every binding doc, by doc ID.
    pub docs: BTreeMap<String, DocRecord>,
    /// Bind records by `(doc ID, anchor)`.
    pub binds: BTreeMap<(String, String), BindRecord>,
    /// File records by `(doc ID, anchor)`.
    pub files: BTreeMap<(String, String), FileRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LockState {
    /// No lock file exists.
    Missing,
    /// The file is a version 1 lock, which has no doc records and uses hashes
    /// from the line-based extractor. Nothing in it is comparable.
    Legacy,
    Loaded(Lock),
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum Line {
    Header {
        ply_lock: u32,
    },
    Doc {
        doc: String,
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        rules: Option<HashRules>,
    },
    // Order matters for an untagged enum: a file record has no `symbol`, so it
    // never parses as a bind record, and falls through to `File`.
    Bind(BindRecord),
    File(FileRecord),
}

impl Lock {
    /// The first record's hash rules that this build doesn't have, if any.
    /// Such a lock was written by a newer Ply.
    pub fn newer_rules(&self) -> Option<&HashRules> {
        let docs = self.docs.values().map(|r| r.rules.as_ref());
        let binds = self.binds.values().map(|r| r.rules.as_ref());
        let files = self.files.values().map(|r| r.rules.as_ref());
        docs.chain(binds)
            .chain(files)
            .flatten()
            .find(|rules| HashRules::standing(Some(rules)) == Standing::Newer)
    }

    /// Puts back the `src` that `previous` holds for each bind record in which
    /// nothing else changed. The code behind such a record changed only in its
    /// comments or formatting, if at all, so `ply ack` accepts nothing there
    /// and its line in the lock stays the same.
    pub fn keep_text_hashes(&mut self, previous: &Self) {
        for (key, record) in &mut self.binds {
            let Some(prev) = previous.binds.get(key).filter(|prev| prev.src.is_some()) else {
                continue;
            };
            if (&prev.symbol, &prev.sig, &prev.body, &prev.rules)
                == (&record.symbol, &record.sig, &record.body, &record.rules)
            {
                record.src.clone_from(&prev.src);
            }
        }
    }

    /// Renders the lock as one JSON record per line.
    ///
    /// # Errors
    ///
    /// Returns an error if a record fails to serialize. The records hold only
    /// strings and integers, so this is not expected in practice, but the caller
    /// must not write a partial lock if it happens.
    pub fn render(&self) -> Result<String, serde_json::Error> {
        let mut out = String::new();
        let mut push = |line: &Line| -> Result<(), serde_json::Error> {
            out.push_str(&serde_json::to_string(line)?);
            out.push('\n');
            Ok(())
        };
        push(&Line::Header {
            ply_lock: LOCK_VERSION,
        })?;
        for (doc, record) in &self.docs {
            push(&Line::Doc {
                doc: doc.clone(),
                text: record.text.clone(),
                rules: record.rules.clone(),
            })?;
        }
        for record in self.binds.values() {
            push(&Line::Bind(record.clone()))?;
        }
        for record in self.files.values() {
            push(&Line::File(record.clone()))?;
        }
        Ok(out)
    }
}

/// A key that more than one line of a lock holds a record for.
///
/// `ply ack` writes one record for each binding doc and each anchor. A hand
/// edit, or a merge that keeps both sides of a conflict in the lock, can add
/// another. Ply can't tell which of them someone acknowledged, and a reader
/// that kept one of them would hide the drift that the other reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DuplicateRecord {
    /// ID of the doc that the records belong to.
    pub doc: String,
    /// The anchor, or `None` for the records of a binding doc's text.
    pub anchor: Option<String>,
    /// Every line that holds a record for the key, counted from 1, in order.
    pub lines: Vec<usize>,
}

impl fmt::Display for DuplicateRecord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let numbers: Vec<String> = self.lines.iter().map(ToString::to_string).collect();
        let lines = match numbers.split_last() {
            Some((last, rest)) if rest.len() > 1 => format!("{}, and {last}", rest.join(", ")),
            _ => numbers.join(" and "),
        };
        match &self.anchor {
            Some(anchor) => write!(
                f,
                "lines {lines} hold records for anchor `{anchor}` of doc `{}`",
                self.doc
            ),
            None => write!(
                f,
                "lines {lines} hold records for binding doc `{}`",
                self.doc
            ),
        }
    }
}

/// Reads a lock file.
///
/// # Errors
///
/// Returns an error if a line isn't a lock record, if the header is missing or
/// names a version that this build doesn't read, or if more than one line
/// holds a record for the same binding doc or anchor. For a key with more than
/// one record, the error names the lines and says how to fix the file. `ply
/// ack` refuses such a lock too: Ply can't say what an acknowledgment accepts
/// when the lock holds two versions of what was accepted before.
pub fn parse_lock(raw: &str) -> Result<LockState> {
    let (state, duplicates) = parse_lock_skipping_duplicates(raw)?;
    let Some(first) = duplicates.first() else {
        return Ok(state);
    };
    let others = match duplicates.len() - 1 {
        0 => String::new(),
        1 => "; 1 other key also has more than one record".to_string(),
        n => format!("; {n} other keys also have more than one record"),
    };
    bail!(
        "{first}, so Ply can't tell which one was acknowledged; delete those lines, review the doc, and run `ply ack {}`{others}",
        first.doc
    )
}

/// Reads a lock as [`parse_lock`] does, except that each key that more than one
/// line holds a record for is left out of the lock and returned, instead of
/// failing the read.
///
/// `ply diff` reads the lock of the base commit this way. A change can't edit
/// that lock, so failing would also fail the change that fixes it. An anchor
/// that the base holds no record for lists the change's own record as new, which
/// shows a reviewer what the change acknowledged. A doc that is returned here was
/// binding, so `ply diff` reports its text as edited or removed, and not as new.
///
/// # Errors
///
/// Returns an error for every other problem that [`parse_lock`] reports.
pub fn parse_lock_skipping_duplicates(raw: &str) -> Result<(LockState, Vec<DuplicateRecord>)> {
    if let Ok(value) = serde_json::from_str::<serde_json::Value>(raw) {
        if value.get("version").is_some() && value.get("entries").is_some() {
            return Ok((LockState::Legacy, Vec::new()));
        }
    }

    let mut lock = Lock::default();
    let mut doc_lines: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut bind_lines: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut file_lines: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut saw_header = false;
    for (idx, line) in raw.lines().enumerate() {
        if line.trim().is_empty() {
            continue;
        }
        let record: Line = serde_json::from_str(line)
            .with_context(|| format!("invalid lock record on line {}", idx + 1))?;
        match record {
            Line::Header { ply_lock } => {
                if !READABLE_VERSIONS.contains(&ply_lock) {
                    bail!(
                        "unsupported lock version {ply_lock}; this build reads versions {} to {}",
                        READABLE_VERSIONS.start(),
                        READABLE_VERSIONS.end()
                    );
                }
                saw_header = true;
            }
            _ if !saw_header => bail!("lock is missing its `ply_lock` header line"),
            Line::Doc { doc, text, rules } => {
                doc_lines.entry(doc.clone()).or_default().push(idx + 1);
                lock.docs.insert(doc, DocRecord { text, rules });
            }
            Line::Bind(record) => {
                let key = (record.doc.clone(), record.anchor.clone());
                bind_lines.entry(key.clone()).or_default().push(idx + 1);
                lock.binds.insert(key, record);
            }
            Line::File(record) => {
                let key = (record.doc.clone(), record.anchor.clone());
                file_lines.entry(key.clone()).or_default().push(idx + 1);
                lock.files.insert(key, record);
            }
        }
    }
    if !saw_header {
        bail!("lock is missing its `ply_lock` header line");
    }

    let mut duplicates = Vec::new();
    for (doc, lines) in doc_lines {
        if lines.len() > 1 {
            lock.docs.remove(&doc);
            duplicates.push(DuplicateRecord {
                doc,
                anchor: None,
                lines,
            });
        }
    }
    take_duplicates(bind_lines, &mut lock.binds, &mut duplicates);
    take_duplicates(file_lines, &mut lock.files, &mut duplicates);
    duplicates.sort_by_key(|d| d.lines[0]);
    Ok((LockState::Loaded(lock), duplicates))
}

/// Moves each `(doc, anchor)` key that more than one line holds out of
/// `records` and into `duplicates`.
fn take_duplicates<R>(
    lines: BTreeMap<(String, String), Vec<usize>>,
    records: &mut BTreeMap<(String, String), R>,
    duplicates: &mut Vec<DuplicateRecord>,
) {
    for (key, lines) in lines {
        if lines.len() > 1 {
            records.remove(&key);
            let (doc, anchor) = key;
            duplicates.push(DuplicateRecord {
                doc,
                anchor: Some(anchor),
                lines,
            });
        }
    }
}

pub fn load_lock(repo_root: &Path) -> Result<LockState> {
    let path = repo_root.join(LOCK_PATH);
    if !path.exists() {
        return Ok(LockState::Missing);
    }
    let raw =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    parse_lock(&raw).with_context(|| format!("failed to parse {}", path.display()))
}

/// The lock key for an anchor, or `None` for anchor kinds that are not locked.
pub fn anchor_key(anchor: &Anchor) -> Option<String> {
    let prefix = match anchor.kind {
        AnchorKind::Sym => "sym",
        AnchorKind::Test => "test",
        AnchorKind::Proto => "proto",
        AnchorKind::Table => "table",
        AnchorKind::File => "file",
        AnchorKind::Route | AnchorKind::Ext | AnchorKind::Doc => return None,
    };
    Some(format!("{prefix}:{}", anchor.target))
}

/// What the path in a `[[file:...]]` anchor names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileTarget {
    /// The path is absolute, contains `..`, or passes through a symbolic link
    /// that resolves outside the repository. A file anchor is a claim about
    /// this repository, and such a path resolves differently on every machine.
    Outside,
    Missing,
    /// A directory. Its contents are not hashed: untracked and generated files
    /// would make the hash differ from one checkout to the next.
    Directory,
    /// A file that exists but could not be read, with the reason.
    Unreadable(String),
    /// A file, with the hash from [`file_content_hash`].
    File(String),
}

/// Resolves the path in a `[[file:...]]` anchor and hashes the file it names.
///
/// Symbolic links are followed, and the resolved path must stay under the
/// canonical repository root. A link that stays inside resolves to content in
/// the same commit; a link that leaves would hash a file that the commit does
/// not contain.
pub fn file_target(repo_root: &Path, target: &str) -> FileTarget {
    let rel = Path::new(target);
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return FileTarget::Outside;
    }
    let path = match repo_root.join(rel).canonicalize() {
        Ok(path) => path,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return FileTarget::Missing,
        Err(err) => return FileTarget::Unreadable(err.to_string()),
    };
    match repo_root.canonicalize() {
        Ok(root) if path.starts_with(&root) => {}
        Ok(_) => return FileTarget::Outside,
        Err(err) => return FileTarget::Unreadable(err.to_string()),
    }
    if path.is_dir() {
        return FileTarget::Directory;
    }
    match fs::read(&path) {
        Ok(bytes) => FileTarget::File(file_content_hash(&bytes)),
        Err(err) => FileTarget::Unreadable(err.to_string()),
    }
}

/// Hashes a file's bytes for a `[[file:...]]` anchor. A CRLF line ending is
/// read as LF, because git rewrites line endings on checkout when
/// `core.autocrlf` is set, and the same commit must hash the same on every
/// machine. No other byte is normalized: a file anchor may name a file that has
/// no grammar, and in Python, YAML, and Makefiles whitespace is syntax.
pub fn file_content_hash(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    let mut start = 0;
    for (idx, pair) in bytes.windows(2).enumerate() {
        if pair == b"\r\n" {
            hasher.update(&bytes[start..idx]);
            start = idx + 1;
        }
    }
    hasher.update(&bytes[start..]);
    hex::encode(hasher.finalize())[..16].to_string()
}

/// Resolves an anchor that names a symbol (see [`AnchorKind::names_symbol`]).
/// A test anchor matches test functions only, a proto anchor symbols from
/// `.proto` files only, and a table anchor SQL tables, views, columns, and
/// constraints only.
pub fn resolve_anchor<'a>(syms: &'a SymbolIndex, anchor: &Anchor) -> Resolution<'a> {
    match anchor.kind {
        AnchorKind::Test => syms.resolve_test(&anchor.target),
        AnchorKind::Proto => syms.resolve_proto(&anchor.target),
        AnchorKind::Table => syms.resolve_table(&anchor.target),
        _ => syms.resolve(&anchor.target),
    }
}

/// The evidence tier that a doc's anchors support. An anchor that names a
/// symbol counts only when it resolves to exactly one, so a doc whose cited
/// test was renamed or deleted is not reported as backed by a test. A `file`
/// anchor counts only when [`file_target`] finds a file or a directory under
/// `repo_root`, so a doc that cites a deleted file is not reported as anchored.
pub fn resolved_evidence(repo_root: &Path, doc: &Document, syms: &SymbolIndex) -> Evidence {
    let mut evidence = Evidence::Prose;
    for anchor in &doc.anchors {
        let tier = match anchor.kind {
            // Ply has no resolver for these kinds, so citing one checks
            // nothing and is not evidence (ADR-002: only anchors that resolve
            // count).
            AnchorKind::Doc | AnchorKind::Ext | AnchorKind::Route => continue,
            AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table
                if !matches!(resolve_anchor(syms, anchor), Resolution::Unique(_)) =>
            {
                continue
            }
            AnchorKind::File
                if !matches!(
                    file_target(repo_root, &anchor.target),
                    FileTarget::File(_) | FileTarget::Directory
                ) =>
            {
                continue
            }
            AnchorKind::Test => Evidence::Tested,
            _ => Evidence::Anchored,
        };
        evidence = evidence.max(tier);
    }
    evidence
}

/// Hashes what a doc claims: its text, and the fields that decide how much
/// weight the text carries (kind, status, authority, `superseded_by`,
/// `supersedes`, `export`, and `version`). Whitespace runs are collapsed, so
/// rewrapping a paragraph is not an intent change.
pub fn doc_text_hash(doc: &Document) -> String {
    let mut hasher = Sha256::new();
    hasher.update(doc.kind.as_str().as_bytes());
    hasher.update(format!("|{:?}|{:?}|", doc.status, doc.authority).as_bytes());
    // Generated view text is left out: a machine rewrites it on every code
    // change. A body with no generated region hashes exactly as before.
    let body = crate::render::hashable_body(&doc.body)
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    hasher.update(body.as_bytes());
    // Supersession removes a doc from every context bundle, so it is part of
    // what the doc claims. It is hashed only when set, which leaves the hash of
    // every other doc as it was.
    if let Some(successor) = &doc.superseded_by {
        hasher.update(format!("|superseded_by:{successor}").as_bytes());
    }
    // `supersedes` removes the docs it names from every context bundle, so a
    // binding doc that gains one changes what agents see. Same rule: hashed
    // only when set, in sorted order.
    if !doc.supersedes.is_empty() {
        let mut retired: Vec<&str> = doc.supersedes.iter().map(String::as_str).collect();
        retired.sort_unstable();
        hasher.update(format!("|supersedes:{}", retired.join(",")).as_bytes());
    }
    // Export and version decide whether and under what contract version a
    // binding doc is published to external consumers.
    if doc.export {
        hasher.update(b"|export:true");
    }
    if let Some(version) = &doc.version {
        hasher.update(format!("|version:{version}").as_bytes());
    }
    hex::encode(hasher.finalize())[..16].to_string()
}

/// Builds the lock that acknowledges the current docs and code. Anchors that do
/// not resolve to exactly one symbol, and file anchors that do not name a
/// readable file, get no record; `verify` reports those.
pub fn build_lock(repo_root: &Path, kg: &KnowledgeGraph, syms: &SymbolIndex) -> Lock {
    let mut lock = Lock::default();
    let inactive = kg.effective_inactive_docs();
    for doc in kg.sorted_docs() {
        insert_doc_records(
            repo_root,
            doc,
            inactive.contains(doc.id.as_str()),
            syms,
            &mut lock,
        );
    }
    lock
}

/// Rewrites only the lock records belonging to `doc_ids`, keeping every other
/// record from `previous` unchanged.
///
/// # Errors
///
/// Returns an error if no lock exists, the lock is version 1, `doc_ids` is
/// empty, or any requested doc ID is neither in the knowledge graph nor in the
/// existing lock.
pub fn build_scoped_lock(
    repo_root: &Path,
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    previous: &LockState,
    doc_ids: &[String],
) -> Result<Lock> {
    if doc_ids.is_empty() {
        bail!("at least one doc ID is required for scoped acknowledgment");
    }
    let prev = match previous {
        LockState::Missing => {
            bail!(
                "no lock file exists at {LOCK_PATH}; run `ply ack` without arguments first to create the initial lock"
            )
        }
        LockState::Legacy => {
            bail!("{LOCK_PATH} is version 1; run `ply ack` without arguments first to rewrite it")
        }
        LockState::Loaded(prev) => prev,
    };

    for id in doc_ids {
        let known = kg.docs.contains_key(id)
            || prev.docs.contains_key(id)
            || prev.binds.keys().any(|(d, _)| d == id)
            || prev.files.keys().any(|(d, _)| d == id);
        if !known {
            bail!("unknown doc id `{id}`");
        }
    }

    let mut lock = prev.clone();
    let inactive = kg.effective_inactive_docs();
    for id in doc_ids {
        lock.docs.remove(id);
        lock.binds.retain(|(d, _), _| d != id);
        lock.files.retain(|(d, _), _| d != id);
        if let Some(doc) = kg.docs.get(id) {
            insert_doc_records(
                repo_root,
                doc,
                inactive.contains(doc.id.as_str()),
                syms,
                &mut lock,
            );
        }
    }
    Ok(lock)
}

fn insert_doc_records(
    repo_root: &Path,
    doc: &Document,
    is_inactive: bool,
    syms: &SymbolIndex,
    lock: &mut Lock,
) {
    if doc.is_binding() {
        lock.docs.insert(
            doc.id.clone(),
            DocRecord {
                text: doc_text_hash(doc),
                rules: Some(HashRules::doc()),
            },
        );
    }
    if is_inactive || !doc.locked {
        return;
    }
    for anchor in &doc.anchors {
        let Some(key) = anchor_key(anchor) else {
            continue;
        };
        if anchor.kind == AnchorKind::File {
            if let FileTarget::File(content) = file_target(repo_root, &anchor.target) {
                lock.files.insert(
                    (doc.id.clone(), key.clone()),
                    FileRecord {
                        doc: doc.id.clone(),
                        anchor: key,
                        content,
                        rules: Some(HashRules::file()),
                    },
                );
            }
            continue;
        }
        if let Resolution::Unique(sym) = resolve_anchor(syms, anchor) {
            lock.binds.insert(
                (doc.id.clone(), key.clone()),
                BindRecord {
                    doc: doc.id.clone(),
                    anchor: key,
                    symbol: sym.fqn.clone(),
                    sig: sym.sig_hash.clone(),
                    body: sym.body_hash.clone(),
                    rules: HashRules::symbol(sym),
                    src: Some(sym.text_hash.clone()),
                },
            );
        }
    }
}

/// Renders and writes `.ply/anchors.lock` atomically via a temporary file rename.
pub fn write_lock_atomic(repo_root: &Path, lock: &Lock) -> Result<PathBuf> {
    let rendered = lock.render()?;
    let lock_path = repo_root.join(LOCK_PATH);
    if let Some(dir) = lock_path.parent() {
        fs::create_dir_all(dir).with_context(|| format!("failed to create {}", dir.display()))?;
    }
    crate::write_atomic(repo_root, Path::new(LOCK_PATH), rendered.as_bytes())
        .with_context(|| format!("failed to replace {}", lock_path.display()))?;
    Ok(lock_path)
}

/// What changed between two locks. This is the knowledge diff of a change:
/// which binding text was edited, and which code drift was acknowledged.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LockDiff {
    /// Binding docs whose text hash changed.
    pub intent_changed: Vec<String>,
    /// Docs that are binding in the new lock and were not in the old one.
    pub binding_added: Vec<String>,
    /// Docs that were binding in the old lock and are not in the new one.
    pub binding_removed: Vec<String>,
    /// Anchors whose symbol hashes changed and were acknowledged.
    pub reacked: Vec<Reack>,
    /// How many records of a symbol changed only because other hash rules wrote
    /// them again: the source text behind them is the one that was already
    /// acknowledged, so nobody accepted anything in them. A record counts even
    /// if its hashes are equal, because the name of its rules changed.
    pub carried_over: usize,
    /// File anchors, as `(doc ID, anchor)`, whose content changed and was acknowledged.
    pub files_reacked: Vec<(String, String)>,
    /// Records whose hashes changed together with the hash rules that wrote
    /// them, where the two don't both hold a hash of the source text. Such
    /// records can't be compared, so a change to the code or the doc might be
    /// among them.
    pub rehashed: Vec<Rehash>,
    pub anchors_added: Vec<(String, String)>,
    pub anchors_removed: Vec<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Reack {
    pub doc: String,
    pub anchor: String,
    pub signature_changed: bool,
    pub body_changed: bool,
    /// Set instead of the preceding two when other hash rules wrote the earlier
    /// record and the source text differs. That can be a code change,
    /// formatting, or rules that read other text, as for
    /// [`crate::verify::UNCLASSIFIED_DRIFT`].
    pub text_changed: bool,
    /// Set when the anchor resolves to a different symbol than before.
    pub retargeted_from: Option<String>,
}

/// A record that other hash rules wrote again, so that Ply can't say whether the
/// text behind it changed. See [`LockDiff::rehashed`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Rehash {
    pub doc: String,
    /// The anchor, or `None` for the text of a binding doc.
    pub anchor: Option<String>,
}

impl LockDiff {
    /// Whether the diff holds nothing that someone accepted. Records that were
    /// only carried over to other hash rules don't count.
    pub fn is_empty(&self) -> bool {
        self == &Self {
            carried_over: self.carried_over,
            ..Self::default()
        }
    }
}

pub fn diff_locks(old: &Lock, new: &Lock) -> LockDiff {
    let mut diff = LockDiff::default();
    let rehash = |doc: &str, anchor: Option<&str>| Rehash {
        doc: doc.to_string(),
        anchor: anchor.map(str::to_string),
    };

    // A record whose hashes are equal says the same thing under any rules, so
    // a change to `rules` alone is not part of the diff.
    for (doc, record) in &new.docs {
        match old.docs.get(doc) {
            None => diff.binding_added.push(doc.clone()),
            Some(prev) if prev.text == record.text => {}
            Some(prev) if HashRules::comparable(prev.rules.as_ref(), record.rules.as_ref()) => {
                diff.intent_changed.push(doc.clone());
            }
            Some(_) => diff.rehashed.push(rehash(doc, None)),
        }
    }
    for doc in old.docs.keys() {
        if !new.docs.contains_key(doc) {
            diff.binding_removed.push(doc.clone());
        }
    }

    for (key, record) in &new.binds {
        let Some(prev) = old.binds.get(key) else {
            diff.anchors_added.push(key.clone());
            continue;
        };
        // A new symbol name is news under any rules.
        let retargeted_from = (prev.symbol != record.symbol).then(|| prev.symbol.clone());
        let mut reack = Reack {
            doc: record.doc.clone(),
            anchor: record.anchor.clone(),
            signature_changed: prev.sig != record.sig,
            body_changed: prev.body != record.body,
            text_changed: false,
            retargeted_from,
        };
        let hashes_differ = reack.signature_changed || reack.body_changed;
        if !HashRules::comparable(prev.rules.as_ref(), record.rules.as_ref()) {
            match (&prev.src, &record.src) {
                (Some(before), Some(after)) if before == after => {
                    if reack.retargeted_from.is_none() {
                        diff.carried_over += 1;
                        continue;
                    }
                    reack.signature_changed = false;
                    reack.body_changed = false;
                }
                // Equal hashes say the same thing under any rules, so other
                // text is then only formatting.
                (Some(_), Some(_)) if hashes_differ => {
                    reack.signature_changed = false;
                    reack.body_changed = false;
                    reack.text_changed = true;
                }
                _ if hashes_differ && reack.retargeted_from.is_none() => {
                    diff.rehashed
                        .push(rehash(&record.doc, Some(&record.anchor)));
                    continue;
                }
                _ => {}
            }
        }
        if hashes_differ || reack.retargeted_from.is_some() {
            diff.reacked.push(reack);
        }
    }
    for key in old.binds.keys() {
        if !new.binds.contains_key(key) {
            diff.anchors_removed.push(key.clone());
        }
    }

    for (key, record) in &new.files {
        match old.files.get(key) {
            None => diff.anchors_added.push(key.clone()),
            Some(prev) if prev.content == record.content => {}
            Some(prev) if HashRules::comparable(prev.rules.as_ref(), record.rules.as_ref()) => {
                diff.files_reacked.push(key.clone());
            }
            Some(_) => diff
                .rehashed
                .push(rehash(&record.doc, Some(&record.anchor))),
        }
    }
    for key in old.files.keys() {
        if !new.files.contains_key(key) {
            diff.anchors_removed.push(key.clone());
        }
    }

    diff
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bind(doc: &str, anchor: &str, sig: &str, body: &str) -> BindRecord {
        BindRecord {
            doc: doc.into(),
            anchor: anchor.into(),
            symbol: "billing::charge".into(),
            sig: sig.into(),
            body: body.into(),
            rules: rules("rust-1"),
            src: Some(format!("text of {sig} {body}")),
        }
    }

    fn rules(name: &str) -> Option<HashRules> {
        Some(name.parse().unwrap())
    }

    fn lock(docs: &[(&str, &str)], binds: &[BindRecord]) -> Lock {
        Lock {
            docs: docs
                .iter()
                .map(|(d, t)| {
                    let text = t.to_string();
                    let rules = rules("doc-1");
                    (d.to_string(), DocRecord { text, rules })
                })
                .collect(),
            binds: binds
                .iter()
                .map(|b| ((b.doc.clone(), b.anchor.clone()), b.clone()))
                .collect(),
            files: BTreeMap::new(),
        }
    }

    fn with_file(mut lock: Lock, doc: &str, path: &str, content: &str) -> Lock {
        let anchor = format!("file:{path}");
        lock.files.insert(
            (doc.to_string(), anchor.clone()),
            FileRecord {
                doc: doc.into(),
                anchor,
                content: content.into(),
                rules: rules("file-1"),
            },
        );
        lock
    }

    #[test]
    fn lock_round_trips_through_its_file_format() {
        let original = lock(
            &[("inv/a", "t1")],
            &[
                bind("spec/z", "sym:charge", "s", "b"),
                bind("inv/a", "test:rejects_dupes", "s2", "b2"),
            ],
        );
        let rendered = original.render().unwrap();
        assert_eq!(parse_lock(&rendered).unwrap(), LockState::Loaded(original));
    }

    /// Parallel branches both append to the lock. One record per line in a
    /// stable order is what lets git merge them without a conflict.
    #[test]
    fn lock_file_is_one_sorted_record_per_line() {
        let rendered = lock(
            &[("inv/b", "t"), ("inv/a", "t")],
            &[
                bind("spec/z", "sym:charge", "s", "b"),
                bind("inv/a", "sym:charge", "s", "b"),
            ],
        )
        .render()
        .unwrap();
        let lines: Vec<&str> = rendered.lines().collect();
        assert_eq!(lines.len(), 5);
        assert_eq!(lines[0], r#"{"ply_lock":5}"#);
        assert!(lines[1].contains(r#""doc":"inv/a""#));
        assert!(lines[2].contains(r#""doc":"inv/b""#));
        assert!(lines[3].contains(r#""bind":"inv/a""#));
        assert!(lines[4].contains(r#""bind":"spec/z""#));
        assert!(rendered.ends_with('\n'));
    }

    /// File records are new in version 3. A version 2 lock holds no file
    /// records and every record in it means the same thing, so upgrading Ply
    /// must not make an existing lock unreadable or report drift on it.
    #[test]
    fn file_records_round_trip_and_a_version_2_lock_still_loads() {
        let original = with_file(
            lock(&[("inv/a", "t1")], &[bind("inv/a", "sym:charge", "s", "b")]),
            "inv/a",
            "migrations/001.sql",
            "c1",
        );
        let rendered = original.render().unwrap();
        assert!(rendered
            .lines()
            .last()
            .unwrap()
            .contains(r#""content":"c1""#));
        assert_eq!(parse_lock(&rendered).unwrap(), LockState::Loaded(original));

        let v2 = "{\"ply_lock\":2}\n{\"doc\":\"inv/a\",\"text\":\"t1\"}\n{\"bind\":\"inv/a\",\"anchor\":\"sym:charge\",\"symbol\":\"billing::charge\",\"sig\":\"s\",\"body\":\"b\"}\n";
        let mut expected = lock(&[("inv/a", "t1")], &[bind("inv/a", "sym:charge", "s", "b")]);
        expected.docs.values_mut().for_each(|r| r.rules = None);
        for record in expected.binds.values_mut() {
            record.rules = None;
            record.src = None;
        }
        assert_eq!(parse_lock(v2).unwrap(), LockState::Loaded(expected));
    }

    /// After an upgrade, `src` is the only evidence that code didn't change. If
    /// the lock dropped it, every upgrade would fail `ply check --strict`.
    #[test]
    fn bind_records_round_trip_with_their_text_hash() {
        let mut without = bind("inv/b", "sym:charge", "s", "b");
        without.src = None;
        let with = bind("inv/a", "sym:charge", "s", "b");
        let original = lock(&[], &[with, without]);
        let rendered = original.render().unwrap();
        assert!(rendered.contains(r#""rules":"rust-1","src":"text of s b"}"#));
        assert!(rendered.contains("\"rules\":\"rust-1\"}\n"), "{rendered}");
        assert_eq!(parse_lock(&rendered).unwrap(), LockState::Loaded(original));
    }

    /// Everyone has a version 4 lock on the day that they upgrade. It must
    /// load, and no record in it can claim to know its text.
    #[test]
    fn version_4_locks_load_without_a_text_hash() {
        let v4 = "{\"ply_lock\":4}\n{\"bind\":\"inv/a\",\"anchor\":\"sym:charge\",\"symbol\":\"billing::charge\",\"sig\":\"s\",\"body\":\"b\",\"rules\":\"rust-1\"}\n";
        let mut expected = lock(&[], &[bind("inv/a", "sym:charge", "s", "b")]);
        expected.binds.values_mut().for_each(|r| r.src = None);
        assert_eq!(parse_lock(v4).unwrap(), LockState::Loaded(expected));
    }

    /// `sig` and `body` have to be what `rules` makes of the text that `src`
    /// names. So a record keeps its `src` only when the rest of it stayed the
    /// same, and a record without one gets the text that this ack read.
    #[test]
    fn a_text_hash_is_kept_only_when_nothing_else_in_the_record_changed() {
        let acked = |change: fn(&mut BindRecord)| {
            let mut previous = bind("inv/a", "sym:charge", "s", "b");
            previous.src = Some("reviewed text".into());
            change(&mut previous);
            let mut next = bind("inv/a", "sym:charge", "s", "b");
            next.src = Some("text on disk".into());
            let mut next = lock(&[], &[next]);
            next.keep_text_hashes(&lock(&[], &[previous]));
            next.binds.into_values().next().unwrap().src.unwrap()
        };
        assert_eq!(acked(|_| {}), "reviewed text");
        let changes: [fn(&mut BindRecord); 7] = [
            |r| r.doc = "inv/b".into(),
            |r| r.anchor = "sym:refund".into(),
            |r| r.symbol = "payments::charge".into(),
            |r| r.sig = "s0".into(),
            |r| r.body = "b0".into(),
            |r| r.rules = rules("rust-0"),
            |r| r.src = None,
        ];
        for (idx, change) in changes.into_iter().enumerate() {
            assert_eq!(acked(change), "text on disk", "change {idx}");
        }
    }

    /// Git rewrites line endings on checkout when `core.autocrlf` is set, so
    /// the same commit must hash the same on Windows and Linux. Every other
    /// byte counts: in Python and YAML, indentation is syntax.
    #[test]
    fn file_hash_reads_crlf_as_lf_and_nothing_else() {
        let h = |s: &str| file_content_hash(s.as_bytes());
        assert_eq!(h("a\r\nb\r\n"), h("a\nb\n"));
        assert_ne!(h("a\rb"), h("a\nb"));
        assert_ne!(h("if x:\n    y()\nz()\n"), h("if x:\n    y()\n    z()\n"));
        assert_ne!(h("key: 1\n"), h("key: 1\n\n"));
        assert_ne!(h("a"), h("b"));
    }

    /// An acknowledged change to a file's content must appear in the lock diff,
    /// like any other acknowledged drift.
    #[test]
    fn diff_reports_acknowledged_file_changes() {
        let base = lock(&[], &[]);
        let old = with_file(
            with_file(base.clone(), "adr/1", "Cargo.toml", "c1"),
            "adr/1",
            "gone.md",
            "c",
        );
        let new = with_file(
            with_file(base, "adr/1", "Cargo.toml", "c2"),
            "adr/1",
            "new.md",
            "c",
        );
        let diff = diff_locks(&old, &new);
        assert_eq!(
            diff.files_reacked,
            vec![("adr/1".to_string(), "file:Cargo.toml".to_string())]
        );
        assert_eq!(
            diff.anchors_added,
            vec![("adr/1".to_string(), "file:new.md".to_string())]
        );
        assert_eq!(
            diff.anchors_removed,
            vec![("adr/1".to_string(), "file:gone.md".to_string())]
        );
        assert!(diff_locks(&new, &new).is_empty());
    }

    /// Version 1 hashes came from a different extractor. Comparing against them
    /// would report drift on every anchor, or worse, none.
    #[test]
    fn version_1_lock_is_reported_as_legacy_not_parsed() {
        let v1 = r#"{ "version": 1, "entries": { "a::sym:b": { "doc_id": "a", "target": "b", "sig_hash": "x", "body_hash": "y" } } }"#;
        assert_eq!(parse_lock(v1).unwrap(), LockState::Legacy);
    }

    #[test]
    fn corrupt_or_headerless_lock_is_an_error() {
        assert!(parse_lock(r#"{"doc":"inv/a","text":"t"}"#).is_err());
        assert!(parse_lock("{\"ply_lock\":2}\nnot json\n").is_err());
        assert!(parse_lock(r#"{"ply_lock":99}"#).is_err());
    }

    /// A typo or a hand edit in a rules name must not turn drift into a
    /// question, so a name that Ply could not have written is an error.
    #[test]
    fn a_malformed_rules_name_is_an_error() {
        for rules in [
            "", "rust", "rust-", "-1", "Rust-1", "a`b-1", "rust-x", "rust--1",
        ] {
            let raw = format!(
                "{{\"ply_lock\":4}}\n{{\"doc\":\"inv/a\",\"text\":\"t\",\"rules\":\"{rules}\"}}\n"
            );
            assert!(parse_lock(&raw).is_err(), "{rules}");
        }
    }

    /// The rules in a lock record are a promise that the same doc or file has
    /// the same hash in every build with that version. If this test fails,
    /// raise `DOC_VERSION` or `FILE_VERSION` in `rules.rs`, then record the
    /// new hash here.
    #[test]
    fn doc_and_file_hash_versions_rise_when_a_hash_changes() {
        let raw = "---\nid: inv/a\nkind: invariant\nstatus: active\nexport: true\nversion: \"1.0.0\"\nsupersedes: [inv/c, inv/b]\nsuperseded_by: inv/d\n---\n# A\n\nText  with\n[[sym:charge]].\n\n```ply-graph\nsymbols(path=\"src\")\n```\n\n<!-- ply:generated begin -->\nrows\n<!-- ply:generated end -->\n";
        let doc = crate::parser::parse_document_str(Path::new("docs/a.md"), raw).unwrap();
        assert_eq!(
            [
                (HashRules::doc().to_string(), doc_text_hash(&doc)),
                (
                    HashRules::file().to_string(),
                    file_content_hash(b"a: 1\r\nb:\t2\n")
                ),
            ],
            [
                ("doc-2".to_string(), "efdde53b01939def".to_string()),
                ("file-1".to_string(), "751845db6dbb17e2".to_string()),
            ]
        );
    }

    /// Flipping `export` or editing `version` changes what external consumers
    /// see from a binding contract, so `doc_text_hash` must reflect both.
    #[test]
    fn doc_text_hash_tracks_export_and_version_changes() {
        let parse = |extra: &str| {
            let raw = format!("---\nid: contract/pay\nkind: contract\n{extra}---\n# Pay\n");
            doc_text_hash(
                &crate::parser::parse_document_str(Path::new("docs/pay.md"), &raw).unwrap(),
            )
        };
        let base = parse("");
        let exported = parse("export: true\n");
        let v1 = parse("export: true\nversion: \"1.0.0\"\n");
        let v2 = parse("export: true\nversion: \"2.0.0\"\n");
        assert_ne!(base, exported);
        assert_ne!(exported, v1);
        assert_ne!(v1, v2);
    }

    /// After an upgrade, every record's hash can change at once. Listing those
    /// as drift that the author reviewed would be false, and leaving them out
    /// would hide a code change made in the same pull request. One record
    /// without a hash of its source text is enough to make the two uncertain.
    #[test]
    fn records_from_other_rules_are_rehashed_not_acknowledged() {
        let mut old = with_file(
            lock(
                &[("inv/a", "t1")],
                &[bind("inv/a", "sym:charge", "s1", "b1")],
            ),
            "inv/a",
            "a.yml",
            "c1",
        );
        let new = with_file(
            lock(
                &[("inv/a", "t2")],
                &[bind("inv/a", "sym:charge", "s2", "b2")],
            ),
            "inv/a",
            "a.yml",
            "c2",
        );
        let same_rules = diff_locks(&old, &new);
        assert!(same_rules.rehashed.is_empty());
        assert_eq!(same_rules.reacked.len(), 1);

        old.docs.values_mut().for_each(|r| r.rules = None);
        for record in old.binds.values_mut() {
            record.rules = rules("rust-0");
            record.src = None;
        }
        old.files.values_mut().for_each(|r| r.rules = None);
        let anchors: Vec<Option<String>> = diff_locks(&old, &new)
            .rehashed
            .into_iter()
            .map(|r| r.anchor)
            .collect();
        let expected = [None, Some("sym:charge"), Some("file:a.yml")];
        assert_eq!(anchors, expected.map(|a| a.map(str::to_string)));
        let diff = diff_locks(&old, &new);
        assert!(diff.reacked.is_empty() && diff.files_reacked.is_empty());
        assert!(diff.intent_changed.is_empty() && !diff.is_empty());

        // The anchor points at another symbol, which no hash decides.
        let mut moved = old.clone();
        moved
            .binds
            .values_mut()
            .for_each(|r| r.symbol = "billing::other".into());
        assert_eq!(
            diff_locks(&moved, &new).reacked[0]
                .retargeted_from
                .as_deref(),
            Some("billing::other")
        );

        // Only the rules' name changed, so nothing was acknowledged.
        let mut renamed = new.clone();
        renamed.binds.values_mut().for_each(|r| r.rules = None);
        assert!(diff_locks(&renamed, &new).is_empty());

        // Code that moved to another language changed, and Ply can say so.
        let mut ported = old.clone();
        ported
            .binds
            .values_mut()
            .for_each(|r| r.rules = rules("go-1"));
        assert_eq!(diff_locks(&ported, &new).reacked.len(), 1);
    }

    /// An upgrade rewrites every record. The author reviewed none of them, so
    /// a lock diff that calls them acknowledged, or asks a reviewer to look at
    /// each, hides the few that matter.
    #[test]
    fn records_with_unchanged_text_are_carried_over() {
        let new = lock(
            &[],
            &[
                bind("inv/a", "sym:charge", "s1", "b1"),
                bind("spec/b", "sym:refund", "s2", "b2"),
            ],
        );
        for written_by in ["rust-0", "rust-99"] {
            let mut old = new.clone();
            for record in old.binds.values_mut() {
                record.rules = rules(written_by);
                record.sig = format!("{} by other rules", record.sig);
                record.body = format!("{} by other rules", record.body);
            }
            let diff = diff_locks(&old, &new);
            assert_eq!(diff.carried_over, 2);
            assert!(diff.is_empty(), "nobody accepted anything: {diff:#?}");

            // A new name is news although the text is the same, and Ply knows
            // that the code didn't change with it.
            for record in old.binds.values_mut() {
                record.symbol = "billing::other".into();
            }
            let moved = diff_locks(&old, &new);
            assert_eq!((moved.carried_over, moved.reacked.len()), (0, 2));
            for r in &moved.reacked {
                assert!(!r.signature_changed && !r.body_changed && !r.text_changed);
                assert_eq!(r.retargeted_from.as_deref(), Some("billing::other"));
            }
        }
        assert_eq!(diff_locks(&new, &new).carried_over, 0);

        // Rules that change few hashes still change the line of every record
        // in the lock file, and the count has to explain all of them.
        let mut few = new.clone();
        for record in few.binds.values_mut() {
            record.rules = rules("rust-0");
        }
        few.binds.values_mut().next().unwrap().sig = "other".into();
        let diff = diff_locks(&few, &new);
        assert!(diff.is_empty());
        assert_eq!(diff.carried_over, 2);
    }

    /// The author ran `ply ack` on an anchor whose text isn't the acknowledged
    /// one. That's a decision that a reviewer has to see, and the hashes of two
    /// rules can't say whether it was the signature or the body.
    #[test]
    fn a_text_change_under_new_rules_is_listed_as_acknowledged() {
        let old_record = BindRecord {
            rules: rules("rust-0"),
            ..bind("inv/a", "sym:charge", "s1", "b1")
        };
        let new = lock(&[], &[bind("inv/a", "sym:charge", "s2", "b2")]);
        for symbol in ["billing::charge", "billing::other"] {
            let record = BindRecord {
                symbol: symbol.into(),
                ..old_record.clone()
            };
            let diff = diff_locks(&lock(&[], &[record]), &new);
            assert_eq!(diff.carried_over, 0);
            assert!(diff.rehashed.is_empty() && !diff.is_empty());
            let [r] = diff.reacked.as_slice() else {
                panic!("{diff:#?}");
            };
            assert!(r.text_changed && !r.signature_changed && !r.body_changed);
            assert_eq!(r.retargeted_from.is_some(), symbol == "billing::other");
        }

        // The same rules wrote both, so the hashes say which part changed, and
        // the text adds nothing.
        let same_rules = lock(&[], &[bind("inv/a", "sym:charge", "s1", "b2")]);
        let r = &diff_locks(&same_rules, &new).reacked[0];
        assert!(r.signature_changed && !r.body_changed && !r.text_changed);
        // The anchor points at another symbol with the same code.
        let mut moved = new.clone();
        moved.binds.values_mut().next().unwrap().symbol = "billing::other".into();
        let r = &diff_locks(&moved, &new).reacked[0];
        assert!(!r.signature_changed && !r.body_changed && !r.text_changed);
        // Equal hashes say the same thing under any rules, whatever the text.
        let formatted = BindRecord {
            src: Some("the same code, formatted".into()),
            rules: rules("rust-0"),
            ..bind("inv/a", "sym:charge", "s2", "b2")
        };
        assert_eq!(
            diff_locks(&lock(&[], std::slice::from_ref(&formatted)), &new),
            LockDiff::default()
        );
        // So a symbol that also moved still has identical code.
        let moved = BindRecord {
            symbol: "billing::other".into(),
            ..formatted
        };
        let r = &diff_locks(&lock(&[], &[moved]), &new).reacked[0];
        assert!(!r.signature_changed && !r.body_changed && !r.text_changed);
    }

    /// The lock diff is how a reviewer sees that a change acknowledged drift or
    /// edited binding text. Every such event must appear in it.
    #[test]
    fn diff_reports_reacks_intent_changes_and_removed_bindings() {
        let old = lock(
            &[("inv/a", "t1"), ("inv/gone", "t")],
            &[
                bind("inv/a", "sym:charge", "s1", "b1"),
                bind("inv/a", "sym:refund", "s", "b"),
                bind("inv/a", "sym:dropped", "s", "b"),
            ],
        );
        let new = lock(
            &[("inv/a", "t2"), ("inv/new", "t")],
            &[
                bind("inv/a", "sym:charge", "s1", "b2"),
                bind("inv/a", "sym:refund", "s", "b"),
                bind("inv/a", "sym:added", "s", "b"),
            ],
        );
        let diff = diff_locks(&old, &new);
        assert_eq!(diff.intent_changed, vec!["inv/a"]);
        assert_eq!(diff.binding_added, vec!["inv/new"]);
        assert_eq!(diff.binding_removed, vec!["inv/gone"]);
        assert_eq!(diff.reacked.len(), 1);
        assert_eq!(diff.reacked[0].anchor, "sym:charge");
        assert!(diff.reacked[0].body_changed && !diff.reacked[0].signature_changed);
        assert_eq!(
            diff.anchors_added,
            vec![("inv/a".to_string(), "sym:added".to_string())]
        );
        assert_eq!(
            diff.anchors_removed,
            vec![("inv/a".to_string(), "sym:dropped".to_string())]
        );
        assert!(diff_locks(&old, &old).is_empty());
    }

    /// Kind, status, and authority decide how much weight a binding doc's
    /// text carries. Changing one of them in the frontmatter, such as
    /// turning an active invariant into a draft or a contract, changes what
    /// the doc promises without touching its prose. If the hash skipped
    /// those fields, `ply check` would not report the edit as an intent
    /// change, and it would merge without human review.
    #[test]
    fn frontmatter_that_sets_a_docs_weight_is_part_of_its_text_hash() {
        use crate::parser::parse_document_str;

        let hash = |frontmatter: &str| {
            let raw = format!("---\nid: inv/a\n{frontmatter}---\n# A\n\nKeys are unique.\n");
            doc_text_hash(&parse_document_str(Path::new("docs/a.md"), &raw).unwrap())
        };
        let base = hash("kind: invariant\n");
        assert_eq!(base, hash("kind: invariant\nstatus: active\n"));
        assert_ne!(base, hash("kind: contract\n"), "kind");
        assert_ne!(base, hash("kind: invariant\nstatus: draft\n"), "status");
        assert_ne!(
            hash("kind: spec\nauthority: binding\n"),
            hash("kind: spec\nauthority: advisory\n"),
            "authority"
        );
    }

    /// When a re-ack moves an anchor to a different symbol, the doc now
    /// guards other code than before. The diff must name the old symbol so
    /// the PR report can say "moved from", or a reviewer would read the move
    /// as an ordinary edit to the same function.
    #[test]
    fn diff_records_the_old_symbol_when_a_reack_moves_an_anchor() {
        let old = lock(
            &[],
            &[
                bind("inv/a", "sym:charge", "s", "b1"),
                bind("inv/a", "sym:refund", "s", "b1"),
            ],
        );
        let moved = BindRecord {
            symbol: "payments::charge".into(),
            ..bind("inv/a", "sym:charge", "s", "b2")
        };
        let new = lock(&[], &[moved, bind("inv/a", "sym:refund", "s", "b2")]);
        let diff = diff_locks(&old, &new);
        let from: Vec<(&str, Option<&str>)> = diff
            .reacked
            .iter()
            .map(|r| (r.anchor.as_str(), r.retargeted_from.as_deref()))
            .collect();
        assert_eq!(
            from,
            vec![
                ("sym:charge", Some("billing::charge")),
                ("sym:refund", None)
            ]
        );
    }

    #[test]
    fn scoped_ack_clears_only_the_requested_doc_and_leaves_others_drifted() {
        use crate::config::PlyConfig;
        use crate::parser::parse_document_str;
        use crate::verify::verify;

        let doc_a = "---\nid: inv/a\nkind: invariant\n---\n# A\n\n[[sym:alpha]]\n";
        let doc_b = "---\nid: inv/b\nkind: invariant\n---\n# B\n\n[[sym:beta]]\n";
        let code_v1 = "pub fn alpha() -> u32 { 1 }\npub fn beta() -> u32 { 2 }\n";
        let code_v2 = "pub fn alpha() -> u32 { 10 }\npub fn beta() -> u32 { 20 }\n";

        let kg = KnowledgeGraph::from_documents(vec![
            parse_document_str(Path::new("docs/invariants/a.md"), doc_a).unwrap(),
            parse_document_str(Path::new("docs/invariants/b.md"), doc_b).unwrap(),
        ])
        .unwrap();
        let syms_v1 = SymbolIndex::from_sources(&[("src/lib.rs", code_v1)]).unwrap();
        let syms_v2 = SymbolIndex::from_sources(&[("src/lib.rs", code_v2)]).unwrap();
        let initial = LockState::Loaded(build_lock(Path::new("/nonexistent"), &kg, &syms_v1));

        let scoped = build_scoped_lock(
            Path::new("/nonexistent"),
            &kg,
            &syms_v2,
            &initial,
            &["inv/a".to_string()],
        )
        .unwrap();
        let report = verify(
            Path::new("/nonexistent"),
            &kg,
            &syms_v2,
            &LockState::Loaded(scoped),
            &PlyConfig::default(),
        );
        assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
        assert_eq!(report.diagnostics[0].code, "W_BODY_DRIFT");
        assert_eq!(report.diagnostics[0].doc.as_deref(), Some("inv/b"));
    }

    /// When an author drops a file anchor and runs `ply ack <doc>`, the old
    /// file record must go with it. If it stayed, `ply check` would keep
    /// reporting a stale lock entry that the scoped ack exists to clear.
    #[test]
    fn scoped_ack_drops_the_docs_old_file_records() {
        use crate::config::PlyConfig;
        use crate::parser::parse_document_str;
        use crate::verify::verify;

        let kg = KnowledgeGraph::from_documents(vec![parse_document_str(
            Path::new("docs/specs/a.md"),
            "---\nid: spec/a\nkind: spec\n---\n# A\n\nNo anchors any more.\n",
        )
        .unwrap()])
        .unwrap();
        let syms = SymbolIndex::from_sources(&[("src/lib.rs", "pub fn a() {}")]).unwrap();
        let previous = LockState::Loaded(with_file(lock(&[], &[]), "spec/a", "gone.sql", "c"));

        let next = build_scoped_lock(
            Path::new("/nonexistent"),
            &kg,
            &syms,
            &previous,
            &["spec/a".to_string()],
        )
        .unwrap();
        assert!(next.files.is_empty(), "{:?}", next.files);
        let report = verify(
            Path::new("/nonexistent"),
            &kg,
            &syms,
            &LockState::Loaded(next),
            &PlyConfig::default(),
        );
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    /// `ply check` skips the anchors of a superseded or deprecated doc, so
    /// the lock must not record them. A record that nothing checks would be
    /// reported as stale right after `ply ack`, and no ack could clear it.
    #[test]
    fn ack_records_no_anchors_for_retired_docs() {
        use crate::config::PlyConfig;
        use crate::parser::parse_document_str;
        use crate::verify::verify;

        let retired =
            "---\nid: inv/old\nkind: invariant\nstatus: superseded\n---\n# Old\n\n[[sym:alpha]]\n";
        let kg = KnowledgeGraph::from_documents(vec![parse_document_str(
            Path::new("docs/invariants/old.md"),
            retired,
        )
        .unwrap()])
        .unwrap();
        let syms = SymbolIndex::from_sources(&[("src/lib.rs", "pub fn alpha() {}")]).unwrap();

        let acked = build_lock(Path::new("/nonexistent"), &kg, &syms);
        assert!(acked.binds.is_empty(), "{:?}", acked.binds);
        assert!(acked.docs.contains_key("inv/old"));
        let report = verify(
            Path::new("/nonexistent"),
            &kg,
            &syms,
            &LockState::Loaded(acked),
            &PlyConfig::default(),
        );
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    #[test]
    fn scoped_ack_rejects_unknown_doc_id_without_writing_lock() {
        let kg = KnowledgeGraph::from_documents(Vec::new()).unwrap();
        let syms = SymbolIndex::from_sources(&[("src/lib.rs", "pub fn a() {}")]).unwrap();
        let initial = LockState::Loaded(lock(&[("inv/a", "t1")], &[]));
        let err = build_scoped_lock(
            Path::new("/nonexistent"),
            &kg,
            &syms,
            &initial,
            &["inv/missing".to_string()],
        )
        .unwrap_err();
        assert!(err.to_string().contains("unknown doc id `inv/missing`"));
    }

    #[test]
    fn scoped_ack_errors_on_missing_or_v1_lock() {
        use crate::parser::parse_document_str;

        let doc_a = "---\nid: inv/a\nkind: invariant\n---\n# A\n";
        let kg = KnowledgeGraph::from_documents(vec![parse_document_str(
            Path::new("docs/invariants/a.md"),
            doc_a,
        )
        .unwrap()])
        .unwrap();
        let syms = SymbolIndex::from_sources(&[("src/lib.rs", "pub fn a() {}")]).unwrap();

        let err_missing = build_scoped_lock(
            Path::new("/nonexistent"),
            &kg,
            &syms,
            &LockState::Missing,
            &["inv/a".to_string()],
        )
        .unwrap_err();
        assert!(err_missing
            .to_string()
            .contains("run `ply ack` without arguments"));

        let err_legacy = build_scoped_lock(
            Path::new("/nonexistent"),
            &kg,
            &syms,
            &LockState::Legacy,
            &["inv/a".to_string()],
        )
        .unwrap_err();
        assert!(err_legacy
            .to_string()
            .contains("run `ply ack` without arguments"));
    }

    #[test]
    fn scoped_ack_acknowledges_removed_binding_doc_without_touching_others() {
        use crate::parser::parse_document_str;

        let doc_a = "---\nid: inv/a\nkind: invariant\n---\n# A\n\n[[sym:alpha]]\n";
        let doc_b = "---\nid: inv/b\nkind: invariant\n---\n# B\n\n[[sym:beta]]\n";
        let code = "pub fn alpha() -> u32 { 1 }\npub fn beta() -> u32 { 2 }\n";
        let syms = SymbolIndex::from_sources(&[("src/lib.rs", code)]).unwrap();

        let kg_both = KnowledgeGraph::from_documents(vec![
            parse_document_str(Path::new("docs/invariants/a.md"), doc_a).unwrap(),
            parse_document_str(Path::new("docs/invariants/b.md"), doc_b).unwrap(),
        ])
        .unwrap();
        let initial = LockState::Loaded(build_lock(Path::new("/nonexistent"), &kg_both, &syms));

        // Remove `inv/b` from the graph, then scoped-ack `inv/b` only.
        let kg_a_only = KnowledgeGraph::from_documents(vec![parse_document_str(
            Path::new("docs/invariants/a.md"),
            doc_a,
        )
        .unwrap()])
        .unwrap();
        let next = build_scoped_lock(
            Path::new("/nonexistent"),
            &kg_a_only,
            &syms,
            &initial,
            &["inv/b".to_string()],
        )
        .unwrap();
        assert!(next.docs.contains_key("inv/a"));
        assert!(!next.docs.contains_key("inv/b"));
        assert!(!next.binds.keys().any(|(d, _)| d == "inv/b"));
    }

    /// Someone fixes the file by deleting the lines that the error names. A
    /// line that it leaves out stays in the lock as the only record, and then
    /// passes for the acknowledged one.
    #[test]
    fn the_error_names_every_line_and_counts_the_other_keys() {
        let bind = |body: &str| {
            format!(r#"{{"bind":"inv/a","anchor":"sym:f","symbol":"f","sig":"s","body":"{body}"}}"#)
        };
        let doc = |id: &str| format!(r#"{{"doc":"{id}","text":"t"}}"#);
        let mut lines = vec![r#"{"ply_lock":5}"#.to_string()];
        lines.extend([bind("1"), bind("2"), doc("inv/a"), bind("3"), doc("inv/a")]);
        let error = |lines: &[String]| parse_lock(&lines.join("\n")).unwrap_err().to_string();

        let two_keys = error(&lines);
        assert!(
            two_keys.starts_with("lines 2, 3, and 5 hold records for anchor `sym:f`"),
            "{two_keys}"
        );
        assert!(
            two_keys.ends_with("; 1 other key also has more than one record"),
            "{two_keys}"
        );

        lines.extend([doc("inv/b"), doc("inv/b")]);
        let three_keys = error(&lines);
        assert!(
            three_keys.ends_with("; 2 other keys also have more than one record"),
            "{three_keys}"
        );
    }
}
