//! Source symbol index for Ply.
//!
//! Parses source files with tree-sitter, assigns every anchorable item a fully
//! qualified name, and computes two fingerprints per item:
//!
//! - `sig_hash`: the item's declaration (everything except function bodies).
//! - `body_hash`: the item's implementation (the function body or member list).
//!
//! Both hashes are computed over the parser's token stream with comments
//! removed, so formatting and comment edits never register as drift, and every
//! other edit does.
//!
//! A third hash, `text_hash`, covers the source text behind the other two as
//! it's written. It shows that code didn't change when an upgrade of Ply
//! changes how the other two are computed.
//!
//! Each language is read by an adapter in [`lang`]. The index itself knows
//! nothing about any one language.
//!
//! [`SymbolIndex::build_from_repo`] keeps each file's results in a [`cache`],
//! keyed by the file's content, and parses the files that the cache doesn't
//! hold on every core.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Condvar, Mutex, OnceLock, PoisonError};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tree_sitter::Parser;
use walkdir::WalkDir;

pub mod cache;
pub mod lang;

pub use cache::CacheConfig;
pub use lang::{supported_languages, Language};

/// How [`SymbolIndex::build_with`] reads the repository.
#[derive(Debug, Clone, Default)]
pub struct IndexOptions {
    /// The cache to read and write, or `None` to index every file.
    pub cache: Option<CacheConfig>,
    /// The threads that read and parse files. `0` means one for each core.
    pub threads: usize,
}

impl IndexOptions {
    /// The options for this process: the cache from [`CacheConfig::from_env`],
    /// and one thread for each core.
    pub fn from_env() -> Self {
        Self {
            cache: CacheConfig::from_env(),
            threads: 0,
        }
    }
}

/// Counts from one build of the index.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct IndexStats {
    /// Source files indexed, from the cache or by parsing.
    pub files: usize,
    /// Symbols in the index.
    pub symbols: usize,
    /// Files whose results came from the cache.
    pub files_cached: usize,
    /// Files that were parsed.
    pub files_parsed: usize,
}

/// Source extensions that Ply recognizes but cannot index. Files with these
/// extensions are counted and reported instead of being skipped silently, so
/// that a repository written mostly in one of these languages doesn't pass
/// `ply check` with nothing indexed and no reason given.
///
/// The list covers the languages that a `sym` anchor is most often written
/// against and that no adapter in [`lang`] reads: C, C++, C#, Dart, Elixir,
/// Java, Kotlin, Lua, Objective-C, PHP, Scala, Swift, and Zig, and the Svelte
/// and Vue component files that hold TypeScript or JavaScript. Remove an
/// extension from the list when an adapter starts to read it; a test fails
/// while both name it.
const UNSUPPORTED_EXTENSIONS: &[&str] = &[
    "c", "cc", "cpp", "cs", "cxx", "dart", "ex", "exs", "h", "hh", "hpp", "java", "kt", "kts",
    "lua", "m", "mm", "php", "scala", "svelte", "swift", "vue", "zig",
];

/// Directory names skipped during repository symbol indexing.
pub const SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".tox",
    "vendor",
    "dist",
    "build",
    ".next",
    ".turbo",
];

/// Returns `true` when `name` is a directory skipped during repository walks.
pub fn is_skipped_dir_name(name: &str) -> bool {
    SKIPPED_DIRS.contains(&name)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolRecord {
    /// Fully qualified name, for example `ply_core::graph::KnowledgeGraph::compile_context`.
    pub fqn: String,
    /// The `::`-separated segments of `fqn`.
    pub segments: Vec<String>,
    pub kind: String,
    /// The kind of each declaration that the symbol joins, in source order:
    /// one entry, `kind`, unless `kind` is `merged`, as for a SQL table and a
    /// function with one name.
    #[serde(default)]
    pub kinds: Vec<String>,
    /// True when the item carries a `#[test]`-style attribute.
    pub is_test: bool,
    pub file: PathBuf,
    pub line: usize,
    /// First 1-based line covered by the symbol's declaration (including outer attributes) or body.
    pub start_line: usize,
    /// Last 1-based line covered by the symbol's declaration or body.
    pub end_line: usize,
    pub sig_hash: String,
    pub body_hash: String,
    /// The hash of the source text that `sig_hash` and `body_hash` are
    /// computed from, as written: with its comments and formatting, and with
    /// the headers of the scopes around the symbol that `sig_hash` covers.
    /// The other two hashes depend on the rules of the language's adapter.
    /// This one doesn't, so two builds of Ply that read the same text give it
    /// the same hash.
    pub text_hash: String,
}

impl SymbolRecord {
    pub fn short_name(&self) -> &str {
        self.segments.last().map(String::as_str).unwrap_or("")
    }

    /// The adapter that read this symbol.
    pub fn language(&self) -> Option<&'static dyn Language> {
        lang::for_extension(self.file.extension()?.to_str()?)
    }
}

