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

use std::borrow::Cow;
use std::collections::HashMap;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};
use tree_sitter::Node;

use crate::SymbolRecord;

pub mod go;
pub mod javascript;
pub mod proto;
pub mod python;
pub mod ruby;
pub mod rust;
pub mod sql;
pub mod typescript;

/// Every language that this build indexes.
const LANGUAGES: &[&dyn Language] = &[
    &rust::Rust,
    &typescript::TypeScript,
    &javascript::JavaScript,
    &python::Python,
    &ruby::Ruby,
    &go::Go,
    &proto::Proto,
    &sql::Sql,
];

/// The symbol kinds that a `[[table:...]]` anchor can name: a table, a view,
/// a materialized view, and a table's columns and named constraints. Only the
/// SQL adapter declares them, and its functions, procedures, types, and
/// indexes are named with `sym` anchors.
pub const TABLE_ANCHOR_KINDS: &[&str] =
    &["table", "view", "materialized_view", "column", "constraint"];

/// The adapter that owns files with extension `ext`, if any.
pub fn for_extension(ext: &str) -> Option<&'static dyn Language> {
    LANGUAGES
        .iter()
        .copied()
        .find(|lang| lang.extensions().contains(&ext))
}

/// The adapter whose name is `name`, in any case.
pub fn by_name(name: &str) -> Option<&'static dyn Language> {
    LANGUAGES
        .iter()
        .copied()
        .find(|lang| lang.name().eq_ignore_ascii_case(name))
}

/// The names of the languages that this build indexes, for reports.
pub fn supported_languages() -> Vec<&'static str> {
    LANGUAGES.iter().map(|lang| lang.name()).collect()
}

/// How the index reads one language.
pub trait Language: Sync {
    /// The name used in reports, for example `Rust`.
    fn name(&self) -> &'static str;

    /// The version of the rules that turn this language's source into names
    /// and hashes: this adapter, its [`Normalization`], the shared hashing in
    /// this module, and the grammar. Every lock record stores it. Raise it in
    /// any change that gives the same source another name or hash, or every
    /// repository that upgrades Ply sees drift in code that nobody touched.
    /// The test `hash_rules_version_rises_when_a_hash_changes` fails when a
    /// hash changes and the version doesn't.
    fn hash_rules(&self) -> u32;

    /// File extensions, without the dot, that this adapter parses.
    fn extensions(&self) -> &'static [&'static str];

    /// True when this adapter reads `file`, judged by its extension, as the
    /// index chooses an adapter.
    fn owns(&self, file: &Path) -> bool {
        file.extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| self.extensions().contains(&ext))
    }

    /// The grammar for a file with extension `ext`. A language can have more
    /// than one grammar, such as TypeScript and TSX.
    fn grammar(&self, ext: &str) -> tree_sitter::Language;

    /// Why the grammar must not read `src`, or `None` when it can. A grammar's
    /// scanner is C code, and a failed assertion in it stops the whole
    /// process: no error, and no other file indexed. An adapter whose scanner
    /// fails on some input returns the reason here. The file is then listed
    /// as unreadable, and the rest of the repository is indexed.
    fn refuse(&self, _src: &str) -> Option<&'static str> {
        None
    }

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
    /// Node kinds of function expressions, such as an arrow function. A
    /// declaration hash skips their body only when the expression is the
    /// value of a node of `binding_kinds`, as in `const f = () => {}`. Any
    /// other function expression in a declaration, such as a default parameter
    /// value or a decorator argument, is part of the declaration.
    pub function_value_kinds: &'static [&'static str],
    /// Node kinds that bind a name to a value. See `function_value_kinds`.
    pub binding_kinds: &'static [&'static str],
    /// When set, the hash covers the shape of the syntax tree as well as its
    /// tokens. A language needs this when its formatter adds or removes
    /// tokens that carry no meaning of their own, such as parentheses and
    /// semicolons: with the shape hashed, those tokens can be dropped without
    /// hiding a change that moves them, such as `(a + b) * c` to `a + b * c`.
    pub structure: Option<Structure>,
    /// Emits the tokens of one child node, with the field it fills in its
    /// parent, when the adapter rewrites that child. Returns `false` to let
    /// the [`Emitter`] emit the child as usual.
    pub rewrite: Option<Rewrite>,
}

