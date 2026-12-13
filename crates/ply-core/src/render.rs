//! Generated views: `ply-graph` queries whose results Ply writes into the doc.
//!
//! A view is a fenced block with the info string `ply-graph` that holds one
//! query, followed by a region between two HTML comment markers that holds the
//! query's result as Markdown:
//!
//! ````markdown
//! ```ply-graph
//! symbols(path="crates/ply-core/src/render.rs", kind=[fn])
//! ```
//!
//! <!-- ply:generated begin: edit the query above, then run ply render -->
//!
//! | Symbol | Kind | File |
//! ...
//!
//! <!-- ply:generated end -->
//! ````
//!
//! `ply render` rewrites each region, and `ply render --check` fails when a
//! committed region differs from what `ply render` would write. The text
//! between paired markers is left out of the intent hash ([`hashable_body`])
//! and produces no anchors ([`generated_line_ranges`]), because a machine
//! writes it. See `docs/specs/v0.4.x-generated-views.md`.

use std::borrow::Cow;
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::fs;
use std::ops::Range;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use ply_ast::{path_matches, SymbolIndex, SymbolRecord};

use crate::config::PlyConfig;
use crate::graph::KnowledgeGraph;
use crate::lock::LockState;
use crate::model::Document;
use crate::parser::{parse_document_str_with, step_fence};
use crate::verify::Report;

/// The begin marker that `ply render` writes. Any line that starts with
/// `<!-- ply:generated begin` and ends with `-->` is read as a begin marker.
pub const BEGIN_MARKER: &str =
    "<!-- ply:generated begin: edit the query above, then run ply render -->";
/// The end marker that `ply render` writes.
pub const END_MARKER: &str = "<!-- ply:generated end -->";
const BEGIN_PREFIX: &str = "<!-- ply:generated begin";
const END_PREFIX: &str = "<!-- ply:generated end";
/// The opening fence of a query block. The parser accepts exactly this line.
const QUERY_FENCE: &str = "```ply-graph";

/// Views that the spec rules out, with the reason that the error gives.
const UNBUILT_VIEWS: &[&str] = &["callers", "callees", "dependencies", "linked"];
const VIEWS: &[&str] = &["symbols", "schema", "coverage", "drift"];

// ---------------------------------------------------------------------------
// Query language
// ---------------------------------------------------------------------------

/// An argument value: a word or a quoted string, or a bracketed list of them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Scalar(String),
    List(Vec<String>),
}

/// One parsed query: a view name and its named arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Query {
    pub view: String,
    pub args: BTreeMap<String, Value>,
}

/// Parses the text of a `ply-graph` block. The grammar is in the spec; the
/// error message says what was expected and where in the query.
pub fn parse_query(src: &str) -> Result<Query, String> {
    let mut p = QueryParser {
        chars: src.chars().collect(),
        pos: 0,
    };
    p.skip_ws();
    if p.at_end() {
        return Err(
            "the block is empty; it must hold one query, such as `symbols(path=\"src\")`".into(),
        );
    }
    let view = p.ident("a view name")?;
    if UNBUILT_VIEWS.contains(&view.as_str()) {
        return Err(unbuilt(&view));
    }
    p.skip_ws();
    p.expect('(')?;
    let mut args = BTreeMap::new();
    loop {
        p.skip_ws();
        if p.eat(')') {
            break;
        }
        let key = p.ident("an argument name or `)`")?;
        p.skip_ws();
        p.expect('=')?;
        p.skip_ws();
        let value = p.value()?;
        if args.insert(key.clone(), value).is_some() {
            return Err(format!("argument `{key}` is given twice"));
        }
        p.skip_ws();
        if p.eat(',') {
            continue;
        }
        p.skip_ws();
        if p.eat(')') {
            break;
        }
        return Err(p.unexpected("`,` or `)`"));
    }
    p.skip_ws();
    if !p.at_end() {
        return Err(p.unexpected("the end of the query; a block holds one query"));
    }
    Ok(Query { view, args })
}

struct QueryParser {
    chars: Vec<char>,
    pos: usize,
}

