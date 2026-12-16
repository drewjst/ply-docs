//! The snapshot that `ply ui` serves and `ply build` writes.
//!
//! Every count, status, column, and color that the page shows is computed
//! here and tested here. The page's JavaScript lays out and draws this data;
//! it holds no rule about drift or status.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Component, Path};

use anyhow::Result;
use ply_ast::{Resolution, SymbolIndex, SymbolRecord};
use ply_core::lock::{anchor_key, file_target, resolve_anchor, resolved_evidence, FileTarget};
use ply_core::render::{preview_doc, RegionState, ViewContext};
use ply_core::rules::{HashRules, Standing};
use ply_core::verify::{
    HASH_RULES_CHANGED, UNCHECKED_ANCHOR, UNCLASSIFIED_DRIFT, UNVERIFIED_ANCHOR,
};
use ply_core::{
    extract_doc_section, load_lock, unified_diff_paths, verify, Anchor, AnchorKind, Authority,
    DocKind, DocStatus, Document, Evidence, KnowledgeGraph, Lock, LockState, PlyConfig, Report,
    Severity,
};
use serde::Serialize;

use crate::history::{
    find_acknowledged_file, find_acknowledged_symbol, head_commit, slice_lines, AckSearch,
};
use crate::render::{render_markdown, RenderContext};

/// How many changes to an anchored file the acknowledged-version search reads.
pub const DEFAULT_SEARCH_DEPTH: usize = 50;

/// Diagnostics that mean the code behind an anchor changed since `ply ack`, or
/// that Ply can't tell whether it did.
const DRIFT_CODES: &[&str] = &[
    "E_SIGNATURE_DRIFT",
    "W_BODY_DRIFT",
    "W_ANCHOR_RETARGETED",
    "W_FILE_DRIFT",
    UNCLASSIFIED_DRIFT,
    HASH_RULES_CHANGED,
];

/// The heatmap column for anchors that resolve to no file.
pub const UNRESOLVED_COLUMN: &str = "(unresolved)";

/// The most severe diagnostic that `ply check` reports on an anchor or a doc.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Clean,
    Note,
    Warning,
    Error,
}