/// See [`Normalization::rewrite`].
pub type Rewrite = fn(&mut Emitter<'_, '_>, Node<'_>, Option<&str>) -> bool;

/// The rules of [`Normalization::structure`].
#[derive(Debug)]
pub struct Structure {
    /// Node kinds that hash as their contents, without their own `(` and `)`
    /// and without a shape marker, so that redundant parentheses are formatting.
    pub transparent_kinds: &'static [&'static str],
    /// Leaf kinds that are always formatting once the shape is hashed, such
    /// as a `;` that ends a statement.
    pub dropped_leaf_kinds: &'static [&'static str],
    /// Node kinds whose `,` children are separators that a formatter swaps
    /// for another separator, as in a TypeScript object type.
    pub separator_kinds: &'static [&'static str],
}

/// What a symbol's body hash covers: the tokens of these nodes, in order. An
/// empty list hashes as an empty body, as for a function signature.
pub type Body<'t> = Vec<Node<'t>>;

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
    /// The headers of the scopes around the symbol that change what it means,
    /// such as the `impl` header of a Rust method or the decorators and
    /// header of a Python class. The declaration hash covers each node in
    /// front of `declaration`, without the node's `body` field, and the
    /// nodes don't count toward the symbol's lines.
    pub context: Vec<Node<'t>>,
}

/// A symbol whose declarations are not all seen yet. Languages such as
/// TypeScript and Python let one name have several declarations in a scope.
pub struct Pending<'t> {
    pub segments: Vec<String>,
    pub kinds: Vec<&'static str>,
    pub is_test: bool,
    pub node: Node<'t>,
    pub declaration: Vec<Node<'t>>,
    pub body: Vec<Node<'t>>,
    /// See [`Item::context`].
    pub context: Vec<Node<'t>>,
}

/// Adds a declaration. A declaration whose name is already in the scope joins
/// that symbol, so overloads, accessor pairs, and merged declarations are one
/// symbol. Tests never join: two tests with one name are ambiguous.
pub fn add<'t>(pending: &mut Vec<Pending<'t>>, item: Pending<'t>) {
    if !item.is_test {
        if let Some(existing) = pending
            .iter_mut()
            .find(|p| !p.is_test && p.segments == item.segments)
        {
            for kind in item.kinds {
                if !existing.kinds.contains(&kind) {
                    existing.kinds.push(kind);
                }
            }
            existing.declaration.extend(item.declaration);
            existing.body.extend(item.body);
            existing.context.extend(item.context);
            return;
        }
    }
    pending.push(item);
}

/// Hashes and records every symbol in `pending`. A symbol with declarations of
/// more than one kind has the kind `merged`.
pub fn flush(cx: &mut Collector<'_>, pending: Vec<Pending<'_>>) {
    for p in pending {
        let kind = match p.kinds.as_slice() {
            [one] => *one,
            _ => "merged",
        };
        cx.emit_kinds(
            Item {
                segments: p.segments,
                kind,
                is_test: p.is_test,
                node: p.node,
                declaration: p.declaration,
                body: p.body,
                context: p.context,
            },
            &p.kinds,
            None,
        );
    }
}

/// The segments of `name` declared in `scope`.
pub fn named(scope: &[String], name: String) -> Vec<String> {
    let mut segments = scope.to_vec();
    segments.push(name);
    segments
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

    /// The source of the file being collected.
    pub fn source(&self) -> &'a [u8] {
        self.src
    }

    /// The path of the file being collected, relative to the repository root.
    pub fn file(&self) -> &Path {
        self.file
    }

    /// Hashes `item` and records it.
    pub fn emit(&mut self, item: Item<'_>) {
        let kind = item.kind;
        self.emit_kinds(item, &[kind], None);
    }

    /// Hashes `item` as [`Self::emit`] does. `keyword` is a token outside the
    /// item that decides how the grammar reads the item's text, as `oneof`
    /// makes a field of a message a field of the `oneof`. Moving the item out
    /// of that block changes its hash and none of its own text, so the text
    /// hash covers the keyword too.
    pub fn emit_inside(&mut self, item: Item<'_>, keyword: Node<'_>) {
        let kind = item.kind;
        self.emit_kinds(item, &[kind], Some(keyword));
    }

    /// Hashes `item`, whose declarations have `kinds`, and records it.
    fn emit_kinds(&mut self, item: Item<'_>, kinds: &[&'static str], keyword: Option<Node<'_>>) {
        let mut sig_tokens = Vec::new();
        let mut sig = Emitter::new(self.norm, self.src, true, &mut sig_tokens);
        for node in &item.context {
            sig.header(*node);
        }
        for node in &item.declaration {
            sig.node(*node);
        }
        let mut body_tokens = Vec::new();
        let mut body = Emitter::new(self.norm, self.src, false, &mut body_tokens);
        for node in &item.body {
            body.node(*node);
        }
        let start_line = item
            .declaration
            .iter()
            .chain(item.body.iter())
            .map(|n| n.start_position().row + 1)
            .fold(item.node.start_position().row + 1, usize::min);
        let end_line = item
            .declaration
            .iter()
            .chain(item.body.iter())
            .map(|n| n.end_position().row + 1)
            .fold(item.node.end_position().row + 1, usize::max);
        let text_hash = hash_text(self.src, &hashed_ranges(self.src, &item, keyword));
        self.out.push(SymbolRecord {
            fqn: item.segments.join("::"),
            segments: item.segments,
            kind: item.kind.to_string(),
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            is_test: item.is_test,
            file: self.file.to_path_buf(),
            line: item.node.start_position().row + 1,
            start_line,
            end_line,
            sig_hash: hash_tokens(&sig_tokens),
            body_hash: hash_tokens(&body_tokens),
            text_hash,
        });
    }
}

