//! A cheap fingerprint of everything a snapshot reads.
//!
//! The page polls it every 2 seconds and reloads the snapshot when it
//! changes. It hashes the path, size, and modification time of each Markdown
//! file under the doc roots, each indexed source file under the code roots,
//! `ply.toml`, the lock, and `.ply/links.toml`, plus the commit at `HEAD`. It
//! reads no file contents, so a poll stays cheap in a large repository.

use std::path::Path;

use ply_ast::is_skipped_dir_name;
use ply_core::{PlyConfig, LINKS_PATH, LOCK_PATH};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

use crate::history::head_commit;

/// The fingerprint of the repository at `root`, as a hex string.
pub fn fingerprint(root: &Path) -> String {
    let mut entries: Vec<String> = Vec::new();
    // The check that the snapshot shows reads the links file, and reports an
    // entry in it that matches nothing.
    for rel in ["ply.toml", LOCK_PATH, LINKS_PATH] {
        entries.push(entry(root, rel));
    }
    // A commit changes no working file, but the snapshot shows `HEAD` and
    // finds acknowledged versions in history.
    entries.push(format!("HEAD {}", head_commit(root).unwrap_or_default()));
    // An unreadable `ply.toml` still fingerprints: its own entry changes when
    // someone fixes it, and the defaults stand in for the roots until then.
    let cfg = PlyConfig::load_or_default(root).unwrap_or_default();
    for doc_root in &cfg.doc_roots(root) {
        walk(
            root,
            doc_root,
            &mut entries,
            |name| name == ".git",
            |ext| ext == "md",
        );
    }
    for code_root in &cfg.project.code {
        walk(root, code_root, &mut entries, is_skipped_dir_name, |ext| {
            ply_ast::lang::for_extension(ext).is_some()
        });
    }
    entries.sort();
    entries.dedup();
    let mut hasher = Sha256::new();
    for e in &entries {
        hasher.update(e.as_bytes());
        hasher.update(b"\n");
    }
    hex::encode(&hasher.finalize()[..16])
}

fn walk(
    root: &Path,
    sub: &str,
    entries: &mut Vec<String>,
    skip_dir: impl Fn(&str) -> bool,
    keep_ext: impl Fn(&str) -> bool,
) {
    let base = root.join(sub);
    for item in WalkDir::new(&base)
        .into_iter()
        .filter_entry(|e| {
            e.depth() == 0 || !e.file_type().is_dir() || !skip_dir(&e.file_name().to_string_lossy())
        })
        .filter_map(Result::ok)
    {
        if !item.file_type().is_file() {
            continue;
        }
        let path = item.path();
        let keep = path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(&keep_ext);
        if !keep {
            continue;
        }
        if let Ok(rel) = path.strip_prefix(root) {
            entries.push(entry(root, &rel.to_string_lossy()));
        }
    }
}

/// `path size mtime`, or `path -` for a file that does not exist.
fn entry(root: &Path, rel: &str) -> String {
    match std::fs::metadata(root.join(rel)) {
        Ok(meta) => {
            let mtime = meta
                .modified()
                .ok()
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |d| d.as_nanos());
            format!("{rel} {} {mtime}", meta.len())
        }
        Err(_) => format!("{rel} -"),
    }
}