impl QueryParser {
    fn at_end(&self) -> bool {
        self.pos >= self.chars.len()
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.pos += 1;
        }
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: char) -> Result<(), String> {
        if self.eat(c) {
            Ok(())
        } else {
            Err(self.unexpected(&format!("`{c}`")))
        }
    }

    fn unexpected(&self, expected: &str) -> String {
        match self.peek() {
            Some(c) => format!(
                "expected {expected}, found `{c}` at character {}",
                self.pos + 1
            ),
            None => format!("expected {expected}, found the end of the query"),
        }
    }

    fn ident(&mut self, what: &str) -> Result<String, String> {
        let start = self.pos;
        if !self
            .peek()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        {
            return Err(self.unexpected(what));
        }
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            self.pos += 1;
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }

    fn value(&mut self) -> Result<Value, String> {
        if self.eat('[') {
            let mut items = Vec::new();
            loop {
                self.skip_ws();
                if self.eat(']') {
                    break;
                }
                items.push(self.item()?);
                self.skip_ws();
                if self.eat(',') {
                    continue;
                }
                if self.eat(']') {
                    break;
                }
                return Err(self.unexpected("`,` or `]`"));
            }
            return Ok(Value::List(items));
        }
        self.item().map(Value::Scalar)
    }

    fn item(&mut self) -> Result<String, String> {
        if self.eat('"') {
            let mut out = String::new();
            loop {
                match self.peek() {
                    None | Some('\n') => return Err("a quoted string is not closed".into()),
                    Some('"') => {
                        self.pos += 1;
                        return Ok(out);
                    }
                    Some('\\') => {
                        self.pos += 1;
                        match self.peek() {
                            Some(c @ ('"' | '\\')) => {
                                out.push(c);
                                self.pos += 1;
                            }
                            _ => return Err(self.unexpected("`\"` or `\\` after `\\`")),
                        }
                    }
                    Some(c) => {
                        out.push(c);
                        self.pos += 1;
                    }
                }
            }
        }
        let start = self.pos;
        while self.peek().is_some_and(is_word_char) {
            self.pos += 1;
        }
        if start == self.pos {
            return Err(self.unexpected("a value"));
        }
        Ok(self.chars[start..self.pos].iter().collect())
    }
}

fn is_word_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '/' | ':' | '*')
}

/// The arguments of one query, consumed by the view that runs it. Every
/// argument must be one that the view declares.
struct Args<'q> {
    view: &'q str,
    map: &'q BTreeMap<String, Value>,
}

