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

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tree_sitter::{Node, Parser};
use walkdir::WalkDir;

/// Extensions that Ply parses with a real grammar.
const SUPPORTED_EXTENSIONS: &[&str] = &["rs"];

/// Source extensions that Ply recognizes but cannot index. Files with these
/// extensions are counted and reported instead of being skipped silently.
const UNSUPPORTED_EXTENSIONS: &[&str] = &["ts", "tsx", "js", "jsx", "py", "go", "java", "proto"];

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
}

impl SymbolIndex {
    /// Indexes source files under `code_roots` to resolve `[[sym:...]]` anchors and compute drift hashes.
    pub fn build_from_repo(repo_root: &Path, code_roots: &[String]) -> Result<Self> {
        let mut index = Self::default();
        let mut crate_names: HashMap<PathBuf, Option<(PathBuf, String)>> = HashMap::new();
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
                if UNSUPPORTED_EXTENSIONS.contains(&ext) {
                    *index.unsupported.entry(ext.to_string()).or_default() += 1;
                    continue;
                }
                if !SUPPORTED_EXTENSIONS.contains(&ext) {
                    continue;
                }
                let raw = fs::read_to_string(path)
                    .with_context(|| format!("failed to read source file {}", path.display()))?;
                let rel = path.strip_prefix(repo_root).unwrap_or(path).to_path_buf();
                let scope = rust_module_scope(repo_root, &rel, &mut crate_names);
                index.add_rust_source(&rel, &scope, &raw)?;
            }
        }

        index.finish();
        Ok(index)
    }

    /// Builds an index from in-memory Rust sources. The module scope of each
    /// file is derived from its path alone, without reading `Cargo.toml`.
    pub fn from_sources(sources: &[(&str, &str)]) -> Result<Self> {
        let mut index = Self::default();
        for (path, src) in sources {
            let rel = PathBuf::from(path);
            let scope = module_segments_from_path(&rel);
            index.add_rust_source(&rel, &scope, src)?;
        }
        index.finish();
        Ok(index)
    }

    fn add_rust_source(&mut self, rel: &Path, scope: &[String], src: &str) -> Result<()> {
        let mut parser = Parser::new();
        parser
            .set_language(&tree_sitter_rust::LANGUAGE.into())
            .context("failed to load the Rust grammar")?;
        let tree = parser
            .parse(src, None)
            .with_context(|| format!("failed to parse {}", rel.display()))?;
        let mut scope = scope.to_vec();
        collect_rust_items(
            tree.root_node(),
            src.as_bytes(),
            rel,
            &mut scope,
            &mut self.symbols,
        );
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

/// Computes the module scope of a Rust file: the crate name from the nearest
/// `Cargo.toml`, followed by the module path derived from the file path.
fn rust_module_scope(
    repo_root: &Path,
    rel: &Path,
    cache: &mut HashMap<PathBuf, Option<(PathBuf, String)>>,
) -> Vec<String> {
    let mut dir = rel.parent().map(Path::to_path_buf).unwrap_or_default();
    let mut found: Option<(PathBuf, String)> = None;
    loop {
        let entry = cache
            .entry(dir.clone())
            .or_insert_with(|| read_crate_name(&repo_root.join(&dir)).map(|n| (dir.clone(), n)));
        if let Some(hit) = entry {
            found = Some(hit.clone());
            break;
        }
        if !dir.pop() {
            break;
        }
    }

    match found {
        Some((crate_dir, name)) => {
            let inner = rel.strip_prefix(&crate_dir).unwrap_or(rel);
            let mut scope = vec![name.replace('-', "_")];
            scope.extend(module_segments_from_path(inner));
            scope
        }
        None => module_segments_from_path(rel),
    }
}

fn read_crate_name(dir: &Path) -> Option<String> {
    let raw = fs::read_to_string(dir.join("Cargo.toml")).ok()?;
    let value: toml::Value = toml::from_str(&raw).ok()?;
    value
        .get("package")?
        .get("name")?
        .as_str()
        .map(str::to_string)
}

/// Maps `src/a/b.rs` to `[a, b]`, and `src/lib.rs`, `src/main.rs`, and `src/a/mod.rs` to their parent module.
fn module_segments_from_path(rel: &Path) -> Vec<String> {
    let mut parts: Vec<String> = rel
        .with_extension("")
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    if parts.first().map(String::as_str) == Some("src") {
        parts.remove(0);
    }
    if matches!(
        parts.last().map(String::as_str),
        Some("lib" | "main" | "mod")
    ) {
        parts.pop();
    }
    parts
}

fn collect_rust_items(
    node: Node,
    src: &[u8],
    file: &Path,
    scope: &mut Vec<String>,
    out: &mut Vec<SymbolRecord>,
) {
    let mut cursor = node.walk();
    let children: Vec<Node> = node.named_children(&mut cursor).collect();

    for (idx, child) in children.iter().enumerate() {
        let kind = match child.kind() {
            "function_item" | "function_signature_item" => "fn",
            "struct_item" => "struct",
            "enum_item" => "enum",
            "union_item" => "union",
            "trait_item" => "trait",
            "type_item" => "type",
            "const_item" => "const",
            "static_item" => "static",
            "mod_item" => "mod",
            "impl_item" => "impl",
            _ => continue,
        };

        if kind == "impl" {
            // An impl block is a scope, not a symbol: its methods are named `Type::method`.
            let Some(ty) = child
                .child_by_field_name("type")
                .and_then(|t| impl_type_name(node_text(t, src)))
            else {
                continue;
            };
            if let Some(body) = child.child_by_field_name("body") {
                scope.push(ty);
                collect_rust_items(body, src, file, scope, out);
                scope.pop();
            }
            continue;
        }

        let Some(name) = child
            .child_by_field_name("name")
            .map(|n| node_text(n, src).to_string())
        else {
            continue;
        };

        if kind == "mod" {
            if let Some(body) = child.child_by_field_name("body") {
                scope.push(name);
                collect_rust_items(body, src, file, scope, out);
                scope.pop();
            }
            continue;
        }

        let mut segments = scope.clone();
        segments.push(name.clone());

        let body_node = child.child_by_field_name("body");
        // Outer attributes are siblings of the item in the grammar. They change
        // what the item is (`#[derive]`, `#[serde(...)]`, `#[cfg]`, `#[ignore]`),
        // so they belong to its declaration.
        let attributes = outer_attributes(&children[..idx]);
        let mut sig_tokens = Vec::new();
        for attribute in &attributes {
            collect_tokens(*attribute, src, true, &mut sig_tokens);
        }
        collect_tokens(*child, src, true, &mut sig_tokens);
        let mut body_tokens = Vec::new();
        match body_node {
            Some(body) => collect_tokens(body, src, false, &mut body_tokens),
            None if kind == "fn" => {}
            None => collect_tokens(*child, src, false, &mut body_tokens),
        }

        out.push(SymbolRecord {
            fqn: segments.join("::"),
            segments,
            kind: kind.to_string(),
            is_test: kind == "fn" && has_test_attribute(&attributes, src),
            file: file.to_path_buf(),
            line: child.start_position().row + 1,
            sig_hash: hash_tokens(&sig_tokens),
            body_hash: hash_tokens(&body_tokens),
        });

        // Trait methods are anchorable as `Trait::method`.
        if kind == "trait" {
            if let Some(body) = body_node {
                scope.push(name);
                collect_rust_items(body, src, file, scope, out);
                scope.pop();
            }
        }
    }
}

/// Collects the leaf tokens under `node`, skipping comments. When
/// `skip_fn_bodies` is set, the body block of every function is skipped too,
/// which leaves only declarations.
fn collect_tokens<'a>(node: Node, src: &'a [u8], skip_fn_bodies: bool, out: &mut Vec<&'a str>) {
    if matches!(node.kind(), "line_comment" | "block_comment") {
        return;
    }
    if node.child_count() == 0 {
        let text = node_text(node, src);
        if !text.is_empty() {
            out.push(text);
        }
        return;
    }
    let skipped_body = if skip_fn_bodies && node.kind() == "function_item" {
        node.child_by_field_name("body").map(|b| b.id())
    } else {
        None
    };
    // In a one-element tuple the comma is syntax, not formatting: `(a,)` is a
    // tuple and `(a)` is not. Inside a macro the two cannot be told apart, so a
    // lone comma is kept there too.
    let lone_comma = matches!(
        node.kind(),
        "tuple_expression" | "tuple_type" | "tuple_pattern" | "token_tree"
    );
    let mut cursor = node.walk();
    let children: Vec<Node> = node.children(&mut cursor).collect();
    let commas = children.iter().filter(|c| c.kind() == ",").count();
    for (idx, child) in children.iter().enumerate() {
        if Some(child.id()) == skipped_body {
            continue;
        }
        let closes_list = children[idx + 1..]
            .iter()
            .find(|c| !matches!(c.kind(), "line_comment" | "block_comment"))
            .is_some_and(|c| c.kind() == ")");
        if lone_comma && commas == 1 && child.kind() == "," && closes_list {
            out.push(SIGNIFICANT_COMMA);
            continue;
        }
        // rustfmt ends a wrapped `where` clause with a comma. The token after
        // it (`{` or `;`) belongs to another node, so `hash_tokens` cannot see
        // that the comma is trailing.
        let ends_where_clause = node.kind() == "where_clause"
            && child.kind() == ","
            && children[idx + 1..]
                .iter()
                .all(|c| matches!(c.kind(), "line_comment" | "block_comment"));
        if ends_where_clause {
            continue;
        }
        collect_tokens(*child, src, skip_fn_bodies, out);
    }
}

