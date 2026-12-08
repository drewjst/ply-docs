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
//! Each language is read by an adapter in [`lang`]. The index itself knows
//! nothing about any one language.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use tree_sitter::Parser;
use walkdir::WalkDir;

pub mod lang;

pub use lang::{supported_languages, Language};

/// Source extensions that Ply recognizes but cannot index. Files with these
/// extensions are counted and reported instead of being skipped silently.
const UNSUPPORTED_EXTENSIONS: &[&str] = &["js", "jsx", "mjs", "cjs", "py", "go", "java", "proto"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SymbolRecord {
    /// Fully qualified name, for example `ply_core::graph::KnowledgeGraph::compile_context`.
    pub fqn: String,
    /// The `::`-separated segments of `fqn`.
    pub segments: Vec<String>,
    pub kind: String,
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
}

impl SymbolRecord {
    pub fn short_name(&self) -> &str {
        self.segments.last().map(String::as_str).unwrap_or("")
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
}

impl SymbolIndex {
    /// Indexes source files under `code_roots` to resolve `[[sym:...]]` anchors and compute drift hashes.
    pub fn build_from_repo(repo_root: &Path, code_roots: &[String]) -> Result<Self> {
        let mut index = Self::default();
        let mut manifests = lang::Manifests::new(repo_root);
        let mut seen: HashSet<PathBuf> = HashSet::new();

        for root in code_roots {
            let abs = repo_root.join(root);
            if !abs.exists() {
                continue;
            }
            for entry in WalkDir::new(&abs)
                .sort_by_file_name()
                .into_iter()
                .filter_entry(|e| {
                    let name = e.file_name().to_string_lossy();
                    name != "target" && name != "node_modules" && name != ".git"
                })
                .filter_map(Result::ok)
            {
                let path = entry.path();
                if !path.is_file() || !seen.insert(path.to_path_buf()) {
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                let Some(language) = lang::for_extension(ext) else {
                    if UNSUPPORTED_EXTENSIONS.contains(&ext) {
                        *index.unsupported.entry(ext.to_string()).or_default() += 1;
                    }
                    continue;
                };
                let raw = fs::read_to_string(path)
                    .with_context(|| format!("failed to read source file {}", path.display()))?;
                let rel = path.strip_prefix(repo_root).unwrap_or(path).to_path_buf();
                let scope = language.module_scope(&rel, Some(&mut manifests));
                index.add_source(language, &rel, scope, &raw)?;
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
        for (path, src) in sources {
            let rel = PathBuf::from(path);
            let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("");
            let language = lang::for_extension(ext)
                .with_context(|| format!("no language adapter for {path}"))?;
            let scope = language.module_scope(&rel, None);
            index.add_source(language, &rel, scope, src)?;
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
        let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("");
        let language = lang::for_extension(ext)
            .with_context(|| format!("no language adapter for {}", rel.display()))?;
        let scope = language.module_scope(rel, Some(&mut manifests));
        index.add_source(language, rel, scope, src)?;
        index.finish();
        Ok(index)
    }

    fn add_source(
        &mut self,
        language: &dyn Language,
        rel: &Path,
        mut scope: Vec<String>,
        src: &str,
    ) -> Result<()> {
        let ext = rel.extension().and_then(|e| e.to_str()).unwrap_or("");
        let mut parser = Parser::new();
        parser
            .set_language(&language.grammar(ext))
            .with_context(|| format!("failed to load the {} grammar", language.name()))?;
        let tree = parser
            .parse(src, None)
            .with_context(|| format!("failed to parse {}", rel.display()))?;
        let mut cx = lang::Collector::new(
            src.as_bytes(),
            rel,
            language.normalization(),
            &mut self.symbols,
        );
        language.collect(tree.root_node(), &mut cx, &mut scope);
        if tree.root_node().has_error() {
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

    fn resolve_filtered(
        &self,
        target: &str,
        keep: impl Fn(&SymbolRecord) -> bool,
    ) -> Resolution<'_> {
        let mut parts: Vec<&str> = target.split("::").map(str::trim).collect();
        if parts.iter().any(|p| p.is_empty()) {
            return Resolution::Missing;
        }
        let file_filter = if parts.len() > 1 && (parts[0].contains('/') || parts[0].contains('.')) {
            Some(parts.remove(0).replace('\\', "/"))
        } else {
            None
        };
        let Some(last) = parts.last() else {
            return Resolution::Missing;
        };

        let matches: Vec<&SymbolRecord> = self
            .by_short_name
            .get(*last)
            .into_iter()
            .flatten()
            .map(|&i| &self.symbols[i])
            .filter(|s| {
                s.segments.len() >= parts.len()
                    && s.segments[s.segments.len() - parts.len()..]
                        .iter()
                        .zip(&parts)
                        .all(|(a, b)| a == b)
            })
            .filter(|s| match &file_filter {
                Some(f) => path_matches(&s.file, f),
                None => true,
            })
            .filter(|s| keep(s))
            .collect();

        match matches.len() {
            0 => Resolution::Missing,
            1 => Resolution::Unique(matches[0]),
            _ => Resolution::Ambiguous(matches),
        }
    }

    /// Returns every symbol declared in the given repo-relative files or directories.
    pub fn symbols_in_paths(&self, paths: &[String]) -> Vec<&SymbolRecord> {
        self.symbols
            .iter()
            .filter(|s| paths.iter().any(|p| path_matches(&s.file, p)))
            .collect()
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
}

/// True when `file` is `query`, or when `query` is a directory that contains `file`.
/// Both paths are repo-relative. A leading `./` on the query is ignored.
pub fn path_matches(file: &Path, query: &str) -> bool {
    let file = file.to_string_lossy().replace('\\', "/");
    let query = query.replace('\\', "/");
    let query = query.trim_start_matches("./").trim_end_matches('/');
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
}
