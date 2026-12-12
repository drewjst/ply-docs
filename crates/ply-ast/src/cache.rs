//! The cache of each source file's index results.
//!
//! An entry holds what indexing one file produced: its symbols, and whether
//! it contains a syntax error. It is keyed by the file's repository-relative
//! path, the SHA-256 hash of its bytes, and its module scope, which are
//! everything an adapter reads. An entry is used only when all three match,
//! so the cache can make an index faster, never different.
//!
//! The cache lives outside the repository, so it can't be committed: a
//! relative `PLY_CACHE_DIR`, or a directory inside the repository being
//! indexed, turns the cache off, because a pull request controls every file
//! there and could plant a cache that hides drift. It
//! is written by one binary for that binary: a cache written by another
//! build of Ply is ignored and replaced. A cache that can't be read, parsed,
//! or checked is ignored too. No cache error ever fails an index.

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::SymbolRecord;

/// The version of the cache file's layout. A cache with another version is
/// ignored.
const FORMAT: u32 = 3;

/// A cache file that no run has read or written for this long belongs to a
/// repository that was moved or deleted, and is removed.
const UNUSED_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);

/// Where a cache lives and which binary it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CacheConfig {
    /// The directory that holds one cache file for each repository and
    /// program.
    pub dir: PathBuf,
    /// The program that reads and writes the cache, such as the path of its
    /// executable. Two programs that index one repository, such as a debug
    /// and a release build, keep separate caches, so neither discards the
    /// other's.
    pub program: String,
    /// The identity of this build of the program. A cache written by another
    /// build is ignored and replaced.
    pub fingerprint: String,
}

impl CacheConfig {
    /// The cache for this process: `None` when `PLY_NO_CACHE` is set, or when
    /// there is no cache directory or the running executable can't be
    /// identified.
    ///
    /// The directory is `PLY_CACHE_DIR` when it's set to an absolute path
    /// (a relative one turns the cache off), and otherwise the
    /// platform's cache directory: `~/Library/Caches/ply` on macOS,
    /// `$XDG_CACHE_HOME/ply` or `~/.cache/ply` on other Unix systems, and
    /// `%LOCALAPPDATA%\ply\cache` on Windows.
    pub fn from_env() -> Option<Self> {
        Self::from_lookup(|key| std::env::var_os(key), running_binary)
    }

    fn from_lookup(
        var: impl Fn(&str) -> Option<OsString>,
        binary: impl FnOnce() -> Option<(String, String)>,
    ) -> Option<Self> {
        let set = |key: &str| var(key).filter(|value| !value.is_empty());
        if set("PLY_NO_CACHE").is_some_and(|value| value != "0") {
            return None;
        }
        let dir = match set("PLY_CACHE_DIR") {
            // Relative to the working directory, which is usually the
            // checkout under review.
            Some(dir) => Some(PathBuf::from(dir)).filter(|dir| dir.is_absolute())?,
            None => platform_cache_dir(set)?,
        };
        let (program, fingerprint) = binary()?;
        Some(Self {
            dir,
            program,
            fingerprint,
        })
    }
}

/// Whether `dir`, which may not exist yet, is or would be inside
/// `canonical_root`. Its nearest existing ancestor is resolved, so a link on
/// the way is followed.
fn resolves_inside(dir: &Path, canonical_root: &Path) -> bool {
    let mut existing = dir;
    let mut rest = Vec::new();
    loop {
        if let Ok(resolved) = fs::canonicalize(existing) {
            let full: PathBuf = rest.iter().rev().fold(resolved, |p, c| p.join(c));
            return full.starts_with(canonical_root);
        }
        match (existing.parent(), existing.file_name()) {
            (Some(parent), Some(name)) => {
                rest.push(name.to_os_string());
                existing = parent;
            }
            _ => return dir.starts_with(canonical_root),
        }
    }
}