/// A comma that `hash_tokens` must not treat as a trailing comma.
const SIGNIFICANT_COMMA: &str = ",\u{0}";

fn node_text<'a>(node: Node, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

/// Reduces an impl target such as `fmt::Wrapper<'a, T>` or `&mut Foo` to `Wrapper` or `Foo`.
fn impl_type_name(text: &str) -> Option<String> {
    let head = text.split('<').next().unwrap_or(text);
    let last = head.rsplit("::").next().unwrap_or(head);
    let word = last.split_whitespace().last().unwrap_or(last);
    let ident: String = word
        .trim_start_matches(|c: char| !(c.is_alphanumeric() || c == '_'))
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    (!ident.is_empty()).then_some(ident)
}

/// The attributes directly above an item, in source order. Comments between
/// them are skipped.
fn outer_attributes<'t>(preceding: &[Node<'t>]) -> Vec<Node<'t>> {
    let mut attributes: Vec<Node<'t>> = preceding
        .iter()
        .rev()
        .take_while(|n| {
            matches!(
                n.kind(),
                "attribute_item" | "line_comment" | "block_comment"
            )
        })
        .filter(|n| n.kind() == "attribute_item")
        .copied()
        .collect();
    attributes.reverse();
    attributes
}

/// True when an item's attributes include `#[test]` or a path attribute that
/// ends in `test`, such as `#[tokio::test]`.
fn has_test_attribute(attributes: &[Node], src: &[u8]) -> bool {
    attributes.iter().any(|n| {
        let text = node_text(*n, src);
        let inner = text.trim_start_matches("#[").trim_end_matches(']');
        let path = inner.split('(').next().unwrap_or(inner).trim();
        path.rsplit("::").next().map(str::trim) == Some("test")
    })
}

/// Hashes a token stream. A comma directly before a closing delimiter is
/// dropped, because formatters add and remove trailing commas when they rewrap
/// a list, and that is not a change to the code.
fn hash_tokens(tokens: &[&str]) -> String {
    let mut hasher = Sha256::new();
    for (idx, token) in tokens.iter().enumerate() {
        let next_closes = matches!(tokens.get(idx + 1), Some(&(")" | "]" | "}" | ">")));
        if *token == "," && next_closes {
            continue;
        }
        hasher.update(token.as_bytes());
        hasher.update([0x1f]);
    }
    hex::encode(hasher.finalize())[..16].to_string()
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

    #[test]
    fn impl_targets_reduce_to_the_type_name() {
        assert_eq!(
            impl_type_name("fmt::Wrapper<'a, T>").as_deref(),
            Some("Wrapper")
        );
        assert_eq!(impl_type_name("&mut Foo").as_deref(), Some("Foo"));
        assert_eq!(impl_type_name("dyn Handler").as_deref(), Some("Handler"));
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
