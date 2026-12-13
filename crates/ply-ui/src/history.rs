//! Finds the acknowledged version of a drifted anchor in git history.
//!
//! The lock records hashes, not text. To show what changed since someone
//! acknowledged an anchor, Ply walks back through the commits that changed
//! the anchored file and stops at the first version that the lock record
//! describes: its source text has the recorded hash, or its signature and body
//! do. A match is exact by construction: the text that Ply shows is text that
//! hashes to what the lock holds. When no version within the search
//! depth matches, Ply says so instead of guessing.

use std::path::Path;
use std::process::Command;

use ply_ast::{Resolution, SymbolIndex};
use ply_core::lock::resolve_anchor;
use ply_core::{file_content_hash, Anchor, BindRecord, FileRecord};

/// The outcome of a search for the acknowledged version.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AckSearch {
    Found(AckedVersion),
    /// No version among the `searched` most recent changes to the file has
    /// the acknowledged hashes.
    NotFound {
        searched: usize,
    },
    /// Git history could not be read, with the reason.
    NoHistory(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckedVersion {
    /// The newest commit whose version hashes to the lock record.
    pub commit: String,
    /// The file's repo-relative path at that commit.
    pub path: String,
    /// 1-based first line of `text` in that version of the file.
    pub start_line: usize,
    /// The symbol's source, or the whole file for a file anchor.
    pub text: String,
}

/// Searches the last `depth` commits that changed `rel` for the version of
/// the symbol that `record` acknowledged.
///
/// A symbol is matched first by the fully qualified name in the lock record,
/// then by resolving `anchor` in that version of the file.
///
/// The hash of the source text finds the version whichever rules wrote the
/// record. It isn't enough alone: after `ply ack`, someone can format the code
/// before the commit, and then git never holds the text that was acknowledged.
pub fn find_acknowledged_symbol(
    root: &Path,
    rel: &str,
    anchor: &Anchor,
    record: &BindRecord,
    depth: usize,
) -> AckSearch {
    search(root, rel, depth, |path, bytes| {
        let text = String::from_utf8(bytes).ok()?;
        let index = SymbolIndex::index_single_source(root, Path::new(path), &text).ok()?;
        let by_name = index.symbols().iter().find(|s| s.fqn == record.symbol);
        let symbol = match by_name {
            Some(symbol) => symbol,
            None => match resolve_anchor(&index, anchor) {
                Resolution::Unique(symbol) => symbol,
                _ => return None,
            },
        };
        let same_text = record.src.as_ref() == Some(&symbol.text_hash);
        if !same_text && (&symbol.sig_hash, &symbol.body_hash) != (&record.sig, &record.body) {
            return None;
        }
        Some((
            symbol.start_line,
            slice_lines(&text, symbol.start_line, symbol.end_line),
        ))
    })
}

/// Searches the last `depth` commits that changed `rel` for the content that
/// `record` acknowledged.
pub fn find_acknowledged_file(
    root: &Path,
    rel: &str,
    record: &FileRecord,
    depth: usize,
) -> AckSearch {
    search(root, rel, depth, |_, bytes| {
        if file_content_hash(&bytes) != record.content {
            return None;
        }
        Some((1, String::from_utf8(bytes).ok()?))
    })
}

fn search(
    root: &Path,
    rel: &str,
    depth: usize,
    mut matches: impl FnMut(&str, Vec<u8>) -> Option<(usize, String)>,
) -> AckSearch {
    let versions = match file_versions(root, rel, depth) {
        Ok(versions) => versions,
        Err(reason) => return AckSearch::NoHistory(reason),
    };
    let searched = versions.len();
    for (commit, path) in versions {
        let Some(bytes) = git_show(root, &commit, &path) else {
            continue;
        };
        if let Some((start_line, text)) = matches(&path, bytes) {
            return AckSearch::Found(AckedVersion {
                commit,
                path,
                start_line,
                text,
            });
        }
    }
    AckSearch::NotFound { searched }
}

fn git_command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// The commits that changed `rel`, newest first, each with the file's path at
/// that commit. `--follow` tracks a file across renames.
///
/// The path is passed as a `:(literal)` pathspec. Git otherwise reads `[`,
/// `*`, and `?` in a pathspec as a pattern, so `app/[id]/page.tsx`, a common
/// route folder name, would also match `app/i/page.tsx`. The commits of the
/// other file would then use up the search depth, and the acknowledged
/// version would be reported as not found.
fn file_versions(root: &Path, rel: &str, depth: usize) -> Result<Vec<(String, String)>, String> {
    let out = git_command(root)
        .args([
            "-c",
            "core.quotePath=false",
            "log",
            "--follow",
            "--relative",
            "--format=%H",
            "--name-only",
        ])
        .arg(format!("-n{depth}"))
        .arg("--")
        .arg(format!(":(literal){rel}"))
        .output()
        .map_err(|err| format!("git could not run: {err}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("git log failed: {}", stderr.trim()));
    }
    let mut versions = Vec::new();
    let mut commit: Option<String> = None;
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if is_commit_id(line) && commit.is_none() {
            commit = Some(line.to_string());
        } else if let Some(sha) = commit.take() {
            versions.push((sha, line.to_string()));
        }
    }
    Ok(versions)
}

fn is_commit_id(line: &str) -> bool {
    matches!(line.len(), 40 | 64) && line.bytes().all(|b| b.is_ascii_hexdigit())
}

fn git_show(root: &Path, commit: &str, path: &str) -> Option<Vec<u8>> {
    if !is_commit_id(commit) {
        return None;
    }
    let out = git_command(root)
        .args(["show", "--end-of-options"])
        .arg(format!("{commit}:./{path}"))
        .output()
        .ok()?;
    out.status.success().then_some(out.stdout)
}

/// The commit at `HEAD`, if `root` is in a git repository.
pub fn head_commit(root: &Path) -> Option<String> {
    let out = git_command(root)
        .args(["rev-parse", "--verify", "--quiet", "HEAD"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let sha = String::from_utf8_lossy(&out.stdout).trim().to_string();
    (!sha.is_empty()).then_some(sha)
}

/// Lines `start..=end` (1-based) of `src`.
pub(crate) fn slice_lines(src: &str, start: usize, end: usize) -> String {
    src.lines()
        .skip(start.saturating_sub(1))
        .take(end.saturating_sub(start) + 1)
        .collect::<Vec<_>>()
        .join("\n")
}