fn platform_cache_dir(var: impl Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if cfg!(windows) {
        return var("LOCALAPPDATA").map(|dir| PathBuf::from(dir).join("ply").join("cache"));
    }
    let home = var("HOME").map(PathBuf::from);
    if cfg!(target_os = "macos") {
        return home.map(|home| home.join("Library").join("Caches").join("ply"));
    }
    var("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|dir| dir.is_absolute())
        .or_else(|| home.map(|home| home.join(".cache")))
        .map(|dir| dir.join("ply"))
}

/// The path of the running executable, and its identity: the crate version,
/// and the size and modification time of the executable file. A rebuilt
/// binary, even with the same version, has another identity, so a change to
/// an adapter never reuses hashes from the adapter before it.
fn running_binary() -> Option<(String, String)> {
    let exe = std::env::current_exe().ok()?;
    let meta = fs::metadata(&exe).ok()?;
    let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
    let fingerprint = format!(
        "ply-ast {} exe {} {}.{:09}",
        env!("CARGO_PKG_VERSION"),
        meta.len(),
        modified.as_secs(),
        modified.subsec_nanos()
    );
    Some((exe.to_string_lossy().into_owned(), fingerprint))
}

/// One symbol of a cached file. The file and the fully qualified name are
/// left out: they are the entry's path and the joined segments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CachedSymbol {
    segments: Vec<String>,
    kind: String,
    kinds: Vec<String>,
    is_test: bool,
    line: usize,
    start_line: usize,
    end_line: usize,
    sig_hash: String,
    body_hash: String,
    text_hash: String,
}

/// What indexing one file produced, with the inputs that produced it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Entry {
    path: String,
    content: String,
    scope: Vec<String>,
    syntax_error: bool,
    symbols: Vec<CachedSymbol>,
}

impl Entry {
    /// The entry for the file at `rel`, or `None` when the path isn't valid
    /// UTF-8 and so can't be a key.
    pub(crate) fn new(
        rel: &Path,
        content: String,
        scope: Vec<String>,
        syntax_error: bool,
        symbols: &[SymbolRecord],
    ) -> Option<Self> {
        Some(Self {
            path: rel.to_str()?.to_string(),
            content,
            scope,
            syntax_error,
            symbols: symbols
                .iter()
                .map(|s| CachedSymbol {
                    segments: s.segments.clone(),
                    kind: s.kind.clone(),
                    kinds: s.kinds.clone(),
                    is_test: s.is_test,
                    line: s.line,
                    start_line: s.start_line,
                    end_line: s.end_line,
                    sig_hash: s.sig_hash.clone(),
                    body_hash: s.body_hash.clone(),
                    text_hash: s.text_hash.clone(),
                })
                .collect(),
        })
    }

    pub(crate) fn syntax_error(&self) -> bool {
        self.syntax_error
    }

    /// The entry's symbols, as indexing the file at `rel` produced them,
    /// without copying them.
    pub(crate) fn into_records(self, rel: &Path) -> Vec<SymbolRecord> {
        self.symbols
            .into_iter()
            .map(|s| SymbolRecord {
                fqn: s.segments.join("::"),
                segments: s.segments,
                kind: s.kind,
                kinds: s.kinds,
                is_test: s.is_test,
                file: rel.to_path_buf(),
                line: s.line,
                start_line: s.start_line,
                end_line: s.end_line,
                sig_hash: s.sig_hash,
                body_hash: s.body_hash,
                text_hash: s.text_hash,
            })
            .collect()
    }

    /// The entry's symbols, as indexing the file at `rel` produced them.
    pub(crate) fn records(&self, rel: &Path) -> Vec<SymbolRecord> {
        self.symbols
            .iter()
            .map(|s| SymbolRecord {
                fqn: s.segments.join("::"),
                segments: s.segments.clone(),
                kind: s.kind.clone(),
                kinds: s.kinds.clone(),
                is_test: s.is_test,
                file: rel.to_path_buf(),
                line: s.line,
                start_line: s.start_line,
                end_line: s.end_line,
                sig_hash: s.sig_hash.clone(),
                body_hash: s.body_hash.clone(),
                text_hash: s.text_hash.clone(),
            })
            .collect()
    }
}