/// Outcome of resolving an anchor target against the index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Resolution<'a> {
    Unique(&'a SymbolRecord),
    /// More than one symbol matches. The anchor needs more leading segments.
    Ambiguous(Vec<&'a SymbolRecord>),
    Missing,
}

#[derive(Debug, Default)]
pub struct SymbolIndex {
    /// All symbols, sorted by file and line so that every run is deterministic.
    symbols: Vec<SymbolRecord>,
    by_short_name: HashMap<String, Vec<usize>>,
    files: usize,
    /// Count of unindexed source files, by extension.
    unsupported: BTreeMap<String, usize>,
    /// Indexed files that the grammar could not parse cleanly, in index order.
    syntax_errors: Vec<PathBuf>,
    /// Source files that could not be read (e.g. non-UTF-8 or permission error).
    unreadable: Vec<(PathBuf, String)>,
    /// Files whose results came from the cache.
    files_cached: usize,
}

/// A source file found by the walk, with the inputs that index it.
struct SourceFile {
    path: PathBuf,
    rel: PathBuf,
    language: &'static dyn Language,
    scope: Vec<String>,
}

/// What reading and indexing one [`SourceFile`] produced.
enum Outcome {
    Unreadable(String),
    /// The cache holds the file's content and module scope.
    Cached,
    Parsed {
        records: Vec<SymbolRecord>,
        syntax_error: bool,
        /// The cache entry for the file, when there is a cache and the file's
        /// path can be a key.
        entry: Option<cache::Entry>,
    },
}

type Parsers = HashMap<(&'static str, String), Parser>;

impl SymbolIndex {
    /// Indexes source files under `code_roots` to resolve `[[sym:...]]` anchors and compute drift hashes.
    ///
    /// Uses the cache and the threads from [`IndexOptions::from_env`].
    pub fn build_from_repo(repo_root: &Path, code_roots: &[String]) -> Result<Self> {
        Self::build_with(repo_root, code_roots, &IndexOptions::from_env())
    }

    /// Indexes source files under `code_roots` with `options`. The index is
    /// the same for any options: they change only how long it takes.
    ///
    /// # Errors
    ///
    /// Returns an error when a grammar can't be loaded or a file can't be
    /// parsed. A file that can't be read is recorded in
    /// [`Self::unreadable_files`] instead.
    pub fn build_with(
        repo_root: &Path,
        code_roots: &[String],
        options: &IndexOptions,
    ) -> Result<Self> {
        let mut index = Self::default();
        let Walked {
            outcomes,
            mut cache,
        } = index_repo(
            repo_root,
            code_roots,
            options,
            &mut index.unsupported,
            &mut index.unreadable,
        )?;
        // When every file came from the cache and every entry was used, the
        // cache is current. Its entries then move into the index instead of
        // being copied, and it isn't written.
        let hits = outcomes
            .iter()
            .filter(|(_, o)| matches!(o, Outcome::Cached))
            .count();
        let current = cache.as_ref().is_some_and(|c| c.is_current(hits))
            && !outcomes
                .iter()
                .any(|(_, o)| matches!(o, Outcome::Parsed { .. }));
        let mut entries = Vec::new();
        for (file, outcome) in outcomes {
            let (records, syntax_error, entry) = match outcome {
                Outcome::Unreadable(err) => {
                    index.unreadable.push((file.rel, err));
                    continue;
                }
                Outcome::Parsed {
                    records,
                    syntax_error,
                    entry,
                } => (records, syntax_error, entry),
                Outcome::Cached => {
                    // A hit's entry stays in the cache until it is taken here,
                    // and each path is walked once.
                    let Some(entry) = cache.as_mut().and_then(|c| c.take(&file.rel)) else {
                        anyhow::bail!("the index cache lost its entry for {}", file.rel.display());
                    };
                    index.files_cached += 1;
                    let syntax_error = entry.syntax_error();
                    if current {
                        (entry.into_records(&file.rel), syntax_error, None)
                    } else {
                        (entry.records(&file.rel), syntax_error, Some(entry))
                    }
                }
            };
            index.symbols.extend(records);
            if syntax_error {
                index.syntax_errors.push(file.rel);
            }
            index.files += 1;
            entries.extend(entry);
        }
        if let Some(cache) = cache {
            if current {
                cache.keep();
            } else {
                cache.save(entries);
            }
        }

        index.finish();
        Ok(index)
    }

    /// Builds an index from in-memory sources, choosing each file's language
    /// by its extension. The module scope of each file is derived from its path
    /// alone, without reading manifests such as `Cargo.toml`.
    ///
    /// # Errors
    ///
    /// Returns an error for a path whose extension no adapter owns.
    pub fn from_sources(sources: &[(&str, &str)]) -> Result<Self> {
        let mut index = Self::default();
        let mut parsers = Parsers::new();
        for (path, src) in sources {
            let rel = PathBuf::from(path);
            let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("");
            let language = lang::for_extension(ext)
                .with_context(|| format!("no language adapter for {path}"))?;
            let scope = language.module_scope(&rel, None);
            index.add_source(language, &rel, scope, src, &mut parsers)?;
        }
        index.finish();
        Ok(index)
    }

    /// Indexes one in-memory source file using repository manifests (such as
    /// `Cargo.toml`) to compute the same module scope as [`Self::build_from_repo`].
    ///
    /// # Errors
    ///
    /// Returns an error if no adapter owns `rel`'s extension or parsing fails.
    pub fn index_single_source(repo_root: &Path, rel: &Path, src: &str) -> Result<Self> {
        let mut index = Self::default();
        let mut manifests = lang::Manifests::new(repo_root);
        let mut parsers = Parsers::new();
        let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("");
        let language = lang::for_extension(ext)
            .with_context(|| format!("no language adapter for {}", rel.display()))?;
        let scope = language.module_scope(rel, Some(&mut manifests));
        index.add_source(language, rel, scope, src, &mut parsers)?;
        index.finish();
        Ok(index)
    }

    fn add_source(
        &mut self,
        language: &dyn Language,
        rel: &Path,
        scope: Vec<String>,
        src: &str,
        parsers: &mut Parsers,
    ) -> Result<()> {
        let (records, syntax_error) = parse_file(language, rel, scope, src, parsers)?;
        self.symbols.extend(records);
        if syntax_error {
            self.syntax_errors.push(rel.to_path_buf());
        }
        self.files += 1;
        Ok(())
    }

    fn finish(&mut self) {
        self.symbols
            .sort_by(|a, b| a.file.cmp(&b.file).then(a.line.cmp(&b.line)));
        self.by_short_name.clear();
        for (idx, sym) in self.symbols.iter().enumerate() {
            self.by_short_name
                .entry(sym.short_name().to_string())
                .or_default()
                .push(idx);
        }
    }

    /// Resolves an anchor target such as `KnowledgeGraph::compile_context`.
    ///
    /// The target matches every symbol whose fully qualified name ends with the
    /// target's `::` segments. A leading segment that looks like a file path
    /// (`tests/charge.rs::retries`) restricts the match to that file.
    pub fn resolve(&self, target: &str) -> Resolution<'_> {
        self.resolve_filtered(target, |_| true)
    }

    /// Resolves a `[[test:...]]` anchor target. Only test functions match.
    pub fn resolve_test(&self, target: &str) -> Resolution<'_> {
        self.resolve_filtered(target, |s| s.is_test)
    }

    /// Resolves a `[[proto:...]]` anchor target, a protobuf name written with
    /// dots, such as `billing.v1.Invoice`, as [`dotted_name`] reads it. Only
    /// symbols from `.proto` files match.
    pub fn resolve_proto(&self, target: &str) -> Resolution<'_> {
        self.resolve_filtered(&dotted_name(target), lang::proto::is_proto_anchor_target)
    }

    /// Resolves a `[[table:...]]` anchor target, a SQL name written with dots,
    /// such as `billing.invoices` or `billing.invoices.amount_cents`, as
    /// [`dotted_name`] reads it. Only symbols of the kinds that
    /// [`lang::TABLE_ANCHOR_KINDS`] lists match.
    pub fn resolve_table(&self, target: &str) -> Resolution<'_> {
        self.resolve_filtered(&dotted_name(target), is_table_anchor_target)
    }

    /// True when a `[[proto:...]]` anchor can name a symbol of this index. A
    /// repository whose protobuf definitions live elsewhere has none.
    pub fn has_proto_targets(&self) -> bool {
        self.symbols.iter().any(lang::proto::is_proto_anchor_target)
    }

    /// True when a `[[table:...]]` anchor can name a symbol of this index. A
    /// repository whose tables an ORM or another repository defines has none.
    pub fn has_table_targets(&self) -> bool {
        self.symbols.iter().any(is_table_anchor_target)
    }

    fn resolve_filtered(
        &self,
        target: &str,
        keep: impl Fn(&SymbolRecord) -> bool,
    ) -> Resolution<'_> {
        let parts: Vec<&str> = target.split("::").map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Resolution::Missing;
        }

        let matches = if parts.len() > 1 && (parts[0].contains('/') || parts[0].contains('.')) {
            let file_filter = parts[0].replace('\\', "/");
            let filtered = self.match_segments(&parts[1..], Some(&file_filter), &keep);
            if filtered.is_empty() {
                self.match_segments(&parts, None, &keep)
            } else {
                filtered
            }
        } else {
            self.match_segments(&parts, None, &keep)
        };

        match matches.len() {
            0 => Resolution::Missing,
            1 => Resolution::Unique(matches[0]),
            _ => Resolution::Ambiguous(matches),
        }
    }

    fn match_segments(
        &self,
        parts: &[&str],
        file_filter: Option<&str>,
        keep: &impl Fn(&SymbolRecord) -> bool,
    ) -> Vec<&SymbolRecord> {
        let Some(last) = parts.last() else {
            return Vec::new();
        };
        self.by_short_name
            .get(*last)
            .into_iter()
            .flatten()
            .map(|&i| &self.symbols[i])
            .filter(|s| {
                s.segments.len() >= parts.len()
                    && s.segments[s.segments.len() - parts.len()..]
                        .iter()
                        .zip(parts)
                        .all(|(a, b)| a == b)
            })
            .filter(|s| match file_filter {
                Some(f) => path_matches(&s.file, f),
                None => true,
            })
            .filter(|s| keep(s))
            .collect()
    }

    /// Returns the innermost symbol in `file` whose line range encloses `line`.
    pub fn symbol_at(&self, file: &Path, line: usize) -> Option<&SymbolRecord> {
        let target = normalize_rel_path(file);
        self.symbols
            .iter()
            .filter(|s| {
                s.start_line <= line && line <= s.end_line && normalize_rel_path(&s.file) == target
            })
            .min_by_key(|s| {
                (
                    s.end_line.saturating_sub(s.start_line),
                    std::cmp::Reverse(s.segments.len()),
                )
            })
    }

    /// Returns every symbol declared in the given repo-relative files or directories.
    pub fn symbols_in_paths(&self, paths: &[String]) -> Vec<&SymbolRecord> {
        self.symbols
            .iter()
            .filter(|s| paths.iter().any(|p| path_matches(&s.file, p)))
            .collect()
    }

    /// The shortest anchor that names `symbol` and no other symbol of this
    /// index, such as `sym:KnowledgeGraph::compile_context`, or `None` when
    /// no anchor does.
    ///
    /// The kind is the most specific one that resolves to the symbol:
    /// `proto` for a symbol from a `.proto` file, `table` for a SQL table,
    /// view, column, or constraint, `test` for a test function, and `sym`
    /// for the rest. The name is the fewest trailing segments that the
    /// kind's resolver matches to this symbol alone, or else the full name
    /// behind the file's path, as in `src/a.rs::billing::charge`.
    ///
    /// Every candidate is checked with the resolver that `ply check` uses,
    /// so an anchor from this function resolves to `symbol`. No anchor names
    /// a symbol that shares its full name and its file with another one, as
    /// two `#[cfg]` variants of a function do.
    pub fn anchor_for(&self, symbol: &SymbolRecord) -> Option<String> {
        let (kind, separator) = if lang::proto::is_proto_anchor_target(symbol) {
            ("proto", ".")
        } else if is_table_anchor_target(symbol) {
            ("table", ".")
        } else if symbol.is_test {
            ("test", "::")
        } else {
            ("sym", "::")
        };
        let names_symbol = |target: &str| {
            let resolution = match kind {
                "proto" => self.resolve_proto(target),
                "table" => self.resolve_table(target),
                "test" => self.resolve_test(target),
                _ => self.resolve(target),
            };
            matches!(resolution, Resolution::Unique(found) if found == symbol)
        };
        let count = symbol.segments.len();
        let in_file = format!(
            "{}::{}",
            normalize_rel_path(&symbol.file),
            symbol.segments.join(separator)
        );
        (1..=count)
            .map(|take| symbol.segments[count - take..].join(separator))
            .chain(std::iter::once(in_file))
            .find(|target| names_symbol(target))
            .map(|target| format!("{kind}:{target}"))
    }

    /// Attempts to find a renamed symbol whose body_hash still matches an old lockfile entry.
    ///
    /// Returns a symbol only when exactly one symbol has that body, so that
    /// trivial bodies shared by many items never produce a rename hint.
    pub fn find_by_body_hash(&self, body_hash: &str) -> Option<&SymbolRecord> {
        let mut found = self.symbols.iter().filter(|s| s.body_hash == body_hash);
        let first = found.next()?;
        if found.next().is_some() {
            None
        } else {
            Some(first)
        }
    }

    pub fn symbols(&self) -> &[SymbolRecord] {
        &self.symbols
    }

    pub fn total_files(&self) -> usize {
        self.files
    }

    pub fn total_symbols(&self) -> usize {
        self.symbols.len()
    }

    /// How many files this build indexed, and how many came from the cache.
    pub fn stats(&self) -> IndexStats {
        IndexStats {
            files: self.files,
            symbols: self.symbols.len(),
            files_cached: self.files_cached,
            files_parsed: self.files - self.files_cached,
        }
    }

    /// Source files that Ply saw but cannot index, counted by extension.
    pub fn unsupported_files(&self) -> &BTreeMap<String, usize> {
        &self.unsupported
    }

    /// Indexed files that contain a syntax error. Tree-sitter recovers from
    /// an error and the rest of the file is indexed, but a symbol near the
    /// error can be missing or hash differently, so these files are reported.
    pub fn files_with_syntax_errors(&self) -> &[PathBuf] {
        &self.syntax_errors
    }

    /// Source files that could not be read during [`Self::build_from_repo`],
    /// paired with the error message.
    pub fn unreadable_files(&self) -> &[(PathBuf, String)] {
        &self.unreadable
    }
}

/// Counts the source files under `code_roots` that an adapter reads, without
/// parsing them. It follows the same rules as the index walk, so the count is
/// the number of files that [`SymbolIndex::build_from_repo`] would index:
/// skipped directories, nested checkouts, and paths outside `repo_root` don't
/// count.
pub fn count_source_files(repo_root: &Path, code_roots: &[String]) -> usize {
    let mut count = 0;
    walk(
        repo_root,
        code_roots,
        &mut BTreeMap::new(),
        &mut Vec::new(),
        |_| count += 1,
    );
    count
}

/// Passes each source file under `code_roots` that an adapter reads to
/// `found`, in walk order, with its module scope. Counts the files that no
/// adapter reads in `unsupported`.
///
/// A root or a linked file that resolves outside `repo_root` is not read: a
/// repository under review could otherwise pull any file the user can read
/// into the index and every view built from it. It is listed in `outside`.
///
/// A directory below a root that holds its own `.git`, such as a git
/// worktree, a submodule, or a nested clone, is another checkout and is not
/// walked. A worktree under `.claude/worktrees/` holds a full copy of the
/// code, so walking it would make every anchor into the copied code
/// ambiguous. A root that names such a directory is still walked.
fn walk(
    repo_root: &Path,
    code_roots: &[String],
    unsupported: &mut BTreeMap<String, usize>,
    outside: &mut Vec<(PathBuf, String)>,
    mut found: impl FnMut(SourceFile),
) {
    let mut manifests = lang::Manifests::new(repo_root);
    let mut seen: HashSet<PathBuf> = HashSet::new();
    let canonical_root = repo_root.canonicalize().ok();
    let inside = |path: &Path| {
        canonical_root
            .as_deref()
            .is_some_and(|root| is_within(root, path))
    };
    for root in code_roots {
        let abs = repo_root.join(root);
        if !abs.exists() {
            continue;
        }
        if !inside(&abs) {
            outside.push((PathBuf::from(root), OUTSIDE_ROOT.to_string()));
            continue;
        }
        for entry in WalkDir::new(&abs)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0
                    || !e.file_type().is_dir()
                    || !(is_skipped_dir_name(&e.file_name().to_string_lossy())
                        || e.path().join(".git").exists())
            })
            .filter_map(Result::ok)
        {
            let path = entry.path();
            let is_file =
                entry.file_type().is_file() || (entry.path_is_symlink() && path.is_file());
            if !is_file || !seen.insert(path.to_path_buf()) {
                continue;
            }
            let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
            // Links to directories are not followed, so only a linked file
            // can lead out of a root that is itself inside the repository.
            if entry.path_is_symlink() && lang::for_extension(ext).is_some() && !inside(path) {
                let rel = path.strip_prefix(repo_root).unwrap_or(path).to_path_buf();
                outside.push((rel, OUTSIDE_ROOT.to_string()));
                continue;
            }
            let Some(language) = lang::for_extension(ext) else {
                if UNSUPPORTED_EXTENSIONS.contains(&ext) {
                    *unsupported.entry(ext.to_string()).or_default() += 1;
                }
                continue;
            };
            let rel = path.strip_prefix(repo_root).unwrap_or(path).to_path_buf();
            let scope = language.module_scope(&rel, Some(&mut manifests));
            found(SourceFile {
                path: path.to_path_buf(),
                rel,
                language,
                scope,
            });
        }
    }
}