/// The source that a symbol's declaration hash and body hash are computed
/// from, as byte ranges in source order that don't overlap: the headers in
/// `item.context` without their bodies, as [`Emitter::header`] reads them, the
/// declaration, the body, and the `keyword` of [`Collector::emit_inside`].
///
/// The whitespace after a header's body is left out. The Ruby grammar counts
/// it to the body or not, depending on the line ending.
///
/// Every node that reaches a hash has to be here. If one is left out, an edit
/// to it changes the hash and not the text hash, and Ply then calls changed
/// code unchanged after an upgrade.
fn hashed_ranges(src: &[u8], item: &Item<'_>, keyword: Option<Node<'_>>) -> Vec<Range<usize>> {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    for header in &item.context {
        match header.child_by_field_name("body") {
            Some(inner) => {
                let after = inner.end_byte()..header.end_byte();
                ranges.push(header.start_byte()..inner.start_byte());
                ranges.push(after.end - src[after.clone()].trim_ascii_start().len()..after.end);
            }
            None => ranges.push(header.byte_range()),
        }
    }
    let own = item.declaration.iter().chain(&item.body);
    ranges.extend(own.chain(&keyword).map(Node::byte_range));
    ranges.retain(|range| !range.is_empty());
    ranges.sort_by_key(|range| (range.start, range.end));
    let mut merged: Vec<Range<usize>> = Vec::new();
    for range in ranges {
        match merged.last_mut() {
            Some(last) if range.start <= last.end => last.end = last.end.max(range.end),
            _ => merged.push(range),
        }
    }
    merged
}