/// The first line of a cache file. The entries follow it as one JSON array.
#[derive(Debug, Serialize, Deserialize)]
struct Header {
    format: u32,
    fingerprint: String,
    /// The SHA-256 hash of the entries' bytes.
    checksum: String,
}

/// The hex SHA-256 hash of `bytes`.
pub(crate) fn content_hash(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// The cache of one repository, as loaded at the start of a run.
#[derive(Debug)]
pub(crate) struct Cache {
    file: PathBuf,
    fingerprint: String,
    entries: HashMap<String, Entry>,
    /// Whether the file held a usable cache. When it didn't, the run writes
    /// one.
    valid: bool,
}

impl Cache {
    /// Loads the cache of the repository at `repo_root`. Returns `None`, and
    /// the run uses no cache, when the repository's cache file can't be
    /// named because its root can't be resolved, or when the cache directory
    /// is inside the repository. A missing or unusable cache loads as empty.
    pub(crate) fn load(config: &CacheConfig, repo_root: &Path) -> Option<Self> {
        let root = fs::canonicalize(repo_root).ok()?;
        if resolves_inside(&config.dir, &root) {
            return None;
        }
        let mut key = root.into_os_string().into_encoded_bytes();
        key.push(0);
        key.extend_from_slice(config.program.as_bytes());
        let name = content_hash(&key);
        let file = config.dir.join(format!("{}.json", &name[..16]));
        let entries = fs::read(&file)
            .ok()
            .and_then(|bytes| parse(&bytes, &config.fingerprint));
        Some(Self {
            file,
            fingerprint: config.fingerprint.clone(),
            valid: entries.is_some(),
            entries: entries
                .unwrap_or_default()
                .into_iter()
                .map(|entry| (entry.path.clone(), entry))
                .collect(),
        })
    }

    /// Whether the cache holds `rel` with this content hash and module scope.
    pub(crate) fn holds(&self, rel: &Path, content: &str, scope: &[String]) -> bool {
        rel.to_str()
            .and_then(|rel| self.entries.get(rel))
            .is_some_and(|entry| entry.content == content && entry.scope == scope)
    }

    /// Whether a run that found `hits` files in the cache, and parsed none,
    /// used every entry of a usable cache, so that the cache needs no write.
    pub(crate) fn is_current(&self, hits: usize) -> bool {
        self.valid && hits == self.entries.len()
    }

    /// Removes the entry for `rel` and returns it.
    pub(crate) fn take(&mut self, rel: &Path) -> Option<Entry> {
        self.entries.remove(rel.to_str()?)
    }

    /// Saves `entries`, the files indexed in this run, in place of the cache.
    /// A failure leaves the old cache or none, and is otherwise ignored.
    pub(crate) fn save(self, entries: Vec<Entry>) {
        let _ = write(&self.file, &self.fingerprint, &entries);
        self.prune();
    }

    /// Marks a current cache as used, so that pruning keeps it.
    pub(crate) fn keep(self) {
        mark_used(&self.file);
        self.prune();
    }

    fn prune(&self) {
        if let Some(dir) = self.file.parent() {
            prune(dir, SystemTime::now());
        }
    }
}

fn parse(bytes: &[u8], fingerprint: &str) -> Option<Vec<Entry>> {
    let split = bytes.iter().position(|b| *b == b'\n')?;
    let (header, body) = (&bytes[..split], &bytes[split + 1..]);
    let header: Header = serde_json::from_slice(header).ok()?;
    if header.format != FORMAT
        || header.fingerprint != fingerprint
        || header.checksum != content_hash(body)
    {
        return None;
    }
    serde_json::from_slice(body).ok()
}

/// Writes the cache to a temporary file and renames it over `file`, so that
/// concurrent runs each leave a complete cache.
fn write(file: &Path, fingerprint: &str, entries: &[Entry]) -> std::io::Result<()> {
    write_via(&temp_path(file), file, fingerprint, entries)
}

/// Writes the cache to `tmp`, a path that must not exist yet, and renames it
/// to `file`. Someone who can write to a shared cache directory could put a
/// link at the predictable `tmp`; a new file is created instead of following
/// it, so the write never lands in the file the link points to.
fn write_via(tmp: &Path, file: &Path, fingerprint: &str, entries: &[Entry]) -> std::io::Result<()> {
    let dir = file.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    let body = serde_json::to_vec(entries)?;
    let header = serde_json::to_vec(&Header {
        format: FORMAT,
        fingerprint: fingerprint.to_string(),
        checksum: content_hash(&body),
    })?;
    let written = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(tmp)
        .and_then(|mut out| {
            out.write_all(&header)?;
            out.write_all(b"\n")?;
            out.write_all(&body)?;
            out.sync_all()
        });
    let renamed = written.and_then(|()| fs::rename(tmp, file));
    if renamed.is_err() {
        // Removes a planted link itself, never the file it points to.
        let _ = fs::remove_file(tmp);
    }
    renamed
}

/// A new name for a temporary copy of `file`. The process ID and a counter
/// make it unique among concurrent writes, from other processes and from
/// other threads of this one, so no two writes share a file.
fn temp_path(file: &Path) -> PathBuf {
    static WRITES: AtomicUsize = AtomicUsize::new(0);
    let write = WRITES.fetch_add(1, Ordering::Relaxed);
    let mut name = file.file_name().unwrap_or_default().to_os_string();
    name.push(format!(".tmp-{}-{write}", std::process::id()));
    file.with_file_name(name)
}

/// Sets the cache's modification time to now, so that pruning keeps a cache
/// that runs read without changing it.
fn mark_used(file: &Path) {
    if let Ok(out) = fs::OpenOptions::new().write(true).open(file) {
        let _ = out.set_modified(SystemTime::now());
    }
}

/// Removes cache files, and temporary files left by an interrupted write,
/// that no run has used for [`UNUSED_FOR`]. Only files named as this module
/// names them are touched.
fn prune(dir: &Path, now: SystemTime) {
    let Ok(listing) = fs::read_dir(dir) else {
        return;
    };
    for item in listing.flatten() {
        let name = item.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !is_cache_file_name(name) {
            continue;
        }
        let unused = item
            .metadata()
            .and_then(|meta| meta.modified())
            .ok()
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > UNUSED_FOR);
        if unused {
            let _ = fs::remove_file(item.path());
        }
    }
}