/// Parses `src` and collects the symbols of the file at `rel`. Returns them
/// with whether the file contains a syntax error.
fn parse_file(
    language: &dyn Language,
    rel: &Path,
    mut scope: Vec<String>,
    src: &str,
    parsers: &mut Parsers,
) -> Result<(Vec<SymbolRecord>, bool)> {
    let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("");
    let key = (language.name(), ext.to_string());
    let parser = match parsers.entry(key) {
        std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
        std::collections::hash_map::Entry::Vacant(entry) => {
            let mut parser = Parser::new();
            parser
                .set_language(&language.grammar(ext))
                .with_context(|| format!("failed to load the {} grammar", language.name()))?;
            entry.insert(parser)
        }
    };
    if let Some(reason) = language.refuse(src) {
        return Err(Skipped(reason).into());
    }
    let bytes = src.as_bytes();
    let tree = parse_in_budget(parser, bytes)
        .with_context(|| format!("failed to parse {}", rel.display()))??;
    let depth = tree_depth(&tree);
    if depth > MAX_TREE_DEPTH {
        return Err(Skipped(TOO_DEEP).into());
    }
    let mut collect = || {
        let mut records = Vec::new();
        let mut cx = lang::Collector::new(bytes, rel, language.normalization(), &mut records);
        language.collect(tree.root_node(), &mut cx, &mut scope);
        records
    };
    let records = if depth <= CALLER_STACK_DEPTH {
        collect()
    } else {
        std::thread::scope(|threads| -> Result<_> {
            let walker = std::thread::Builder::new()
                .stack_size(DEEP_TREE_STACK)
                .spawn_scoped(threads, collect)
                .context("could not start a thread to index a deeply nested file")?;
            Ok(walker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
        })?
    };
    Ok((records, tree.root_node().has_error()))
}

/// Parses `src`, or returns [`Skipped`] when the parse takes more steps than
/// [`parse_budget`] allows. Returns `None` when tree-sitter gives no tree for
/// another reason, as for a parser without a grammar.
fn parse_in_budget(parser: &mut Parser, src: &[u8]) -> Option<Result<tree_sitter::Tree, Skipped>> {
    let budget = parse_budget(src.len());
    let mut steps = 0u64;
    let mut over_budget = |_: &tree_sitter::ParseState| {
        steps += 1;
        steps > budget
    };
    let options = tree_sitter::ParseOptions::new().progress_callback(&mut over_budget);
    let tree = parser.parse_with_options(
        &mut |i, _| src.get(i..).unwrap_or_default(),
        None,
        Some(options),
    );
    if tree.is_none() {
        // A cancelled parser resumes the same parse next time unless reset.
        parser.reset();
        if steps > budget {
            return Some(Err(Skipped(TOO_SLOW)));
        }
    }
    tree.map(Ok)
}

/// The adapters walk a tree recursively, and a debug build uses about
/// 1.5 KiB of stack for each level. A source file nested a few thousand
/// levels deep, such as a long `a + b + ...` chain, overflowed the 2 MiB
/// stack of an indexing thread and aborted the process: no error, and no
/// other file indexed.
///
/// A tree up to this deep is walked on the calling thread, which may be any
/// thread with the default 2 MiB stack. Of 25,114 real files, 9 were deeper.
const CALLER_STACK_DEPTH: usize = 400;

/// The deepest tree that is indexed. The deepest of 25,114 real files was 967
/// levels. A deeper file is listed as unreadable.
const MAX_TREE_DEPTH: usize = 10_000;

/// The stack of the thread that walks a tree deeper than
/// [`CALLER_STACK_DEPTH`]: about four times what [`MAX_TREE_DEPTH`] levels
/// take in a debug build. It is reserved address space, and only the pages
/// that the walk touches are used.
const DEEP_TREE_STACK: usize = 64 << 20;

/// How many levels deep `tree` goes, found without recursion.
fn tree_depth(tree: &tree_sitter::Tree) -> usize {
    let mut cursor = tree.walk();
    let (mut depth, mut deepest) = (0, 0);
    loop {
        if cursor.goto_first_child() {
            depth += 1;
            deepest = deepest.max(depth);
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return deepest;
            }
            depth -= 1;
        }
    }
}

/// How many progress callbacks a parse of `len` bytes may take before it
/// stops. Some inputs send tree-sitter's error recovery into a search that
/// takes minutes for a few bytes: `{r(()o=(=1}` as JavaScript took 121 s and
/// 845,000 callbacks. One such file, committed by anyone, would hang every
/// command that indexes the repository. The callback runs every hundred or
/// so parser operations, so the count doesn't depend on machine speed.
///
/// Across 25,114 real files (332 MB of Go, Python, JavaScript, TypeScript,
/// SQL, proto, and Rust, including 25 MB minified bundles and 1,529 SQL files
/// with syntax errors) the most a file took was 0.053 callbacks per byte, and
/// no file under 4 KB took more than 63. The budget of 1,000 plus a quarter
/// of a callback per byte gives every one of those files at least twelve
/// times the callbacks it used.
fn parse_budget(len: usize) -> u64 {
    1_000 + len as u64 / 4
}

/// A file that [`parse_file`] refused, with the reason. The file is listed
/// as unreadable and the rest of the repository is indexed.
#[derive(Debug)]
struct Skipped(&'static str);

const TOO_SLOW: &str = "parsing stopped because it took too long; Ply skipped this file";
const TOO_DEEP: &str = "nested more than 10,000 levels deep; Ply skipped this file";

impl std::fmt::Display for Skipped {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.0)
    }
}

impl std::error::Error for Skipped {}

/// A file, by its position in the walk, with what indexing it produced.
type Done = (usize, SourceFile, Result<Outcome>);

/// The state of one indexing thread.
struct Worker<'a> {
    /// Whether a cache is configured, so that files need a content hash.
    hashing: bool,
    cache: &'a OnceLock<Option<cache::Cache>>,
    reads: &'a ReadPermits,
    parsers: Parsers,
    done: Vec<Done>,
    /// Files read while the cache was still loading, with their content
    /// hashes. Their sources aren't kept, so that a slow load can't hold the
    /// whole repository in memory.
    deferred: Vec<(usize, SourceFile, String)>,
}

impl<'a> Worker<'a> {
    fn new(
        hashing: bool,
        cache: &'a OnceLock<Option<cache::Cache>>,
        reads: &'a ReadPermits,
    ) -> Self {
        Self {
            hashing,
            cache,
            reads,
            parsers: Parsers::new(),
            done: Vec::new(),
            deferred: Vec::new(),
        }
    }

    /// Reads `file` and indexes it, from the cache when the cache holds its
    /// content and module scope. While the cache is still loading, sets the
    /// file aside instead of waiting, so that reading overlaps the load.
    fn index(&mut self, i: usize, file: SourceFile) {
        let outcome = match self.reads.read(&file.path) {
            Err(err) => Ok(Outcome::Unreadable(err.to_string())),
            Ok(src) => {
                let content = self.hashing.then(|| cache::content_hash(src.as_bytes()));
                match (content, self.cache.get()) {
                    (Some(content), None) => return self.deferred.push((i, file, content)),
                    (content, cache) => {
                        self.look_up_or_parse(&file, &src, content, cache.and_then(Option::as_ref))
                    }
                }
            }
        };
        self.done.push((i, file, outcome));
    }

    /// Indexes the files set aside while the cache loaded, and returns every
    /// file this worker indexed. A file that the cache doesn't hold is read
    /// again, so that its entry holds the bytes that were parsed.
    fn finish(mut self) -> Vec<Done> {
        let loaded: &'a OnceLock<Option<cache::Cache>> = self.cache;
        let cache = loaded.wait().as_ref();
        for (i, file, content) in std::mem::take(&mut self.deferred) {
            if cache.is_some_and(|c| c.holds(&file.rel, &content, &file.scope)) {
                self.done.push((i, file, Ok(Outcome::Cached)));
            } else {
                self.index(i, file);
            }
        }
        self.done
    }

    fn look_up_or_parse(
        &mut self,
        file: &SourceFile,
        src: &str,
        content: Option<String>,
        cache: Option<&cache::Cache>,
    ) -> Result<Outcome> {
        if let (Some(content), Some(cache)) = (&content, cache) {
            if cache.holds(&file.rel, content, &file.scope) {
                return Ok(Outcome::Cached);
            }
        }
        let parsed = parse_file(
            file.language,
            &file.rel,
            file.scope.clone(),
            src,
            &mut self.parsers,
        );
        let (records, syntax_error) = match parsed {
            Err(err) if err.is::<Skipped>() => {
                return Ok(Outcome::Unreadable(err.to_string()));
            }
            parsed => parsed?,
        };
        let entry = content.and_then(|content| {
            cache::Entry::new(
                &file.rel,
                content,
                file.scope.clone(),
                syntax_error,
                &records,
            )
        });
        Ok(Outcome::Parsed {
            records,
            syntax_error,
            entry,
        })
    }
}

/// The most threads that read source files at once. Reads contend with each
/// other and with the walk in the file system: on a 14-core Mac, a build
/// from a warm cache of the JavaScript corpus takes 0.31 s with 3 readers,
/// 0.33 s with 4, and 0.37 s with 8. Parsing isn't limited. Reading a file
/// takes about a fiftieth of the time that parsing it does, so three readers
/// keep about 150 parsers busy.
const MAX_CONCURRENT_READS: usize = 3;

/// Limits how many threads read files at once.
struct ReadPermits {
    free: Mutex<usize>,
    freed: Condvar,
}

impl ReadPermits {
    fn new(permits: usize) -> Self {
        Self {
            free: Mutex::new(permits),
            freed: Condvar::new(),
        }
    }

    /// Reads the file at `path` once a permit is free.
    fn read(&self, path: &Path) -> std::io::Result<String> {
        let mut free = self.free.lock().unwrap_or_else(PoisonError::into_inner);
        while *free == 0 {
            free = self
                .freed
                .wait(free)
                .unwrap_or_else(PoisonError::into_inner);
        }
        *free -= 1;
        drop(free);
        let read = fs::read_to_string(path);
        *self.free.lock().unwrap_or_else(PoisonError::into_inner) += 1;
        self.freed.notify_one();
        read
    }
}

/// Walks the repository and indexes each file that it finds, on
/// `options.threads` threads, or one for each core when that is `0`. The
/// walk, the cache load, and reading and parsing run at the same time: a
/// worker starts on a file as soon as the walk finds it, and sets aside the
/// files that it reads before the cache loads. Returns each file with its
/// outcome, in walk order, so the index doesn't depend on which thread read
/// which file, and the cache.
fn index_repo(
    repo_root: &Path,
    code_roots: &[String],
    options: &IndexOptions,
    unsupported: &mut BTreeMap<String, usize>,
    outside: &mut Vec<(PathBuf, String)>,
) -> Result<Walked> {
    let threads = match options.threads {
        0 => std::thread::available_parallelism().map_or(1, std::num::NonZero::get),
        n => n,
    };
    let hashing = options.cache.is_some();
    let cache: OnceLock<Option<cache::Cache>> = OnceLock::new();
    let reads = ReadPermits::new(MAX_CONCURRENT_READS);
    let (found, queue) = mpsc::channel::<(usize, SourceFile)>();
    let queue = Mutex::new(queue);
    let mut done: Vec<Done> = std::thread::scope(|scope| {
        scope.spawn(|| {
            let _unblock = SetOnDrop(&cache);
            let config = options.cache.as_ref();
            let _ = cache.set(config.and_then(|config| cache::Cache::load(config, repo_root)));
        });
        let workers: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut worker = Worker::new(hashing, &cache, &reads);
                    loop {
                        let next = queue.lock().unwrap_or_else(PoisonError::into_inner).recv();
                        let Ok((i, file)) = next else {
                            break;
                        };
                        worker.index(i, file);
                    }
                    worker.finish()
                })
            })
            .collect();
        let mut walked = 0;
        walk(repo_root, code_roots, unsupported, outside, |file| {
            let _ = found.send((walked, file));
            walked += 1;
        });
        drop(found);
        workers
            .into_iter()
            .flat_map(|worker| {
                worker
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
            })
            .collect()
    });
    done.sort_unstable_by_key(|(i, ..)| *i);
    let outcomes = done
        .into_iter()
        .map(|(_, file, outcome)| Ok((file, outcome?)))
        .collect::<Result<Vec<_>>>()?;
    Ok(Walked {
        outcomes,
        cache: cache.into_inner().flatten(),
    })
}

/// Each source file with what indexing it produced, in walk order, and the
/// cache that the run loaded.
struct Walked {
    outcomes: Vec<(SourceFile, Outcome)>,
    cache: Option<cache::Cache>,
}