/// Hashes the text of `src` in `ranges`, each after its length, so that text
/// can't move from one range to the next unseen. A CRLF line ending is read as
/// LF, because git rewrites line endings on checkout when `core.autocrlf` is
/// set. Nothing else is normalized: the hash has to mean the same to a build
/// with other rules about what formatting is.
fn hash_text(src: &[u8], ranges: &[Range<usize>]) -> String {
    let mut hasher = Sha256::new();
    for range in ranges {
        let mut text = Cow::Borrowed(&src[range.clone()]);
        if text.contains(&b'\r') {
            let ends_crlf = |at: usize| src[at] == b'\r' && src.get(at + 1) == Some(&b'\n');
            let kept = range.clone().filter(|&at| !ends_crlf(at));
            text = Cow::Owned(kept.map(|at| src[at]).collect());
        }
        hasher.update((text.len() as u64).to_le_bytes());
        hasher.update(&text);
    }
    hex::encode(hasher.finalize())[..16].to_string()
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

/// Turns syntax nodes into the token stream that a hash covers.
pub struct Emitter<'s, 'o> {
    norm: &'static Normalization,
    src: &'s [u8],
    /// When set, the body of every function is skipped, which leaves only
    /// declarations.
    skip_fn_bodies: bool,
    /// Node ID of the root node currently passed to [`Self::node`], so a
    /// function expression passed directly in `Item::declaration` (such as a
    /// test callback or `export default () => {}`) has its own body skipped
    /// while nested function expressions in parameters or decorators are kept.
    root_id: Option<usize>,
    /// Node ID of the scope header passed to [`Self::header`], whose `body`
    /// field is skipped.
    header_id: Option<usize>,
    /// True inside [`Self::tokens`]: no shape markers, and parentheses are
    /// tokens.
    flat: bool,
    out: &'o mut Vec<Cow<'s, str>>,
}

impl<'s, 'o> Emitter<'s, 'o> {
    fn new(
        norm: &'static Normalization,
        src: &'s [u8],
        skip_fn_bodies: bool,
        out: &'o mut Vec<Cow<'s, str>>,
    ) -> Self {
        Self {
            norm,
            src,
            skip_fn_bodies,
            root_id: None,
            header_id: None,
            flat: false,
            out,
        }
    }

    /// The source text of `node`.
    pub fn text(&self, node: Node<'_>) -> &'s str {
        node_text(node, self.src)
    }

    /// The source that the emitted nodes belong to.
    pub fn source(&self) -> &'s [u8] {
        self.src
    }

    /// Appends one token.
    pub fn push(&mut self, token: impl Into<Cow<'s, str>>) {
        self.out.push(token.into());
    }

    /// Appends the marker that opens a node of `kind` when the shape is hashed.
    pub fn open(&mut self, kind: &str) {
        if !self.flat {
            self.out.push(Cow::Owned(format!("{OPEN}{kind}")));
        }
    }

    /// Appends the marker that closes a node when the shape is hashed.
    pub fn close(&mut self) {
        if !self.flat {
            self.out.push(Cow::Borrowed(CLOSE));
        }
    }

    /// Appends the marker for the parent field that the next node fills.
    pub fn field(&mut self, name: &str) {
        if !self.flat {
            self.out.push(Cow::Owned(format!("{FIELD}{name}")));
        }
    }

    /// True inside [`Self::tokens`], where a rewrite that drops a comma or
    /// a parenthesis because a shape marker keeps the parts apart must not.
    pub fn is_flat(&self) -> bool {
        self.flat
    }

    /// Appends the tokens under `node` without shape markers, with its
    /// parentheses as tokens: for code that the grammar nests more than one
    /// way. The adapter's rewrite still applies to the nodes under it.
    pub fn tokens(&mut self, node: Node) {
        let prev = std::mem::replace(&mut self.flat, true);
        self.child(node, None);
        self.flat = prev;
    }

    fn is_comment(&self, node: &Node) -> bool {
        self.norm.comment_kinds.contains(&node.kind())
    }

    /// Appends the tokens under `node`, without comments.
    pub fn node(&mut self, node: Node) {
        let prev = self.root_id.replace(node.id());
        self.child(node, None);
        self.root_id = prev;
    }

    /// Appends the tokens under `node` as [`Self::plain`] does, with `node`
    /// as the root of a declaration: a declaration hash skips its body, as
    /// it does for a node passed to [`Self::node`].
    pub fn plain_root(&mut self, node: Node) {
        let prev = self.root_id.replace(node.id());
        self.plain(node);
        self.root_id = prev;
    }

    /// Appends the tokens of `node` without the node in its `body` field: the
    /// header of a scope, such as `impl<T: Clone> Trait for Type<T>`.
    pub fn header(&mut self, node: Node) {
        let prev = self.header_id.replace(node.id());
        self.node(node);
        self.header_id = prev;
    }

    /// Appends the tokens of `node` as if it filled `field` in its parent.
    pub fn node_in_field(&mut self, node: Node, field: Option<&str>) {
        self.child(node, field);
    }

    /// Appends the tokens of `node`, which fills `field` in its parent: the
    /// adapter's rewrite if it has one, or else the field marker and the node.
    fn child(&mut self, node: Node, field: Option<&str>) {
        if self.is_comment(&node) {
            return;
        }
        if let Some(rewrite) = self.norm.rewrite {
            if rewrite(self, node, field) {
                return;
            }
        }
        if self.norm.structure.is_some() {
            if let Some(field) = field {
                self.field(field);
            }
        }
        self.plain(node);
    }

    /// Appends the tokens under `node` without consulting the adapter's
    /// rewrite for `node` itself. Its children are still rewritten.
    pub fn plain(&mut self, node: Node) {
        if self.is_comment(&node) {
            return;
        }
        let structure = self.norm.structure.as_ref();
        if node.child_count() == 0 {
            if structure.is_some_and(|s| s.dropped_leaf_kinds.contains(&node.kind())) {
                return;
            }
            let text = node_text(node, self.src);
            if !text.is_empty() {
                self.out.push(Cow::Borrowed(text));
            }
            return;
        }
        let transparent =
            !self.flat && structure.is_some_and(|s| s.transparent_kinds.contains(&node.kind()));
        let marked = structure.is_some() && node.is_named() && !transparent;
        if marked {
            self.open(node.kind());
        }
        self.children(node, transparent);
        if marked {
            self.close();
        }
    }

    /// Appends the tokens of `node`'s children. With `transparent`, the
    /// node's own `(` and `)` are dropped.
    pub fn children(&mut self, node: Node, transparent: bool) {
        let norm = self.norm;
        let structure = norm.structure.as_ref();
        let skipped_body = if self.header_id == Some(node.id())
            || (self.skip_fn_bodies && skips_body(norm, node, self.root_id == Some(node.id())))
        {
            node.child_by_field_name("body").map(|b| b.id())
        } else {
            None
        };
        // In a one-element tuple the comma is syntax, not formatting: `(a,)` is a
        // tuple and `(a)` is not.
        let lone_comma = norm.tuple_kinds.contains(&node.kind());
        let separators = structure.is_some_and(|s| s.separator_kinds.contains(&node.kind()));
        let mut cursor = node.walk();
        let children: Vec<Node> = node.children(&mut cursor).collect();
        let commas = children.iter().filter(|c| c.kind() == ",").count();
        for (idx, child) in children.iter().enumerate() {
            if Some(child.id()) == skipped_body {
                continue;
            }
            if transparent && matches!(child.kind(), "(" | ")") {
                continue;
            }
            if separators && child.kind() == "," {
                continue;
            }
            let closes_list = children[idx + 1..]
                .iter()
                .find(|c| !self.is_comment(c))
                .is_some_and(|c| c.kind() == ")");
            if lone_comma && commas == 1 && child.kind() == "," && closes_list {
                self.out.push(Cow::Borrowed(SIGNIFICANT_COMMA));
                continue;
            }
            // The token after the last comma of an open list (`{` or `;` after a
            // Rust `where` clause) belongs to another node, so `hash_tokens`
            // cannot see that the comma is trailing.
            let ends_open_list = norm.open_list_kinds.contains(&node.kind())
                && child.kind() == ","
                && children[idx + 1..].iter().all(|c| self.is_comment(c));
            if ends_open_list {
                continue;
            }
            let field = u32::try_from(idx)
                .ok()
                .and_then(|i| node.field_name_for_child(i));
            self.child(*child, field);
        }
    }
}

/// True when a declaration hash skips the body of `node`.
fn skips_body(norm: &Normalization, node: Node, is_root: bool) -> bool {
    if norm.function_kinds.contains(&node.kind()) {
        return true;
    }
    if !norm.function_value_kinds.contains(&node.kind()) {
        return false;
    }
    if is_root {
        return true;
    }
    let transparent = norm
        .structure
        .as_ref()
        .map_or(&[][..], |s| s.transparent_kinds);
    let mut parent = node.parent();
    while let Some(p) = parent.filter(|p| transparent.contains(&p.kind())) {
        parent = p.parent();
    }
    parent.is_some_and(|p| norm.binding_kinds.contains(&p.kind()))
}

/// Shape markers. They start with control characters, which no source token
/// contains, so a marker never equals a token.
const OPEN: &str = "\u{1}";
const CLOSE: &str = "\u{2}";
const FIELD: &str = "\u{3}";

/// A comma that `hash_tokens` must not treat as a trailing comma.
const SIGNIFICANT_COMMA: &str = ",\u{0}";

pub(crate) fn node_text<'a>(node: Node, src: &'a [u8]) -> &'a str {
    node.utf8_text(src).unwrap_or("")
}

/// Hashes a token stream. A comma directly before a closing delimiter is
/// dropped, because formatters add and remove trailing commas when they rewrap
/// a list, and that is not a change to the code. A comma immediately after `[`
/// or `,` is an elision (such as `[,]` or `[1, ,]` in JavaScript/TypeScript)
/// rather than a trailing comma, so it is kept.
fn hash_tokens(tokens: &[Cow<'_, str>]) -> String {
    let mut hasher = Sha256::new();
    for (idx, token) in tokens.iter().enumerate() {
        let next_closes = matches!(
            tokens.get(idx + 1).map(|t| t.as_ref()),
            Some(")" | "]" | "}" | ">")
        );
        let is_elision = idx > 0 && matches!(tokens[idx - 1].as_ref(), "[" | ",");
        if token == "," && next_closes && !is_elision {
            continue;
        }
        hasher.update(token.as_bytes());
        hasher.update([0x1f]);
    }
    hex::encode(hasher.finalize())[..16].to_string()
}