/// True for `<16 hex digits>.json`, and for a temporary file made from one.
fn is_cache_file_name(name: &str) -> bool {
    let Some((stem, rest)) = name.split_once('.') else {
        return false;
    };
    stem.len() == 16
        && stem.bytes().all(|b| b.is_ascii_hexdigit())
        && (rest == "json" || rest.starts_with("json.tmp-"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup<'a>(vars: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<OsString> + 'a {
        move |key| {
            vars.iter()
                .find(|(k, _)| *k == key)
                .map(|(_, v)| OsString::from(v))
        }
    }

    fn binary() -> Option<(String, String)> {
        Some(("ply".to_string(), "test".to_string()))
    }

    /// A cache directory that someone else can write to is a place where
    /// they can plant a link at the next temporary file's name. Writing the
    /// cache through that link would overwrite whatever it points to, such
    /// as a shell startup file.
    #[cfg(unix)]
    #[test]
    fn a_cache_write_never_follows_a_link_at_its_temporary_path() {
        let dir = std::env::temp_dir().join(format!("ply-cache-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let victim = dir.join("victim");
        fs::write(&victim, "mine\n").unwrap();
        let file = dir.join("0123456789abcdef.json");
        let tmp = dir.join("0123456789abcdef.json.tmp-1-0");
        std::os::unix::fs::symlink(&victim, &tmp).unwrap();

        assert!(write_via(&tmp, &file, "fp", &[]).is_err());
        assert_eq!(fs::read_to_string(&victim).unwrap(), "mine\n");
        assert!(!file.exists());
        assert!(
            fs::symlink_metadata(&tmp).is_err(),
            "the planted link is removed"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    /// `PLY_NO_CACHE` turns the cache off, for benchmarks and for ruling out
    /// a cache bug, and `PLY_CACHE_DIR` moves it, for a CI job that keeps it.
    #[test]
    fn cache_location_comes_from_the_environment() {
        let config = |vars: &[(&str, &str)]| CacheConfig::from_lookup(lookup(vars), binary);
        assert_eq!(
            config(&[("PLY_NO_CACHE", "1"), ("PLY_CACHE_DIR", "/c")]),
            None
        );
        assert_eq!(
            config(&[("PLY_NO_CACHE", "0"), ("PLY_CACHE_DIR", "/c")]).map(|c| c.dir),
            Some(PathBuf::from("/c"))
        );
        assert_eq!(
            config(&[("PLY_NO_CACHE", ""), ("PLY_CACHE_DIR", "/c")]).map(|c| c.dir),
            Some(PathBuf::from("/c"))
        );
        let home = config(&[("HOME", "/h"), ("LOCALAPPDATA", "/l")]).map(|c| c.dir);
        let expected = if cfg!(windows) {
            PathBuf::from("/l").join("ply").join("cache")
        } else if cfg!(target_os = "macos") {
            PathBuf::from("/h/Library/Caches/ply")
        } else {
            PathBuf::from("/h/.cache/ply")
        };
        assert_eq!(home, Some(expected));
        // Without a home or a cache directory, there is no cache.
        assert_eq!(config(&[]), None);
        // A relative directory is read from the working directory, which is
        // usually the checkout under review, so a pull request could commit
        // a cache there that hides drift. It turns the cache off.
        assert_eq!(config(&[("PLY_CACHE_DIR", ".ply-cache")]), None);
        assert_eq!(config(&[("PLY_CACHE_DIR", "target/c")]), None);
        // Without an identity for the binary, a cache can't be trusted.
        assert_eq!(
            CacheConfig::from_lookup(lookup(&[("PLY_CACHE_DIR", "/c")]), || None),
            None
        );
    }

    /// Two writes that shared a temporary file could leave a mix of both. An
    /// interrupted write leaves its temporary file, so pruning must know the
    /// name.
    #[test]
    fn every_write_gets_its_own_temporary_file_that_pruning_recognizes() {
        let file = Path::new("/c/0123456789abcdef.json");
        let names: std::collections::HashSet<_> = (0..100).map(|_| temp_path(file)).collect();
        assert_eq!(names.len(), 100);
        for name in names {
            assert_eq!(name.parent(), file.parent());
            assert!(is_cache_file_name(
                name.file_name().unwrap().to_str().unwrap()
            ));
        }
    }

    /// Pruning removes caches of repositories that no run has used for 30
    /// days, and never touches a file that it didn't write.
    #[test]
    fn pruning_removes_only_old_cache_files() {
        let dir = std::env::temp_dir().join(format!("ply_cache_prune_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let names = [
            "0123456789abcdef.json",
            "0123456789abcdef.json.tmp-1-2",
            "fedcba9876543210.json",
            "notes.json",
            "0123456789abcdef.txt",
        ];
        for name in names {
            fs::write(dir.join(name), b"x").unwrap();
        }
        let old = SystemTime::now() - UNUSED_FOR - Duration::from_secs(60);
        for name in [names[0], names[1], names[3], names[4]] {
            fs::File::options()
                .write(true)
                .open(dir.join(name))
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        prune(&dir, SystemTime::now());
        let mut left: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        fs::remove_dir_all(&dir).unwrap();
        assert_eq!(
            left,
            vec![
                "0123456789abcdef.txt",
                "fedcba9876543210.json",
                "notes.json"
            ]
        );
    }
}