/// Sets an unset cell to `None` when dropped, so that a thread that waits on
/// the cell never waits forever, even when the thread that fills it panics.
struct SetOnDrop<'a, T>(&'a OnceLock<Option<T>>);

impl<T> Drop for SetOnDrop<'_, T> {
    fn drop(&mut self) {
        let _ = self.0.set(None);
    }
}

const OUTSIDE_ROOT: &str = "links outside the repository root";

/// True when `path` resolves (links followed) to a location inside
/// `canonical_root`, which must already be canonical. A path that can't be
/// resolved is not inside.
pub fn is_within(canonical_root: &Path, path: &Path) -> bool {
    path.canonicalize()
        .is_ok_and(|resolved| resolved.starts_with(canonical_root))
}

/// True when a `[[table:...]]` anchor can name `symbol`: one of its
/// declarations is of a kind that [`lang::TABLE_ANCHOR_KINDS`] lists. A table
/// and a function with one name are one symbol, which a `table` anchor names.
fn is_table_anchor_target(symbol: &SymbolRecord) -> bool {
    symbol
        .kinds
        .iter()
        .any(|kind| lang::TABLE_ANCHOR_KINDS.contains(&kind.as_str()))
}

/// Converts the target of a `[[proto:...]]` or `[[table:...]]` anchor, which
/// separates name segments with dots as protobuf and SQL do, into the `::`
/// form that the index names symbols with: `billing.v1.Invoice` is
/// `billing::v1::Invoice`.
///
/// A file path and `::` before the name keep their dots and restrict the
/// match to that file, as in a `sym` anchor:
/// `proto/billing.proto::billing.v1.Invoice`. A leading dot, as in protobuf's
/// fully qualified `.billing.v1.Invoice`, is dropped.
pub fn dotted_name(target: &str) -> String {
    let (file, name) = match target.split_once("::") {
        Some((file, name)) => (Some(file), name.trim()),
        None => (None, target.trim()),
    };
    let name = name.strip_prefix('.').unwrap_or(name).replace('.', "::");
    match file {
        Some(file) => format!("{file}::{name}"),
        None => name,
    }
}

fn normalize_rel_path(path: &Path) -> String {
    path.to_string_lossy()
        .replace('\\', "/")
        .trim_start_matches("./")
        .to_string()
}

/// True when `file` is `query`, or when `query` is a directory that contains `file`.
/// Both paths are repo-relative. A leading `./` on the query is ignored.
pub fn path_matches(file: &Path, query: &str) -> bool {
    let file = file.to_string_lossy().replace('\\', "/");
    let normalized = query.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    let mut query = trimmed;
    while let Some(rest) = query.strip_prefix("./") {
        query = rest;
    }
    if query == "." {
        return true;
    }
    if query.is_empty() {
        return false;
    }
    file == query || file.starts_with(&format!("{query}/"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn index(src: &str) -> SymbolIndex {
        SymbolIndex::from_sources(&[("src/billing.rs", src)]).unwrap()
    }

    fn unique<'a>(idx: &'a SymbolIndex, target: &str) -> &'a SymbolRecord {
        match idx.resolve(target) {
            Resolution::Unique(s) => s,
            other => panic!("expected `{target}` to resolve uniquely, got {other:?}"),
        }
    }

    const BASE: &str = r#"
pub struct BillingService { pub retries: u32 }

impl BillingService {
    pub async fn charge(&self, amount: u64) -> Result<(), String> {
        let _ = amount;
        Ok(())
    }
}
"#;

    #[test]
    fn qualifies_methods_by_module_and_type() {
        let idx = index(BASE);
        let sym = unique(&idx, "BillingService::charge");
        assert_eq!(sym.fqn, "billing::BillingService::charge");
        assert_eq!(sym.kind, "fn");
        assert_eq!(unique(&idx, "billing::BillingService").kind, "struct");
    }

    /// Formatting and comments are not behavior. If they registered as drift,
    /// every `cargo fmt` run would demand a re-ack and the signal would be ignored.
    #[test]
    fn formatting_and_comments_do_not_change_hashes() {
        let reformatted = r#"
pub struct BillingService {
    // how many times to retry
    pub retries: u32,
}

impl BillingService {
    /// Charges the card.
    pub async fn charge(
        &self,
        amount: u64, // in cents
    ) -> Result<(), String> {
        let _ = amount; /* unused */
        Ok(())
    }
}
"#;
        let a = index(BASE);
        let b = index(reformatted);
        let (ca, cb) = (
            unique(&a, "BillingService::charge"),
            unique(&b, "BillingService::charge"),
        );
        assert_eq!(ca.body_hash, cb.body_hash);
        assert_eq!(ca.sig_hash, cb.sig_hash);
        assert_eq!(
            unique(&a, "BillingService").sig_hash,
            unique(&b, "BillingService").sig_hash
        );
    }

    /// Dropping every comma before a closing delimiter made `(a,)` hash like
    /// `(a)`, which hid a change from a tuple to a scalar.
    #[test]
    fn one_element_tuple_differs_from_a_parenthesized_value() {
        let tuple = "pub fn f(a: u64) -> (u64,) { let x = (a,); x }";
        let scalar = "pub fn f(a: u64) -> (u64) { let x = (a); x }";
        let (a, b) = (index(tuple), index(scalar));
        assert_ne!(unique(&a, "f").sig_hash, unique(&b, "f").sig_hash);
        assert_ne!(unique(&a, "f").body_hash, unique(&b, "f").body_hash);

        let pattern = |p: &str| format!("pub fn g(t: (u8,)) -> u8 {{ let {p} = t; 0 }}");
        let (c, d) = (index(&pattern("(v,)")), index(&pattern("(v)")));
        assert_ne!(unique(&c, "g").body_hash, unique(&d, "g").body_hash);

        // A trailing comma in a longer tuple, or after a lone argument, is still formatting.
        let body = |b: &str| {
            unique(&index(&format!("pub fn h(a: u8) {{ {b} }}")), "h")
                .body_hash
                .clone()
        };
        assert_eq!(body("let _ = (a, a,);"), body("let _ = (a, a);"));
        assert_eq!(body("drop(a,);"), body("drop(a);"));
        // Inside a macro call, a lone trailing comma might be a tuple's.
        assert_ne!(body("let _ = vec![(a,)];"), body("let _ = vec![(a)];"));
    }

    /// rustfmt adds a comma after the last predicate when it wraps a `where`
    /// clause. Without this rule, formatting a file was a signature error.
    #[test]
    fn trailing_comma_in_a_where_clause_is_formatting() {
        let sig = |src: &str, name: &str| unique(&index(src), name).sig_hash.clone();
        assert_eq!(
            sig("pub fn f<T>(x: T) -> T where T: Clone { x }", "f"),
            sig(
                "pub fn f<T>(x: T) -> T\nwhere\n    T: Clone,\n{\n    x\n}",
                "f"
            )
        );
        assert_eq!(
            sig("pub struct W<T> where T: Clone { pub t: T }", "W"),
            sig(
                "pub struct W<T>\nwhere\n    T: Clone,\n{\n    pub t: T,\n}",
                "W"
            )
        );
        // A second predicate is a real change.
        assert_ne!(
            sig("pub fn f<T>(x: T) -> T where T: Clone { x }", "f"),
            sig("pub fn f<T>(x: T) -> T where T: Clone, T: Send { x }", "f")
        );
    }

    /// The (sig, body) hashes of `target` in `src`.
    fn sig_body(src: &str, target: &str) -> (String, String) {
        let idx = index(src);
        let s = unique(&idx, target);
        (s.sig_hash.clone(), s.body_hash.clone())
    }

    /// A method means what its `impl` or `trait` header says: the trait it
    /// implements, the bounds on its type parameters, and attributes such as
    /// `#[async_trait]`. Changing the header is a signature change on every
    /// method in it, and the method's lines stay its own.
    #[test]
    fn a_method_signature_covers_its_impl_or_trait_header() {
        let src = r#"
pub struct Wrapper<T>(T);

impl<T: Clone> Wrapper<T> {
    pub fn get(&self) -> T {
        self.0.clone()
    }
}

impl<T> std::fmt::Display for Wrapper<T> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "w")
    }
}

