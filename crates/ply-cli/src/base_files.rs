//! Reads files as they were at the base commit of `ply diff`.
//!
//! A pull request report reads the base text of each changed doc, each
//! changed file that the lock may track, and each file that drift evidence
//! compares. Starting `git show` for each of them cost one process per file,
//! and the evidence for a symbol that moved parsed every changed file again
//! for each anchor. [`BaseReader`] shares one `git cat-file --batch` process.
//! Within drift evidence, [`BaseSources`] reads each path once and indexes
//! its text at most once. Tracking and doc comparisons can read it again.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use anyhow::Result;
use ply_ast::SymbolIndex;

use super::{decode_utf8_text, git_command, git_show_file, BaseFile};

/// Reads repository-relative files as they were at one commit.
///
/// The batch handles ordinary blobs and missing paths. Use `git show` for
/// other objects, paths with line breaks, non-ASCII paths on macOS and
/// reads that the batch cannot complete.
pub(crate) struct BaseReader<'a> {
    root: &'a Path,
    commit: &'a str,
    batch: Option<Batch>,
    /// Set when the batch couldn't start or stopped answering.
    broken: bool,
    /// How many file reads reached the reader.
    #[cfg(test)]
    reads: usize,
    /// How many reads fell back to `git show`.
    #[cfg(test)]
    shown: usize,
    /// How many batches started.
    #[cfg(test)]
    started: usize,
}

impl<'a> BaseReader<'a> {
    pub(crate) fn new(root: &'a Path, commit: &'a str) -> Self {
        Self {
            root,
            commit,
            batch: None,
            broken: false,
            #[cfg(test)]
            reads: 0,
            #[cfg(test)]
            shown: 0,
            #[cfg(test)]
            started: 0,
        }
    }

    pub(crate) fn root(&self) -> &'a Path {
        self.root
    }

    /// The file at `rel_path` as it was at the commit.
    ///
    /// # Errors
    ///
    /// Returns an error when git can't run.
    pub(crate) fn read(&mut self, rel_path: &str) -> Result<BaseFile> {
        #[cfg(test)]
        {
            self.reads += 1;
        }
        let normalized = rel_path.replace('\\', "/");
        // The batch reads one name per line, and git drops a carriage return
        // at the end of one. On macOS, git can precompose Unicode in
        // command-line arguments but leaves batch input unchanged.
        let needs_argv = cfg!(target_os = "macos") && !normalized.is_ascii();
        if !self.broken && !needs_argv && !normalized.contains(['\n', '\r']) {
            let name = format!("{}:./{normalized}", self.commit);
            if let Some(answer) = self.ask(&name) {
                return Ok(answer);
            }
        }
        #[cfg(test)]
        {
            self.shown += 1;
        }
        git_show_file(self.root, self.commit, &normalized)
    }

    /// The batch's answer, or `None` when `git show` has to answer.
    fn ask(&mut self, name: &str) -> Option<BaseFile> {
        if self.batch.is_none() {
            self.batch = Batch::start(self.root);
            self.broken = self.batch.is_none();
            #[cfg(test)]
            {
                self.started += 1;
            }
        }
        let answer = self.batch.as_mut()?.ask(name);
        match answer {
            Ok(Answer::Blob(bytes)) => Some(match decode_utf8_text(bytes) {
                Some(text) => BaseFile::Text(text),
                None => BaseFile::Binary,
            }),
            Ok(Answer::Missing) => Some(BaseFile::Missing),
            Ok(Answer::Other) => None,
            Err(_) => {
                self.batch = None;
                self.broken = true;
                None
            }
        }
    }
}

/// A running `git cat-file --batch`.
struct Batch {
    child: Child,
    input: ChildStdin,
    output: BufReader<ChildStdout>,
}

enum Answer {
    Blob(Vec<u8>),
    /// The commit holds no file at the path, or git can't read its object.
    /// `git show` fails on both.
    Missing,
    /// An object that isn't a blob, such as a folder's tree.
    Other,
}

