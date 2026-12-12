//! Which changed files Ply tracks: the ones that hold something the lock
//! records.
//!
//! The pull request report says how many there are, because a report with no
//! finding reads the same whether Ply compared every changed file or none.
//! What counts comes from the lock and not from the anchors, because an anchor
//! can resolve and still compare nothing. `ply check` never reads the contents
//! of a directory that an anchor names, and an unlocked doc has no records. The
//! `coverage` view counts both, because it shows which docs cite a file.

use std::collections::BTreeSet;
use std::path::{Component, Path, PathBuf};

use anyhow::Result;
use ply_ast::{is_skipped_dir_name, lang, path_matches, Resolution, SymbolIndex};
use serde::Serialize;

use crate::config::PlyConfig;
use crate::graph::KnowledgeGraph;
use crate::lock::{anchor_key, build_lock, resolve_anchor, Lock};
use crate::model::Anchor;
use crate::parser::{parse_anchor_token, parse_document_str};

/// How many files a change touches, and how many of them Ply tracks.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ChangedFiles {
    pub total: usize,
    pub tracked: usize,
}

/// `path` with `/` between its parts and no `.` parts, so that a path from an
/// anchor, a config file, the index, or git compares equal to the others.
fn rel_key(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    Path::new(&path)
        .components()
        .filter_map(|c| match c {
            Component::Normal(part) => Some(part.to_string_lossy()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("/")
}

/// The files of the working tree that hold something `ply ack` records: the
/// text of a binding doc, a symbol that an anchor names, or the content of a
/// file that an anchor names. Paths are relative to `repo_root`.
pub fn tracked_files(
    repo_root: &Path,
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
) -> BTreeSet<String> {
    let lock = build_lock(repo_root, kg, syms);
    let mut files: Vec<PathBuf> = Vec::new();
    for doc in kg.docs.values() {
        if lock.docs.contains_key(&doc.id) {
            files.push(doc.path.clone());
        }
        for anchor in &doc.anchors {
            let Some(key) = anchor_key(anchor).map(|key| (doc.id.clone(), key)) else {
                continue;
            };
            if lock.files.contains_key(&key) {
                files.push(PathBuf::from(&anchor.target));
            } else if lock.binds.contains_key(&key) {
                if let Resolution::Unique(sym) = resolve_anchor(syms, anchor) {
                    files.push(sym.file.clone());
                }
            }
        }
    }

    let mut out: BTreeSet<String> = files.iter().map(|f| rel_key(f)).collect();
    // The lock records the text behind a symbolic link, so the file that the
    // link leads to is tracked too.
    if let Ok(root) = repo_root.canonicalize() {
        let targets: Vec<String> = out
            .iter()
            .filter_map(|f| root.join(f).canonicalize().ok())
            .filter_map(|f| f.strip_prefix(&root).map(rel_key).ok())
            .collect();
        out.extend(targets);
    }
    out
}

/// What a lock from an earlier commit records. It answers for a file that the
/// working tree no longer has, or that no longer holds what was recorded.
pub struct EarlierLock<'a> {
    repo_root: &'a Path,
    lock: &'a Lock,
    doc_roots: Vec<String>,
    code_roots: Vec<String>,
    files: BTreeSet<String>,
    symbols: Vec<Anchor>,
}

impl<'a> EarlierLock<'a> {
    /// `cfg` holds the settings of the commit that `lock` comes from.
    pub fn new(repo_root: &'a Path, cfg: &PlyConfig, lock: &'a Lock) -> Self {
        let anchor = |key: &String| parse_anchor_token(key, 0, None);
        Self {
            repo_root,
            lock,
            doc_roots: cfg.doc_roots(repo_root),
            code_roots: cfg.project.code.clone(),
            files: lock
                .files
                .values()
                .filter_map(|r| anchor(&r.anchor))
                .map(|a| rel_key(Path::new(&a.target)))
                .collect(),
            symbols: (lock.binds.values())
                .filter_map(|r| anchor(&r.anchor))
                .collect(),
        }
    }

    /// Whether the lock records something in the file at `path`. `read` gives
    /// the file's text at that commit, or `None` when the file isn't text. It
    /// runs only when the path alone doesn't answer the question.
    ///
    /// # Errors
    ///
    /// Returns the error from `read`.
    pub fn tracks(
        &self,
        path: &str,
        read: impl FnOnce() -> Result<Option<String>>,
    ) -> Result<bool> {
        if self.files.contains(path) {
            return Ok(true);
        }
        let file = Path::new(path);
        let ext = file.extension().and_then(|e| e.to_str()).unwrap_or("");
        let doc = ext == "md"
            && !self.lock.docs.is_empty()
            && self.doc_roots.iter().any(|root| path_matches(file, root));
        let code = !self.symbols.is_empty()
            && lang::for_extension(ext).is_some()
            && self.code_roots.iter().any(|root| is_indexed(path, root));
        if !doc && !code {
            return Ok(false);
        }
        let Some(text) = read()? else {
            return Ok(false);
        };
        if doc {
            return Ok(parse_document_str(file, &text)
                .is_ok_and(|doc| self.lock.docs.contains_key(&doc.id)));
        }
        // A locked anchor resolved to one symbol in the whole index, so the
        // file that holds a match is the file that it resolved to. The symbol's
        // full name isn't compared, because it starts with the name of a crate
        // whose manifest might be gone too.
        let Ok(index) = SymbolIndex::index_single_source(self.repo_root, file, &text) else {
            return Ok(false);
        };
        Ok(self
            .symbols
            .iter()
            .any(|anchor| matches!(resolve_anchor(&index, anchor), Resolution::Unique(_))))
    }
}

/// Whether the index reads `path` through the code root `root`: the root
/// contains it, and no folder between the two is one that the index skips.
fn is_indexed(path: &str, root: &str) -> bool {
    if !path_matches(Path::new(path), root) {
        return false;
    }
    let root = rel_key(Path::new(root));
    let inside = path.strip_prefix(&root).unwrap_or(path);
    let folders = inside.rsplit_once('/').map_or("", |(folders, _)| folders);
    !folders.split('/').any(is_skipped_dir_name)
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    struct TempRepo(PathBuf);

    impl TempRepo {
        fn new(name: &str, files: &[(&str, &str)]) -> Self {
            let root = std::env::temp_dir().join(format!("ply-core-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            for (rel, text) in files {
                let path = root.join(rel);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, text).unwrap();
            }
            Self(root)
        }

        fn tracked(&self) -> Vec<String> {
            let cfg = PlyConfig::load_or_default(&self.0).unwrap();
            let kg = KnowledgeGraph::build_from_repo(&self.0, &cfg).unwrap();
            let syms = SymbolIndex::build_from_repo(&self.0, &cfg.project.code).unwrap();
            tracked_files(&self.0, &kg, &syms).into_iter().collect()
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    const CONFIG: &str = "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\", \"api\", \"db\"]\n\n[[sources.rules]]\npath = \"docs/drafts/**\"\nlock = false\n";

    /// "Tracked" has to mean that a change in the file can become a finding.
    /// Each file here is named for the one doc that cites it, so a wrong entry
    /// says which rule of the lock was lost.
    #[test]
    fn a_file_is_tracked_when_the_lock_records_something_in_it() {
        let repo = TempRepo::new(
            "tracked-kinds",
            &[
                ("ply.toml", CONFIG),
                ("src/by_sym.rs", "pub fn by_sym() {}\n"),
                (
                    "src/by_test.rs",
                    "#[cfg(test)]\nmod tests {\n    #[test]\n    fn by_test() {}\n}\n",
                ),
                (
                    "api/by_proto.proto",
                    "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { int64 id = 1; }\n",
                ),
                ("db/by_table.sql", "CREATE TABLE invoices (id int);\n"),
                ("scripts/by_path.sh", "echo\n"),
                (
                    "docs/cites.md",
                    "# Cites\n\n[[sym:by_sym]], [[test:by_test]], [[proto:billing.v1.Invoice]], [[table:invoices]], [[file:./scripts//by_path.sh]].\n",
                ),
                (
                    "docs/rule.md",
                    "---\nkind: invariant\n---\n# A binding doc without anchors\n",
                ),
                // None of the following is compared with the lock.
                ("src/uncited.rs", "pub fn uncited() {}\n"),
                ("src/by_retired.rs", "pub fn by_retired() {}\n"),
                (
                    "docs/retired.md",
                    "---\nstatus: superseded\n---\n# Retired\n\n[[sym:by_retired]]\n",
                ),
                ("src/by_draft.rs", "pub fn by_draft() {}\n"),
                ("docs/drafts/draft.md", "# Draft\n\n[[sym:by_draft]]\n"),
                ("src/twice.rs", "pub fn twice() {}\n"),
                ("src/twice_again.rs", "pub fn twice() {}\n"),
                ("docs/unclear.md", "# Unclear\n\n[[sym:twice]]\n"),
                ("folder/inside.sh", "echo\n"),
                ("docs/folder.md", "# Folder\n\n[[file:folder]]\n"),
            ],
        );
        assert_eq!(
            repo.tracked(),
            [
                "api/by_proto.proto",
                "db/by_table.sql",
                "docs/rule.md",
                "scripts/by_path.sh",
                "src/by_sym.rs",
                "src/by_test.rs",
            ]
        );
    }

    /// The lock records the content behind a link, so an edit to the file that
    /// the link leads to is a finding, and so is pointing the link elsewhere.
    #[cfg(unix)]
    #[test]
    fn a_linked_file_is_tracked_with_the_link() {
        let repo = TempRepo::new(
            "tracked-link",
            &[
                ("scripts/real.sh", "echo\n"),
                ("docs/a.md", "# A\n\n[[file:scripts/link.sh]]\n"),
            ],
        );
        std::os::unix::fs::symlink("real.sh", repo.0.join("scripts/link.sh")).unwrap();
        assert_eq!(repo.tracked(), ["scripts/link.sh", "scripts/real.sh"]);
    }

    /// Reading a file at the base starts a `git` process, so a large change
    /// must not read the files whose path already settles the question.
    #[test]
    fn an_earlier_lock_reads_only_files_that_could_hold_a_record() {
        let bind = r#"{"ply_lock":5}
{"doc":"docs/rule","text":"0"}
{"bind":"docs/a","anchor":"sym:charge","symbol":"charge","sig":"0","body":"0"}
{"bind":"docs/a","anchor":"file:./scripts/run.sh","content":"0"}
"#;
        let crate::lock::LockState::Loaded(lock) = crate::lock::parse_lock(bind).unwrap() else {
            panic!("the lock didn't load");
        };
        let repo = TempRepo::new("tracked-earlier", &[]);
        let cfg = PlyConfig::parse(CONFIG).unwrap();
        let earlier = EarlierLock::new(&repo.0, &cfg, &lock);
        let unread = |path: &str| {
            earlier
                .tracks(path, || panic!("read {path}"))
                .expect("a path that isn't read can't fail")
        };
        assert!(unread("scripts/run.sh"));
        assert!(!unread("scripts/charge.rs"), "outside the code roots");
        assert!(!unread("src/vendor/charge.rs"), "the index skips vendor");
        assert!(!unread("src/charge.txt"), "no adapter reads it");
        assert!(!unread("notes/rule.md"), "outside the doc roots");

        let with = |path: &str, text: &str| {
            let text = text.to_string();
            earlier.tracks(path, || Ok(Some(text))).unwrap()
        };
        assert!(with("src/pay.rs", "pub fn charge() {}\n"));
        assert!(!with("src/pay.rs", "pub fn refund() {}\n"));
        assert!(with("docs/rule.md", "# Rule\n"));
        assert!(!with("docs/a.md", "# An advisory doc\n"));
        assert!(earlier
            .tracks("src/pay.rs", || anyhow::bail!("gone"))
            .is_err());
    }
}