pub trait Store: Send {
    fn put(&self);
}
"#;
        let base_get = sig_body(src, "Wrapper::get");
        let base_fmt = sig_body(src, "Wrapper::fmt");
        let base_put = sig_body(src, "Store::put");

        let bound = sig_body(
            &src.replace("impl<T: Clone>", "impl<T: Clone + Send>"),
            "Wrapper::get",
        );
        assert_ne!(
            bound.0, base_get.0,
            "a bound on the impl is in the signature"
        );
        assert_eq!(bound.1, base_get.1);

        let attribute = sig_body(
            &src.replace("impl<T: Clone>", "#[cfg(unix)]\nimpl<T: Clone>"),
            "Wrapper::get",
        );
        assert_ne!(
            attribute.0, base_get.0,
            "the impl's attributes are in the signature"
        );

        let other_trait = sig_body(
            &src.replace("std::fmt::Display for", "std::fmt::Debug for"),
            "Wrapper::fmt",
        );
        assert_ne!(
            other_trait.0, base_fmt.0,
            "the implemented trait is in the signature"
        );

        let supertrait = sig_body(
            &src.replace("Store: Send", "Store: Send + Sync"),
            "Store::put",
        );
        assert_ne!(
            supertrait.0, base_put.0,
            "a trait's header is in its methods' signatures"
        );
        let trait_attribute = sig_body(
            &src.replace("pub trait Store", "#[async_trait]\npub trait Store"),
            "Store::put",
        );
        assert_ne!(
            trait_attribute.0, base_put.0,
            "a trait's attributes are in its methods' signatures"
        );

        // A sibling is the impl's body, not its header.
        let sibling = src.replace(
            "    pub fn get(",
            "    pub fn len(&self) -> usize { 1 }\n    pub fn get(",
        );
        assert_eq!(sig_body(&sibling, "Wrapper::get"), base_get);

        let idx = index(src);
        let get = unique(&idx, "Wrapper::get");
        assert_eq!(
            (get.start_line, get.end_line),
            (5, 7),
            "the impl header isn't the method's lines"
        );
    }

    /// `#[cfg(test)] mod tests` decides whether the tests in it are compiled,
    /// so changing a module's `cfg` is a signature change on each item in it,
    /// as an item's own `#[cfg]` already is. Other module attributes, such as
    /// `#[allow]`, are not.
    #[test]
    fn disabling_a_test_module_is_a_signature_change() {
        let src = "#[cfg(test)]\nmod tests {\n    #[test]\n    fn charges() {\n        assert!(true);\n    }\n}\n";
        let base = sig_body(src, "tests::charges");
        for disabled in [
            src.replace("#[cfg(test)]", "#[cfg(all(test, feature = \"slow\"))]"),
            src.replace("mod tests {\n", "mod tests {\n    #![cfg(any())]\n"),
            format!("#![cfg(unix)]\n{src}"),
        ] {
            let changed = sig_body(&disabled, "tests::charges");
            assert_ne!(changed.0, base.0, "{disabled}");
            assert_eq!(changed.1, base.1, "{disabled}");
        }
        let lint = src.replace("#[cfg(test)]", "#[cfg(test)]\n#[allow(dead_code)]");
        assert_eq!(sig_body(&lint, "tests::charges"), base);
        let inner_lint = src.replace("mod tests {\n", "mod tests {\n    #![allow(dead_code)]\n");
        assert_eq!(sig_body(&inner_lint, "tests::charges"), base);
    }

    /// rustfmt rewrites these tokens when it wraps a line or applies an
    /// option, and the code means the same. Each pair must hash the same, and
    /// the near misses after them, which mean something else, must not.
    #[test]
    fn rustfmt_rewrites_are_formatting() {
        let same = [
            ("let f = |x| { x + 1 };", "let f = |x| x + 1;"),
            (
                "match v { A => { a() } B => b(), }",
                "match v { A => a(), B => { b() } }",
            ),
            ("match v { A | B => a(), }", "match v { | A | B => a(), }"),
            ("let s = S { a: a, b: c };", "let s = S { a, b: c };"),
            (
                "let s = S { #[cfg(x)] a: a };",
                "let s = S { #[cfg(x)] a };",
            ),
            (
                "let Some(x) = o else { return };",
                "let Some(x) = o else { return; };",
            ),
            ("loop { if c { break } }", "loop { if c { break; } }"),
            ("assert!(f(x));", "assert!(f(x,));"),
            (
                "m!(f::<T>(x), v[0](y), z!(w));",
                "m!(f::<T>(x,), v[0](y,), z!(w,));",
            ),
            ("m!([a], {b});", "m!([a,], {b,});"),
            ("m!(g()?(x));", "m!(g()?(x,));"),
            ("m!(f /* c */ (x));", "m!(f /* c */ (x,));"),
            (
                "m!(f::<Vec<u8>>(x), f::<A<B<C>>>(y));",
                "m!(f::<Vec<u8>>(x,), f::<A<B<C>>>(y,));",
            ),
        ];
        let wrap = |body: &str| format!("pub fn f() {{\n    {body}\n}}\n");
        for (a, b) in same {
            assert_eq!(
                sig_body(&wrap(a), "f"),
                sig_body(&wrap(b), "f"),
                "{a} / {b}"
            );
        }
        let differ = [
            // A statement is not a value.
            ("match v { A => { a(); } }", "match v { A => a(), }"),
            ("let f = |x| { x; };", "let f = |x| x;"),
            ("let f = || { a(); };", "let f = || a();;"),
            // A block of several statements keeps them all.
            (
                "match v { A => { let x = 1; x } }",
                "match v { A => { let x = 1; y } }",
            ),
            // `(x,)` is a tuple and `(x)` is not, also in a macro.
            ("m!((x,));", "m!((x));"),
            ("m!(return (x,));", "m!(return (x));"),
            // A keyword that the grammar reads as a name, or a comparison,
            // is not a callee.
            ("m!(for x in (a,) {});", "m!(for x in (a) {});"),
            ("assert!(t > (0,));", "assert!(t > (0));"),
            ("assert!(t > u::<T> > (0,));", "assert!(t > u::<T> > (0));"),
            ("assert!(t < u > (0,));", "assert!(t < u > (0));"),
            // A field named after another variable.
            ("let s = S { a: b };", "let s = S { a };"),
            ("let s = S { a: b };", "let s = S { b };"),
            // The `;` after any other expression makes the block's value `()`,
            // and a `return;` before the end of a block returns `()`.
            ("let v = { g(); };", "let v = { g() };"),
            ("if c { return; g() }", "if c { return g() }"),
        ];
        for (a, b) in differ {
            assert_ne!(
                sig_body(&wrap(a), "f").1,
                sig_body(&wrap(b), "f").1,
                "{a} / {b}"
            );
        }
        for keyword in [
            "abstract", "become", "box", "do", "dyn", "else", "extern", "final", "in", "macro",
            "move", "override", "priv", "ref", "try", "typeof", "unsized", "virtual", "yield",
        ] {
            let tuple = wrap(&format!("m!({keyword} (a,));"));
            let value = wrap(&format!("m!({keyword} (a));"));
            assert_ne!(
                sig_body(&tuple, "f").1,
                sig_body(&value, "f").1,
                "{keyword}"
            );
        }
        assert_eq!(
            sig_body(&wrap("m!(Self(a));"), "f"),
            sig_body(&wrap("m!(Self(a,));"), "f")
        );
    }

    /// The line-based extractor stopped reading a body after 200 lines, so a
    /// change near the end of a long function was invisible.
    #[test]
    fn body_change_late_in_a_long_function_is_detected() {
        let make = |tail: &str| {
            let mut s = String::from("pub fn long_fn() -> u32 {\n");
            for i in 0..400 {
                s.push_str(&format!("    let _a{i} = {i};\n"));
            }
            s.push_str(tail);
            s.push_str("\n}\n");
            s
        };
        let a = index(&make("    1"));
        let b = index(&make("    2"));
        let (sa, sb) = (unique(&a, "long_fn"), unique(&b, "long_fn"));
        assert_eq!(sa.sig_hash, sb.sig_hash);
        assert_ne!(sa.body_hash, sb.body_hash);
    }

    /// The line-based extractor cut every line at `//`, so the contents of a
    /// URL string literal never reached the hash.
    #[test]
    fn change_inside_a_string_containing_slashes_is_detected() {
        let a = index(r#"pub fn url() -> &'static str { "http://example.com/a" }"#);
        let b = index(r#"pub fn url() -> &'static str { "http://example.com/b" }"#);
        assert_ne!(unique(&a, "url").body_hash, unique(&b, "url").body_hash);
    }

    #[test]
    fn body_change_leaves_signature_hash_alone_and_signature_change_does_not() {
        let body_changed = BASE.replace("Ok(())", "Err(String::new())");
        let sig_changed = BASE.replace("amount: u64", "amount: u32");
        let (a, b, c) = (index(BASE), index(&body_changed), index(&sig_changed));
        let name = "BillingService::charge";
        assert_eq!(unique(&a, name).sig_hash, unique(&b, name).sig_hash);
        assert_ne!(unique(&a, name).body_hash, unique(&b, name).body_hash);
        assert_ne!(unique(&a, name).sig_hash, unique(&c, name).sig_hash);
    }

    /// A struct's fields are its schema, so a field change is a signature change.
    #[test]
    fn struct_field_change_is_a_signature_change() {
        let changed = BASE.replace("pub retries: u32", "pub retries: u64");
        let (a, b) = (index(BASE), index(&changed));
        assert_ne!(
            unique(&a, "BillingService").sig_hash,
            unique(&b, "BillingService").sig_hash
        );
    }

    /// An attribute can change an item's wire format, its trait surface, or
    /// whether it compiles at all, so an attribute edit is a signature change.
    /// On a cited test, `#[ignore]` turns the evidence off.
    #[test]
    fn outer_attribute_change_is_a_signature_change() {
        let base = "#[derive(Clone)]\n#[serde(rename_all = \"lowercase\")]\npub enum Kind { A }\n";
        let sig = |src: &str| unique(&index(src), "Kind").sig_hash.clone();
        assert_ne!(sig(base), sig(&base.replace("lowercase", "UPPERCASE")));
        assert_ne!(sig(base), sig(&base.replace("#[derive(Clone)]\n", "")));
        assert_ne!(
            sig(base),
            sig(&base.replace("#[derive", "#[cfg(unix)]\n#[derive"))
        );
        let commented = base.replace("#[serde", "// wire format\n#[serde");
        assert_eq!(sig(base), sig(&commented));

        let test = "#[test]\nfn rejects_dupes() {}\n";
        let ignored = "#[test]\n#[ignore]\nfn rejects_dupes() {}\n";
        let (a, b) = (index(test), index(ignored));
        let (ta, tb) = (unique(&a, "rejects_dupes"), unique(&b, "rejects_dupes"));
        assert!(ta.is_test && tb.is_test);
        assert_ne!(ta.sig_hash, tb.sig_hash);
        assert_eq!(ta.body_hash, tb.body_hash);
    }

    #[test]
    fn single_line_impl_blocks_are_indexed() {
        let idx = index(
            "pub struct A; pub struct B;\nimpl A { pub fn new() -> Self { A } }\nimpl B { pub fn new() -> Self { B } }\n",
        );
        assert_eq!(unique(&idx, "A::new").fqn, "billing::A::new");
        assert_eq!(unique(&idx, "B::new").fqn, "billing::B::new");
    }

    /// Protobuf and SQL write a name with dots, and the index with `::`. A
    /// file path keeps its dots, so it can still qualify the name.
    #[test]
    fn dotted_names_become_segments_and_a_file_path_keeps_its_dots() {
        assert_eq!(dotted_name("billing.v1.Invoice"), "billing::v1::Invoice");
        assert_eq!(dotted_name(".billing.v1.Invoice"), "billing::v1::Invoice");
        assert_eq!(dotted_name("invoices"), "invoices");
        assert_eq!(
            dotted_name("proto/billing.proto::billing.v1.Invoice"),
            "proto/billing.proto::billing::v1::Invoice"
        );
        assert_eq!(
            dotted_name("db/schema.sql:: billing.invoices "),
            "db/schema.sql::billing::invoices"
        );
    }

    /// Picking the first of several matches made `check` depend on file order.
    /// An ambiguous anchor must be reported so the author can qualify it.
    #[test]
    fn ambiguous_targets_are_reported_and_resolved_by_qualifying() {
        let idx = SymbolIndex::from_sources(&[
            (
                "src/a.rs",
                "pub struct Config; impl Config { pub fn load() {} }",
            ),
            (
                "src/b.rs",
                "pub struct Config; impl Config { pub fn load() {} }",
            ),
        ])
        .unwrap();
        assert!(matches!(idx.resolve("Config::load"), Resolution::Ambiguous(v) if v.len() == 2));
        assert_eq!(unique(&idx, "a::Config::load").fqn, "a::Config::load");
        assert_eq!(
            unique(&idx, "src/b.rs::Config::load").fqn,
            "b::Config::load"
        );
        assert_eq!(idx.resolve("Config::save"), Resolution::Missing);
    }

    /// Tree-sitter recovers from a syntax error and indexes the rest of the
    /// file, so a symbol near the error can vanish without a trace. The file
    /// must be reported instead.
    #[test]
    fn files_with_syntax_errors_are_reported() {
        let idx = SymbolIndex::from_sources(&[
            ("src/ok.ts", "export function ok() {}"),
            (
                "src/bad.ts",
                "export function bad( {}\nexport function after() {}",
            ),
            ("src/fine.rs", "pub fn fine() {}"),
        ])
        .unwrap();
        assert_eq!(
            idx.files_with_syntax_errors(),
            &[PathBuf::from("src/bad.ts")]
        );
    }

    #[test]
    fn suffix_match_is_by_whole_segment() {
        let idx = index("pub fn parse_document() {}\npub fn document() {}\n");
        assert_eq!(unique(&idx, "document").fqn, "billing::document");
    }

    /// Text that looks like an item inside a string, a comment, or a function
    /// body is not an anchorable symbol.
    #[test]
    fn items_in_strings_comments_and_function_bodies_are_not_indexed() {
        let idx = index(
            r#"
// fn commented_out() {}
pub fn outer() -> &'static str {
    fn local_helper() {}
    "fn in_a_string() {}"
}
"#,
        );
        let names: Vec<&str> = idx.symbols().iter().map(|s| s.fqn.as_str()).collect();
        assert_eq!(names, vec!["billing::outer"]);
    }

    /// A `[[test:...]]` anchor claims that a test enforces a doc. It must not
    /// resolve to an ordinary function with the same name.
    #[test]
    fn test_anchors_resolve_only_to_test_functions() {
        let idx = index(
            r#"
pub fn rejects_duplicates() {}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_duplicate_key() {}

    #[tokio::test]
    async fn retries_are_idempotent() {}

    fn helper() {}
}
"#,
        );
        assert!(matches!(
            idx.resolve_test("tests::rejects_duplicate_key"),
            Resolution::Unique(s) if s.is_test
        ));
        assert!(matches!(
            idx.resolve_test("retries_are_idempotent"),
            Resolution::Unique(_)
        ));
        assert_eq!(idx.resolve_test("rejects_duplicates"), Resolution::Missing);
        assert_eq!(idx.resolve_test("tests::helper"), Resolution::Missing);
    }

    #[test]
    fn rename_hint_requires_a_unique_body() {
        let idx = index("pub fn a() { 1 + 2; }\npub fn b() {}\npub fn c() {}\n");
        let a = unique(&idx, "a");
        assert_eq!(idx.find_by_body_hash(&a.body_hash).unwrap().fqn, a.fqn);
        let b = unique(&idx, "b");
        assert!(idx.find_by_body_hash(&b.body_hash).is_none());
    }

    #[test]
    fn path_queries_match_files_and_directories_only() {
        assert!(path_matches(
            Path::new("crates/a/src/lib.rs"),
            "crates/a/src/lib.rs"
        ));
        assert!(path_matches(
            Path::new("crates/a/src/lib.rs"),
            "./crates/a/"
        ));
        assert!(!path_matches(Path::new("crates/a/src/lib.rs"), "lib.rs"));
        assert!(!path_matches(Path::new("crates/ab/src/lib.rs"), "crates/a"));
    }

    struct TempRepo(PathBuf);

    impl TempRepo {
        fn new(name: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("ply_ast_test_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn write(&self, rel: &str, bytes: &[u8]) {
            let path = self.0.join(rel);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).unwrap();
            }
            fs::write(path, bytes).unwrap();
        }
    }

    impl Drop for TempRepo {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// A repository under review can ship links and a `ply.toml` that point
    /// at the user's own files. Indexing them would put their names and code
    /// into `ply check`, `ply ui`, and a published `ply build`, so they are
    /// listed as unreadable instead. A link that stays inside is still read.
    #[cfg(unix)]
    #[test]
    fn build_from_repo_reads_nothing_outside_the_repository() {
        use std::os::unix::fs::symlink;

        let outside = TempRepo::new("outside_target");
        outside.write("secret.py", b"def outside_secret():\n    return 1\n");
        outside.write("lib/more.py", b"def outside_more():\n    return 2\n");
        let repo = TempRepo::new("outside_repo");
        repo.write("src/real.py", b"def inside():\n    return 3\n");
        repo.write("shared/util.py", b"def shared_util():\n    return 4\n");
        symlink(outside.0.join("secret.py"), repo.0.join("src/leak.py")).unwrap();
        symlink(repo.0.join("shared/util.py"), repo.0.join("src/util.py")).unwrap();
        symlink(outside.0.join("lib"), repo.0.join("linked_root")).unwrap();
        let escape = format!("../{}", outside.0.file_name().unwrap().to_string_lossy());

        let roots = vec!["src".to_string(), "linked_root".to_string(), escape.clone()];
        let idx = SymbolIndex::build_with(&repo.0, &roots, &IndexOptions::default()).unwrap();
        let mut names: Vec<&str> = idx.symbols().iter().map(|s| s.fqn.as_str()).collect();
        names.sort_unstable();
        assert_eq!(names, ["src::real::inside", "src::util::shared_util"]);
        let mut skipped: Vec<(String, &str)> = idx
            .unreadable_files()
            .iter()
            .map(|(p, why)| (p.to_string_lossy().to_string(), why.as_str()))
            .collect();
        skipped.sort();
        let mut expected = vec![
            (escape, OUTSIDE_ROOT),
            ("linked_root".to_string(), OUTSIDE_ROOT),
            ("src/leak.py".to_string(), OUTSIDE_ROOT),
        ];
        expected.sort();
        assert_eq!(skipped, expected);
    }

    #[test]
    fn build_from_repo_skips_venv_and_vendor_dirs() {
        let repo = TempRepo::new("skips_dirs");
        repo.write("src/main.py", b"def live():\n    return 1\n");
        repo.write(".venv/lib/site.py", b"def vendored_venv():\n    return 2\n");
        repo.write("vendor/pkg/mod.go", b"package pkg\nfunc VendoredGo() {}\n");
        repo.write("dist/bundle.ts", b"export function bundled() {}\n");

        let idx = SymbolIndex::build_from_repo(&repo.0, &[".".to_string()]).unwrap();
        let fqns: Vec<&str> = idx.symbols().iter().map(|s| s.fqn.as_str()).collect();
        assert_eq!(fqns, vec!["src::main::live"]);
    }

    /// `ply init` writes `code = ["."]` for a repository with its code at
    /// the root, and a git worktree under `.claude/worktrees/` holds a full
    /// copy of that code, so indexing the copy made every anchor into the
    /// code ambiguous. A directory below a root that holds its own `.git` is
    /// another checkout and is skipped. Other dot folders are still walked,
    /// and a root that names a nested checkout is indexed.
    #[test]
    fn build_from_repo_skips_nested_checkouts() {
        let repo = TempRepo::new("nested_checkouts");
        repo.write(
            "main.go",
            b"package main\n\nfunc Hello() string { return \"hi\" }\n",
        );
        repo.write(
            ".github/scripts/release.py",
            b"def release():\n    return 1\n",
        );
        repo.write(
            ".claude/worktrees/a/.git",
            b"gitdir: ../../../.git/worktrees/a\n",
        );
        repo.write(
            ".claude/worktrees/a/main.go",
            b"package main\n\nfunc Hello() string { return \"hi\" }\n",
        );
        repo.write("third_party/lib/.git/HEAD", b"ref: refs/heads/main\n");
        repo.write("third_party/lib/util.py", b"def helper():\n    return 2\n");

        let idx = SymbolIndex::build_from_repo(&repo.0, &[".".to_string()]).unwrap();
        let mut files: Vec<PathBuf> = idx.symbols().iter().map(|s| s.file.clone()).collect();
        files.sort();
        files.dedup();
        assert_eq!(
            files,
            [
                PathBuf::from(".github/scripts/release.py"),
                PathBuf::from("main.go"),
            ]
        );
        assert_eq!(unique(&idx, "Hello").file, PathBuf::from("main.go"));

        let named =
            SymbolIndex::build_from_repo(&repo.0, &["third_party/lib".to_string()]).unwrap();
        assert_eq!(named.total_files(), 1);
        assert!(matches!(named.resolve("helper"), Resolution::Unique(_)));
    }

    #[test]
    fn build_from_repo_records_non_utf8_files_without_aborting() {
        let repo = TempRepo::new("non_utf8");
        repo.write("src/ok.rs", b"pub fn fine() {}\n");
        repo.write("src/bad.rs", &[0xff, 0xfe, 0x00, 0x80]);

        let idx = SymbolIndex::build_from_repo(&repo.0, &["src".to_string()]).unwrap();
        assert_eq!(unique(&idx, "fine").fqn, "ok::fine");
        assert_eq!(idx.unreadable_files().len(), 1);
        assert_eq!(idx.unreadable_files()[0].0, PathBuf::from("src/bad.rs"));
        assert!(!idx.unreadable_files()[0].1.is_empty());
    }

    /// Eleven bytes of JavaScript send tree-sitter's error recovery into a
    /// search that took two minutes. Anyone can commit such a file, so it
    /// must not hang every command that indexes the repository: its parse
    /// stops, the file is listed as unreadable, and the rest is indexed.
    #[test]
    fn a_file_that_is_too_slow_to_parse_is_skipped() {
        let repo = TempRepo::new("too_slow");
        repo.write("src/ok.js", b"export function fine() {}\n");
        repo.write("src/slow.js", b"{r(()o=(=1}");
        repo.write("src/slow.tsx", b"{r(()o=(=1}");

        let started = std::time::Instant::now();
        let idx = SymbolIndex::build_from_repo(&repo.0, &["src".to_string()]).unwrap();
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
        assert_eq!(unique(&idx, "fine").fqn, "src::ok::fine");
        let skipped: Vec<_> = idx
            .unreadable_files()
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        assert_eq!(
            skipped,
            vec![PathBuf::from("src/slow.js"), PathBuf::from("src/slow.tsx")]
        );
        assert!(idx.unreadable_files()[0].1.contains("took too long"));
    }

    /// A failed assertion in a grammar's C scanner stopped every command that
    /// indexes the repository, with no other file read. The file must be
    /// listed with the reason instead, and the rest indexed.
    #[test]
    fn a_file_that_would_abort_the_grammar_is_skipped() {
        let repo = TempRepo::new("scanner_abort");
        let name = "A".repeat(256);
        let code = "  # some code here\n".repeat(16);
        repo.write("src/ok.rb", b"def fine\nend\n");
        repo.write(
            "src/long_name.rb",
            format!("def foo\n  x = <<{name}\nbody\n{name}\nend\n").as_bytes(),
        );
        repo.write(
            "src/half_typed.rb",
            format!("def foo\n  x = <<'\n{code}  y = 'done'\nend\n").as_bytes(),
        );

        let idx = SymbolIndex::build_from_repo(&repo.0, &["src".to_string()]).unwrap();
        assert_eq!(unique(&idx, "fine").file, PathBuf::from("src/ok.rb"));
        assert_eq!(idx.total_files(), 1);
        let mut skipped = idx.unreadable_files().to_vec();
        skipped.sort();
        let files: Vec<_> = skipped.iter().map(|(file, _)| file.as_path()).collect();
        assert_eq!(
            files,
            [
                Path::new("src/half_typed.rb"),
                Path::new("src/long_name.rb")
            ]
        );
        assert!(skipped.iter().all(|(_, why)| why.contains("heredoc name")));
    }

    /// Each thread reuses one parser per grammar. A parser whose parse was
    /// stopped resumes that parse the next time unless it is reset, so the
    /// next file on the thread would get the slow file's tree, or none.
    #[test]
    fn a_stopped_parse_does_not_leak_into_the_next_file() {
        let language = lang::for_extension("js").unwrap();
        let mut parsers = Parsers::new();
        let slow = parse_file(
            language,
            Path::new("slow.js"),
            Vec::new(),
            "{r(()o=(=1}",
            &mut parsers,
        );
        assert!(slow.unwrap_err().is::<Skipped>());
        let (records, syntax_error) = parse_file(
            language,
            Path::new("ok.js"),
            Vec::new(),
            "export function fine() {}\n",
            &mut parsers,
        )
        .unwrap();
        assert!(!syntax_error);
        let names: Vec<&str> = records.iter().map(|r| r.fqn.as_str()).collect();
        assert_eq!(names, vec!["fine"]);
    }

    /// A source file nested thousands of levels deep, such as a generated
    /// `a + b + ...` chain, overflowed the stack and aborted every command
    /// that indexes the repository. Such a file must index on any thread,
    /// including one with the 2 MiB default stack, and a file deeper than
    /// the limit is skipped, not fatal.
    #[test]
    fn deeply_nested_files_never_overflow_the_stack() {
        let chain = |terms: usize| {
            let terms = vec!["\"a\""; terms].join(" + ");
            format!("export const s = {terms};\nexport function after() {{}}\n")
        };
        let parens = |n: usize| {
            format!(
                "pub fn deep() -> i32 {{ {}1{} }}\n",
                "(".repeat(n),
                ")".repeat(n)
            )
        };
        let repo = TempRepo::new("deep");
        repo.write("src/chain.ts", chain(5_000).as_bytes());
        repo.write("src/parens.rs", parens(4_000).as_bytes());
        repo.write("src/too_deep.ts", chain(12_000).as_bytes());

        let idx = std::thread::Builder::new()
            .stack_size(2 << 20)
            .spawn(move || {
                let idx = SymbolIndex::build_from_repo(&repo.0, &["src".to_string()]).unwrap();
                let single = SymbolIndex::index_single_source(
                    &repo.0,
                    Path::new("src/chain.ts"),
                    &chain(5_000),
                )
                .unwrap();
                assert_eq!(unique(&single, "after").fqn, "src::chain::after");
                idx
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(unique(&idx, "after").fqn, "src::chain::after");
        assert_eq!(unique(&idx, "deep").fqn, "parens::deep");
        assert_eq!(
            idx.unreadable_files().to_vec(),
            vec![(PathBuf::from("src/too_deep.ts"), TOO_DEEP.to_string())]
        );
    }

    /// Everything an index holds, for comparing two builds.
    type Snapshot = (
        Vec<SymbolRecord>,
        Vec<PathBuf>,
        BTreeMap<String, usize>,
        Vec<(PathBuf, String)>,
        usize,
    );

    fn snapshot(idx: &SymbolIndex) -> Snapshot {
        (
            idx.symbols().to_vec(),
            idx.files_with_syntax_errors().to_vec(),
            idx.unsupported_files().clone(),
            idx.unreadable_files().to_vec(),
            idx.total_files(),
        )
    }

    /// A repository with every adapter, two syntax errors, two unreadable
    /// files, and an unindexed file. Two of each show whether a build lists
    /// them in walk order.
    fn mixed_repo(name: &str) -> TempRepo {
        let repo = TempRepo::new(name);
        repo.write("Cargo.toml", b"[package]\nname = \"billing\"\n");
        repo.write(
            "src/lib.rs",
            b"pub fn charge(amount: u64) -> u64 { amount + 1 }\n#[test]\nfn charges() {}\n",
        );
        repo.write(
            "web/cart.ts",
            b"export class Cart { total(): number { return 1; } }\n",
        );
        repo.write(
            "web/cart.test.js",
            b"describe('cart', () => { it('totals', () => {}); });\n",
        );
        repo.write("py/billing.py", b"def refund(x):\n    return x\n");
        repo.write(
            "go/billing.go",
            b"package billing\nfunc Settle() int { return 1 }\n",
        );
        repo.write(
            "proto/billing.proto",
            b"syntax = \"proto3\";\nmessage Invoice { int64 id = 1; }\n",
        );
        repo.write(
            "db/schema.sql",
            b"\\echo nope\nCREATE TABLE invoices (id int);\n",
        );
        repo.write("py/broken.py", b"def settle(:\n    return\n");
        repo.write("src/bad.rs", &[0xff, 0xfe]);
        repo.write("go/bad.go", &[0xc3, 0x28]);
        repo.write("src/App.java", b"class App {}\n");
        repo
    }

    fn build(repo: &TempRepo, cache: Option<&CacheConfig>, threads: usize) -> SymbolIndex {
        let options = IndexOptions {
            cache: cache.cloned(),
            threads,
        };
        SymbolIndex::build_with(&repo.0, &[".".to_string()], &options).unwrap()
    }

    fn cache_in(dir: &TempRepo, fingerprint: &str) -> CacheConfig {
        CacheConfig {
            dir: dir.0.clone(),
            program: "ply".to_string(),
            fingerprint: fingerprint.to_string(),
        }
    }

    /// A pull request controls every file in the checkout. If Ply read a
    /// cache from there, the pull request could commit one whose entries
    /// carry the hashes of the code before its change, and `ply check` would
    /// pass on drifted code. A cache directory inside the repository is
    /// neither read nor written, even when its cache is valid.
    #[test]
    fn a_cache_inside_the_repository_is_never_used() {
        let repo = mixed_repo("cache_inside");
        let outside = TempRepo::new("cache_inside_dir");
        let warm = cache_in(&outside, "test");
        build(&repo, Some(&warm), 0);
        assert_eq!(build(&repo, Some(&warm), 0).stats().files_cached, 8);

        // The same valid cache file, planted in the checkout.
        let planted = repo.0.join(".ply-cache");
        fs::create_dir_all(&planted).unwrap();
        for entry in fs::read_dir(&outside.0).unwrap() {
            let entry = entry.unwrap();
            fs::copy(entry.path(), planted.join(entry.file_name())).unwrap();
        }
        let before = fs::read_dir(&planted).unwrap().count();
        let inside = CacheConfig {
            dir: planted.clone(),
            ..warm.clone()
        };
        assert_eq!(build(&repo, Some(&inside), 0).stats().files_cached, 0);
        // A link to the checkout is the checkout.
        let link = TempRepo::new("cache_inside_link");
        let linked = link.0.join("to-repo");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&repo.0, &linked).unwrap();
            let via_link = CacheConfig {
                dir: linked.join(".ply-cache").join("not-yet"),
                ..warm
            };
            assert_eq!(build(&repo, Some(&via_link), 0).stats().files_cached, 0);
            assert!(!planted.join("not-yet").exists(), "nothing written");
        }
        assert_eq!(fs::read_dir(&planted).unwrap().count(), before);
    }

    /// The cache and the threads change how long an index takes, never what
    /// it holds. If they did, `ply check` would pass or fail depending on
    /// what ran before it.
    #[test]
    fn cached_and_parallel_builds_equal_a_serial_build_without_a_cache() {
        let repo = mixed_repo("cache_equal");
        let dir = TempRepo::new("cache_equal_dir");
        let cache = cache_in(&dir, "test");
        let serial = build(&repo, None, 1);
        assert!(serial.total_symbols() > 8);
        assert_eq!(
            serial.files_with_syntax_errors(),
            [
                PathBuf::from("db/schema.sql"),
                PathBuf::from("py/broken.py")
            ]
        );
        let unreadable: Vec<_> = serial
            .unreadable_files()
            .iter()
            .map(|(p, _)| p.clone())
            .collect();
        assert_eq!(
            unreadable,
            [PathBuf::from("go/bad.go"), PathBuf::from("src/bad.rs")]
        );

        for threads in [0, 2, 8] {
            assert_eq!(
                snapshot(&build(&repo, None, threads)),
                snapshot(&serial),
                "{threads}"
            );
        }
        let cold = build(&repo, Some(&cache), 0);
        assert_eq!(snapshot(&cold), snapshot(&serial));
        assert_eq!(cold.stats().files_cached, 0);
        let warm = build(&repo, Some(&cache), 0);
        assert_eq!(snapshot(&warm), snapshot(&serial));
        assert_eq!(
            warm.stats(),
            IndexStats {
                files: 8,
                symbols: serial.total_symbols(),
                files_cached: 8,
                files_parsed: 0,
            }
        );
    }

    /// The cache is keyed by content, not by size or modification time, so an
    /// edit that a tool such as `cp -p` or `tar -x` hides from both is still
    /// indexed. Only the edited file is parsed.
    #[test]
    fn an_edit_that_keeps_size_and_modification_time_is_indexed() {
        let repo = mixed_repo("cache_mtime");
        let dir = TempRepo::new("cache_mtime_dir");
        let cache = cache_in(&dir, "test");
        build(&repo, Some(&cache), 0);

        let path = repo.0.join("src/lib.rs");
        let modified = fs::metadata(&path).unwrap().modified().unwrap();
        let before = fs::read(&path).unwrap();
        let after = String::from_utf8(before.clone())
            .unwrap()
            .replace("+ 1", "+ 2");
        assert_eq!(before.len(), after.len());
        fs::write(&path, &after).unwrap();
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(modified)
            .unwrap();

        let warm = build(&repo, Some(&cache), 0);
        assert_eq!(snapshot(&warm), snapshot(&build(&repo, None, 1)));
        assert_eq!(warm.stats().files_parsed, 1);
        // The run after the edit rewrote the cache, so the next run parses
        // nothing.
        assert_eq!(build(&repo, Some(&cache), 0).stats().files_parsed, 0);
        assert_ne!(
            unique(&warm, "charge").body_hash,
            unique(&build(&mixed_repo("cache_mtime_old"), None, 1), "charge").body_hash
        );
    }

    /// A file's names come from its manifest as well as its content. Renaming
    /// a crate must rename its symbols even though no source file changed.
    #[test]
    fn a_manifest_change_reindexes_the_files_whose_names_change() {
        let repo = mixed_repo("cache_manifest");
        let dir = TempRepo::new("cache_manifest_dir");
        let cache = cache_in(&dir, "test");
        assert_eq!(
            unique(&build(&repo, Some(&cache), 0), "charge").fqn,
            "billing::charge"
        );

        repo.write("Cargo.toml", b"[package]\nname = \"payments\"\n");
        let warm = build(&repo, Some(&cache), 0);
        assert_eq!(unique(&warm, "charge").fqn, "payments::charge");
        assert_eq!(snapshot(&warm), snapshot(&build(&repo, None, 1)));
        assert_eq!(warm.stats().files_parsed, 1);
    }

    /// A deleted file's symbols must not come back from the cache, and its
    /// entry leaves the cache file so the cache doesn't grow without bound.
    #[test]
    fn a_deleted_file_leaves_the_index_and_the_cache() {
        let repo = mixed_repo("cache_delete");
        let dir = TempRepo::new("cache_delete_dir");
        let cache = cache_in(&dir, "test");
        build(&repo, Some(&cache), 0);
        let cache_file = || {
            fs::read_dir(&dir.0)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path()
        };
        assert!(fs::read_to_string(cache_file())
            .unwrap()
            .contains("go/billing.go"));

        fs::remove_file(repo.0.join("go/billing.go")).unwrap();
        let warm = build(&repo, Some(&cache), 0);
        assert_eq!(warm.resolve("Settle"), Resolution::Missing);
        assert_eq!(snapshot(&warm), snapshot(&build(&repo, None, 1)));
        assert!(!fs::read_to_string(cache_file())
            .unwrap()
            .contains("go/billing.go"));
    }

    /// A damaged cache, or one that another build of Ply wrote, is ignored
    /// and replaced. Trusting it would serve hashes that no adapter computed
    /// from this content.
    #[test]
    fn a_damaged_or_foreign_cache_is_ignored_and_replaced() {
        let repo = mixed_repo("cache_damaged");
        let dir = TempRepo::new("cache_damaged_dir");
        let cache = cache_in(&dir, "test");
        let expected = snapshot(&build(&repo, None, 1));
        build(&repo, Some(&cache), 0);
        let file = fs::read_dir(&dir.0)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let good = fs::read(&file).unwrap();

        // A changed hash digit leaves valid JSON, so only the checksum can
        // tell that the entries were damaged.
        let mut edited = good.clone();
        let digit = good
            .windows(12)
            .position(|w| w == b"\"sig_hash\":\"")
            .unwrap()
            + 12;
        edited[digit] = if edited[digit] == b'0' { b'1' } else { b'0' };
        let damaged: [Vec<u8>; 4] = [
            good[..good.len() / 2].to_vec(),
            edited,
            b"not a cache".to_vec(),
            Vec::new(),
        ];
        for bytes in damaged {
            fs::write(&file, &bytes).unwrap();
            let idx = build(&repo, Some(&cache), 0);
            assert_eq!(snapshot(&idx), expected);
            assert_eq!(idx.stats().files_cached, 0);
            assert_eq!(fs::read(&file).unwrap(), good);
        }

        let other = cache_in(&dir, "another build");
        assert_eq!(build(&repo, Some(&other), 0).stats().files_cached, 0);
        let idx = build(&repo, Some(&other), 0);
        assert_eq!(snapshot(&idx), expected);
        assert_eq!(idx.stats().files_cached, 8);
    }

    /// A debug build and a release build of Ply, or the CLI and an editor,
    /// can index one repository in turn. Each keeps its own cache, so neither
    /// finds the other's cache and discards it.
    #[test]
    fn two_programs_keep_separate_caches() {
        let repo = mixed_repo("cache_programs");
        let dir = TempRepo::new("cache_programs_dir");
        let release = cache_in(&dir, "release build");
        let debug = CacheConfig {
            program: "target/debug/ply".to_string(),
            ..cache_in(&dir, "debug build")
        };
        build(&repo, Some(&release), 0);
        assert_eq!(build(&repo, Some(&debug), 0).stats().files_cached, 0);
        assert_eq!(build(&repo, Some(&release), 0).stats().files_cached, 8);
        assert_eq!(build(&repo, Some(&debug), 0).stats().files_cached, 8);
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 2);
    }

    /// A cache directory that can't be written, as in a read-only CI
    /// environment, costs speed, never an error or a different index.
    #[test]
    fn an_unwritable_cache_directory_does_not_change_the_index() {
        let repo = mixed_repo("cache_unwritable");
        let dir = TempRepo::new("cache_unwritable_dir");
        let blocked = dir.0.join("not-a-dir");
        fs::write(&blocked, b"a file where the cache directory should be").unwrap();
        let cache = CacheConfig {
            dir: blocked,
            program: "ply".to_string(),
            fingerprint: "test".to_string(),
        };
        let expected = snapshot(&build(&repo, None, 1));
        for _ in 0..2 {
            let idx = build(&repo, Some(&cache), 0);
            assert_eq!(snapshot(&idx), expected);
            assert_eq!(idx.stats().files_cached, 0);
        }
    }

    /// An editor and a pre-commit hook can index the same repository at the
    /// same time, even with different code roots. Each write replaces the
    /// cache whole, so the cache that's left is one complete write: never a
    /// mix of two, which the checksum would reject.
    #[test]
    fn concurrent_builds_leave_a_complete_cache() {
        let repo = mixed_repo("cache_concurrent");
        let dir = TempRepo::new("cache_concurrent_dir");
        let cache = cache_in(&dir, "test");
        let options = IndexOptions {
            cache: Some(cache.clone()),
            threads: 2,
        };
        let roots = [vec![".".to_string()], vec!["src".to_string()]];
        let expected = roots.clone().map(|r| {
            snapshot(&SymbolIndex::build_with(&repo.0, &r, &IndexOptions::default()).unwrap())
        });
        for _ in 0..4 {
            std::thread::scope(|scope| {
                let builds: Vec<_> = (0..16)
                    .map(|i| {
                        let (roots, options) = (&roots[i % 2], &options);
                        let repo = &repo.0;
                        scope.spawn(move || {
                            snapshot(&SymbolIndex::build_with(repo, roots, options).unwrap())
                        })
                    })
                    .collect();
                for (i, result) in builds.into_iter().enumerate() {
                    assert_eq!(result.join().unwrap(), expected[i % 2]);
                }
            });
            let names: Vec<_> = fs::read_dir(&dir.0)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect();
            assert_eq!(names.len(), 1, "{names:?}");
            // The cache left is the whole repository's or `src`'s. Both hold
            // `src/lib.rs`, so a damaged cache is the only way to parse it.
            let idx = build(&repo, Some(&cache), 1);
            assert_eq!(snapshot(&idx), expected[0]);
            assert!(
                [1, 8].contains(&idx.stats().files_cached),
                "{:?}",
                idx.stats()
            );
        }
    }

    /// Workers read files while the cache loads, and look them up once it
    /// has. A file that the cache doesn't hold is read again before it's
    /// parsed, so an edit made in between is indexed, and its cache entry
    /// holds the hash of the bytes that were parsed, not of the older ones.
    #[test]
    fn files_read_before_the_cache_loads_are_looked_up_after_it_loads() {
        let repo = TempRepo::new("cache_deferred");
        let dir = TempRepo::new("cache_deferred_dir");
        let config = cache_in(&dir, "test");
        repo.write("src/a.rs", b"pub fn first() {}\n");
        repo.write("src/b.rs", b"pub fn kept() {}\n");
        build(&repo, Some(&config), 1);
        repo.write("src/a.rs", b"pub fn second() {}\n");

        let rust = lang::for_extension("rs").unwrap();
        let source = |rel: &str| SourceFile {
            path: repo.0.join(rel),
            rel: PathBuf::from(rel),
            language: rust,
            scope: rust.module_scope(Path::new(rel), None),
        };
        let loaded = OnceLock::new();
        let reads = ReadPermits::new(1);
        let mut worker = Worker::new(true, &loaded, &reads);
        worker.index(0, source("src/a.rs"));
        worker.index(1, source("src/b.rs"));
        assert_eq!((worker.done.len(), worker.deferred.len()), (0, 2));

        let third = b"pub fn third() {}\n";
        repo.write("src/a.rs", third);
        let cache = cache::Cache::load(&config, &repo.0).unwrap();
        assert!(loaded.set(Some(cache)).is_ok());
        let mut done = worker.finish();
        done.sort_by_key(|(i, ..)| *i);

        let Ok(Outcome::Parsed { records, entry, .. }) = &done[0].2 else {
            panic!("expected src/a.rs to be parsed");
        };
        let names: Vec<&str> = records.iter().map(|r| r.fqn.as_str()).collect();
        assert_eq!(names, ["a::third"]);
        let expected = cache::Entry::new(
            Path::new("src/a.rs"),
            cache::content_hash(third),
            vec!["a".to_string()],
            false,
            records,
        );
        assert_eq!(entry, &expected);
        assert!(matches!(done[1].2, Ok(Outcome::Cached)));
    }

    #[test]
    fn resolve_handles_dotted_and_slash_module_segments_as_fallback() {
        let idx = SymbolIndex::from_sources(&[
            (
                "src/billing.ts",
                r#"declare module "./styles.css" {
  export const classes: Record<string, string>;
}
"#,
            ),
            (
                "src/a.rs",
                "pub struct Config; impl Config { pub fn load() {} }",
            ),
            (
                "src/b.rs",
                "pub struct Config; impl Config { pub fn load() {} }",
            ),
        ])
        .unwrap();

        assert_eq!(
            unique(&idx, "./styles.css::classes").fqn,
            "src::billing::./styles.css::classes"
        );
        assert_eq!(
            unique(&idx, "src/b.rs::Config::load").fqn,
            "b::Config::load"
        );
    }

    #[test]
    fn symbol_at_returns_innermost_enclosing_symbol() {
        let idx = SymbolIndex::from_sources(&[(
            "src/mod.ts",
            r#"export class Service {
  handle(): number {
    return 42;
  }
}
"#,
        )])
        .unwrap();

        let method = idx.symbol_at(Path::new("./src/mod.ts"), 3).unwrap();
        assert_eq!(method.fqn, "src::mod::Service::handle");

        let class_only = idx.symbol_at(Path::new("src/mod.ts"), 1).unwrap();
        assert_eq!(class_only.fqn, "src::mod::Service");

        assert!(idx.symbol_at(Path::new("src/mod.ts"), 99).is_none());
        assert!(idx.symbol_at(Path::new("src/other.ts"), 3).is_none());
    }

    #[test]
    fn path_matches_accepts_dot_for_repo_root() {
        assert!(path_matches(Path::new("crates/a/src/lib.rs"), "."));
        assert!(path_matches(Path::new("crates/a/src/lib.rs"), "./"));
        assert!(path_matches(Path::new("crates/a/src/lib.rs"), "./."));
        assert!(!path_matches(Path::new("crates/a/src/lib.rs"), ""));
    }

    /// `ply symbols` prints the anchor from `anchor_for`, and an author
    /// copies it into a doc. Each case is a way that a guessed name fails
    /// `ply check`: a short name that two symbols share, a test and a
    /// function with one name, a protobuf or SQL name written with `::`, and
    /// two files that declare one full name.
    #[test]
    fn anchor_for_gives_the_shortest_name_that_only_the_symbol_matches() {
        let repo = TempRepo::new("anchor_for");
        repo.write(
            "src/a.rs",
            b"pub fn charge() {}\npub struct Ledger;\nimpl Ledger {\n    pub fn post(&self) {}\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn settles() {}\n}\n",
        );
        repo.write(
            "src/b.rs",
            b"pub fn charge() {}\npub fn settles() {}\n#[cfg(unix)]\npub fn os() {}\n#[cfg(windows)]\npub fn os() {}\n",
        );
        repo.write("src/x.rs", b"pub fn dup() {}\n");
        repo.write("src/x/mod.rs", b"pub fn dup() {}\n");
        repo.write(
            "proto/billing.proto",
            b"syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { int64 id = 1; }\nmessage Refund { int64 id = 1; }\n",
        );
        repo.write(
            "db/schema.sql",
            b"CREATE TABLE invoices (id int, amount_cents int);\nCREATE TABLE refunds (id int);\n",
        );
        let roots = ["src", "proto", "db"].map(String::from);
        let idx = SymbolIndex::build_from_repo(&repo.0, &roots).unwrap();
        let anchor = |file: &str, line: usize| {
            let symbol = idx
                .symbols()
                .iter()
                .find(|s| {
                    s.file == Path::new(file)
                        && s.line == line
                        && s.kind != "column"
                        && s.kind != "field"
                })
                .unwrap_or_else(|| panic!("no symbol at {file}:{line}"));
            idx.anchor_for(symbol)
        };
        let some = |text: &str| Some(text.to_string());

        // Unique short names need no qualifier, whatever they are nested in.
        assert_eq!(anchor("src/a.rs", 2), some("sym:Ledger"));
        assert_eq!(anchor("src/a.rs", 4), some("sym:post"));
        // `charge` alone is ambiguous, so each gets one more segment.
        assert_eq!(anchor("src/a.rs", 1), some("sym:a::charge"));
        assert_eq!(anchor("src/b.rs", 1), some("sym:b::charge"));
        // A `test` anchor matches test functions only, so the test keeps its
        // short name. A `sym` anchor matches both, so the function doesn't.
        assert_eq!(anchor("src/a.rs", 9), some("test:settles"));
        assert_eq!(anchor("src/b.rs", 2), some("sym:b::settles"));
        // Two files declare `x::dup`, so only the file's path tells them apart.
        assert_eq!(anchor("src/x.rs", 1), some("sym:src/x.rs::x::dup"));
        assert_eq!(anchor("src/x/mod.rs", 1), some("sym:src/x/mod.rs::x::dup"));
        // Protobuf and SQL names take their own kinds and are written with dots.
        assert_eq!(anchor("proto/billing.proto", 3), some("proto:Invoice"));
        assert_eq!(anchor("db/schema.sql", 2), some("table:refunds"));
        let named = |fqn: &str| {
            let symbol = idx.symbols().iter().find(|s| s.fqn == fqn).unwrap();
            idx.anchor_for(symbol)
        };
        assert_eq!(named("billing::v1::Refund::id"), some("proto:Refund.id"));
        assert_eq!(named("invoices::id"), some("table:invoices.id"));
        assert_eq!(named("invoices::amount_cents"), some("table:amount_cents"));
        // Two `#[cfg]` variants share a full name and a file. No anchor names
        // one of them, and an anchor that named "the first" would hide the other.
        assert_eq!(anchor("src/b.rs", 4), None);
        assert_eq!(anchor("src/b.rs", 6), None);
    }

    /// A file in a language that no adapter reads must be counted. If the
    /// walk skipped it without a count, a repository written in Kotlin or
    /// C++ would pass `ply check` with an empty index and no note that says
    /// why its `sym` anchors can't resolve.
    #[test]
    fn common_languages_without_an_adapter_are_counted_not_skipped() {
        let repo = TempRepo::new("unsupported_languages");
        for ext in ["kt", "swift", "cpp", "cs", "php", "vue"] {
            repo.write(&format!("src/a.{ext}"), b"x\n");
            repo.write(&format!("src/b.{ext}"), b"x\n");
        }
        repo.write("src/notes.txt", b"not source\n");
        repo.write("src/lib.rs", b"pub fn indexed() {}\n");

        let idx = SymbolIndex::build_from_repo(&repo.0, &["src".to_string()]).unwrap();

        let counted: Vec<(&str, usize)> = idx
            .unsupported_files()
            .iter()
            .map(|(ext, n)| (ext.as_str(), *n))
            .collect();
        assert_eq!(
            counted,
            [
                ("cpp", 2),
                ("cs", 2),
                ("kt", 2),
                ("php", 2),
                ("swift", 2),
                ("vue", 2)
            ],
            "a text file is not source, and the Rust file is indexed"
        );
        assert_eq!(idx.total_files(), 1);
    }

    /// The walk asks the adapters first, so an extension on both lists is
    /// indexed and never counted. Its entry in the unsupported list would
    /// then claim a gap that no longer exists; drop it when an adapter lands.
    #[test]
    fn no_adapter_reads_an_extension_listed_as_unsupported() {
        for ext in UNSUPPORTED_EXTENSIONS {
            assert!(
                lang::for_extension(ext).is_none(),
                "`.{ext}` is listed as unsupported, but an adapter reads it"
            );
        }
    }
}