impl<'q> Args<'q> {
    fn new(query: &'q Query, known: &[&str]) -> Result<Self, String> {
        for key in query.args.keys() {
            if !known.contains(&key.as_str()) {
                return Err(format!(
                    "view `{}` has no argument `{key}`; its arguments are {}",
                    query.view,
                    known
                        .iter()
                        .map(|k| format!("`{k}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
        Ok(Self {
            view: &query.view,
            map: &query.args,
        })
    }

    /// A single string value, or `None` when the argument is absent.
    fn string(&self, key: &str) -> Result<Option<&'q str>, String> {
        match self.map.get(key) {
            None => Ok(None),
            Some(Value::Scalar(s)) => Ok(Some(s)),
            Some(Value::List(_)) => Err(format!(
                "argument `{key}` of view `{}` takes one value, not a list",
                self.view
            )),
        }
    }

    /// One value or a list of values; empty when the argument is absent.
    fn strings(&self, key: &str) -> Result<Vec<&'q str>, String> {
        match self.map.get(key) {
            None => Ok(Vec::new()),
            Some(Value::Scalar(s)) => Ok(vec![s.as_str()]),
            Some(Value::List(items)) if items.is_empty() => Err(format!(
                "argument `{key}` of view `{}` is an empty list; leave it out instead",
                self.view
            )),
            Some(Value::List(items)) => Ok(items.iter().map(String::as_str).collect()),
        }
    }

    fn choice(&self, key: &str, allowed: &[&'static str]) -> Result<Option<&'static str>, String> {
        let Some(value) = self.string(key)? else {
            return Ok(None);
        };
        allowed
            .iter()
            .find(|a| **a == value)
            .copied()
            .map(Some)
            .ok_or_else(|| {
                format!(
                    "argument `{key}` of view `{}` must be one of {}, not `{value}`",
                    self.view,
                    allowed
                        .iter()
                        .map(|a| format!("`{a}`"))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })
    }
}

// ---------------------------------------------------------------------------
// Region scanner
// ---------------------------------------------------------------------------

/// A `ply-graph` block and the region that follows it. Line indices are
/// 0-based within the scanned text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Block {
    query: String,
    /// The line of the opening fence.
    fence: usize,
    /// The line of the closing fence.
    close: usize,
    /// The lines of the begin and end markers.
    region: Option<(usize, usize)>,
}

#[derive(Debug, Default)]
struct Scan {
    blocks: Vec<Block>,
    /// Structural problems, by 0-based line.
    errors: Vec<(usize, String)>,
}

/// True when a line, without its surrounding whitespace, is a begin marker.
pub fn is_begin_marker(trimmed: &str) -> bool {
    trimmed.starts_with(BEGIN_PREFIX) && trimmed.ends_with("-->")
}

/// True when a line, without its surrounding whitespace, is an end marker.
pub fn is_end_marker(trimmed: &str) -> bool {
    trimmed.starts_with(END_PREFIX) && trimmed.ends_with("-->")
}

/// Finds every query block and the region paired with it. A region pairs with
/// the query whose closing fence comes directly before it, with only blank
/// lines between. Markers inside a fenced code block are text.
fn scan(lines: &[&str]) -> Scan {
    let mut out = Scan::default();
    let mut open_fence: Option<(char, usize)> = None;
    let mut graph: Option<(usize, String)> = None;
    // The block that a begin marker on this line would pair with.
    let mut pending: Option<usize> = None;
    // An open region: the block it pairs with (none for an orphan) and the begin line.
    let mut region: Option<(Option<usize>, usize)> = None;

    for (idx, raw) in lines.iter().enumerate() {
        let line = raw.trim_end_matches(['\n', '\r']);
        let trimmed = line.trim();

        let was_in_fence = open_fence.is_some();
        if step_fence(&mut open_fence, trimmed) {
            if region.is_none() {
                pending = None;
            }
            if !was_in_fence {
                if trimmed == QUERY_FENCE {
                    graph = Some((idx, String::new()));
                }
            } else if open_fence.is_none() {
                if let Some((fence, buf)) = graph.take() {
                    out.blocks.push(Block {
                        query: buf.trim().to_string(),
                        fence,
                        close: idx,
                        region: None,
                    });
                    pending = Some(out.blocks.len() - 1);
                }
            } else if let Some((_, buf)) = graph.as_mut() {
                buf.push_str(line);
                buf.push('\n');
            }
            continue;
        }

        if is_begin_marker(trimmed) {
            if region.is_some() {
                out.errors.push((
                    idx,
                    "a begin marker is inside another generated region".into(),
                ));
                continue;
            }
            let block = pending.take();
            if block.is_none() {
                out.errors.push((
                    idx,
                    "this generated region has no `ply-graph` query directly before it".into(),
                ));
            }
            region = Some((block, idx));
            continue;
        }
        if is_end_marker(trimmed) {
            match region.take() {
                Some((Some(block), begin)) => out.blocks[block].region = Some((begin, idx)),
                Some((None, _)) => {}
                None => out
                    .errors
                    .push((idx, "an end marker has no begin marker before it".into())),
            }
            continue;
        }
        if region.is_none() && !trimmed.is_empty() {
            pending = None;
        }
    }

    if let Some((_, begin)) = region {
        out.errors
            .push((begin, "this begin marker has no end marker after it".into()));
    }
    if let Some((fence, _)) = graph {
        out.errors
            .push((fence, "this `ply-graph` block is not closed".into()));
    }
    out
}

/// The 0-based line ranges of the generated text in `body`: the lines strictly
/// between each begin and end marker that pair with a query. Unpaired markers
/// contribute nothing, so wrapping prose in markers doesn't hide it.
pub fn generated_line_ranges(body: &str) -> Vec<Range<usize>> {
    if !body.contains(BEGIN_PREFIX) {
        return Vec::new();
    }
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let mut ranges: Vec<Range<usize>> = scan(&lines)
        .blocks
        .iter()
        .filter_map(|b| b.region.map(|(begin, end)| begin + 1..end))
        .collect();
    // Regions don't nest, so sorting by start leaves them sorted and
    // disjoint, which lets a caller walk them with one cursor.
    ranges.sort_by_key(|r| r.start);
    ranges
}

/// `body` without its generated text, for the intent hash. A body with no
/// paired region is returned unchanged, so its hash is the same as before
/// generated views existed.
pub fn hashable_body(body: &str) -> Cow<'_, str> {
    let ranges = generated_line_ranges(body);
    if ranges.is_empty() {
        return Cow::Borrowed(body);
    }
    let mut ranges = ranges.into_iter().peekable();
    let kept: String = body
        .split_inclusive('\n')
        .enumerate()
        .filter(|(idx, _)| {
            while ranges.next_if(|r| r.end <= *idx).is_some() {}
            !ranges.peek().is_some_and(|r| r.contains(idx))
        })
        .map(|(_, line)| line)
        .collect();
    Cow::Owned(kept)
}

// ---------------------------------------------------------------------------
// Views
// ---------------------------------------------------------------------------

/// What views read. The verify report is built only when a view needs it.
pub struct ViewContext<'a> {
    pub root: &'a Path,
    pub cfg: &'a PlyConfig,
    pub kg: &'a KnowledgeGraph,
    pub syms: &'a SymbolIndex,
    pub lock: &'a LockState,
    report: OnceCell<Report>,
}

impl<'a> ViewContext<'a> {
    pub fn new(
        root: &'a Path,
        cfg: &'a PlyConfig,
        kg: &'a KnowledgeGraph,
        syms: &'a SymbolIndex,
        lock: &'a LockState,
    ) -> Self {
        Self {
            root,
            cfg,
            kg,
            syms,
            lock,
            report: OnceCell::new(),
        }
    }

    /// A context whose drift view reads `report` instead of running
    /// [`crate::verify()`], for a caller that is building that report.
    pub(crate) fn with_report(
        root: &'a Path,
        cfg: &'a PlyConfig,
        kg: &'a KnowledgeGraph,
        syms: &'a SymbolIndex,
        lock: &'a LockState,
        report: Report,
    ) -> Self {
        let cx = Self::new(root, cfg, kg, syms, lock);
        Self {
            report: OnceCell::from(report),
            ..cx
        }
    }

    fn report(&self) -> &Report {
        self.report.get_or_init(|| {
            crate::verify::verify(self.root, self.kg, self.syms, self.lock, self.cfg)
        })
    }
}

/// Runs one query and returns its result as Markdown lines.
pub fn run_query(query: &Query, cx: &ViewContext<'_>) -> Result<Vec<String>, String> {
    match query.view.as_str() {
        "symbols" => view_symbols(query, cx),
        "schema" => views::view_schema(query, cx),
        "coverage" => views::view_coverage(query, cx),
        "drift" => views::view_drift(query, cx),
        name if UNBUILT_VIEWS.contains(&name) => Err(unbuilt(name)),
        name => Err(format!(
            "unknown view `{name}`; the views are {}",
            VIEWS
                .iter()
                .map(|v| format!("`{v}`"))
                .collect::<Vec<_>>()
                .join(", ")
        )),
    }
}

fn unbuilt(view: &str) -> String {
    format!(
        "view `{view}` is not built: it needs name resolution, which tree-sitter does not provide"
    )
}

fn view_symbols(query: &Query, cx: &ViewContext<'_>) -> Result<Vec<String>, String> {
    let args = Args::new(query, &["path", "module", "name", "kind", "tests"])?;
    let paths = args.strings("path")?;
    let module: Option<Vec<&str>> = args.string("module")?.map(|m| m.split("::").collect());
    let name = args.string("name")?;
    let kinds = args.strings("kind")?;
    let tests = args
        .choice("tests", &["exclude", "include", "only"])?
        .unwrap_or("exclude");

    let mut rows: Vec<&SymbolRecord> = cx
        .syms
        .symbols()
        .iter()
        .filter(|s| paths.is_empty() || paths.iter().any(|p| path_matches(&s.file, p)))
        .filter(|s| {
            module.as_ref().is_none_or(|m| {
                s.segments.len() >= m.len() && s.segments.iter().zip(m).all(|(a, b)| a == b)
            })
        })
        .filter(|s| name.is_none_or(|g| glob_matches(g, s.short_name())))
        .filter(|s| kinds.is_empty() || kinds.contains(&s.kind.as_str()))
        .filter(|s| match tests {
            "only" => s.is_test,
            "include" => true,
            _ => !s.is_test,
        })
        .collect();
    if rows.is_empty() {
        return Err(format!("`{}` matches no symbols", render_query(query)));
    }
    rows.sort_by(|a, b| {
        (file_key(&a.file), &a.fqn, &a.kind).cmp(&(file_key(&b.file), &b.fqn, &b.kind))
    });
    rows.dedup_by(|a, b| a.fqn == b.fqn && a.kind == b.kind && a.file == b.file);

    let mut out = table_header(&["Symbol", "Kind", "File"]);
    for s in rows {
        out.push(table_row(&[
            code(&s.fqn),
            cell(&s.kind),
            code(&file_key(&s.file)),
        ]));
    }
    Ok(out)
}

/// A query as one line, for error messages.
fn render_query(query: &Query) -> String {
    let args: Vec<String> = query
        .args
        .iter()
        .map(|(k, v)| match v {
            Value::Scalar(s) => format!("{k}=\"{s}\""),
            Value::List(items) => format!("{k}=[{}]", items.join(", ")),
        })
        .collect();
    format!("{}({})", query.view, args.join(", "))
}

fn file_key(path: &Path) -> String {
    path.to_string_lossy().replace('\\', "/")
}

/// Matches `text` against `pattern`, where `*` matches any run of characters.
fn glob_matches(pattern: &str, text: &str) -> bool {
    let parts: Vec<&str> = pattern.split('*').collect();
    if parts.len() == 1 {
        return pattern == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || !text[first.len()..].ends_with(last) {
        return false;
    }
    let mut rest = &text[first.len()..text.len() - last.len()];
    for part in &parts[1..parts.len() - 1] {
        match rest.find(part) {
            Some(at) => rest = &rest[at + part.len()..],
            None => return false,
        }
    }
    true
}

fn table_header(columns: &[&str]) -> Vec<String> {
    vec![
        format!("| {} |", columns.join(" | ")),
        format!("|{}", " :--- |".repeat(columns.len())),
    ]
}

fn table_row(cells: &[String]) -> String {
    format!("| {} |", cells.join(" | "))
}

/// Text in a table cell: GFM needs `|` escaped, and a line break would end the row.
fn cell(text: &str) -> String {
    text.replace('|', "\\|").replace(['\n', '\r'], " ")
}

/// Text in code font in a table cell. Code font keeps `[[...]]` and `*` from
/// being read as an anchor or emphasis.
fn code(text: &str) -> String {
    let longest = text.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest + 1);
    let pad = if text.starts_with('`') || text.ends_with('`') {
        " "
    } else {
        ""
    };
    cell(&format!("{fence}{pad}{text}{pad}{fence}"))
}

// ---------------------------------------------------------------------------
// Rendering docs
// ---------------------------------------------------------------------------

/// A problem with a query or a region, located by the doc's path and a 1-based line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ViewError {
    pub path: String,
    pub line: usize,
    pub message: String,
}

impl fmt::Display for ViewError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}: {}", self.path, self.line, self.message)
    }
}

