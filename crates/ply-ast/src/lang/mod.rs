//! Language adapters.
//!
//! An adapter tells the index how to read one language: which file extensions
//! it owns, which tree-sitter grammar parses them, which syntax nodes are
//! anchorable symbols, how each symbol is named, which symbols are tests, and
//! which tokens are formatting. Hashing is shared: every adapter emits symbols
//! through a [`Collector`], which turns syntax nodes into token streams with
//! the adapter's [`Normalization`] and hashes them the same way.
//!
//! Adapters walk the syntax tree themselves instead of running the grammar's
//! `tags.scm` query. A tags query describes code navigation, not anchorable
//! API: the Rust query omits `const` and `static` items, matches functions that
//! are nested inside other function bodies, and reports no enclosing scope,
//! which a fully qualified name needs.

use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tree_sitter::Node;

use crate::SymbolRecord;

pub mod rust;

/// Every language that this build indexes.
const LANGUAGES: &[&dyn Language] = &[&rust::Rust];

/// The adapter that owns files with extension `ext`, if any.
pub fn for_extension(ext: &str) -> Option<&'static dyn Language> {
    LANGUAGES
        .iter()
        .copied()
        .find(|lang| lang.extensions().contains(&ext))
}

/// The names of the languages that this build indexes, for reports.
pub fn supported_languages() -> Vec<&'static str> {
    LANGUAGES.iter().map(|lang| lang.name()).collect()
}

/// How the index reads one language.
pub trait Language: Sync {
    /// The name used in reports, for example `Rust`.
    fn name(&self) -> &'static str;

    /// File extensions, without the dot, that this adapter parses.
    fn extensions(&self) -> &'static [&'static str];

    /// The grammar for a file with extension `ext`. A language can have more
    /// than one grammar, such as TypeScript and TSX.
    fn grammar(&self, ext: &str) -> tree_sitter::Language;

    /// The rules that decide which tokens are formatting.
    fn normalization(&self) -> &'static Normalization;

    /// The leading name segments of every symbol in the file at `rel`. With
    /// `manifests`, an adapter can read package manifests such as `Cargo.toml`.
    /// Without it, the scope comes from the path alone.
    fn module_scope(&self, rel: &Path, manifests: Option<&mut Manifests<'_>>) -> Vec<String>;

    /// Walks a parsed file and emits a record for every anchorable symbol.
    /// `scope` holds the module scope on entry and must hold it on return.
    fn collect(&self, root: Node<'_>, cx: &mut Collector<'_>, scope: &mut Vec<String>);
}

/// Token normalization rules for one grammar. A token stream that passes
/// through these rules is the same before and after a formatter run, and
/// differs after any other edit.
#[derive(Debug)]
pub struct Normalization {
    /// Node kinds that are comments. Their text never reaches a hash.
    pub comment_kinds: &'static [&'static str],
    /// Node kinds in which a lone comma before `)` is syntax, as in the Rust
    /// tuple `(a,)`, and so is kept.
    pub tuple_kinds: &'static [&'static str],
    /// Node kinds whose last comma is formatting even though the token after
    /// it belongs to another node, as in a wrapped Rust `where` clause.
    pub open_list_kinds: &'static [&'static str],
    /// Node kinds of functions. A declaration hash skips the node in their
    /// `body` field, so that it covers the signature only.
    pub function_kinds: &'static [&'static str],
}

/// What a symbol's body hash covers.
#[derive(Debug, Clone, Copy)]
pub enum Body<'t> {
    /// The tokens of this node.
    Node(Node<'t>),
    /// Nothing, as for a function signature without a body.
    Empty,
}

/// One anchorable symbol, as an adapter found it.
#[derive(Debug)]
pub struct Item<'t> {
    pub segments: Vec<String>,
    pub kind: &'static str,
    pub is_test: bool,
    /// The node whose first line is reported as the symbol's line.
    pub node: Node<'t>,
    /// The nodes whose tokens make up the declaration hash, in source order.
    /// Function bodies inside them are skipped.
    pub declaration: Vec<Node<'t>>,
    pub body: Body<'t>,
}

/// Receives the symbols of one file and hashes them.
pub struct Collector<'a> {
    src: &'a [u8],
    file: &'a Path,
    norm: &'static Normalization,
    out: &'a mut Vec<SymbolRecord>,
}

impl<'a> Collector<'a> {
    pub(crate) fn new(
        src: &'a [u8],
        file: &'a Path,
        norm: &'static Normalization,
        out: &'a mut Vec<SymbolRecord>,
    ) -> Self {
        Self {
            src,
            file,
            norm,
            out,
        }
    }