impl State {
    fn of(severity: Severity) -> Self {
        match severity {
            Severity::Note => State::Note,
            Severity::Warning => State::Warning,
            Severity::Error => State::Error,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            State::Clean => "clean",
            State::Note => "note",
            State::Warning => "warning",
            State::Error => "error",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct Snapshot {
    pub project: String,
    /// The commit at `HEAD`, when the repository is a git repository. The
    /// snapshot describes the working tree, which can differ from it.
    pub commit: Option<String>,
    pub counts: Counts,
    pub docs: Vec<DocView>,
    pub graph: GraphView,
    pub board: BoardView,
    pub heatmap: HeatmapView,
    /// Diagnostics that belong to no doc, such as unindexed source files.
    pub repo_diagnostics: Vec<DiagView>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Counts {
    pub docs: usize,
    pub anchors_verified: usize,
    pub anchors_not_checkable: usize,
    pub errors: usize,
    pub warnings: usize,
    pub notes: usize,
    pub drifted_anchors: usize,
    /// Generated regions that aren't current, summed over
    /// [`DocView::regions_not_current`].
    pub regions_not_current: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct DocView {
    pub id: String,
    pub title: String,
    pub path: String,
    pub kind: DocKind,
    pub status: DocStatus,
    pub authority: Authority,
    pub inactive: bool,
    pub owners: Vec<String>,
    pub tags: Vec<String>,
    pub evidence: Evidence,
    pub anchors: usize,
    pub state: State,
    pub diagnostics: Vec<DiagView>,
    /// Each generated region in the doc, rendered from the working tree.
    pub views: Vec<RegionView>,
    /// Problems with the doc's region markers. The body is shown as
    /// committed when there are any.
    pub view_errors: Vec<String>,
    /// The doc's generated regions that aren't current: stale, not
    /// committed, or with a failing query. A region belongs to a query, and
    /// when the markers don't pair, no region renders, so each query counts,
    /// and at least one.
    pub regions_not_current: usize,
    /// The body rendered by [`render_markdown`], safe to insert into the page.
    pub html: String,
}

/// A generated region, as the doc view shows it. The body in
/// [`DocView::html`] holds the query's result from the working tree, so the
/// page never shows a committed table that contradicts the graph beside it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RegionView {
    /// The line of the query's opening fence.
    pub line: usize,
    /// `current`, `stale`, `missing`, or `failed`.
    pub state: String,
    /// The query's error, when it failed.
    pub message: Option<String>,
}

impl RegionView {
    fn is_current(&self) -> bool {
        self.state == "current"
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DiagView {
    pub severity: Severity,
    pub code: String,
    pub message: String,
    pub help: Option<String>,
    pub path: String,
    pub line: usize,
    pub anchor: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphView {
    pub nodes: Vec<GraphNode>,
    pub edges: Vec<GraphEdge>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum NodeKind {
    Doc,
    /// A doc ID that a reference or `supersedes` entry names, and no doc declares.
    MissingDoc,
    Symbol,
    Test,
    File,
    External,
    /// A `route` anchor, which Ply has no resolver for, or a `proto` or
    /// `table` anchor that `ply check` doesn't check because the index holds
    /// nothing of its kind.
    Unchecked,
    /// An anchor that resolves to nothing, or to more than one thing.
    Broken,
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphNode {
    pub id: String,
    pub label: String,
    pub kind: NodeKind,
    pub doc_kind: Option<DocKind>,
    pub file: Option<String>,
    pub line: Option<usize>,
    pub state: State,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeKind {
    Anchor,
    Reference,
    Supersedes,
}

#[derive(Debug, Clone, Serialize)]
pub struct GraphEdge {
    pub from: String,
    pub to: String,
    pub kind: EdgeKind,
    pub anchor: Option<String>,
    pub state: State,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardView {
    pub columns: Vec<BoardColumn>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardColumn {
    pub key: &'static str,
    pub label: &'static str,
    pub cards: Vec<BoardCard>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BoardCard {
    pub id: String,
    pub title: String,
    pub kind: DocKind,
    pub status: DocStatus,
    pub owners: Vec<String>,
    pub tags: Vec<String>,
    pub evidence: Evidence,
    /// Whether the doc cites a `[[test:...]]` anchor. Ply does not run tests,
    /// so this says nothing about whether the test passes.
    pub cites_test: bool,
    pub anchors: usize,
    pub errors: usize,
    pub warnings: usize,
    pub notes: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeatmapView {
    /// Doc IDs, one per row.
    pub rows: Vec<String>,
    /// Directories that hold anchored files, one per column.
    pub columns: Vec<String>,
    pub cells: Vec<HeatCell>,
    pub drifted: Vec<DriftedAnchor>,
}

#[derive(Debug, Clone, Serialize)]
pub struct HeatCell {
    pub row: usize,
    pub column: usize,
    pub anchors: usize,
    pub state: State,
}

#[derive(Debug, Clone, Serialize)]
pub struct DriftedAnchor {
    pub doc: String,
    pub anchor: String,
    pub code: String,
    pub severity: Severity,
    pub message: String,
    pub row: usize,
    pub column: usize,
    pub section_heading: Option<String>,
    pub section_text: String,
    /// The commit that holds the acknowledged version, when it was found.
    pub acknowledged_commit: Option<String>,
    /// Unified diff from the acknowledged version to the file on disk.
    pub diff: Option<String>,
    /// Why there is no diff, when there is none.
    pub diff_note: Option<String>,
}

/// Every input to a snapshot, already loaded.
pub struct Inputs<'a> {
    pub root: &'a Path,
    pub cfg: &'a PlyConfig,
    pub kg: &'a KnowledgeGraph,
    pub syms: &'a SymbolIndex,
    pub lock: &'a LockState,
    pub report: &'a Report,
    /// How many changes to each drifted file to search for its acknowledged version.
    pub search_depth: usize,
}

/// Reads the repository at `root` the way `ply check` does and builds its snapshot.
///
/// # Errors
///
/// Returns an error when the configuration, a doc, or the lock cannot be read,
/// as `ply check` does.
pub fn snapshot_for_repo(root: &Path) -> Result<Snapshot> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let lock = load_lock(root)?;
    let report = verify(root, &kg, &syms, &lock, &cfg);
    Ok(build_snapshot(&Inputs {
        root,
        cfg: &cfg,
        kg: &kg,
        syms: &syms,
        lock: &lock,
        report: &report,
        search_depth: DEFAULT_SEARCH_DEPTH,
    }))
}

/// The state of each `(doc ID, anchor key)`: the most severe diagnostic on it.
type AnchorStates = HashMap<(String, String), State>;

pub fn build_snapshot(inputs: &Inputs<'_>) -> Snapshot {
    let report = inputs.report;
    let mut anchor_states: AnchorStates = HashMap::new();
    let mut doc_states: HashMap<&str, State> = HashMap::new();
    for diag in &report.diagnostics {
        let state = State::of(diag.severity);
        if let Some(doc) = &diag.doc {
            let entry = doc_states.entry(doc.as_str()).or_insert(State::Clean);
            *entry = (*entry).max(state);
            if let Some(anchor) = &diag.anchor {
                let entry = anchor_states
                    .entry((doc.clone(), anchor.clone()))
                    .or_insert(State::Clean);
                *entry = (*entry).max(state);
            }
        }
    }

    let docs = doc_views(inputs, &anchor_states, &doc_states);
    let graph = graph_view(inputs, &anchor_states, &doc_states);
    let board = board_view(&docs);
    let heatmap = heatmap_view(inputs, &anchor_states);

    let repo_diagnostics = report
        .diagnostics
        .iter()
        .filter(|d| d.doc.is_none())
        .map(diag_view)
        .collect();

    Snapshot {
        project: inputs.cfg.project.name.clone(),
        commit: head_commit(inputs.root),
        counts: Counts {
            docs: docs.len(),
            anchors_verified: report.verified_anchors,
            anchors_not_checkable: report.unverifiable_anchors,
            errors: report.count(Severity::Error),
            warnings: report.count(Severity::Warning),
            notes: report.count(Severity::Note),
            drifted_anchors: heatmap.drifted.len(),
            regions_not_current: docs.iter().map(|d| d.regions_not_current).sum(),
        },
        docs,
        graph,
        board,
        heatmap,
        repo_diagnostics,
    }
}

fn diag_view(diag: &ply_core::Diagnostic) -> DiagView {
    DiagView {
        severity: diag.severity,
        code: diag.code.to_string(),
        message: diag.message.clone(),
        help: diag.help.clone(),
        path: diag.path.clone(),
        line: diag.line,
        anchor: diag.anchor.clone(),
    }
}

fn doc_path(doc: &Document) -> String {
    doc.path.to_string_lossy().replace('\\', "/")
}

/// Each anchor of `doc` once, in the order the doc first names it.
fn unique_anchors(doc: &Document) -> Vec<(&Anchor, String)> {
    let mut seen = HashSet::new();
    doc.anchors
        .iter()
        .filter_map(|a| {
            let key = anchor_key(a).unwrap_or_else(|| a.raw.clone());
            seen.insert(key.clone()).then_some((a, key))
        })
        .collect()
}

fn doc_views(
    inputs: &Inputs<'_>,
    anchor_states: &AnchorStates,
    doc_states: &HashMap<&str, State>,
) -> Vec<DocView> {
    let docs = inputs.kg.sorted_docs();
    let inactive = inputs.kg.effective_inactive_docs();
    let doc_ids: HashSet<String> = docs.iter().map(|d| d.id.clone()).collect();
    let doc_ids_by_path: HashMap<String, String> =
        docs.iter().map(|d| (doc_path(d), d.id.clone())).collect();
    let view_cx = ViewContext::new(inputs.root, inputs.cfg, inputs.kg, inputs.syms, inputs.lock);

    docs.iter()
        .map(|doc| {
            let states: HashMap<String, State> = anchor_states
                .iter()
                .filter(|((id, _), _)| *id == doc.id)
                .map(|((_, key), state)| (key.clone(), *state))
                .collect();
            let path = doc_path(doc);
            let live = live_views(inputs, &view_cx, doc);
            let html = render_markdown(
                live.as_ref().map_or(doc.body.as_str(), |l| l.body.as_str()),
                &RenderContext {
                    doc_path: &path,
                    anchor_states: &states,
                    doc_ids_by_path: &doc_ids_by_path,
                    doc_ids: &doc_ids,
                    regions: live.as_ref().map_or(&[][..], |l| l.views.as_slice()),
                    preset: doc.preset,
                    authority: doc.authority,
                },
            );
            let (views, view_errors, regions_not_current) = live
                .map(|l| (l.views, l.errors, l.not_current))
                .unwrap_or_default();
            DocView {
                id: doc.id.clone(),
                title: doc.title.clone(),
                path,
                kind: doc.kind,
                status: doc.status,
                authority: doc.authority,
                inactive: inactive.contains(doc.id.as_str()),
                owners: doc.owners.clone(),
                tags: doc.tags.clone(),
                evidence: resolved_evidence(inputs.root, doc, inputs.syms),
                anchors: unique_anchors(doc).len(),
                state: doc_states
                    .get(doc.id.as_str())
                    .copied()
                    .unwrap_or(State::Clean),
                diagnostics: inputs
                    .report
                    .diagnostics
                    .iter()
                    .filter(|d| d.doc.as_deref() == Some(doc.id.as_str()))
                    .map(diag_view)
                    .collect(),
                views,
                view_errors,
                regions_not_current,
                html,
            }
        })
        .collect()
}

/// A doc's generated regions rendered from the working tree.
struct LiveViews {
    body: String,
    views: Vec<RegionView>,
    errors: Vec<String>,
    /// As [`DocView::regions_not_current`].
    not_current: usize,
}

/// Renders the regions of `doc` the way `ply render` would, without writing
/// the doc, or `None` for a doc without queries or markers.
fn live_views(inputs: &Inputs<'_>, cx: &ViewContext<'_>, doc: &Document) -> Option<LiveViews> {
    if doc.query_blocks.is_empty() && !doc.body.contains("<!-- ply:generated") {
        return None;
    }
    // The renderer needs the doc's frontmatter to place its regions by line.
    let raw = std::fs::read_to_string(inputs.root.join(&doc.path)).ok()?;
    let preview = preview_doc(&doc.path, &raw, cx);
    let views: Vec<RegionView> = preview
        .regions
        .into_iter()
        .map(|r| {
            let (state, message) = match r.state {
                RegionState::Current => ("current", None),
                RegionState::Stale => ("stale", None),
                RegionState::Missing => ("missing", None),
                RegionState::Failed(message) => ("failed", Some(message)),
            };
            RegionView {
                line: r.line,
                state: state.to_string(),
                message,
            }
        })
        .collect();
    let errors: Vec<String> = preview
        .errors
        .iter()
        .map(|e| format!("line {}: {}", e.line, e.message))
        .collect();
    // With unpaired markers the doc is shown as `ply check` parsed it, and
    // none of its regions renders.
    let (body, not_current) = if preview.errors.is_empty() {
        let not_current = views.iter().filter(|v| !v.is_current()).count();
        (preview.body, not_current)
    } else {
        (doc.body.clone(), doc.query_blocks.len().max(1))
    };
    Some(LiveViews {
        body,
        views,
        errors,
        not_current,
    })
}

/// The code end of an anchor: the node that it joins in the graph and the
/// heatmap column that it counts in.
struct Target {
    node: GraphNode,
    column: String,
}

fn parent_dir(path: &str) -> String {
    match path.rsplit_once('/') {
        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
        _ => ".".to_string(),
    }
}

fn short_label(symbol: &SymbolRecord) -> String {
    let n = symbol.segments.len();
    symbol.segments[n.saturating_sub(2)..].join("::")
}

fn broken(key: &str, label: &str) -> Target {
    Target {
        node: GraphNode {
            id: format!("broken:{key}"),
            label: label.to_string(),
            kind: NodeKind::Broken,
            doc_kind: None,
            file: None,
            line: None,
            state: State::Clean,
        },
        column: UNRESOLVED_COLUMN.to_string(),
    }
}

/// Resolves a code anchor, so that two spellings of one symbol share a node.
fn code_target(inputs: &Inputs<'_>, anchor: &Anchor, key: &str) -> Option<Target> {
    match anchor.kind {
        AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
            Some(match resolve_anchor(inputs.syms, anchor) {
                Resolution::Unique(symbol) => {
                    let file = symbol.file.to_string_lossy().replace('\\', "/");
                    Target {
                        node: GraphNode {
                            id: format!("code:{file}#{}", symbol.fqn),
                            label: short_label(symbol),
                            kind: if symbol.is_test {
                                NodeKind::Test
                            } else {
                                NodeKind::Symbol
                            },
                            doc_kind: None,
                            file: Some(file.clone()),
                            line: Some(symbol.line),
                            state: State::Clean,
                        },
                        column: parent_dir(&file),
                    }
                }
                _ => broken(key, &anchor.target),
            })
        }
        AnchorKind::File => {
            let file = anchor.target.replace('\\', "/");
            let file = file.trim_start_matches("./").to_string();
            Some(match file_target(inputs.root, &anchor.target) {
                FileTarget::File(_) => Target {
                    node: file_node(&file),
                    column: parent_dir(&file),
                },
                FileTarget::Directory => {
                    let dir = file.trim_end_matches('/').to_string();
                    Target {
                        node: file_node(&dir),
                        column: dir,
                    }
                }
                _ => broken(key, &anchor.target),
            })
        }
        _ => None,
    }
}

fn file_node(file: &str) -> GraphNode {
    GraphNode {
        id: format!("file:{file}"),
        label: file.rsplit('/').next().unwrap_or(file).to_string(),
        kind: NodeKind::File,
        doc_kind: None,
        file: Some(file.to_string()),
        line: None,
        state: State::Clean,
    }
}

fn simple_node(id: String, label: &str, kind: NodeKind) -> GraphNode {
    GraphNode {
        id,
        label: label.to_string(),
        kind,
        doc_kind: None,
        file: None,
        line: None,
        state: State::Clean,
    }
}

fn graph_view(
    inputs: &Inputs<'_>,
    anchor_states: &AnchorStates,
    doc_states: &HashMap<&str, State>,
) -> GraphView {
    let mut nodes: BTreeMap<String, GraphNode> = BTreeMap::new();
    let mut edges: Vec<GraphEdge> = Vec::new();
    let add = |nodes: &mut BTreeMap<String, GraphNode>, node: GraphNode| -> String {
        let id = node.id.clone();
        nodes.entry(id.clone()).or_insert(node);
        id
    };

    for doc in inputs.kg.sorted_docs() {
        add(
            &mut nodes,
            GraphNode {
                id: format!("doc:{}", doc.id),
                label: doc.id.clone(),
                kind: NodeKind::Doc,
                doc_kind: Some(doc.kind),
                file: Some(doc_path(doc)),
                line: None,
                state: doc_states
                    .get(doc.id.as_str())
                    .copied()
                    .unwrap_or(State::Clean),
            },
        );
    }

    let doc_node = |id: &str, kg: &KnowledgeGraph| {
        if kg.docs.contains_key(id) {
            format!("doc:{id}")
        } else {
            format!("missing:{id}")
        }
    };

    for doc in inputs.kg.sorted_docs() {
        let from = format!("doc:{}", doc.id);
        for (anchor, key) in unique_anchors(doc) {
            let state = anchor_states
                .get(&(doc.id.clone(), key.clone()))
                .copied()
                .unwrap_or(State::Clean);
            // `ply check` leaves a `proto` or `table` anchor unchecked when the
            // index holds nothing of its kind, so the graph does too.
            let unchecked = || {
                inputs.report.diagnostics.iter().any(|d| {
                    matches!(d.code, UNCHECKED_ANCHOR | UNVERIFIED_ANCHOR)
                        && d.doc.as_deref() == Some(doc.id.as_str())
                        && d.anchor.as_deref() == Some(anchor.raw.as_str())
                })
            };
            let (to, kind) = match anchor.kind {
                AnchorKind::Proto | AnchorKind::Table if unchecked() => (
                    add(
                        &mut nodes,
                        simple_node(format!("unchecked:{key}"), &anchor.raw, NodeKind::Unchecked),
                    ),
                    EdgeKind::Anchor,
                ),
                AnchorKind::Sym
                | AnchorKind::Test
                | AnchorKind::Proto
                | AnchorKind::Table
                | AnchorKind::File => {
                    let Some(target) = code_target(inputs, anchor, &key) else {
                        continue;
                    };
                    (add(&mut nodes, target.node), EdgeKind::Anchor)
                }
                AnchorKind::Doc => {
                    let id = doc_node(&anchor.target, inputs.kg);
                    if id.starts_with("missing:") {
                        add(
                            &mut nodes,
                            simple_node(id.clone(), &anchor.target, NodeKind::MissingDoc),
                        );
                    }
                    (id, EdgeKind::Reference)
                }
                AnchorKind::Ext => (
                    add(
                        &mut nodes,
                        simple_node(
                            format!("ext:{}", anchor.target),
                            &anchor.target,
                            NodeKind::External,
                        ),
                    ),
                    EdgeKind::Anchor,
                ),
                AnchorKind::Route => (
                    add(
                        &mut nodes,
                        simple_node(format!("unchecked:{key}"), &anchor.raw, NodeKind::Unchecked),
                    ),
                    EdgeKind::Anchor,
                ),
            };
            edges.push(GraphEdge {
                from: from.clone(),
                to,
                kind,
                anchor: Some(key),
                state,
            });
        }
        for sup in &doc.supersedes {
            let id = doc_node(sup, inputs.kg);
            if id.starts_with("missing:") {
                add(
                    &mut nodes,
                    simple_node(id.clone(), sup, NodeKind::MissingDoc),
                );
            }
            edges.push(GraphEdge {
                from: from.clone(),
                to: id,
                kind: EdgeKind::Supersedes,
                anchor: None,
                state: State::Clean,
            });
        }
    }

    // A code node takes the most severe state of the anchors that reach it.
    for edge in &edges {
        if let Some(node) = nodes.get_mut(&edge.to) {
            if node.kind != NodeKind::Doc {
                node.state = node.state.max(edge.state);
            }
        }
    }

    GraphView {
        nodes: nodes.into_values().collect(),
        edges,
    }
}

/// The board's columns, in lifecycle order. The "closed" column holds every
/// doc that is out of use, and the last column holds docs that shipped and
/// are kept for history.
const COLUMNS: &[(&str, &str, &[DocStatus])] = &[
    ("draft", "Draft", &[DocStatus::Draft]),
    ("proposed", "Proposed", &[DocStatus::Proposed]),
    ("accepted", "Accepted", &[DocStatus::Accepted]),
    ("approved", "Approved", &[DocStatus::Approved]),
    ("active", "Active", &[DocStatus::Active]),
    ("implemented", "Implemented", &[DocStatus::Implemented]),
    ("verified", "Verified", &[DocStatus::Verified]),
    (
        "closed",
        "Stale, deprecated, or superseded",
        &[
            DocStatus::Stale,
            DocStatus::Deprecated,
            DocStatus::Superseded,
        ],
    ),
    ("archived", "Archived", &[DocStatus::Archived]),
];

fn board_view(docs: &[DocView]) -> BoardView {
    let closed = COLUMNS.len() - 2;
    let column_of = |doc: &DocView| {
        let by_status = COLUMNS
            .iter()
            .position(|(_, _, statuses)| statuses.contains(&doc.status));
        if doc.status == DocStatus::Archived {
            return by_status.unwrap_or(closed);
        }
        if doc.inactive {
            return closed;
        }
        by_status.unwrap_or(closed)
    };
    let mut columns: Vec<BoardColumn> = COLUMNS
        .iter()
        .map(|(key, label, _)| BoardColumn {
            key,
            label,
            cards: Vec::new(),
        })
        .collect();
    for doc in docs {
        if !matches!(doc.kind, DocKind::Spec | DocKind::Adr) {
            continue;
        }
        let count = |severity: Severity| {
            doc.diagnostics
                .iter()
                .filter(|d| d.severity == severity)
                .count()
        };
        let card = BoardCard {
            id: doc.id.clone(),
            title: doc.title.clone(),
            kind: doc.kind,
            status: doc.status,
            owners: doc.owners.clone(),
            tags: doc.tags.clone(),
            evidence: doc.evidence,
            cites_test: doc.evidence == Evidence::Tested,
            anchors: doc.anchors,
            errors: count(Severity::Error),
            warnings: count(Severity::Warning),
            notes: count(Severity::Note),
        };
        columns[column_of(doc)].cards.push(card);
    }
    BoardView { columns }
}

fn heatmap_view(inputs: &Inputs<'_>, anchor_states: &AnchorStates) -> HeatmapView {
    struct Hit<'a> {
        doc: &'a Document,
        anchor: &'a Anchor,
        key: String,
        column: String,
        state: State,
    }
    let mut hits: Vec<Hit<'_>> = Vec::new();
    let inactive = inputs.kg.effective_inactive_docs();
    for doc in inputs.kg.sorted_docs() {
        // The verifier skips the anchors of inactive docs, and doesn't compare
        // an unlocked doc's anchors with the lock, so either state would read
        // as clean. Both stay off the heatmap.
        if inactive.contains(doc.id.as_str()) || !doc.locked {
            continue;
        }
        for (anchor, key) in unique_anchors(doc) {
            if !(anchor.kind.names_symbol() || anchor.kind == AnchorKind::File) {
                continue;
            }
            let Some(target) = code_target(inputs, anchor, &key) else {
                continue;
            };
            let state = anchor_states
                .get(&(doc.id.clone(), key.clone()))
                .copied()
                .unwrap_or(State::Clean);
            hits.push(Hit {
                doc,
                anchor,
                key,
                column: target.column,
                state,
            });
        }
    }

    let rows: Vec<String> = hits
        .iter()
        .map(|h| h.doc.id.clone())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut columns: Vec<String> = hits
        .iter()
        .map(|h| h.column.clone())
        .filter(|c| c != UNRESOLVED_COLUMN)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if hits.iter().any(|h| h.column == UNRESOLVED_COLUMN) {
        columns.push(UNRESOLVED_COLUMN.to_string());
    }
    let row_of: HashMap<&str, usize> = rows
        .iter()
        .enumerate()
        .map(|(i, r)| (r.as_str(), i))
        .collect();
    let column_of: HashMap<&str, usize> = columns
        .iter()
        .enumerate()
        .map(|(i, c)| (c.as_str(), i))
        .collect();

    let mut cells: BTreeMap<(usize, usize), (usize, State)> = BTreeMap::new();
    for hit in &hits {
        let at = (row_of[hit.doc.id.as_str()], column_of[hit.column.as_str()]);
        let cell = cells.entry(at).or_insert((0, State::Clean));
        cell.0 += 1;
        cell.1 = cell.1.max(hit.state);
    }

    let lock = match inputs.lock {
        LockState::Loaded(lock) => Some(lock),
        _ => None,
    };
    let mut drifted = Vec::new();
    for hit in &hits {
        let Some(diag) = inputs
            .report
            .diagnostics
            .iter()
            .filter(|d| {
                d.doc.as_deref() == Some(hit.doc.id.as_str())
                    && d.anchor.as_deref() == Some(hit.key.as_str())
                    && DRIFT_CODES.contains(&d.code)
            })
            .max_by_key(|d| State::of(d.severity))
        else {
            continue;
        };
        let (section_heading, section_text) = extract_doc_section(hit.doc, hit.anchor);
        let (acknowledged_commit, diff, diff_note) =
            drift_diff(inputs, lock, &hit.doc.id, hit.anchor, &hit.key);
        drifted.push(DriftedAnchor {
            doc: hit.doc.id.clone(),
            anchor: hit.key.clone(),
            code: diag.code.to_string(),
            severity: diag.severity,
            message: diag.message.clone(),
            row: row_of[hit.doc.id.as_str()],
            column: column_of[hit.column.as_str()],
            section_heading,
            section_text,
            acknowledged_commit,
            diff,
            diff_note,
        });
    }

    HeatmapView {
        rows,
        columns,
        cells: cells
            .into_iter()
            .map(|((row, column), (anchors, state))| HeatCell {
                row,
                column,
                anchors,
                state,
            })
            .collect(),
        drifted,
    }
}

/// The diff from the acknowledged version of an anchor to the code on disk,
/// with the acknowledged commit, or a note that says why there is no diff.
fn drift_diff(
    inputs: &Inputs<'_>,
    lock: Option<&Lock>,
    doc_id: &str,
    anchor: &Anchor,
    key: &str,
) -> (Option<String>, Option<String>, Option<String>) {
    let no_diff = |note: String| (None, None, Some(note));
    let Some(lock) = lock else {
        return no_diff("no lock to compare with".to_string());
    };
    let record_key = (doc_id.to_string(), key.to_string());
    // The search looks for a version with the recorded hashes, and this build
    // never computes a hash that other rules wrote. The hash of a symbol's
    // source text depends on no rules, so a record that has one is searched
    // for. So is a record that names no rules, because this build's rules might
    // have written it, and a version with the same hashes is the acknowledged
    // one either way.
    let other_rules = "other hash rules wrote the lock record, so the acknowledged version can't be found by its hash";
    let by_other_rules = |rules: Option<&HashRules>| {
        rules.is_some() && HashRules::standing(rules) != Standing::Current
    };
    let (search, new_path, new_start, new_text) = match anchor.kind {
        AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
            let Some(record) = lock.binds.get(&record_key) else {
                return no_diff("the anchor has no lock record".to_string());
            };
            if record.src.is_none() && by_other_rules(record.rules.as_ref()) {
                return no_diff(other_rules.to_string());
            }
            let Resolution::Unique(symbol) = resolve_anchor(inputs.syms, anchor) else {
                return no_diff("the anchor does not resolve to one symbol".to_string());
            };
            let rel = git_path(&symbol.file);
            let Some(Ok(src)) = read_inside(inputs.root, &symbol.file).map(String::from_utf8)
            else {
                return no_diff(format!("`{rel}` could not be read"));
            };
            (
                find_acknowledged_symbol(inputs.root, &rel, anchor, record, inputs.search_depth),
                rel,
                symbol.start_line,
                slice_lines(&src, symbol.start_line, symbol.end_line),
            )
        }
        AnchorKind::File => {
            let Some(record) = lock.files.get(&record_key) else {
                return no_diff("the anchor has no lock record".to_string());
            };
            if by_other_rules(record.rules.as_ref()) {
                return no_diff(other_rules.to_string());
            }
            // The same file that `ply check` hashed for this anchor: a `\`
            // separates folders only where the platform says so.
            let rel = git_path(Path::new(&anchor.target));
            let Some(bytes) = read_inside(inputs.root, Path::new(&anchor.target)) else {
                return no_diff(format!("`{rel}` could not be read"));
            };
            let Ok(text) = String::from_utf8(bytes) else {
                return no_diff(format!("`{rel}` is not text"));
            };
            (
                find_acknowledged_file(inputs.root, &rel, record, inputs.search_depth),
                rel,
                1,
                text,
            )
        }
        _ => return no_diff("Ply does not track this kind of anchor".to_string()),
    };
    match search {
        AckSearch::Found(version) => (
            Some(version.commit),
            unified_diff_paths(
                &version.path,
                &new_path,
                version.start_line,
                &version.text,
                new_start,
                &new_text,
            ),
            None,
        ),
        AckSearch::NotFound { searched } => no_diff(format!(
            "the acknowledged version is not among the last {searched} changes to `{new_path}`"
        )),
        AckSearch::NoHistory(reason) => no_diff(format!("no git history: {reason}")),
    }
}

/// Reads `rel` under `root` only if it resolves inside `root`, by the rule
/// that `ply check` applies to a `[[file:...]]` anchor ([`file_target`]). The
/// diff is published by `ply build`, so it must never show a file that a
/// link or a `..` leads to outside the repository.
fn read_inside(root: &Path, rel: &Path) -> Option<Vec<u8>> {
    if rel.is_absolute()
        || rel.components().any(|c| {
            matches!(
                c,
                Component::ParentDir | Component::RootDir | Component::Prefix(_)
            )
        })
    {
        return None;
    }
    let canonical_root = root.canonicalize().ok()?;
    let path = root.join(rel).canonicalize().ok()?;
    if !path.starts_with(&canonical_root) {
        return None;
    }
    std::fs::read(path).ok()
}

/// `rel` with `/` between its components, as git names paths.
fn git_path(rel: &Path) -> String {
    rel.components()
        .filter(|c| !matches!(c, Component::CurDir))
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}