/// Why a region differs from what `ply render` writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Staleness {
    /// The query has no region after it.
    Missing,
    /// The region's text differs.
    Stale,
}

/// A region that `ply render` would change, located by its query's fence line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleRegion {
    pub line: usize,
    pub staleness: Staleness,
}

/// One doc's text before and after rendering.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedDoc {
    pub path: PathBuf,
    pub original: String,
    pub rendered: String,
    pub stale: Vec<StaleRegion>,
    /// How many query blocks the doc holds.
    pub regions: usize,
}

impl RenderedDoc {
    pub fn changed(&self) -> bool {
        self.original != self.rendered
    }
}

/// How a region compares with what its query renders from the working tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RegionState {
    /// The committed region equals the query's result.
    Current,
    /// The committed region differs from the query's result.
    Stale,
    /// The query has no region after it.
    Missing,
    /// The query failed, with this message.
    Failed(String),
}

/// One query block of a doc and its region's state, located by the query's
/// fence line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegionPreview {
    pub line: usize,
    pub state: RegionState,
}

/// A doc's body as `ply render` would write it, for a reader such as `ply ui`
/// that shows the working tree and writes nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DocPreview {
    /// The body after the frontmatter, with each region holding its query's
    /// result from the working tree and the region of a failing query empty.
    /// When the doc's markers or `ply-graph` fences don't pair, the committed
    /// body after the frontmatter. When the doc doesn't parse, the whole
    /// file, frontmatter included.
    pub body: String,
    /// Each query block, in the order of the doc. Empty when `errors` isn't.
    pub regions: Vec<RegionPreview>,
    /// Why no region was rendered: markers or `ply-graph` fences that don't
    /// pair, or the error that stopped the doc from parsing.
    pub errors: Vec<ViewError>,
}