    /// The source text of `node`.
    pub fn text(&self, node: Node<'_>) -> &'a str {
        node_text(node, self.src)
    }

    /// The path of the file being collected, relative to the repository root.
    pub fn file(&self) -> &Path {
        self.file
    }

    /// Hashes `item` and records it.
    pub fn emit(&mut self, item: Item<'_>) {
        let mut sig_tokens = Vec::new();
        for node in &item.declaration {
            collect_tokens(self.norm, *node, self.src, true, &mut sig_tokens);
        }
        let mut body_tokens = Vec::new();
        if let Body::Node(body) = item.body {
            collect_tokens(self.norm, body, self.src, false, &mut body_tokens);
        }
        self.out.push(SymbolRecord {
            fqn: item.segments.join("::"),
            segments: item.segments,
            kind: item.kind.to_string(),
            is_test: item.is_test,
            file: self.file.to_path_buf(),
            line: item.node.start_position().row + 1,
            sig_hash: hash_tokens(&sig_tokens),
            body_hash: hash_tokens(&body_tokens),
        });
    }
}

/// Reads package manifests, such as `Cargo.toml`, and caches what it finds.
pub struct Manifests<'r> {
    repo_root: &'r Path,
    /// `(directory, manifest file name)` to the value read from that manifest.
    cache: HashMap<(PathBuf, &'static str), Option<String>>,
}

impl<'r> Manifests<'r> {
    pub(crate) fn new(repo_root: &'r Path) -> Self {
        Self {
            repo_root,
            cache: HashMap::new(),
        }
    }

    /// Finds the manifest named `file_name` nearest to the file at `rel`,
    /// searching from the file's directory up to the repository root.
    /// `read` extracts a value from the manifest's text, and a manifest from
    /// which it extracts nothing is skipped. Returns the manifest's directory,
    /// relative to the repository root, and the value.
    pub fn nearest(
        &mut self,
        rel: &Path,
        file_name: &'static str,
        read: fn(&str) -> Option<String>,
    ) -> Option<(PathBuf, String)> {
        let mut dir = rel.parent().map(Path::to_path_buf).unwrap_or_default();
        loop {
            let root = self.repo_root;
            let value = self
                .cache
                .entry((dir.clone(), file_name))
                .or_insert_with(|| {
                    fs::read_to_string(root.join(&dir).join(file_name))
                        .ok()
                        .and_then(|raw| read(&raw))
                });
            if let Some(value) = value {
                return Some((dir, value.clone()));
            }
            if !dir.pop() {
                return None;
            }
        }
    }
}

/// Collects the leaf tokens under `node`, skipping comments. When
/// `skip_fn_bodies` is set, the body of every function is skipped too, which
/// leaves only declarations.
fn collect_tokens<'s>(
    norm: &Normalization,
    node: Node,
    src: &'s [u8],
    skip_fn_bodies: bool,
    out: &mut Vec<&'s str>,
) {
    let is_comment = |n: &Node| norm.comment_kinds.contains(&n.kind());
    if is_comment(&node) {
        return;
    }
    if node.child_count() == 0 {
        let text = node_text(node, src);
        if !text.is_empty() {
            out.push(text);
        }
        return;
    }
    let skipped_body = if skip_fn_bodies && norm.function_kinds.contains(&node.kind()) {
        node.child_by_field_name("body").map(|b| b.id())
    } else {
        None
    };
    // In a one-element tuple the comma is syntax, not formatting: `(a,)` is a
    // tuple and `(a)` is not.
    let lone_comma = norm.tuple_kinds.contains(&node.kind());
    let mut cursor = node.walk();
    let children: Vec<Node> = node.children(&mut cursor).collect();
    let commas = children.iter().filter(|c| c.kind() == ",").count();
    for (idx, child) in children.iter().enumerate() {
        if Some(child.id()) == skipped_body {
            continue;
        }
        let closes_list = children[idx + 1..]
            .iter()
            .find(|c| !is_comment(c))
            .is_some_and(|c| c.kind() == ")");
        if lone_comma && commas == 1 && child.kind() == "," && closes_list {
            out.push(SIGNIFICANT_COMMA);
            continue;
        }
        // The token after the last comma of an open list (`{` or `;` after a
        // Rust `where` clause) belongs to another node, so `hash_tokens`
        // cannot see that the comma is trailing.
        let ends_open_list = norm.open_list_kinds.contains(&node.kind())
            && child.kind() == ","
            && children[idx + 1..].iter().all(is_comment);
        if ends_open_list {
            continue;
        }
        collect_tokens(norm, *child, src, skip_fn_bodies, out);
    }
}

/// A comma that `hash_tokens` must not treat as a trailing comma.
const SIGNIFICANT_COMMA: &str = ",\u{0}";

pub(crate) fn node_text<'a>(node: Node, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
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