impl Batch {
    fn start(root: &Path) -> Option<Self> {
        let mut child = git_command(root)
            .args(["cat-file", "--batch"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let (Some(input), Some(output)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return None;
        };
        Some(Self {
            child,
            input,
            output: BufReader::new(output),
        })
    }

    /// Git answers each name with `<oid> <type> <size>`, the object, and a
    /// line break, or with `<name> missing`.
    fn ask(&mut self, name: &str) -> io::Result<Answer> {
        writeln!(self.input, "{name}")?;
        self.input.flush()?;
        let mut header = String::new();
        if self.output.read_line(&mut header)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        let header = header
            .strip_suffix('\n')
            .ok_or(io::ErrorKind::InvalidData)?;
        if header.strip_suffix(" missing") == Some(name) {
            return Ok(Answer::Missing);
        }
        let fields: Vec<&str> = header.split(' ').collect();
        let &[_, kind, size] = fields.as_slice() else {
            return Err(io::ErrorKind::InvalidData.into());
        };
        let size: usize = size.parse().map_err(|_| io::ErrorKind::InvalidData)?;
        let mut object = vec![0; size + 1];
        self.output.read_exact(&mut object)?;
        if object.pop() != Some(b'\n') {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(if kind == "blob" {
            Answer::Blob(object)
        } else {
            Answer::Other
        })
    }
}

impl Drop for Batch {
    fn drop(&mut self) {
        // A batch that stopped mid-answer can be blocked on a full pipe, so
        // it is stopped rather than waited for.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// The base files that drift evidence compares, each read and parsed at most
/// once, however many anchors look in it.
pub(crate) struct BaseSources<'r, 'a> {
    reader: &'r mut BaseReader<'a>,
    texts: HashMap<String, BaseFile>,
    symbols: HashMap<String, Option<SymbolIndex>>,
    /// How many files were parsed.
    #[cfg(test)]
    parses: usize,
}

impl<'r, 'a> BaseSources<'r, 'a> {
    pub(crate) fn new(reader: &'r mut BaseReader<'a>) -> Self {
        Self {
            reader,
            texts: HashMap::new(),
            symbols: HashMap::new(),
            #[cfg(test)]
            parses: 0,
        }
    }

    pub(crate) fn root(&self) -> &'a Path {
        self.reader.root()
    }

    /// The file at `rel_path` as it was at the base.
    ///
    /// # Errors
    ///
    /// Returns an error when git can't run.
    pub(crate) fn text(&mut self, rel_path: &str) -> Result<&BaseFile> {
        if !self.texts.contains_key(rel_path) {
            let file = self.reader.read(rel_path)?;
            self.texts.insert(rel_path.to_string(), file);
        }
        Ok(&self.texts[rel_path])
    }

    /// The text of the file at `rel_path` and its symbols, as they were at
    /// the base, or `None` when the base has no such text file or Ply can't
    /// index it.
    ///
    /// # Errors
    ///
    /// Returns an error when git can't run.
    pub(crate) fn symbols(&mut self, rel_path: &str) -> Result<Option<(&str, &SymbolIndex)>> {
        if !self.symbols.contains_key(rel_path) {
            let root = self.reader.root();
            let index = match self.text(rel_path)? {
                BaseFile::Text(src) => {
                    let parsed = SymbolIndex::index_single_source(root, Path::new(rel_path), src);
                    #[cfg(test)]
                    {
                        self.parses += 1;
                    }
                    parsed.ok()
                }
                BaseFile::Missing | BaseFile::Binary => None,
            };
            self.symbols.insert(rel_path.to_string(), index);
        }
        match (self.texts.get(rel_path), self.symbols.get(rel_path)) {
            (Some(BaseFile::Text(src)), Some(Some(index))) => Ok(Some((src, index))),
            _ => Ok(None),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::process::Command;

    use super::*;

    fn git(root: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {args:?} failed: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8(out.stdout).unwrap()
    }

    /// A repository whose Ply root is the subfolder `app`, with one commit.
    fn repo(name: &str, files: &[(&str, &[u8])]) -> std::path::PathBuf {
        let top =
            std::env::temp_dir().join(format!("ply-base-files-{name}-{}", std::process::id()));
        if top.exists() {
            fs::remove_dir_all(&top).unwrap();
        }
        for (path, bytes) in files {
            let path = top.join(path);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, bytes).unwrap();
        }
        git(&top, &["init", "-q", "-b", "main"]);
        git(&top, &["config", "user.email", "test@example.com"]);
        git(&top, &["config", "user.name", "Test"]);
        top
    }

    fn commit(top: &Path) -> String {
        git(top, &["add", "-A"]);
        git(top, &["commit", "-q", "-m", "base"]);
        git(top, &["rev-parse", "HEAD"]).trim().to_string()
    }

    /// Replacing `git show` must not change what the report reads: the same
    /// text, the same binary and missing answers, paths resolved against a
    /// Ply root below the top of the repository, and an object that git can't
    /// read still read as missing, so the report fails closed on it. One
    /// process answers every blob, and only the answers that the batch can't
    /// give start `git show`.
    #[test]
    fn a_batch_read_answers_what_git_show_answers() {
        let top = repo(
            "answers",
            &[
                ("app/lib.rs", b"pub fn charge() {}\n"),
                ("app/nested/deep.rs", b"pub fn deep() {}\r\n"),
                ("app/with space.rs", b"pub fn spaced() {}\n"),
                ("app/blob.bin", b"\xff\xfe\x00\x01"),
                ("app/latin1.txt", b"caf\xe9\n"),
                ("app/empty.md", b""),
                ("app/gone.rs", b"pub fn gone() {}\n"),
                ("app/line\nbreak.rs", b"pub fn broken() {}\n"),
                ("app/end", b"different file if Git strips the CR"),
                ("app/end\r", b"trailing CR"),
                ("outside.rs", b"pub fn outside() {}\n"),
            ],
        );
        #[cfg(unix)]
        std::os::unix::fs::symlink("lib.rs", top.join("app/link.rs")).unwrap();
        let sha = commit(&top);
        let gone = git(&top, &["rev-parse", "HEAD:app/gone.rs"]);
        let (dir, file) = gone.trim().split_at(2);
        fs::remove_file(top.join(".git/objects").join(dir).join(file)).unwrap();

        let root = top.join("app");
        let mut paths = vec![
            "lib.rs",
            "nested/deep.rs",
            "nested\\deep.rs",
            "with space.rs",
            "blob.bin",
            "latin1.txt",
            "empty.md",
            "gone.rs",
            "never-was.rs",
            "../outside.rs",
            "nested",
            "line\nbreak.rs",
            "end\r",
        ];
        if cfg!(unix) {
            paths.push("link.rs");
        }
        let mut reader = BaseReader::new(&root, &sha);
        let read: Vec<BaseFile> = paths.iter().map(|p| reader.read(p).unwrap()).collect();
        let shown: Vec<BaseFile> = paths
            .iter()
            .map(|p| git_show_file(&root, &sha, p).unwrap())
            .collect();
        let (fallbacks, started) = (reader.shown, reader.started);
        drop(reader);
        fs::remove_dir_all(&top).unwrap();

        assert_eq!(read.len(), 13 + usize::from(cfg!(unix)));
        assert_eq!(shown.len(), read.len());
        for ((path, read), shown) in paths.iter().zip(&read).zip(&shown) {
            assert_eq!(read, shown, "{path:?}");
        }
        assert_eq!(read[0], BaseFile::Text("pub fn charge() {}\n".to_string()));
        assert_eq!(read[4], BaseFile::Binary);
        assert_eq!(read[7], BaseFile::Missing, "an unreadable object");
        assert_eq!(read[8], BaseFile::Missing, "a path that never existed");
        assert_eq!(started, 1, "one process answers every read");
        // The folder and both names with line breaks.
        assert_eq!(fallbacks, 3);
    }

    /// A failed batch must not make this file or the next one look absent.
    #[test]
    fn a_stopped_batch_falls_back_without_losing_later_files() {
        let top = repo("stopped", &[("app/a", b"first"), ("app/b", b"second")]);
        let sha = commit(&top);
        let root = top.join("app");
        let mut reader = BaseReader::new(&root, &sha);
        let first = reader.read("a").unwrap();
        let child = &mut reader.batch.as_mut().unwrap().child;
        child.kill().unwrap();
        child.wait().unwrap();

        let second = reader.read("b").unwrap();
        let again = reader.read("a").unwrap();
        let started = reader.started;
        drop(reader);
        fs::remove_dir_all(&top).unwrap();

        assert_eq!(second, BaseFile::Text("second".to_string()));
        assert_eq!(again, first);
        assert_eq!(started, 1, "a failed batch stays disabled");
    }

    /// An anchor can spell the same filename differently from the git tree.
    /// Losing the old text makes a file edit look like a new file.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_decomposed_path_keeps_the_base_text_when_git_precomposes_names() {
        let top = repo("precompose", &[("app/café.rs", b"pub fn old() {}\n")]);
        git(&top, &["config", "core.precomposeunicode", "true"]);
        let sha = commit(&top);
        let root = top.join("app");
        let path = "cafe\u{301}.rs";
        let shown = git_show_file(&root, &sha, path).unwrap();
        let read = BaseReader::new(&root, &sha).read(path).unwrap();
        fs::remove_dir_all(&top).unwrap();

        assert!(matches!(shown, BaseFile::Text(_)));
        assert_eq!(read, shown);
    }

    /// File and symbol anchors share one read per path. Only text goes to
    /// the indexer, even when a move makes every anchor search every path.
    #[test]
    fn each_base_file_is_read_and_parsed_once_for_any_number_of_anchors() {
        let top = repo(
            "parse-once",
            &[
                ("app/a.rs", b"pub fn one() {}\npub fn two() {}\n"),
                ("app/b.rs", b"pub fn three() {}\n"),
                ("app/notes.bin", b"\x00\x01"),
            ],
        );
        let sha = commit(&top);
        let root = top.join("app");
        let mut reader = BaseReader::new(&root, &sha);
        let mut sources = BaseSources::new(&mut reader);

        let mut found = Vec::new();
        for _ in 0..50 {
            for path in ["a.rs", "b.rs", "notes.bin", "never-was.rs"] {
                sources.text(path).unwrap();
                if let Some((src, index)) = sources.symbols(path).unwrap() {
                    found.push((path, src.len(), index.total_symbols()));
                }
            }
        }
        let parses = sources.parses;
        drop(sources);
        let reads = reader.reads;
        let (fallbacks, started) = (reader.shown, reader.started);
        drop(reader);
        fs::remove_dir_all(&top).unwrap();

        assert_eq!(reads, 4, "cache binary and missing paths too");
        assert_eq!(parses, 2, "index only the two text files, once each");
        assert_eq!(started, 1);
        assert_eq!(fallbacks, 0);
        assert_eq!(found.len(), 100);
        assert_eq!(found[0], ("a.rs", 32, 2));
        assert_eq!(found[1], ("b.rs", 18, 1));
    }
}