/// What rendering one doc would change.
struct Plan<'r> {
    /// The frontmatter and anything else before the body.
    prefix: &'r str,
    lines: Vec<&'r str>,
    /// Problems with markers and fences.
    structural: Vec<ViewError>,
    blocks: Vec<PlannedBlock>,
}

/// One query block's region as rendering writes it.
struct PlannedBlock {
    /// The 1-based line of the query's opening fence.
    line: usize,
    /// The 0-based lines that the region replaces: an insertion replaces no
    /// line, so `start == end`.
    start: usize,
    end: usize,
    text: String,
    state: RegionState,
}

fn plan<'r>(
    rel_path: &Path,
    raw: &'r str,
    cx: &ViewContext<'_>,
) -> Result<Plan<'r>, Vec<ViewError>> {
    let path = file_key(rel_path);
    // The rules that the graph read the doc with, so that a doc that `ply check`
    // accepts renders.
    let rules = cx.cfg.sources.doc_rules(cx.root);
    let doc = parse_document_str_with(rel_path, raw, &rules).map_err(|err| {
        vec![ViewError {
            path: path.clone(),
            line: 1,
            message: format!("{err:#}"),
        }]
    })?;
    // `body` is a suffix of `raw`: the parser strips a byte order mark and the
    // frontmatter, and nothing after them.
    let (prefix, body) = raw.split_at(raw.len() - doc.body.len());
    let (lines, structural, blocks) = plan_body(&path, body, doc.body_line_offset, cx);
    Ok(Plan {
        prefix,
        lines,
        structural,
        blocks,
    })
}

/// Plans the regions of a doc's `body`, which starts after line `offset` of
/// the file at `path`.
fn plan_body<'r>(
    path: &str,
    body: &'r str,
    offset: usize,
    cx: &ViewContext<'_>,
) -> (Vec<&'r str>, Vec<ViewError>, Vec<PlannedBlock>) {
    let lines: Vec<&str> = body.split_inclusive('\n').collect();
    let at = |idx: usize| offset + idx + 1;
    let nl = if body.contains("\r\n") { "\r\n" } else { "\n" };

    let found = scan(&lines);
    let structural: Vec<ViewError> = found
        .errors
        .iter()
        .map(|(idx, message)| ViewError {
            path: path.to_string(),
            line: at(*idx),
            message: message.clone(),
        })
        .collect();

    let mut blocks = Vec::new();
    for block in &found.blocks {
        let result = parse_query(&block.query).and_then(|q| run_query(&q, cx));
        // A failing query's region is emptied, so a reader never takes the
        // last committed result for the current one.
        let content = result.as_deref().unwrap_or_default();
        let mut region = format!("{BEGIN_MARKER}{nl}{nl}");
        for line in content {
            region.push_str(line);
            region.push_str(nl);
        }
        region.push_str(nl);
        region.push_str(END_MARKER);
        region.push_str(nl);

        let (start, end, text, state) = match block.region {
            Some((begin, end)) => {
                let state = if lines[begin..=end].concat() == region {
                    RegionState::Current
                } else {
                    RegionState::Stale
                };
                (begin, end + 1, region, state)
            }
            None => {
                let mut insert = String::new();
                if !lines[block.close].ends_with('\n') {
                    insert.push_str(nl);
                }
                insert.push_str(nl);
                insert.push_str(&region);
                let next = lines.get(block.close + 1);
                if next.is_some_and(|l| !l.trim().is_empty()) {
                    insert.push_str(nl);
                }
                (
                    block.close + 1,
                    block.close + 1,
                    insert,
                    RegionState::Missing,
                )
            }
        };
        blocks.push(PlannedBlock {
            line: at(block.fence),
            start,
            end,
            text,
            state: match result {
                Ok(_) => state,
                Err(message) => RegionState::Failed(message),
            },
        });
    }
    (lines, structural, blocks)
}

/// The state of each region in `doc` whose text [`hashable_body`] leaves out
/// of the intent hash, with the 1-based line of its query's fence. A query
/// with no region after it, or a marker that pairs with no query, hides
/// nothing from the hash, so neither is listed.
pub(crate) fn hidden_regions(doc: &Document, cx: &ViewContext<'_>) -> Vec<(usize, RegionState)> {
    let path = file_key(&doc.path);
    let (_, _, blocks) = plan_body(&path, &doc.body, doc.body_line_offset, cx);
    blocks
        .into_iter()
        .filter(|b| b.start < b.end)
        .map(|b| (b.line, b.state))
        .collect()
}

impl Plan<'_> {
    /// The body with every planned region written.
    fn apply(&self) -> String {
        let edits: BTreeMap<usize, &PlannedBlock> =
            self.blocks.iter().map(|b| (b.start, b)).collect();
        let mut out = String::new();
        let mut idx = 0;
        while idx <= self.lines.len() {
            if let Some(block) = edits.get(&idx) {
                out.push_str(&block.text);
                if block.end > idx {
                    idx = block.end;
                    continue;
                }
            }
            let Some(line) = self.lines.get(idx) else {
                break;
            };
            out.push_str(line);
            idx += 1;
        }
        out
    }
}

/// Renders every region in one doc's text. `rel_path` is the doc's
/// repository-relative path, used for errors.
///
/// # Errors
///
/// Returns every structural problem and failing query in the doc.
pub fn render_doc(
    rel_path: &Path,
    raw: &str,
    cx: &ViewContext<'_>,
) -> Result<RenderedDoc, Vec<ViewError>> {
    let plan = plan(rel_path, raw, cx)?;
    let path = file_key(rel_path);
    let mut errors = plan.structural.clone();
    for block in &plan.blocks {
        if let RegionState::Failed(message) = &block.state {
            errors.push(ViewError {
                path: path.clone(),
                line: block.line,
                message: message.clone(),
            });
        }
    }
    if !errors.is_empty() {
        errors.sort_by_key(|e| e.line);
        return Err(errors);
    }
    let stale = plan
        .blocks
        .iter()
        .filter_map(|b| {
            let staleness = match b.state {
                RegionState::Stale => Staleness::Stale,
                RegionState::Missing => Staleness::Missing,
                _ => return None,
            };
            Some(StaleRegion {
                line: b.line,
                staleness,
            })
        })
        .collect();
    let mut rendered = String::with_capacity(raw.len());
    rendered.push_str(plan.prefix);
    rendered.push_str(&plan.apply());
    Ok(RenderedDoc {
        path: rel_path.to_path_buf(),
        original: raw.to_string(),
        rendered,
        stale,
        regions: plan.blocks.len(),
    })
}

/// Renders a doc's regions from the working tree for display, and writes
/// nothing. Unlike [`render_doc`], a failing query doesn't stop the others:
/// its region is emptied and its state carries the error.
///
/// When the doc's markers or `ply-graph` fences don't pair, the preview holds
/// the committed body after the frontmatter, no regions, and the problems.
/// When the doc doesn't parse, it holds the whole file, frontmatter included,
/// no regions, and the parse error. Both kinds of problem are in
/// [`DocPreview::errors`].
pub fn preview_doc(rel_path: &Path, raw: &str, cx: &ViewContext<'_>) -> DocPreview {
    let plan = match plan(rel_path, raw, cx) {
        Ok(plan) => plan,
        Err(errors) => {
            return DocPreview {
                body: raw.to_string(),
                regions: Vec::new(),
                errors,
            }
        }
    };
    if !plan.structural.is_empty() {
        return DocPreview {
            body: plan.lines.concat(),
            regions: Vec::new(),
            errors: plan.structural,
        };
    }
    DocPreview {
        body: plan.apply(),
        regions: plan
            .blocks
            .iter()
            .map(|b| RegionPreview {
                line: b.line,
                state: b.state.clone(),
            })
            .collect(),
        errors: Vec::new(),
    }
}

/// The result of rendering every doc in the repository.
#[derive(Debug, Default)]
pub struct RepoRender {
    /// Docs that hold at least one query, in path order.
    pub docs: Vec<RenderedDoc>,
    pub errors: Vec<ViewError>,
}

impl RepoRender {
    pub fn stale(&self) -> impl Iterator<Item = (&RenderedDoc, &StaleRegion)> {
        self.docs
            .iter()
            .flat_map(|d| d.stale.iter().map(move |s| (d, s)))
    }

    /// True when every region is current and no query failed.
    pub fn is_clean(&self) -> bool {
        self.errors.is_empty() && self.docs.iter().all(|d| !d.changed())
    }
}

/// Renders every doc in the knowledge graph that holds a query or a marker.
///
/// # Errors
///
/// Returns an error when a doc can't be read. Query and region problems are
/// in [`RepoRender::errors`].
pub fn render_repo(cx: &ViewContext<'_>) -> Result<RepoRender> {
    let mut out = RepoRender::default();
    let mut paths: BTreeSet<&Path> = BTreeSet::new();
    for doc in cx.kg.docs.values() {
        if !doc.query_blocks.is_empty() || doc.body.contains("<!-- ply:generated") {
            paths.insert(&doc.path);
        }
    }
    for rel in paths {
        let abs = cx.root.join(rel);
        let raw = fs::read_to_string(&abs)
            .with_context(|| format!("failed to read doc {}", abs.display()))?;
        match render_doc(rel, &raw, cx) {
            Ok(doc) if doc.regions > 0 => out.docs.push(doc),
            Ok(_) => {}
            Err(errors) => out.errors.extend(errors),
        }
    }
    Ok(out)
}

/// Writes every changed doc, through a temporary file and a rename. Writes
/// nothing when any query failed. Returns the paths it wrote.
///
/// # Errors
///
/// Returns an error when `render` has errors or a write fails.
pub fn write_rendered(root: &Path, render: &RepoRender) -> Result<Vec<PathBuf>> {
    if let Some(first) = render.errors.first() {
        anyhow::bail!(
            "{} query or region problem(s); nothing was written. First: {first}",
            render.errors.len()
        );
    }
    let mut written = Vec::new();
    for doc in render.docs.iter().filter(|d| d.changed()) {
        let abs = root.join(&doc.path);
        let tmp = abs.with_extension("md.ply-render.tmp");
        fs::write(&tmp, &doc.rendered)
            .with_context(|| format!("failed to write {}", tmp.display()))?;
        fs::rename(&tmp, &abs).with_context(|| format!("failed to replace {}", abs.display()))?;
        written.push(doc.path.clone());
    }
    Ok(written)
}

mod views;

#[cfg(test)]
mod tests;
