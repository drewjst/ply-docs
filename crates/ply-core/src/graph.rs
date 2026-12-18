use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::path::{Component, Path, PathBuf};

use anyhow::{bail, Context, Result};
use petgraph::algo::kosaraju_scc;
use petgraph::graph::{DiGraph, NodeIndex};
use petgraph::graphmap::DiGraphMap;
use ply_ast::{is_within, path_matches, Resolution, SymbolIndex};

/// Directories skipped when walking documentation roots (keeps `docs/build/` or `docs/vendor/` intact
/// unless walking from `.`).
const DOC_SKIPPED_DIRS: &[&str] = &[
    ".git",
    "target",
    "node_modules",
    ".venv",
    "venv",
    "__pycache__",
];

/// Returns `true` when `name` is a directory skipped while walking doc roots.
pub fn is_skipped_doc_dir_name(name: &str) -> bool {
    DOC_SKIPPED_DIRS.contains(&name)
}
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::bundle::{omitted_line, slice_block, Printed, NO_OUTLINE, NO_SECTION, OVER_BUDGET};
use crate::config::PlyConfig;
use crate::config_diff::plain_root;
use crate::links::{files_below, literal_segments, spelled, Files, Links};
use crate::lock::{anchor_key, file_target, resolve_anchor, resolved_evidence, FileTarget};
use crate::model::{AnchorKind, Authority, DocKind, DocStatus, Document, Evidence};
use crate::parser::parse_document_with;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum GraphNode {
    Doc(String),
    Symbol(String),
    File(String),
    External(String),
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
pub enum GraphEdge {
    Anchors,
    References,
    Supersedes,
    DependsOnExternal,
}

/// Why a bundle names a doc. It says nothing about the doc's status,
/// authority, or evidence, which are fields of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelevanceOrigin {
    /// An anchor in the doc names a target file or a symbol in one.
    Anchor,
    /// An entry in `.ply/links.toml` links the doc to a target file.
    Mapping,
    /// The doc's kind is in `always_include_kinds`, or it's a binding invariant
    /// or contract that the list leaves out.
    RepoWide,
    /// The doc belongs to the change that the caller selected.
    SelectedChange,
    /// A search term in the section.
    Search,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Relevance {
    pub origin: RelevanceOrigin,
    /// The anchor's lock key, the `code` path of the link that matches the
    /// target, the doc's kind, or the path of the change.
    pub detail: String,
}

/// The docs of one change, from [`KnowledgeGraph::select_change`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangeSelection {
    pub(crate) path: String,
    pub(crate) docs: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSlice {
    pub doc_id: String,
    pub path: String,
    pub title: String,
    pub kind: DocKind,
    pub status: DocStatus,
    /// Whether `status` is current. See [`DocStatus::is_current`].
    pub current: bool,
    pub authority: crate::model::Authority,
    pub editable_by_agent: bool,
    /// How the doc's claims are backed: by a test, by code anchors, or by prose alone.
    pub evidence: Evidence,
    /// `relevance` as text for people.
    pub reason: String,
    pub relevance: Vec<Relevance>,
    /// The size of `body`, which is the whole doc's unless `partial`.
    pub approx_tokens: usize,
    pub body: String,
    /// Whether `body` holds less than the whole doc.
    pub partial: bool,
    /// The size of the whole doc.
    pub doc_tokens: usize,
    /// The sections of a partial slice, in the doc's order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<SliceSection>,
    /// The sections that a partial slice was to hold and that didn't fit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dropped_sections: Vec<SliceSection>,
}

/// A section of a doc that a slice holds or that the agent can read: a rule
/// section, or the section that holds an anchor through which the doc names
/// a target file. `docs/specs/v0.3.x-section-level-context.md` defines it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SliceSection {
    /// The heading line as written, or `None` for the lead: the title and
    /// the text up to the first section.
    pub heading: Option<String>,
    /// File lines, inclusive, counted as anchor lines are.
    pub start_line: usize,
    pub end_line: usize,
    pub approx_tokens: usize,
    /// Each matching anchor in the section, as written, without brackets.
    pub anchors: Vec<String>,
    /// Whether the section states the doc's rules, such as `## Constraints`.
    pub rules: bool,
}

/// A relevant doc that did not fit the token budget, or a binding invariant or
/// contract that `always_include_kinds` leaves out. The agent is told that it
/// exists, so that a missing doc is never mistaken for an absent rule.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OmittedDoc {
    pub doc_id: String,
    pub path: String,
    pub title: String,
    pub kind: DocKind,
    pub status: DocStatus,
    /// Whether `status` is current. See [`DocStatus::is_current`].
    pub current: bool,
    pub authority: Authority,
    pub approx_tokens: usize,
    pub reason: String,
    pub relevance: Vec<Relevance>,
    /// The sections that the agent can read in place of the whole doc, when
    /// the doc could be sliced and no slice fit.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sections: Vec<SliceSection>,
    /// Every section of a doc that only a link in `.ply/links.toml` ties to
    /// the target, when the link names no section. Ply doesn't guess which
    /// part is about the target, so the agent picks one from here.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub outline: Vec<SliceSection>,
}

/// What a bundle can't know. A doc that has no link to any code can apply to
/// the target, and nothing says so. An empty bundle therefore means that no
/// doc is linked, and not that no rule applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Coverage {
    /// One entry for each target. `target_paths` holds each spelling of a path
    /// that goes through a link, and the first one names the entry.
    pub targets: Vec<TargetCoverage>,
    /// Docs with a current status that `exclude_kinds` doesn't leave out.
    pub current_docs: usize,
    /// The current docs that have no link to any code and aren't repo-wide.
    pub unlinked_docs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetCoverage {
    pub path: String,
    /// Live docs that are linked to the target, in the bundle or not.
    pub linked_docs: usize,
    /// Whether Ply has a symbol for the target. Without one, only a file
    /// anchor or an entry in `.ply/links.toml` can link a doc to it.
    pub indexed: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledContext {
    pub target_paths: Vec<String>,
    pub token_budget: usize,
    /// The size of the printed bundle: the docs, their headers, and the lists
    /// of what is missing. See [`CompiledContext::markdown`].
    pub tokens_used: usize,
    /// True when the parts that the budget never drops exceed it: the binding
    /// docs that govern the target files, and the list of omitted docs.
    pub over_budget: bool,
    pub naive_repo_doc_tokens: usize,
    /// Docs that are superseded, deprecated, or archived.
    pub pruned_inactive_docs: usize,
    /// Active docs that `exclude_kinds` left out. None of them is binding.
    pub excluded_docs: usize,
    /// The path of the change that the caller selected, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_change: Option<String>,
    pub coverage: Coverage,
    pub slices: Vec<ContextSlice>,
    pub omitted: Vec<OmittedDoc>,
}

pub struct KnowledgeGraph {
    pub graph: DiGraph<GraphNode, GraphEdge>,
    pub docs: HashMap<String, Document>,
    /// The entries of `.ply/links.toml`. A graph from
    /// [`KnowledgeGraph::from_documents`] has none.
    pub links: Links,
    node_map: HashMap<String, NodeIndex>,
}

/// The `.md` files under `doc_roots`, in walk order. A root that doesn't exist
/// holds none.
///
/// # Errors
///
/// A root or a linked `.md` file that resolves outside `repo_root`, and a
/// folder that can't be read, are errors.
pub fn doc_files(repo_root: &Path, doc_roots: &[String]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let canonical_root = repo_root.canonicalize().ok();
    let inside = |path: &Path| {
        canonical_root
            .as_deref()
            .is_some_and(|root| is_within(root, path))
    };

    for doc_root in doc_roots {
        let abs_root = repo_root.join(doc_root);
        if !abs_root.exists() {
            continue;
        }
        if !inside(&abs_root) {
            bail!(
                "doc root `{doc_root}` in ply.toml resolves outside the repository; list only folders inside it"
            );
        }
        for entry in WalkDir::new(&abs_root)
            .sort_by_file_name()
            .into_iter()
            .filter_entry(|e| {
                e.depth() == 0
                    || !e.file_type().is_dir()
                    || !DOC_SKIPPED_DIRS.contains(&e.file_name().to_string_lossy().as_ref())
            })
        {
            // A folder that can't be read would drop its docs, binding
            // ones included, and every error they would report.
            let entry =
                entry.context("could not read a doc folder, so its docs can't be checked")?;
            let path = entry.path();
            if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                // Links to directories are not followed, so only a linked
                // file can lead out of a root that is inside the repository.
                if entry.path_is_symlink() && !inside(path) {
                    bail!(
                        "{} links to a file outside the repository; Ply reads only docs inside it",
                        path.strip_prefix(repo_root).unwrap_or(path).display()
                    );
                }
                files.push(path.to_path_buf());
            }
        }
    }
    Ok(files)
}

/// Whether [`doc_files`] reads a file at `path`, which is relative to the
/// repository. It tells for a file that isn't on disk, such as one in git.
pub fn is_doc_path(path: &Path, doc_roots: &[String]) -> bool {
    path.extension().is_some_and(|ext| ext == "md")
        && doc_roots.iter().any(|root| {
            let below_root = (Path::new(root).components())
                .filter(|part| matches!(part, Component::Normal(_)))
                .count();
            let skipped = (path.parent().into_iter().flat_map(Path::components))
                .skip(below_root)
                .any(|dir| is_skipped_doc_dir_name(&dir.as_os_str().to_string_lossy()));
            path_matches(path, root) && !skipped
        })
}

impl KnowledgeGraph {
    /// Walks configured documentation directories and compiles the in-memory knowledge graph.
    ///
    /// # Errors
    ///
    /// A doc root or a linked `.md` file that resolves outside `repo_root` is
    /// an error. A repository under review must not pull a file from outside
    /// itself into a check, a context bundle, or a published `ply build`. A
    /// `.ply/links.toml` that doesn't parse is an error too.
    pub fn build_from_repo(repo_root: &Path, cfg: &PlyConfig) -> Result<Self> {
        let rules = cfg.sources.doc_rules(repo_root);
        let docs = doc_files(repo_root, &cfg.doc_roots(repo_root))?
            .iter()
            .map(|path| parse_document_with(repo_root, path, &rules))
            .collect::<Result<Vec<_>>>()?;

        Ok(Self::from_documents(docs)?.with_links(Links::load(repo_root)?))
    }

    /// The same graph with `links` as its links from docs to code.
    #[must_use]
    pub fn with_links(mut self, links: Links) -> Self {
        self.links = links;
        self
    }

    /// Builds the graph from parsed documents. Two docs with the same ID are an
    /// error: if one replaced the other, a binding doc could vanish from every
    /// check and every context bundle without a trace.
    pub fn from_documents(documents: Vec<Document>) -> Result<Self> {
        let mut docs: HashMap<String, Document> = HashMap::new();
        for doc in documents {
            if let Some(existing) = docs.get(&doc.id) {
                if existing.path == doc.path {
                    continue;
                }
                bail!(
                    "duplicate doc id `{}`: declared by both {} and {}",
                    doc.id,
                    existing.path.display(),
                    doc.path.display()
                );
            }
            docs.insert(doc.id.clone(), doc);
        }

        let mut kg = Self {
            graph: DiGraph::new(),
            docs,
            links: Links::default(),
            node_map: HashMap::new(),
        };
        kg.wire_edges();
        Ok(kg)
    }

    /// All docs in ID order, for deterministic output.
    pub fn sorted_docs(&self) -> Vec<&Document> {
        let mut docs: Vec<&Document> = self.docs.values().collect();
        docs.sort_by(|a, b| a.id.cmp(&b.id));
        docs
    }

    /// Every doc ID that is inactive: either marked inactive in its own
    /// frontmatter or path rule, or retired by an authorized `supersedes:`
    /// chain rooted at a doc with [`Document::can_supersede`] standing.
    ///
    /// Non-binding docs cannot retire binding docs, and docs that supersede
    /// themselves or each other retire nothing. Chains traverse `superseded`
    /// intermediates so `v3 -> v2 -> v1` does not resurrect `v1` without
    /// letting orphaned archived, scratch, ephemeral, draft, or proposed docs
    /// retire active docs.
    pub fn effective_inactive_docs(&self) -> HashSet<&str> {
        self.docs
            .values()
            .filter(|d| d.is_inactive())
            .map(|d| d.id.as_str())
            .chain(self.superseders().into_keys())
            .collect()
    }

    /// Each doc that a `supersedes:` chain retires, with the doc that names
    /// it. When several do, the one with the smallest ID stands for them.
    pub(crate) fn superseders(&self) -> HashMap<&str, &str> {
        let mut superseders: HashMap<&str, &str> = HashMap::new();

        let may_relay = |doc: &Document| {
            doc.kind != DocKind::Scratch
                && doc.authority != Authority::Ephemeral
                && !matches!(
                    doc.status,
                    DocStatus::Draft
                        | DocStatus::Proposed
                        | DocStatus::Deprecated
                        | DocStatus::Archived
                )
        };

        // An edge leads from a doc to one that it retires. A `superseded_by`
        // link is the same edge written on the other end, so an active root
        // `v3` reaches `v2` even when only `v2` names the other.
        let mut retires: DiGraphMap<&str, ()> = DiGraphMap::new();
        for doc in self.docs.values() {
            let replaced = doc.supersedes.iter().map(|old| (&doc.id, old));
            let replaced_by = doc.superseded_by.iter().map(|new| (new, &doc.id));
            for (new, old) in replaced.chain(replaced_by) {
                let (Some(new), Some(old)) = (self.docs.get(new), self.docs.get(old)) else {
                    continue;
                };
                if may_relay(new) && (new.is_binding() || !old.is_binding()) {
                    retires.add_edge(new.id.as_str(), old.id.as_str(), ());
                }
            }
        }

        // Docs on a cycle, which includes a doc that names itself, would
        // retire each other and leave no doc in force, so an edge inside a
        // cycle retires nothing. `verify` reports it.
        let cycle_of: HashMap<&str, usize> = kosaraju_scc(&retires)
            .into_iter()
            .enumerate()
            .flat_map(|(i, ids)| ids.into_iter().map(move |id| (id, i)))
            .collect();

        let mut queue: VecDeque<&str> = self
            .docs
            .values()
            .filter(|d| d.can_supersede())
            .map(|d| d.id.as_str())
            .collect();
        let mut visited: HashSet<&str> = queue.iter().copied().collect();
        while let Some(new) = queue.pop_front() {
            for old in retires.neighbors(new) {
                if cycle_of.get(new) == cycle_of.get(old) {
                    continue;
                }
                superseders
                    .entry(old)
                    .and_modify(|by| *by = new.min(by))
                    .or_insert(new);
                if visited.insert(old) {
                    queue.push_back(old);
                }
            }
        }

        superseders
    }

    /// True when `id` is effectively inactive under [`Self::effective_inactive_docs`].
    pub fn is_doc_inactive(&self, id: &str) -> bool {
        self.effective_inactive_docs().contains(id)
    }

    fn intern(&mut self, key: String, node: GraphNode) -> NodeIndex {
        if let Some(&idx) = self.node_map.get(&key) {
            return idx;
        }
        let idx = self.graph.add_node(node);
        self.node_map.insert(key, idx);
        idx
    }

    fn wire_edges(&mut self) {
        let docs_snapshot: Vec<Document> = self.sorted_docs().into_iter().cloned().collect();
        for doc in docs_snapshot {
            let doc_idx = self.intern(format!("doc:{}", doc.id), GraphNode::Doc(doc.id.clone()));

            for sup in &doc.supersedes {
                let target_idx = self.intern(format!("doc:{sup}"), GraphNode::Doc(sup.clone()));
                self.graph
                    .add_edge(doc_idx, target_idx, GraphEdge::Supersedes);
            }

            for anchor in &doc.anchors {
                match anchor.kind {
                    AnchorKind::Sym | AnchorKind::Test => {
                        let sym_idx = self.intern(
                            format!("sym:{}", anchor.target),
                            GraphNode::Symbol(anchor.target.clone()),
                        );
                        self.graph.add_edge(doc_idx, sym_idx, GraphEdge::Anchors);
                    }
                    // Keyed by kind: `proto:a.b` and `sym:a.b` name different
                    // symbols.
                    AnchorKind::Proto | AnchorKind::Table => {
                        let sym_idx = self.intern(
                            anchor_key(anchor).unwrap_or_else(|| anchor.raw.clone()),
                            GraphNode::Symbol(anchor.target.clone()),
                        );
                        self.graph.add_edge(doc_idx, sym_idx, GraphEdge::Anchors);
                    }
                    AnchorKind::File => {
                        let file_idx = self.intern(
                            format!("file:{}", anchor.target),
                            GraphNode::File(anchor.target.clone()),
                        );
                        self.graph.add_edge(doc_idx, file_idx, GraphEdge::Anchors);
                    }
                    AnchorKind::Doc => {
                        let ref_idx = self.intern(
                            format!("doc:{}", anchor.target),
                            GraphNode::Doc(anchor.target.clone()),
                        );
                        self.graph.add_edge(doc_idx, ref_idx, GraphEdge::References);
                    }
                    AnchorKind::Ext => {
                        let ext_idx = self.intern(
                            format!("ext:{}", anchor.target),
                            GraphNode::External(anchor.target.clone()),
                        );
                        self.graph
                            .add_edge(doc_idx, ext_idx, GraphEdge::DependsOnExternal);
                    }
                    _ => {}
                }
            }
        }
    }

    /// The docs of the change at `paths`: every live doc at or below one of
    /// them whose status isn't current. `paths` are spellings of one path,
    /// relative to the repository, and the first one names the change.
    ///
    /// # Errors
    ///
    /// A path that holds no such doc is an error that says why. A selection
    /// that is empty without a word would look like a change with no content.
    pub fn select_change(&self, paths: &[String], cfg: &PlyConfig) -> Result<ChangeSelection> {
        let path = paths.first().cloned().unwrap_or_default();
        let inactive = self.effective_inactive_docs();
        let found: Vec<&Document> = (self.sorted_docs().into_iter())
            .filter(|doc| paths.iter().any(|p| path_matches(&doc.path, p)))
            .collect();
        if found.is_empty() {
            bail!("`{path}` holds no doc that Ply reads; pass the folder or the doc of a change");
        }
        let live: Vec<&Document> = (found.into_iter())
            .filter(|doc| !inactive.contains(doc.id.as_str()))
            .collect();
        if live.is_empty() {
            bail!(
                "every doc in `{path}` is archived, deprecated, or superseded, so there is no change to select"
            );
        }
        let pending: Vec<&Document> = (live.into_iter())
            .filter(|doc| !doc.status.is_current())
            .collect();
        if pending.is_empty() {
            bail!(
                "every doc in `{path}` is current, so there is no change to select; leave out the selection"
            );
        }
        let docs: BTreeSet<String> = (pending.into_iter())
            .filter(|doc| !is_excluded(doc, cfg))
            .map(|doc| doc.id.clone())
            .collect();
        if docs.is_empty() {
            bail!("`exclude_kinds` in ply.toml leaves out every doc of the change in `{path}`");
        }
        Ok(ChangeSelection { path, docs })
    }

    pub(crate) fn link_targets(
        &self,
        repo_root: &Path,
        target_paths: &[String],
    ) -> Vec<Vec<String>> {
        // What each target path stands for when a link's `code` is matched:
        // the path itself, or the files in it when it's a folder.
        if self.links.is_empty() {
            Vec::new()
        } else {
            (target_paths.iter())
                .map(|path| {
                    let path = plain_root(path);
                    let full = repo_root.join(&path);
                    // Match existing targets with the spelling that ply check
                    // accepts. Context can also name a file yet to be created.
                    if path != "." && full.exists() && !spelled(repo_root, &path) {
                        Vec::new()
                    } else if full.is_dir() {
                        files_below(repo_root, &path)
                    } else {
                        vec![path]
                    }
                })
                .collect()
        }
    }

    /// The same resolved anchors and declared mappings drive context coverage
    /// and the search path filter, before any ranking or budget is applied.
    pub(crate) fn direct_links(
        &self,
        repo_root: &Path,
        doc: &Document,
        syms: &SymbolIndex,
        target_paths: &[String],
        query: LinkQuery<'_>,
        link_targets: &[Vec<String>],
    ) -> DirectLinks {
        let target_of = |i: usize| match query {
            LinkQuery::Context(indices) => indices[i],
            LinkQuery::Search => i,
        };
        let mut score = 0u32;
        let mut reasons = Vec::new();
        let mut relevance = Vec::new();
        let mut linked_targets: HashSet<usize> = HashSet::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut keys: HashSet<String> = HashSet::new();

        // Anchors into the target files are the strongest relevance signal.
        for anchor in &doc.anchors {
            let key = anchor_key(anchor).unwrap_or_else(|| anchor.raw.clone());
            if !seen.insert(key.clone()) {
                continue;
            }
            let score_before = score;
            match anchor.kind {
                AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
                    if let Resolution::Unique(sym) = resolve_anchor(syms, anchor) {
                        // Two files can declare one full name, so the
                        // file decides.
                        let holding: Vec<usize> = (target_paths.iter().enumerate())
                            .filter(|(_, p)| path_matches(&sym.file, p))
                            .map(|(i, _)| target_of(i))
                            .collect();
                        if !holding.is_empty() {
                            score += 200;
                            reasons.push(format!("anchors `{}`", anchor.target));
                            linked_targets.extend(holding);
                        }
                    }
                }
                AnchorKind::File => {
                    // `path_matches` ignores a leading `./` only on its query.
                    let file = Path::new(anchor.target.trim_start_matches("./"));
                    let named: Vec<usize> = (target_paths.iter().enumerate())
                        .filter(|(_, p)| {
                            path_matches(file, p) || path_matches(Path::new(p), &anchor.target)
                        })
                        .map(|(i, _)| i)
                        .collect();
                    if !named.is_empty() {
                        // A target folder also matches the path of a file
                        // in it that is gone, and that anchor links nothing.
                        let resolves = matches!(
                            file_target(repo_root, &anchor.target),
                            FileTarget::File(_) | FileTarget::Directory
                        );
                        // Context can surface a rule for a path a caller plans
                        // to create. A search filter requires an actual link.
                        if !resolves && matches!(query, LinkQuery::Search) {
                            continue;
                        }
                        score += 180;
                        reasons.push(format!("anchors file `{}`", anchor.target));
                        linked_targets.extend(
                            (named.into_iter())
                                .filter(|&i| {
                                    let target = Path::new(&target_paths[i]);
                                    resolves || path_matches(target, &anchor.target)
                                })
                                .map(target_of),
                        );
                    }
                }
                _ => {}
            }
            if score > score_before {
                keys.insert(key.clone());
                relevance.push(Relevance {
                    origin: RelevanceOrigin::Anchor,
                    detail: key,
                });
            }
        }
        let anchored = score > 0;

        // A person declared each link, so it ties the doc to the target
        // as an anchor does. It adds nothing to the score: an anchor
        // names a symbol or a file, and a link can name a whole folder.
        let mut globs: BTreeSet<&str> = BTreeSet::new();
        let mut sections: BTreeSet<usize> = BTreeSet::new();
        for mapped in self.links.mapped(doc, link_targets) {
            linked_targets.insert(target_of(mapped.target));
            globs.insert(mapped.glob);
            sections.extend(mapped.section);
        }
        for glob in &globs {
            reasons.push(format!("mapped to `{glob}`"));
            relevance.push(Relevance {
                origin: RelevanceOrigin::Mapping,
                detail: (*glob).to_string(),
            });
        }
        let tie = if anchored {
            Tie::Anchor
        } else if let Some(most) = globs.iter().map(|glob| literal_segments(glob)).max() {
            Tie::Mapping(Reverse(most))
        } else {
            Tie::None
        };

        DirectLinks {
            score,
            reasons,
            relevance,
            linked_targets,
            keys,
            sections,
            tie,
        }
    }

    /// Compiles an authority-ranked, token-budgeted context bundle for agents editing `target_paths`.
    ///
    /// Docs come in this order: binding docs that anchor the target, current
    /// docs of the kinds in `always_include_kinds`, the docs of `change`,
    /// other current docs, and then docs that aren't current. A proposal
    /// therefore never takes the budget of a doc that is in force, unless the
    /// caller selects it or it binds the target itself.
    ///
    /// An entry in `.ply/links.toml` links a doc to a target as an anchor
    /// does, with two differences. In each place of the order, a doc that
    /// anchors the target comes before one that only an entry links. And an
    /// entry is no evidence: it changes no doc's status, authority, or
    /// evidence tier, and it never brings back a doc that is out of force.
    ///
    /// The budget is the size of the printed bundle, with its headers and lists.
    /// A binding doc that anchors code in the target files, or that an entry
    /// links to one, is always included, even when it exceeds the budget.
    /// Every other relevant doc that does not fit is listed in `omitted`
    /// instead of being dropped silently.
    ///
    /// `exclude_kinds` applies only to docs that aren't binding, and a binding
    /// invariant or contract that `always_include_kinds` leaves out is listed
    /// in `omitted`, so a line in `ply.toml` can't hide either without a trace.
    ///
    /// `repo_root` is where `[[file:...]]` anchors resolve when each slice's
    /// evidence is graded.
    pub fn compile_context(
        &self,
        repo_root: &Path,
        target_paths: &[String],
        syms: &SymbolIndex,
        cfg: &PlyConfig,
        budget_override: Option<usize>,
        change: Option<&ChangeSelection>,
    ) -> CompiledContext {
        let budget = budget_override.unwrap_or(cfg.agent.default_token_budget);
        let naive_repo_doc_tokens: usize = self.docs.values().map(|d| d.approx_tokens).sum();

        struct Candidate<'a> {
            doc: &'a Document,
            /// The lock keys of the anchors that name a target file.
            keys: HashSet<String>,
            /// The heading line of each section that a link to a target
            /// names.
            sections: BTreeSet<usize>,
            /// How the doc is tied to a target.
            tie: Tie,
            score: u32,
            reason: String,
            relevance: Vec<Relevance>,
            evidence: Evidence,
            place: Place,
            always: bool,
        }

        let inactive_docs = self.effective_inactive_docs();

        let mut pruned_inactive_docs = 0usize;
        let mut excluded_docs = 0usize;
        let mut omitted = Vec::new();
        let mut candidates: Vec<Candidate> = Vec::new();
        let mut coverage = Coverage {
            targets: Vec::new(),
            current_docs: 0,
            unlinked_docs: 0,
        };
        // The entry in `coverage.targets` for each path in `target_paths`.
        let mut target_of: Vec<usize> = Vec::new();
        let mut real_paths: Vec<PathBuf> = Vec::new();
        for path in target_paths {
            let full = repo_root.join(path);
            let real = full.canonicalize().unwrap_or(full);
            let at = (real_paths.iter().position(|p| *p == real)).unwrap_or_else(|| {
                real_paths.push(real);
                coverage.targets.push(TargetCoverage {
                    path: path.clone(),
                    linked_docs: 0,
                    indexed: false,
                });
                coverage.targets.len() - 1
            });
            coverage.targets[at].indexed |=
                !syms.symbols_in_paths(std::slice::from_ref(path)).is_empty();
            target_of.push(at);
        }
        let link_targets = self.link_targets(repo_root, target_paths);
        let mut files = Files::default();

        for doc in self.sorted_docs() {
            if inactive_docs.contains(doc.id.as_str()) {
                pruned_inactive_docs += 1;
                continue;
            }

            let DirectLinks {
                mut score,
                mut reasons,
                mut relevance,
                linked_targets,
                keys,
                sections,
                tie,
            } = self.direct_links(
                repo_root,
                doc,
                syms,
                target_paths,
                LinkQuery::Context(&target_of),
                &link_targets,
            );

            for &target in &linked_targets {
                coverage.targets[target].linked_docs += 1;
            }
            // After the links are counted: a doc that the bundle leaves out is
            // still linked.
            if is_excluded(doc, cfg) {
                excluded_docs += 1;
                continue;
            }
            let direct = tie != Tie::None;

            let always_include = cfg
                .agent
                .always_include_kinds
                .iter()
                .any(|k| k.eq_ignore_ascii_case(doc.kind.as_str()));

            let current = doc.status.is_current();
            let evidence = resolved_evidence(repo_root, doc, syms);
            if current {
                coverage.current_docs += 1;
                // An anchor that resolves ties the doc to code, which is what
                // a tier above `prose` says.
                if linked_targets.is_empty()
                    && !always_include
                    && evidence == Evidence::Prose
                    && !self.links.link_to_code(repo_root, doc, &mut files)
                {
                    coverage.unlinked_docs += 1;
                }
            }

            let selected = change.filter(|c| c.docs.contains(&doc.id));
            let repo_wide = || Relevance {
                origin: RelevanceOrigin::RepoWide,
                detail: doc.kind.as_str().to_string(),
            };
            if let Some(change) = selected {
                reasons.push(format!("in the selected change `{}`", change.path));
                relevance.push(Relevance {
                    origin: RelevanceOrigin::SelectedChange,
                    detail: change.path.clone(),
                });
            }
            if always_include {
                if reasons.is_empty() {
                    reasons.push(format!("repo-wide {}", doc.kind.as_str()));
                }
                relevance.push(repo_wide());
            }
            if always_include || direct || selected.is_some() {
                score += doc.kind.rank_weight();
            }

            if score > 0 {
                let place = if direct && doc.is_binding() {
                    Place::Required
                } else if selected.is_some() {
                    Place::SelectedChange
                } else if !current {
                    Place::NotCurrent
                } else if always_include {
                    Place::RepoWide
                } else {
                    Place::Current
                };
                candidates.push(Candidate {
                    doc,
                    keys,
                    sections,
                    tie,
                    score,
                    reason: reasons.join(", "),
                    relevance,
                    evidence,
                    place,
                    always: always_include,
                });
            } else if doc.is_binding() && matches!(doc.kind, DocKind::Invariant | DocKind::Contract)
            {
                let reason = format!(
                    "repo-wide {}; left out by `always_include_kinds`",
                    doc.kind.as_str()
                );
                omitted.push(omitted_doc(doc, reason, vec![repo_wide()]));
            }
        }

        // The place comes before relevance. Scores add up for each anchor, so
        // a proposal with many anchors would otherwise pass the doc that is in
        // force, and a long advisory spec would take the budget that a short
        // invariant needs. Only among required docs do the repo-wide kinds
        // lead: a proposed contract isn't repo-wide guidance. Then a doc that
        // anchors the target comes before one that only a link ties to it,
        // because an anchor is more exact, and a link with more of its path
        // spelled out comes before a broader one. Ties break on doc ID.
        candidates.sort_by_key(|c| {
            (
                c.place,
                !c.doc.status.is_current(),
                c.place == Place::Required && !c.always,
                c.tie,
                Reverse(c.score),
                c.doc.id.as_str(),
            )
        });

        let mut bundle = CompiledContext {
            target_paths: target_paths.to_vec(),
            token_budget: budget,
            tokens_used: 0,
            over_budget: false,
            naive_repo_doc_tokens,
            pruned_inactive_docs,
            excluded_docs,
            selected_change: change.map(|c| c.path.clone()),
            coverage,
            slices: Vec::new(),
            omitted: Vec::new(),
        };

        // The budget is the size of the printed bundle, so each doc that
        // isn't in it takes room for its line in the list of omitted docs.
        // Every doc but the required ones starts in that list.
        let slice_of = |c: &Candidate, cut| {
            context_slice(
                c.doc,
                c.evidence,
                c.reason.clone(),
                c.relevance.clone(),
                cut,
            )
        };
        let whole: Vec<ContextSlice> = candidates.iter().map(|c| slice_of(c, None)).collect();
        // Ply can't tell which lines of a rule doc state the rule, so such a
        // doc is never cut, whatever ties it to the target.
        let can_cut = |c: &Candidate| {
            !c.doc.is_binding() && !matches!(c.doc.kind, DocKind::Invariant | DocKind::Contract)
        };
        // An anchor's line or a link's `section` says which part of a doc is
        // about the target. A link without one doesn't, and Ply doesn't guess.
        let part_known = |c: &Candidate| !c.keys.is_empty() || !c.sections.is_empty();
        let plans: Vec<Option<crate::slice::Plan>> = (candidates.iter())
            .map(|c| {
                (can_cut(c) && part_known(c))
                    .then(|| crate::slice::plan(c.doc, &c.keys, &c.sections))
            })
            .collect();
        let outlines: Vec<Option<Vec<SliceSection>>> = (candidates.iter())
            .map(|c| {
                let only_mapped = matches!(c.tie, Tie::Mapping(_)) && !part_known(c);
                (can_cut(c) && only_mapped).then(|| crate::slice::outline(c.doc))
            })
            .collect();
        let mut left_out: Vec<Option<OmittedDoc>> = (candidates.iter().zip(&plans))
            .zip(&outlines)
            .map(|((c, plan), outline)| {
                let cause = match outline {
                    Some(_) => format!("{NO_SECTION}{NO_OUTLINE}"),
                    None => OVER_BUDGET.to_string(),
                };
                let reason = format!("{}; {cause}", c.reason);
                let mut entry = omitted_doc(c.doc, reason, c.relevance.clone());
                entry.sections = plan.as_ref().map(|p| p.listed()).unwrap_or_default();
                (c.place != Place::Required).then_some(entry)
            })
            .collect();
        let line = |entry: &Option<OmittedDoc>| entry.as_ref().map_or(0, |e| omitted_line(e).len());
        let always_listed: usize = omitted.iter().map(|o| omitted_line(o).len()).sum();
        let mut printed = Printed {
            omitted: always_listed + left_out.iter().map(line).sum::<usize>(),
            ..Printed::default()
        };
        let mut taken: Vec<Option<ContextSlice>> = vec![None; candidates.len()];

        // When every doc fits whole, no line in the list takes room.
        let everything = Printed {
            blocks: whole.iter().map(|s| slice_block(s).len()).sum(),
            partial: false,
            omitted: always_listed,
        };
        let rounds: &[bool] = if bundle.measure(everything) {
            printed = everything;
            left_out.fill(None);
            taken = whole.iter().cloned().map(Some).collect();
            &[]
        } else {
            &[false, true]
        };
        // Two rounds, the docs in force and then the rest, so that a proposal
        // never takes the room of a current doc's slice. In each round, whole
        // docs go first, so that a slice never takes the place of a doc that
        // fits whole, and then each doc that didn't fit gets a slice if one
        // fits.
        for &later in rounds {
            let round: Vec<usize> = (0..candidates.len())
                .filter(|&i| (candidates[i].place == Place::NotCurrent) == later)
                .collect();
            for &i in &round {
                let with = Printed {
                    blocks: printed.blocks + slice_block(&whole[i]).len(),
                    omitted: printed.omitted - line(&left_out[i]),
                    ..printed
                };
                if bundle.measure(with) || candidates[i].place == Place::Required {
                    printed = with;
                    left_out[i] = None;
                    taken[i] = Some(whole[i].clone());
                }
            }
            for &i in &round {
                let Some(plan) = plans[i].as_ref().filter(|_| taken[i].is_none()) else {
                    continue;
                };
                let fitting = plan.cut(|cut| {
                    let slice = slice_of(&candidates[i], Some(cut));
                    let with = Printed {
                        blocks: printed.blocks + slice_block(&slice).len(),
                        partial: true,
                        omitted: printed.omitted - line(&left_out[i]),
                    };
                    bundle.measure(with).then_some((slice, with))
                });
                if let Some((slice, with)) = fitting {
                    printed = with;
                    left_out[i] = None;
                    taken[i] = Some(slice);
                }
            }
        }
        // An outline comes after every slice, whole or not at all, and only
        // in the room that is left. Without the limit, a broad link over
        // hundreds of specs would fill the bundle with headings.
        for (i, outline) in outlines.into_iter().enumerate() {
            let (Some(entry), Some(outline)) = (&left_out[i], outline) else {
                continue;
            };
            let listed = OmittedDoc {
                reason: format!("{}; {NO_SECTION}", candidates[i].reason),
                outline,
                ..entry.clone()
            };
            let with = Printed {
                omitted: printed.omitted - omitted_line(entry).len() + omitted_line(&listed).len(),
                ..printed
            };
            if bundle.measure(with) {
                printed = with;
                left_out[i] = Some(listed);
            }
        }
        bundle.measure(printed);
        bundle.slices = taken.into_iter().flatten().collect();
        omitted.extend(left_out.into_iter().flatten());
        bundle.omitted = omitted;
        bundle
    }
}

pub(crate) enum LinkQuery<'a> {
    /// Map each spelling of a target to its coverage entry.
    Context(&'a [usize]),
    /// Only resolved links qualify for the search path filter.
    Search,
}

pub(crate) struct DirectLinks {
    score: u32,
    reasons: Vec<String>,
    pub(crate) relevance: Vec<Relevance>,
    pub(crate) linked_targets: HashSet<usize>,
    keys: HashSet<String>,
    sections: BTreeSet<usize>,
    tie: Tie,
}

/// Where a doc stands in a bundle, first to last.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Place {
    /// A binding doc that anchors the target. The budget never drops it, and a
    /// proposed one isn't an exception: only its author can say that it
    /// doesn't bind yet.
    Required,
    RepoWide,
    SelectedChange,
    Current,
    NotCurrent,
}

/// What ties a doc to a target, the most exact first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tie {
    /// An anchor in the doc names the target or a symbol in it.
    Anchor,
    /// Only entries in `.ply/links.toml` do. The number is the most path
    /// segments that one of their `code` paths has before its first wildcard,
    /// so that `src/auth/**` comes before `src/**`.
    Mapping(Reverse<usize>),
    /// Nothing does: the doc is repo-wide, or in the selected change.
    None,
}

/// Whether `exclude_kinds` leaves the doc out. It never applies to a binding
/// doc.
pub(crate) fn is_excluded(doc: &Document, cfg: &PlyConfig) -> bool {
    !doc.is_binding()
        && (cfg.agent.exclude_kinds.iter()).any(|k| k.eq_ignore_ascii_case(doc.kind.as_str()))
}

/// The slice of `doc` that a bundle delivers: the whole doc, or the part
/// that `cut` holds.
fn context_slice(
    doc: &Document,
    evidence: Evidence,
    reason: String,
    relevance: Vec<Relevance>,
    cut: Option<crate::slice::Cut>,
) -> ContextSlice {
    let editable_by_agent =
        !matches!(doc.kind, DocKind::Invariant | DocKind::Contract) && !doc.is_binding();
    let mut slice = ContextSlice {
        doc_id: doc.id.clone(),
        path: doc.path.to_string_lossy().to_string(),
        title: doc.title.clone(),
        kind: doc.kind,
        status: doc.status,
        current: doc.status.is_current(),
        authority: doc.authority,
        editable_by_agent,
        evidence,
        reason,
        relevance,
        approx_tokens: doc.approx_tokens,
        body: doc.body.clone(),
        partial: false,
        doc_tokens: doc.approx_tokens,
        sections: Vec::new(),
        dropped_sections: Vec::new(),
    };
    if let Some(cut) = cut {
        slice.approx_tokens = cut.approx_tokens;
        slice.body = cut.body;
        slice.partial = true;
        slice.sections = cut.kept;
        slice.dropped_sections = cut.dropped;
    }
    slice
}

fn omitted_doc(doc: &Document, reason: String, relevance: Vec<Relevance>) -> OmittedDoc {
    OmittedDoc {
        doc_id: doc.id.clone(),
        path: doc.path.to_string_lossy().to_string(),
        title: doc.title.clone(),
        kind: doc.kind,
        status: doc.status,
        current: doc.status.is_current(),
        authority: doc.authority,
        approx_tokens: doc.approx_tokens,
        reason,
        relevance,
        sections: Vec::new(),
        outline: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::parse_document_str;

    const CODE: &str = "pub struct Billing;\nimpl Billing {\n    pub fn charge(&self) {}\n}\n";

    fn graph(docs: &[(&str, &str)]) -> KnowledgeGraph {
        let docs = docs
            .iter()
            .map(|(path, raw)| parse_document_str(Path::new(path), raw).unwrap())
            .collect();
        KnowledgeGraph::from_documents(docs).unwrap()
    }

    fn doc(id: &str, kind: &str, extra: &str, body: &str) -> String {
        format!("---\nid: {id}\nkind: {kind}\n{extra}---\n# {id}\n\n{body}\n")
    }

    /// `ply diff` picks the docs of an earlier commit by path. If it picked
    /// other files than the walk does, a doc could look added or retired.
    #[test]
    fn a_doc_path_is_one_that_the_walk_reads() {
        let root = std::env::temp_dir().join(format!("ply-doc-path-{}", std::process::id()));
        let files = [
            "README.md",
            "docs/a.md",
            "docs/notes.txt",
            "docs/.md",
            "docs/UPPER.MD",
            "docs/build/b.md",
            "docs/target/c.md",
            "docs/deep/node_modules/d.md",
            "docs-old/e.md",
            "target/f.md",
        ];
        for file in files {
            let file = root.join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, "# T\n").unwrap();
        }
        let mut read = Vec::new();
        for doc_root in [".", "docs", "./docs/", "docs/target", "docs/a.md", "none"] {
            let roots = [doc_root.to_string()];
            let walked: HashSet<PathBuf> = (doc_files(&root, &roots).unwrap().iter())
                .map(|file| file.strip_prefix(&root).unwrap().to_path_buf())
                .collect();
            let picked: HashSet<PathBuf> = (files.iter().map(PathBuf::from))
                .filter(|file| is_doc_path(file, &roots))
                .collect();
            assert_eq!(picked, walked, "{doc_root}");
            read.push(walked.len());
        }
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(read, [4, 2, 2, 1, 1, 0]);
    }

    fn compile(docs: &[(&str, &str)], budget: usize) -> CompiledContext {
        compile_with(docs, &PlyConfig::default(), Some(budget))
    }

    fn compile_with(
        docs: &[(&str, &str)],
        cfg: &PlyConfig,
        budget: Option<usize>,
    ) -> CompiledContext {
        let syms = SymbolIndex::from_sources(&[("src/billing.rs", CODE)]).unwrap();
        graph(docs).compile_context(
            Path::new("/nonexistent"),
            &["src/billing.rs".to_string()],
            &syms,
            cfg,
            budget,
            None,
        )
    }

    /// The bundle at the smallest budget for which `holds` is true, so that a
    /// test of what just fits doesn't repeat the sizes of the headers.
    fn smallest(
        docs: &[(&str, &str)],
        holds: impl Fn(&CompiledContext) -> bool,
    ) -> CompiledContext {
        (1..5000)
            .map(|budget| compile(docs, budget))
            .find(|ctx| holds(ctx))
            .expect("a budget under 5,000 tokens")
    }

    fn holds(ctx: &CompiledContext, id: &str) -> bool {
        ids(ctx).contains(&id)
    }

    fn ids(ctx: &CompiledContext) -> Vec<&str> {
        ctx.slices.iter().map(|s| s.doc_id.as_str()).collect()
    }

    /// Rule 1 of `inv/agent-authority-boundaries`: an agent must never follow a
    /// decision that was superseded or deprecated.
    #[test]
    fn superseded_and_deprecated_docs_never_reach_the_agent() {
        let anchored = "[[sym:Billing::charge]]";
        let live = doc("inv/live", "invariant", "", anchored);
        let superseded = doc("inv/old", "invariant", "status: superseded\n", anchored);
        let deprecated = doc("inv/dep", "invariant", "status: deprecated\n", anchored);
        let replaced = doc("adr/1", "adr", "superseded_by: adr/2\n", anchored);
        let ctx = compile(
            &[
                ("docs/a.md", &live),
                ("docs/b.md", &superseded),
                ("docs/c.md", &deprecated),
                ("docs/d.md", &replaced),
            ],
            6000,
        );
        assert_eq!(ids(&ctx), vec!["inv/live"]);
        assert_eq!(ctx.pruned_inactive_docs, 3);
        assert!(ctx.omitted.is_empty());
    }

    /// Rule 1 of `inv/agent-authority-boundaries`: archived work shipped and is
    /// history, so it must not reach an agent as a live rule, even when the doc
    /// is binding and anchors the code being edited.
    #[test]
    fn archived_docs_never_reach_the_agent() {
        let anchored = "[[sym:Billing::charge]]";
        let live = doc("inv/live", "invariant", "", anchored);
        let archived = doc("inv/shipped", "invariant", "status: archived\n", anchored);
        let ctx = compile(&[("docs/a.md", &live), ("docs/b.md", &archived)], 6000);
        assert_eq!(ids(&ctx), vec!["inv/live"]);
        assert_eq!(ctx.pruned_inactive_docs, 1);
        assert!(ctx.omitted.is_empty());
    }

    /// Rule 2 of `inv/agent-authority-boundaries`: scratch notes are excluded
    /// by default, even when they anchor the code being edited.
    #[test]
    fn scratch_docs_are_excluded_by_default() {
        let scratch = doc("scratch/notes", "scratch", "", "[[sym:Billing::charge]]");
        let ctx = compile(&[("docs/scratch/notes.md", &scratch)], 6000);
        assert!(ctx.slices.is_empty());
    }

    /// `ply check` and `ply diff` don't read `[agent]`, so if `exclude_kinds`
    /// could drop a binding doc, one line in `ply.toml` would take the rule
    /// away from every agent and no gate would fail. What binds is the doc's
    /// authority, not its kind, so an excluded doc of the same kind that isn't
    /// binding stays out.
    #[test]
    fn exclude_kinds_never_drops_a_binding_doc() {
        let anchored = "[[sym:Billing::charge]]";
        let inv = doc("inv/charge", "invariant", "", anchored);
        let wide = doc("contract/wide", "contract", "", "Never log card numbers.");
        let spec = doc("spec/bound", "spec", "authority: binding\n", anchored);
        let advisory_inv = doc("inv/hint", "invariant", "authority: advisory\n", anchored);
        let advisory_spec = doc("spec/hint", "spec", "", anchored);
        let cfg =
            PlyConfig::parse("[agent]\nexclude_kinds = [\"Invariant\", \"contract\", \"spec\"]\n")
                .unwrap();
        let ctx = compile_with(
            &[
                ("docs/a.md", &inv),
                ("docs/b.md", &wide),
                ("docs/c.md", &spec),
                ("docs/d.md", &advisory_inv),
                ("docs/e.md", &advisory_spec),
            ],
            &cfg,
            None,
        );
        assert_eq!(ids(&ctx), vec!["inv/charge", "spec/bound", "contract/wide"]);
        assert!(ctx.omitted.is_empty());
        // An excluded doc is active, so counting it as inactive would report
        // a dead decision that doesn't exist.
        assert_eq!(ctx.excluded_docs, 2);
        assert_eq!(ctx.pruned_inactive_docs, 0);
    }

    /// `always_include_kinds` may keep the text of a repo-wide rule out of the
    /// bundle, but not the fact that the rule exists: an agent that isn't told
    /// takes the missing rule for an absent one. Only live, binding rules are
    /// listed, because an advisory or archived one doesn't bind the agent.
    #[test]
    fn repo_wide_rules_that_always_include_kinds_leaves_out_are_listed() {
        let direct = doc("inv/direct", "invariant", "", "[[sym:Billing::charge]]");
        let wide = doc("inv/wide", "invariant", "", "Never log card numbers.");
        let contract = doc("contract/wide", "contract", "", "Amounts are in cents.");
        let advisory = doc("inv/hint", "invariant", "authority: advisory\n", "text");
        let archived = doc("inv/old", "invariant", "status: archived\n", "text");
        let spec = doc("spec/wide", "spec", "", "text");
        let docs = [
            ("docs/a.md", direct.as_str()),
            ("docs/b.md", wide.as_str()),
            ("docs/c.md", contract.as_str()),
            ("docs/d.md", advisory.as_str()),
            ("docs/e.md", archived.as_str()),
            ("docs/f.md", spec.as_str()),
        ];
        let cfg = PlyConfig::parse("[agent]\nalways_include_kinds = []\n").unwrap();
        let ctx = compile_with(&docs, &cfg, None);
        assert_eq!(ids(&ctx), vec!["inv/direct"]);
        let omitted: Vec<&str> = ctx.omitted.iter().map(|o| o.doc_id.as_str()).collect();
        assert_eq!(omitted, vec!["contract/wide", "inv/wide"]);
        assert_eq!(
            ctx.omitted[1].reason,
            "repo-wide invariant; left out by `always_include_kinds`"
        );
    }

    /// No budget brings back a rule that the config leaves out, so its line
    /// must say so and not look like one more doc that didn't fit. The line is
    /// printed, so it counts.
    #[test]
    fn a_rule_that_the_config_leaves_out_is_counted_and_says_why() {
        let wide = doc("inv/wide", "invariant", "", "Never log card numbers.");
        let cfg = PlyConfig::parse("[agent]\nalways_include_kinds = []\n").unwrap();
        let ctx = compile_with(&[("docs/b.md", &wide)], &cfg, None);
        let text = ctx.markdown();
        assert!(
            text.contains("; left out by `always_include_kinds`.\n"),
            "{text}"
        );
        assert_eq!(ctx.tokens_used, text.len() / 4);
    }

    /// Rule 3 of `inv/agent-authority-boundaries`: invariant and contract
    /// slices tell the agent that it must not edit them.
    #[test]
    fn invariant_and_contract_slices_are_never_agent_editable() {
        let inv = doc("inv/a", "invariant", "", "[[sym:Billing::charge]]");
        let contract = doc("contract/a", "contract", "", "[[sym:Billing::charge]]");
        let advisory_inv = doc("inv/b", "invariant", "authority: advisory\n", "text");
        let advisory_contract = doc("contract/b", "contract", "authority: advisory\n", "text");
        let spec = doc("spec/a", "spec", "", "[[sym:Billing::charge]]");
        let ctx = compile(
            &[
                ("docs/a.md", &inv),
                ("docs/b.md", &contract),
                ("docs/c.md", &advisory_inv),
                ("docs/e.md", &advisory_contract),
                ("docs/d.md", &spec),
            ],
            6000,
        );
        for slice in &ctx.slices {
            let locked = matches!(slice.kind, DocKind::Invariant | DocKind::Contract);
            assert_eq!(slice.editable_by_agent, !locked, "{}", slice.doc_id);
        }
        assert_eq!(ctx.slices.len(), 5);
    }

    /// A binding rule about the code being edited is not optional context.
    /// Dropping it to save tokens would let the agent break it unknowingly.
    #[test]
    fn binding_docs_that_govern_the_target_are_included_even_over_budget() {
        let inv = doc(
            "inv/a",
            "invariant",
            "",
            "[[sym:Billing::charge]] must be idempotent.",
        );
        let ctx = compile(&[("docs/a.md", &inv)], 1);
        assert_eq!(ids(&ctx), vec!["inv/a"]);
        assert!(ctx.over_budget);
    }

    /// Docs that fit together are all there. Keeping room for a list of
    /// omitted docs that the bundle then doesn't print would leave one out.
    #[test]
    fn no_room_is_kept_for_a_list_that_is_not_printed() {
        let a = doc("spec/a", "spec", "", "[[sym:Billing::charge]]");
        let b = doc("spec/b", "spec", "", "[[sym:Billing]]");
        let docs = [("docs/a.md", a.as_str()), ("docs/b.md", b.as_str())];
        let both = smallest(&docs, |ctx| {
            ctx.slices.iter().filter(|s| !s.partial).count() == 2
        });
        assert_eq!(both.token_budget, both.tokens_used);
    }

    /// An agent pays for the headers and the lists as well as the docs, and
    /// `--budget` is what it agreed to pay. The budget once counted the docs
    /// alone, and a bundle printed up to 26% more than it.
    #[test]
    fn the_budget_holds_for_everything_that_is_printed() {
        let w = words(60);
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Rules\n\n{w}\n\n## One\n\n[[sym:Billing::charge]] {w}\n\n## Two\n\n[[sym:Billing]] {w}\n\n## Rest\n\n{}",
                words(300)
            ),
        );
        let adr = doc("adr/cents", "adr", "", "[[sym:Billing::charge]] é");
        let next = doc(
            "spec/next",
            "spec",
            "status: proposed\n",
            &format!("[[sym:Billing]] {w}"),
        );
        let docs = [
            ("docs/pay.md", spec.as_str()),
            ("docs/adr.md", adr.as_str()),
            ("docs/next.md", next.as_str()),
        ];
        let mut seen = BTreeSet::new();
        for budget in 1..1200 {
            let ctx = compile(&docs, budget);
            assert_eq!(ctx.tokens_used, ctx.markdown().len() / 4, "at {budget}");
            assert_eq!(ctx.over_budget, ctx.tokens_used > budget, "at {budget}");
            // No doc here is required, so only the list can exceed the budget.
            assert!(!ctx.over_budget || ctx.slices.is_empty(), "at {budget}");
            seen.insert((ctx.slices.len(), ctx.slices.iter().any(|s| s.partial)));
        }
        // The budgets cover an empty bundle, a partial one, and a whole one.
        for case in [(0, false), (3, true), (3, false)] {
            assert!(seen.contains(&case), "{case:?} is not in {seen:?}");
        }
    }

    /// The budget is the most the agent may receive, not a limit it must
    /// stay under. A doc that fills it exactly fits, and leaving it out
    /// would drop relevant context for no reason.
    #[test]
    fn a_doc_that_exactly_fills_the_budget_is_included() {
        let spec = doc(
            "spec/a",
            "spec",
            "",
            "[[sym:Billing::charge]] retries once.",
        );
        let ctx = smallest(&[("docs/a.md", &spec)], |ctx| !ctx.slices.is_empty());
        assert_eq!(ids(&ctx), vec!["spec/a"]);
        assert_eq!(ctx.tokens_used, ctx.token_budget);
        assert!(ctx.omitted.is_empty());
    }

    /// A human can declare any doc binding, not only an invariant or a
    /// contract. A binding spec binds the agent the same way, so the agent
    /// must be told it may not edit it; otherwise it could rewrite the rule
    /// to match its change.
    #[test]
    fn a_binding_doc_of_any_kind_is_not_agent_editable() {
        let spec = doc(
            "spec/a",
            "spec",
            "authority: binding\n",
            "[[sym:Billing::charge]]",
        );
        let ctx = compile(&[("docs/a.md", &spec)], 6000);
        assert_eq!(ids(&ctx), vec!["spec/a"]);
        assert!(!ctx.slices[0].editable_by_agent);
    }

    /// The evidence label tells an agent how far to trust a doc. A citation of
    /// a test or a file that no longer exists is not evidence.
    #[test]
    fn slice_evidence_counts_only_anchors_that_resolve() {
        let cites_missing_test = doc(
            "inv/a",
            "invariant",
            "",
            "[[sym:Billing::charge]] enforced by [[test:no_such_test]]",
        );
        let cites_nothing_real = doc("inv/b", "invariant", "", "[[test:no_such_test]]");
        let cites_missing_file = doc("inv/c", "invariant", "", "[[file:schema.sql]]");
        let ctx = compile(
            &[
                ("docs/a.md", &cites_missing_test),
                ("docs/b.md", &cites_nothing_real),
                ("docs/c.md", &cites_missing_file),
            ],
            6000,
        );
        let evidence = |id: &str| ctx.slices.iter().find(|s| s.doc_id == id).unwrap().evidence;
        assert_eq!(evidence("inv/a"), Evidence::Anchored);
        assert_eq!(evidence("inv/b"), Evidence::Prose);
        assert_eq!(evidence("inv/c"), Evidence::Prose);
    }

    /// A repository under review must not pull a file from outside itself
    /// into a check, a context bundle, or a published `ply build`. A doc root
    /// or a linked doc that leaves the repository stops the run with an error
    /// that names it; a link that stays inside is read.
    #[cfg(unix)]
    #[test]
    fn docs_outside_the_repository_are_refused() {
        use std::fs;
        use std::os::unix::fs::symlink;

        let base = std::env::temp_dir().join(format!("ply-graph-outside-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        let outside = base.join("outside");
        fs::create_dir_all(repo.join("docs")).unwrap();
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("creds"), "AKIA-SECRET\n").unwrap();
        fs::write(outside.join("notes.md"), "# Outside\n").unwrap();
        fs::write(repo.join("README.md"), "# Readme\n").unwrap();
        fs::write(repo.join("docs/a.md"), "# A\n").unwrap();
        symlink(repo.join("README.md"), repo.join("docs/readme.md")).unwrap();

        let build = |docs: &[&str]| {
            let mut cfg = PlyConfig::default();
            cfg.project.docs = docs.iter().map(|d| (*d).to_string()).collect();
            KnowledgeGraph::build_from_repo(&repo, &cfg)
        };
        assert_eq!(
            build(&["docs"]).unwrap().docs.len(),
            2,
            "inside link is read"
        );

        let err = build(&["docs", "../outside"]).err().unwrap().to_string();
        assert!(
            err.contains("`../outside`") && err.contains("outside the repository"),
            "{err}"
        );

        symlink(&outside, repo.join("linked")).unwrap();
        let err = build(&["linked"]).err().unwrap().to_string();
        assert!(err.contains("`linked`"), "{err}");

        symlink(outside.join("creds"), repo.join("docs/leak.md")).unwrap();
        let err = build(&["docs"]).err().unwrap().to_string();
        assert!(
            err.contains("docs/leak.md links to a file outside"),
            "{err}"
        );
        fs::remove_dir_all(&base).unwrap();
    }

    /// A doc folder that can't be read must stop the run. Skipping it would
    /// drop a binding contract and the broken anchor it reports, and
    /// `ply check --strict` would pass.
    #[cfg(unix)]
    #[test]
    fn an_unreadable_doc_folder_is_an_error() {
        use std::fs;
        use std::os::unix::fs::PermissionsExt;

        let repo =
            std::env::temp_dir().join(format!("ply-graph-unreadable-{}", std::process::id()));
        let _ = fs::remove_dir_all(&repo);
        let locked = repo.join("docs/contracts");
        fs::create_dir_all(&locked).unwrap();
        fs::write(
            locked.join("x.md"),
            "---\nid: contract/x\nkind: contract\n---\n# X\n",
        )
        .unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Root can read any folder; the case only exists for other users.
        let readable = fs::read_dir(&locked).is_ok();

        let result = KnowledgeGraph::build_from_repo(&repo, &PlyConfig::default());
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        fs::remove_dir_all(&repo).unwrap();
        if readable {
            return;
        }
        let err = format!("{:#}", result.err().unwrap());
        assert!(err.contains("could not read a doc folder"), "{err}");
        assert!(err.contains("contracts"), "{err}");
    }

    /// When a relevant doc does not fit, the agent is told that it exists.
    #[test]
    fn docs_that_do_not_fit_are_listed_as_omitted_not_dropped() {
        let direct = doc("inv/direct", "invariant", "", "[[sym:Billing::charge]]");
        let filler = "word ".repeat(400);
        let repo_wide = doc("inv/wide", "invariant", "", &filler);
        let spec = doc(
            "spec/a",
            "spec",
            "",
            &format!("[[sym:Billing::charge]] {filler}"),
        );
        let ctx = compile(
            &[
                ("docs/a.md", &direct),
                ("docs/b.md", &repo_wide),
                ("docs/c.md", &spec),
            ],
            300,
        );
        assert_eq!(ids(&ctx), vec!["inv/direct"]);
        let omitted: Vec<&str> = ctx.omitted.iter().map(|o| o.doc_id.as_str()).collect();
        assert_eq!(omitted, vec!["inv/wide", "spec/a"]);
        assert!(!ctx.over_budget);
    }

    /// `ply context` promises agents every active invariant and contract,
    /// ahead of specs and ADRs. A spec that anchors the target scores higher
    /// on relevance, but if it filled the budget first, the agent would edit
    /// the code without the rules that bind it.
    #[test]
    fn repo_wide_invariants_rank_ahead_of_relevant_advisory_docs() {
        let short = "word ".repeat(10);
        let inv = doc("inv/wide", "invariant", "", &short);
        let contract = doc("contract/api", "contract", "", &short);
        let long_spec = doc(
            "spec/big",
            "spec",
            "",
            &format!("[[sym:Billing::charge]] {}", "word ".repeat(400)),
        );
        let small_spec = doc("spec/small", "spec", "", "[[sym:Billing::charge]]");
        let docs = [
            ("docs/a.md", inv.as_str()),
            ("docs/b.md", contract.as_str()),
            ("docs/c.md", long_spec.as_str()),
            ("docs/d.md", small_spec.as_str()),
        ];
        let ctx = compile(&docs, 400);
        assert_eq!(ids(&ctx), vec!["inv/wide", "contract/api", "spec/small"]);
        let omitted: Vec<&str> = ctx.omitted.iter().map(|o| o.doc_id.as_str()).collect();
        assert_eq!(omitted, vec!["spec/big"]);
        assert!(!ctx.over_budget);
    }

    fn select(docs: &[(&str, &str)], path: &str) -> Result<ChangeSelection> {
        graph(docs).select_change(&[path.to_string()], &PlyConfig::default())
    }

    fn compile_change(docs: &[(&str, &str)], path: &str, budget: usize) -> CompiledContext {
        let syms = SymbolIndex::from_sources(&[("src/billing.rs", CODE)]).unwrap();
        let change = select(docs, path).unwrap();
        graph(docs).compile_context(
            Path::new("/nonexistent"),
            &["src/billing.rs".to_string()],
            &syms,
            &PlyConfig::default(),
            Some(budget),
            Some(&change),
        )
    }

    fn omitted_ids(ctx: &CompiledContext) -> Vec<&str> {
        ctx.omitted.iter().map(|o| o.doc_id.as_str()).collect()
    }

    /// A proposal often names more of the code than the spec that it would
    /// change, and each anchor adds to its score. An agent that reads it first,
    /// with nothing that marks it as a proposal, builds what nobody agreed to.
    #[test]
    fn a_current_spec_ranks_ahead_of_a_proposal_with_more_anchors() {
        for status in ["draft", "proposed", "stale"] {
            let current = doc("spec/now", "spec", "", "[[sym:Billing::charge]]");
            let pending = doc(
                "spec/a-next",
                "spec",
                &format!("status: {status}\n"),
                "[[sym:Billing::charge]] [[sym:Billing]] [[file:src/billing.rs]]",
            );
            let ctx = compile(&[("docs/a.md", &pending), ("docs/b.md", &current)], 6000);
            assert_eq!(ids(&ctx), vec!["spec/now", "spec/a-next"], "{status}");
            assert!(ctx.slices[0].current);
            assert!(!ctx.slices[1].current);
            assert_eq!(ctx.slices[1].status.as_str(), status);
        }
    }

    /// Every status that says what holds now ranks as current. If one didn't,
    /// a team that marks its finished specs with it would see them after
    /// proposals.
    #[test]
    fn every_status_in_force_ranks_by_relevance_alone() {
        for status in ["accepted", "active", "approved", "implemented", "verified"] {
            let one = doc("spec/a", "spec", "", "[[sym:Billing::charge]]");
            let two = doc(
                "spec/b",
                "spec",
                &format!("status: {status}\n"),
                "[[sym:Billing::charge]] [[sym:Billing]]",
            );
            let ctx = compile(&[("docs/a.md", &one), ("docs/b.md", &two)], 6000);
            assert_eq!(ids(&ctx), vec!["spec/b", "spec/a"], "{status}");
        }
    }

    /// A file in a `contracts/` folder of a change gets the kind `contract`,
    /// and that kind reaches every bundle. A proposal must not pass a current
    /// spec, nor a more relevant proposal, because of its folder's name.
    #[test]
    fn a_proposed_contract_is_not_repo_wide_guidance() {
        let contract = doc(
            "contract/next",
            "contract",
            "status: proposed\nauthority: advisory\n",
            "Tokens last 1 hour.",
        );
        let delta = doc(
            "spec/delta",
            "spec",
            "status: proposed\n",
            "[[sym:Billing::charge]]",
        );
        let current = doc("spec/now", "spec", "", "[[sym:Billing::charge]]");
        let docs = [
            ("docs/a.md", contract.as_str()),
            ("docs/b.md", delta.as_str()),
            ("docs/c.md", current.as_str()),
        ];
        let ctx = compile(&docs, 6000);
        assert_eq!(ids(&ctx), vec!["spec/now", "spec/delta", "contract/next"]);

        let ctx = smallest(&docs, |ctx| !ctx.slices.is_empty());
        assert_eq!(ids(&ctx), vec!["spec/now"]);
    }

    /// With room for one doc, the one in force gets it. The proposal is listed
    /// with its status, so the agent knows that a change is in flight.
    #[test]
    fn a_proposal_never_takes_budget_from_a_current_doc() {
        let body = format!("[[sym:Billing::charge]] {}", "word ".repeat(40));
        let current = doc("spec/z-now", "spec", "", &body);
        let proposal = doc("spec/a-next", "spec", "status: proposed\n", &body);
        let docs = [("docs/a.md", proposal.as_str()), ("docs/b.md", &current)];
        let ctx = smallest(&docs, |ctx| !ctx.slices.is_empty());
        assert_eq!(ids(&ctx), vec!["spec/z-now"]);
        assert_eq!(omitted_ids(&ctx), vec!["spec/a-next"]);
        assert_eq!(ctx.omitted[0].status, DocStatus::Proposed);
        assert!(!ctx.omitted[0].current);
        assert_eq!(ctx.omitted[0].relevance[0].origin, RelevanceOrigin::Anchor);
    }

    /// An agent that works on a change needs its docs, whether or not they
    /// anchor the file. They still don't override a rule that is in force, and
    /// the agent still learns of the current spec that the change replaces.
    #[test]
    fn a_selected_change_ranks_ahead_of_other_current_docs() {
        let anchored = "[[sym:Billing::charge]]";
        let rule = doc("inv/direct", "invariant", "", anchored);
        let wide = doc("inv/wide", "invariant", "", "Never log card numbers.");
        let current = doc(
            "spec/now",
            "spec",
            "",
            &format!("{anchored} [[sym:Billing]]"),
        );
        let delta = doc("add-mfa/spec", "spec", "status: proposed\n", anchored);
        let tasks = doc("add-mfa/tasks", "doc", "status: proposed\n", "Do it.");
        let guide = doc("add-mfa/guide", "doc", "", "In force.");
        let other = doc("other/spec", "spec", "status: proposed\n", anchored);
        let docs = [
            ("docs/inv/a.md", rule.as_str()),
            ("docs/inv/b.md", wide.as_str()),
            ("docs/specs/now.md", current.as_str()),
            ("openspec/changes/add-mfa/spec.md", delta.as_str()),
            ("openspec/changes/add-mfa/tasks.md", tasks.as_str()),
            ("openspec/changes/add-mfa/guide.md", guide.as_str()),
            ("openspec/changes/add-mfa-2/spec.md", other.as_str()),
        ];
        let ctx = compile_change(&docs, "openspec/changes/add-mfa", 6000);
        assert_eq!(
            ids(&ctx),
            vec![
                "inv/direct",
                "inv/wide",
                "add-mfa/spec",
                "add-mfa/tasks",
                "spec/now",
                "other/spec"
            ]
        );
        assert_eq!(
            ctx.selected_change.as_deref(),
            Some("openspec/changes/add-mfa")
        );
        let tasks = &ctx.slices[3];
        assert_eq!(
            tasks.reason,
            "in the selected change `openspec/changes/add-mfa`"
        );
        assert_eq!(
            tasks.relevance,
            vec![Relevance {
                origin: RelevanceOrigin::SelectedChange,
                detail: "openspec/changes/add-mfa".to_string(),
            }]
        );

        // The change takes the budget, and the current spec is still named.
        let ctx = (1..5000)
            .map(|budget| compile_change(&docs, "openspec/changes/add-mfa", budget))
            .find(|ctx| holds(ctx, "add-mfa/tasks"))
            .unwrap();
        assert_eq!(ids(&ctx).len(), 4);
        assert_eq!(omitted_ids(&ctx), vec!["spec/now", "other/spec"]);

        // Without the selection, an unlinked doc of a change isn't relevant.
        let ctx = compile(&docs, 6000);
        assert!(!ids(&ctx).contains(&"add-mfa/tasks"));
        assert_eq!(ctx.selected_change, None);
    }

    /// A selection that holds nothing must not read as a change with no
    /// content. Rule 1 of `inv/agent-authority-boundaries` also holds for a
    /// selection: naming an archived doc doesn't bring it back.
    #[test]
    fn selecting_an_archived_or_unknown_change_is_an_error() {
        let shipped = doc("old/spec", "spec", "status: archived\n", "text");
        let replaced = doc("new/spec", "spec", "supersedes: [old/draft]\n", "text");
        let one_way = doc("old/draft", "doc", "", "text");
        let current = doc("spec/now", "spec", "", "text");
        let scratch = doc("x/notes", "scratch", "status: draft\n", "text");
        let pending = doc("mix/next", "spec", "status: proposed\n", "text");
        let docs = [
            ("changes/archive/old/spec.md", shipped.as_str()),
            ("changes/archive/old/draft.md", one_way.as_str()),
            ("docs/new.md", replaced.as_str()),
            ("docs/now.md", current.as_str()),
            ("changes/x/notes.md", scratch.as_str()),
            ("changes/mix/next.md", pending.as_str()),
        ];
        let err = |path: &str| select(&docs, path).unwrap_err().to_string();
        assert!(err("changes/archive/old").contains("is archived, deprecated, or superseded"));
        assert!(err("changes/gone").contains("holds no doc"));
        assert!(err("docs/now.md").contains("is current"));
        assert!(err("changes/x").contains("`exclude_kinds`"));

        // A folder that holds both gives the live docs only.
        let ctx = compile_change(&docs, "changes", 6000);
        assert_eq!(ids(&ctx), vec!["mix/next"]);
    }

    /// A link gives a path two spellings, and a doc sits under only one.
    #[test]
    fn a_change_is_found_under_every_spelling_of_its_path() {
        let pending = doc("a/next", "spec", "status: proposed\n", "text");
        let kg = graph(&[("changes/a/next.md", &pending)]);
        let spellings = ["link".to_string(), "changes/a".to_string()];
        let change = kg.select_change(&spellings, &PlyConfig::default()).unwrap();
        assert_eq!(change.path, "link");
        assert_eq!(change.docs.len(), 1);
    }

    /// Dropping a rule is worse than showing one early, and only the author of
    /// a binding doc can say that it doesn't bind yet. The order among required
    /// docs still puts the rule that is in force first.
    #[test]
    fn a_binding_proposal_that_governs_the_target_is_still_required() {
        let anchored = "[[sym:Billing::charge]]";
        let next = doc("inv/a-next", "invariant", "status: proposed\n", anchored);
        let now = doc("spec/now", "spec", "authority: binding\n", anchored);
        let ctx = compile(&[("docs/a.md", &next), ("docs/b.md", &now)], 1);
        assert_eq!(ids(&ctx), vec!["spec/now", "inv/a-next"]);
        assert!(ctx.over_budget);
        assert!(!ctx.slices[1].current);
    }

    /// Selecting a change must not weaken a rule in it: the agent that works on
    /// the change is the one that the rule binds.
    #[test]
    fn a_binding_proposal_in_the_selected_change_is_still_required() {
        let rule = doc(
            "add-mfa/rule",
            "invariant",
            "status: proposed\n",
            "[[sym:Billing::charge]]",
        );
        let docs = [("openspec/changes/add-mfa/rule.md", rule.as_str())];
        let ctx = compile_change(&docs, "openspec/changes/add-mfa", 1);
        assert_eq!(ids(&ctx), vec!["add-mfa/rule"]);
        assert!(ctx.over_budget && ctx.omitted.is_empty());
    }

    /// The budget never drops a required doc, so the order decides what the
    /// agent reads first. An invariant leads, however many anchors a binding
    /// spec has.
    #[test]
    fn a_required_invariant_leads_a_binding_spec_with_more_anchors() {
        let spec = doc(
            "spec/bound",
            "spec",
            "authority: binding\n",
            "[[sym:Billing::charge]] [[sym:Billing]] [[file:src/billing.rs]]",
        );
        let rule = doc("inv/charge", "invariant", "", "[[sym:Billing::charge]]");
        let ctx = compile(&[("docs/a.md", &spec), ("docs/b.md", &rule)], 6000);
        assert_eq!(ids(&ctx), vec!["inv/charge", "spec/bound"]);
    }

    /// Coverage tells an agent how far to trust an empty bundle. A doc whose
    /// only anchor is broken reaches no file, so counting it as linked would
    /// hide a doc that nothing can find.
    #[test]
    fn coverage_counts_a_broken_anchor_as_no_link() {
        let linked = doc("spec/linked", "spec", "", "[[sym:Billing::charge]]");
        let elsewhere = doc("spec/elsewhere", "spec", "", "[[sym:unrelated]]");
        let broken = doc("spec/broken", "spec", "", "[[sym:gone]]");
        let prose = doc("spec/prose", "spec", "", "text [[spec/linked]]");
        // These four aren't docs that an agent could miss for lack of a link.
        let wide = doc("inv/wide", "invariant", "", "text");
        let proposal = doc("spec/next", "spec", "status: proposed\n", "text");
        let archived = doc("spec/old", "spec", "status: archived\n", "text");
        let scratch = doc("scratch/x", "scratch", "", "text");
        let syms = SymbolIndex::from_sources(&[
            ("src/billing.rs", CODE),
            ("src/other.rs", "pub fn unrelated() {}"),
        ])
        .unwrap();
        let targets = ["src/billing.rs", "src/new.rs", "src"].map(str::to_string);
        let ctx = graph(&[
            ("docs/a.md", &linked),
            ("docs/b.md", &elsewhere),
            ("docs/c.md", &broken),
            ("docs/d.md", &prose),
            ("docs/e.md", &wide),
            ("docs/f.md", &proposal),
            ("docs/g.md", &archived),
            ("docs/h.md", &scratch),
        ])
        .compile_context(
            Path::new("/nonexistent"),
            &targets,
            &syms,
            &PlyConfig::default(),
            None,
            None,
        );
        assert_eq!(ctx.coverage.current_docs, 5);
        assert_eq!(ctx.coverage.unlinked_docs, 2, "broken and prose");
        let targets: Vec<(&str, usize, bool)> = (ctx.coverage.targets.iter())
            .map(|t| (t.path.as_str(), t.linked_docs, t.indexed))
            .collect();
        assert_eq!(
            targets,
            [
                ("src/billing.rs", 1, true),
                ("src/new.rs", 0, false),
                ("src", 2, true)
            ]
        );
    }

    /// A folder holds the path of a file that was deleted. If that counted as a
    /// link, the bundle for the folder would say nothing, although the doc's
    /// only tie to code is gone.
    #[test]
    fn coverage_counts_a_deleted_file_in_a_target_folder_as_no_link() {
        let root = std::env::temp_dir().join(format!("ply-graph-gone-{}", std::process::id()));
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::fs::write(root.join("src/billing.rs"), CODE).unwrap();
        let syms = SymbolIndex::from_sources(&[("src/billing.rs", CODE)]).unwrap();
        let count = |anchored: &str| {
            let spec = doc("spec/a", "spec", "", &format!("[[file:{anchored}]]"));
            let coverage = graph(&[("docs/a.md", &spec)])
                .compile_context(
                    &root,
                    &["src".to_string()],
                    &syms,
                    &PlyConfig::default(),
                    None,
                    None,
                )
                .coverage;
            (coverage.targets[0].linked_docs, coverage.unlinked_docs)
        };
        let counts = ["src/billing.rs", "src", "src/gone.rs"].map(count);
        std::fs::remove_dir_all(&root).unwrap();
        assert_eq!(counts, [(1, 0), (1, 0), (0, 1)]);
    }

    /// A doc that didn't fit is still linked. Counting only the docs in the
    /// bundle would report the target as uncovered.
    #[test]
    fn coverage_counts_a_linked_doc_that_did_not_fit() {
        let body = format!("[[file:src/billing.rs]] {}", "word ".repeat(40));
        let spec = doc("spec/big", "spec", "", &body);
        let ctx = compile(&[("docs/a.md", &spec)], 1);
        assert_eq!(omitted_ids(&ctx), vec!["spec/big"]);
        assert_eq!(ctx.coverage.targets[0].linked_docs, 1);
        assert_eq!(ctx.coverage.unlinked_docs, 0);
    }

    /// A proposal or a stale doc about a file is still a doc about it. If it
    /// didn't count, the bundle would say that no doc is linked, above the doc.
    #[test]
    fn coverage_counts_a_linked_doc_that_is_not_in_force() {
        for status in ["draft", "proposed", "stale"] {
            let spec = doc(
                "spec/a",
                "spec",
                &format!("status: {status}\n"),
                "[[sym:Billing::charge]]",
            );
            let ctx = compile(&[("docs/a.md", &spec)], 6000);
            assert_eq!(ctx.coverage.targets[0].linked_docs, 1, "{status}");
            assert_eq!(ctx.coverage.current_docs, 0, "{status}");
        }
    }

    /// `exclude_kinds` decides what the agent gets, and not what is linked. If
    /// an excluded doc didn't count, the bundle would say that no doc is linked
    /// to a file that has one.
    #[test]
    fn coverage_counts_a_linked_doc_that_exclude_kinds_leaves_out() {
        let note = doc("scratch/a", "scratch", "", "[[sym:Billing::charge]]");
        let spec = doc("spec/a", "spec", "", "[[sym:Billing::charge]]");
        let mut cfg = PlyConfig::default();
        cfg.agent.exclude_kinds = vec!["scratch".to_string(), "spec".to_string()];
        let docs = [("docs/a.md", note.as_str()), ("docs/b.md", spec.as_str())];
        let ctx = compile_with(&docs, &cfg, None);
        assert_eq!(ctx.coverage.targets[0].linked_docs, 2);
        assert_eq!(ctx.coverage.current_docs, 0);
        assert_eq!(ctx.coverage.unlinked_docs, 0);
        assert_eq!(ctx.excluded_docs, 2);
        assert!(ctx.slices.is_empty() && ctx.omitted.is_empty());
    }

    /// Why a doc is here, what backs it, and whether it binds are separate
    /// questions. Each reason is an entry of its own, so an agent doesn't have
    /// to read prose to tell a link from a rule that reaches every file.
    #[test]
    fn relevance_names_each_reason_apart_from_evidence_and_authority() {
        let rule = doc("inv/a", "invariant", "", "[[sym:Billing::charge]]");
        let wide = doc("inv/b", "invariant", "", "text");
        let ctx = compile(&[("docs/a.md", &rule), ("docs/b.md", &wide)], 6000);
        let entry = |origin, detail: &str| Relevance {
            origin,
            detail: detail.to_string(),
        };
        assert_eq!(
            ctx.slices[0].relevance,
            vec![
                entry(RelevanceOrigin::Anchor, "sym:Billing::charge"),
                entry(RelevanceOrigin::RepoWide, "invariant"),
            ]
        );
        assert_eq!(
            ctx.slices[1].relevance,
            vec![entry(RelevanceOrigin::RepoWide, "invariant")]
        );
        assert_eq!(ctx.slices[1].evidence, Evidence::Prose);
        let json = serde_json::to_value(&ctx.slices[1]).unwrap();
        assert_eq!(json["relevance"][0]["origin"], "repo_wide");
        assert_eq!(json["status"], "active");
        assert_eq!(json["current"], true);
    }

    /// Relevance comes from where an anchor resolves, not from a name match:
    /// a doc about `other::Billing::charge` says nothing about this file.
    #[test]
    fn docs_anchored_to_other_files_are_not_direct_matches() {
        let syms = SymbolIndex::from_sources(&[
            ("src/billing.rs", CODE),
            ("src/other.rs", "pub fn unrelated() {}"),
        ])
        .unwrap();
        let spec = doc("spec/other", "spec", "", "[[sym:unrelated]]");
        let ctx = graph(&[("docs/s.md", &spec)]).compile_context(
            Path::new("/nonexistent"),
            &["src/billing.rs".to_string()],
            &syms,
            &PlyConfig::default(),
            None,
            None,
        );
        assert!(ctx.slices.is_empty());
    }

    /// The library and the program of one crate can each declare `run`. A rule
    /// about one of them, binding or not, says nothing about the other, and a
    /// binding one would pass the budget of a file that it doesn't govern.
    #[test]
    fn a_doc_about_a_symbol_does_not_reach_a_file_with_a_symbol_of_the_same_name() {
        let syms = SymbolIndex::from_sources(&[
            ("src/lib.rs", "pub fn run() {}"),
            ("src/main.rs", "fn run() {}"),
        ])
        .unwrap();
        let names: HashSet<&str> = (syms.symbols().iter()).map(|s| s.fqn.as_str()).collect();
        assert_eq!((syms.symbols().len(), names.len()), (2, 1), "{names:?}");
        let rule = doc(
            "spec/lib",
            "spec",
            "authority: binding\n",
            "[[sym:src/lib.rs::run]]",
        );
        let bundle = |target: &str| {
            graph(&[("docs/s.md", &rule)]).compile_context(
                Path::new("/nonexistent"),
                &[target.to_string()],
                &syms,
                &PlyConfig::default(),
                None,
                None,
            )
        };
        assert_eq!(ids(&bundle("src/lib.rs")), vec!["spec/lib"]);
        let other = bundle("src/main.rs");
        assert!(other.slices.is_empty() && other.omitted.is_empty());
        assert_eq!(other.coverage.targets[0].linked_docs, 0);
    }

    /// A doc that anchors the whole file being edited, such as a spec for a
    /// config or schema file, is about that file even though it names no
    /// symbol in it. If the file anchor did not count as relevance, the
    /// agent editing the file would never see the spec.
    #[test]
    fn a_doc_that_anchors_the_target_file_reaches_the_agent() {
        let spec = doc("spec/billing", "spec", "", "[[file:src/billing.rs]]");
        let ctx = compile(&[("docs/s.md", &spec)], 6000);
        assert_eq!(ids(&ctx), vec!["spec/billing"]);
        assert_eq!(ctx.slices[0].reason, "anchors file `src/billing.rs`");
    }

    /// `ply check` accepts `./src/billing.rs` and `src/billing.rs` as one file,
    /// so an agent that edits the file, its folder, or the repository gets the
    /// doc either way.
    #[test]
    fn a_file_anchor_with_a_leading_dot_reaches_the_file_and_its_folder() {
        let syms = SymbolIndex::from_sources(&[("src/billing.rs", CODE)]).unwrap();
        for anchored in ["src/billing.rs", "./src/billing.rs", "././src/billing.rs"] {
            let spec = doc("spec/a", "spec", "", &format!("[[file:{anchored}]]"));
            for target in ["src/billing.rs", "src", "."] {
                let ctx = graph(&[("docs/a.md", &spec)]).compile_context(
                    Path::new("/nonexistent"),
                    &[target.to_string()],
                    &syms,
                    &PlyConfig::default(),
                    None,
                    None,
                );
                assert_eq!(ids(&ctx), vec!["spec/a"], "{anchored} for {target}");
            }
        }
        // A path that names nothing in the repository isn't the repository.
        let spec = doc("spec/a", "spec", "", "[[file:/]]");
        assert!(ids(&compile(&[("docs/a.md", &spec)], 6000)).is_empty());
    }

    /// If a second doc could reuse an ID, it would replace a binding doc in
    /// every check and bundle. The graph refuses to build instead.
    #[test]
    fn duplicate_doc_ids_are_rejected() {
        let inv = doc("inv/a", "invariant", "", "rule");
        let impostor = doc("inv/a", "scratch", "", "notes");
        let docs = vec![
            parse_document_str(Path::new("docs/a.md"), &inv).unwrap(),
            parse_document_str(Path::new("docs/b.md"), &impostor).unwrap(),
        ];
        let err = KnowledgeGraph::from_documents(docs)
            .err()
            .expect("must fail");
        assert!(err.to_string().contains("duplicate doc id `inv/a`"));
    }

    #[test]
    fn one_way_supersedes_prunes_non_binding_target_only() {
        let old_spec = doc("spec/old", "spec", "", "[[sym:Billing::charge]]");
        let new_adr = doc(
            "adr/new",
            "adr",
            "supersedes:\n  - spec/old\n  - inv/live\n",
            "[[sym:Billing::charge]]",
        );
        let live_inv = doc("inv/live", "invariant", "", "[[sym:Billing::charge]]");
        let ctx = compile(
            &[
                ("docs/specs/old.md", &old_spec),
                ("docs/adrs/new.md", &new_adr),
                ("docs/invariants/live.md", &live_inv),
            ],
            6000,
        );
        // `spec/old` is non-binding, so `adr/new` prunes it; `inv/live` is binding,
        // so non-binding `adr/new` cannot silently suppress it.
        assert_eq!(ids(&ctx), vec!["inv/live", "adr/new"]);
        assert_eq!(ctx.pruned_inactive_docs, 1);
    }

    /// Drafts, proposals, scratch notes, ephemeral views, archived/deprecated
    /// docs, and self-supersession must not retire an active doc.
    #[test]
    fn unauthorized_or_inactive_docs_cannot_supersede_active_docs() {
        let live = doc("spec/live", "spec", "", "[[sym:Billing::charge]]");
        for (name, kind, extra) in [
            ("draft", "spec", "status: draft\nsupersedes: [spec/live]\n"),
            (
                "proposed",
                "spec",
                "status: proposed\nsupersedes: [spec/live]\n",
            ),
            ("scratch", "scratch", "supersedes: [spec/live]\n"),
            ("view", "view", "supersedes: [spec/live]\n"),
            (
                "archived",
                "adr",
                "status: archived\nsupersedes: [spec/live]\n",
            ),
            (
                "deprecated",
                "adr",
                "status: deprecated\nsupersedes: [spec/live]\n",
            ),
            (
                "orphaned-superseded",
                "adr",
                "status: superseded\nsupersedes: [spec/live]\n",
            ),
        ] {
            let other = doc("other/x", kind, extra, "[[sym:Billing::charge]]");
            let kg = graph(&[("docs/specs/live.md", &live), ("docs/other.md", &other)]);
            assert!(
                !kg.is_doc_inactive("spec/live"),
                "{name} must not retire spec/live"
            );
        }

        // Self-supersession does not retire the doc itself.
        let self_sup = doc(
            "spec/self",
            "spec",
            "supersedes: [spec/self]\n",
            "[[sym:Billing::charge]]",
        );
        let kg = graph(&[("docs/specs/self.md", &self_sup)]);
        assert!(!kg.is_doc_inactive("spec/self"));
    }

    /// Docs that supersede each other would all leave the lock and agent
    /// context, and no doc would replace them. Every doc on a cycle that is
    /// active on its own stays active, and one outside it can still retire it.
    #[test]
    fn docs_on_a_supersession_cycle_do_not_retire_each_other() {
        let inactive = |docs: &[(&str, &str)]| {
            let docs: Vec<(String, String)> = docs
                .iter()
                .map(|(id, extra)| (format!("docs/{id}.md"), doc(id, "invariant", extra, "")))
                .collect();
            let docs: Vec<(&str, &str)> = docs
                .iter()
                .map(|(path, raw)| (path.as_str(), raw.as_str()))
                .collect();
            let kg = graph(&docs);
            let mut ids: Vec<String> = kg
                .effective_inactive_docs()
                .into_iter()
                .map(str::to_string)
                .collect();
            ids.sort();
            ids
        };
        let none: [&str; 0] = [];

        assert_eq!(
            inactive(&[("a", "supersedes: [b]\n"), ("b", "supersedes: [a]\n")]),
            none
        );
        assert_eq!(
            inactive(&[
                ("a", "supersedes: [b]\n"),
                ("b", "supersedes: [c]\n"),
                ("c", "supersedes: [a]\n"),
            ]),
            none
        );
        // An inactive doc can't use its own successor to retire that successor.
        assert_eq!(
            inactive(&[
                ("new", "supersedes: [old]\n"),
                ("old", "status: superseded\nsupersedes: [new]\n"),
            ]),
            ["old"]
        );
        assert_eq!(
            inactive(&[
                ("new", ""),
                ("old", "superseded_by: new\nsupersedes: [new]\n"),
            ]),
            ["old"]
        );
        // A doc outside the cycle retires what it names, and a doc on the
        // cycle retires what lies outside it.
        assert_eq!(
            inactive(&[
                ("top", "supersedes: [a]\n"),
                ("a", "supersedes: [b]\n"),
                ("b", "supersedes: [a, old]\n"),
                ("old", ""),
            ]),
            ["a", "old"]
        );
    }

    /// A valid supersession chain `v3 -> v2 (superseded) -> v1` keeps `v1`
    /// retired, while a non-binding intermediate cannot escalate privilege to
    /// retire a binding doc.
    #[test]
    fn supersession_chains_preserve_history_without_privilege_escalation() {
        let v1 = doc("adr/v1", "adr", "", "[[sym:Billing::charge]]");
        let v2 = doc(
            "adr/v2",
            "adr",
            "status: superseded\nsuperseded_by: adr/v3\nsupersedes: [adr/v1]\n",
            "[[sym:Billing::charge]]",
        );
        let v3 = doc(
            "adr/v3",
            "adr",
            "supersedes: [adr/v2]\n",
            "[[sym:Billing::charge]]",
        );
        let kg = graph(&[
            ("docs/adrs/v1.md", &v1),
            ("docs/adrs/v2.md", &v2),
            ("docs/adrs/v3.md", &v3),
        ]);
        assert!(kg.is_doc_inactive("adr/v1"));
        assert!(kg.is_doc_inactive("adr/v2"));
        assert!(!kg.is_doc_inactive("adr/v3"));

        // Even when `v3` only appears in `v2`'s `superseded_by`, `v1` stays retired.
        let v3_two_way = doc("adr/v3", "adr", "", "[[sym:Billing::charge]]");
        let kg = graph(&[
            ("docs/adrs/v1.md", &v1),
            ("docs/adrs/v2.md", &v2),
            ("docs/adrs/v3.md", &v3_two_way),
        ]);
        assert!(kg.is_doc_inactive("adr/v1"));

        // Only a `superseded` doc passes the chain on. What a draft or an
        // archived doc names stays in force when that doc itself is replaced.
        for status in ["draft", "proposed", "archived", "deprecated"] {
            let extra = format!("status: {status}\nsupersedes: [adr/v1]\n");
            let v2 = doc("adr/v2", "adr", &extra, "");
            let kg = graph(&[
                ("docs/adrs/v1.md", &v1),
                ("docs/adrs/v2.md", &v2),
                ("docs/adrs/v3.md", &v3),
            ]);
            assert!(kg.is_doc_inactive("adr/v2"), "{status}");
            assert!(!kg.is_doc_inactive("adr/v1"), "{status}");
        }

        // A binding doc superseding a non-binding doc that points at another
        // binding doc must not transitively retire the target binding doc.
        let inv_target = doc("inv/live", "invariant", "", "[[sym:Billing::charge]]");
        let mid_spec = doc(
            "spec/mid",
            "spec",
            "supersedes: [inv/live]\n",
            "[[sym:Billing::charge]]",
        );
        let inv_top = doc(
            "inv/top",
            "invariant",
            "supersedes: [spec/mid]\n",
            "[[sym:Billing::charge]]",
        );
        let kg = graph(&[
            ("docs/invariants/live.md", &inv_target),
            ("docs/specs/mid.md", &mid_spec),
            ("docs/invariants/top.md", &inv_top),
        ]);
        assert!(kg.is_doc_inactive("spec/mid"));
        assert!(!kg.is_doc_inactive("inv/live"));
    }

    #[test]
    fn canonical_anchor_dedup_prevents_double_scoring_and_duplicate_reasons() {
        let s = doc(
            "spec/dup",
            "spec",
            "",
            "First [[sym:Billing::charge]] and second [[sym: Billing::charge ]].",
        );
        let ctx = compile(&[("docs/specs/dup.md", &s)], 6000);
        assert_eq!(ctx.slices.len(), 1);
        assert_eq!(ctx.slices[0].reason, "anchors `Billing::charge`");
    }

    /// A `proto` or `table` anchor is an edge to the symbol that it names. It
    /// gets its own node, because a `sym` anchor with the same text names a
    /// different symbol: `billing.invoices` is a path there, not a name.
    #[test]
    fn proto_and_table_anchors_are_edges_to_their_own_nodes() {
        let kg = graph(&[(
            "docs/specs/a.md",
            &doc(
                "spec/a",
                "spec",
                "",
                "[[proto:billing.invoices]] [[table:billing.invoices]] [[sym:billing.invoices]]",
            ),
        )]);
        assert_eq!(kg.graph.node_count(), 4);
        assert_eq!(kg.graph.edge_count(), 3);
    }

    // Section-level context, Step 2 of `docs/specs/v0.3.x-section-level-context.md`.

    /// A line of about `tokens` tokens with no anchor in it.
    fn words(tokens: usize) -> String {
        "word ".repeat(tokens * 4 / 5)
    }

    fn slice<'a>(ctx: &'a CompiledContext, id: &str) -> &'a ContextSlice {
        (ctx.slices.iter())
            .find(|s| s.doc_id == id)
            .unwrap_or_else(|| panic!("{id} is not in {:?}", ids(ctx)))
    }

    fn headings(sections: &[SliceSection]) -> Vec<&str> {
        (sections.iter())
            .map(|s| s.heading.as_deref().unwrap_or("lead"))
            .collect()
    }

    /// A doc over the budget used to reach the agent as its name alone. The
    /// part about the file fits, and it tells the agent more than the name.
    #[test]
    fn a_doc_that_does_not_fit_reaches_the_agent_as_its_anchoring_section() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Background\n\n{}\n\n## Charging\n\n[[sym:Billing::charge]] rounds to the cent.",
                words(500)
            ),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        assert_eq!(ids(&ctx), vec!["spec/pay"]);
        assert!(ctx.omitted.is_empty());
        let s = &ctx.slices[0];
        assert!(s.partial);
        assert_eq!(
            s.body,
            "# spec/pay\n[ply: lines 6-10 omitted]\n## Charging\n\n[[sym:Billing::charge]] rounds to the cent.\n"
        );
        assert_eq!(headings(&s.sections), vec!["## Charging"]);
        assert_eq!((s.sections[0].start_line, s.sections[0].end_line), (11, 13));
        assert_eq!(s.sections[0].anchors, vec!["sym:Billing::charge"]);
    }

    /// A team whose docs fit sees no change: each doc is whole, and the JSON
    /// gains only the two fields that say so.
    #[test]
    fn slicing_leaves_every_bundle_that_fits_unchanged() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!("## Charging\n\n[[sym:Billing::charge]] {}", words(50)),
        );
        let inv = doc("inv/wide", "invariant", "", "Money is in cents.");
        let docs = [
            ("docs/pay.md", spec.as_str()),
            ("docs/inv.md", inv.as_str()),
        ];
        let ctx = compile(&docs, 6000);
        assert_eq!(ids(&ctx), vec!["inv/wide", "spec/pay"]);
        for ((path, raw), s) in docs.iter().rev().zip(&ctx.slices) {
            let parsed = parse_document_str(Path::new(path), raw).unwrap();
            assert_eq!(s.body, parsed.body);
            assert!(!s.partial);
            assert_eq!(
                (s.approx_tokens, s.doc_tokens),
                (parsed.approx_tokens, parsed.approx_tokens)
            );
            let json = serde_json::to_value(s).unwrap();
            let keys: BTreeSet<&str> = json
                .as_object()
                .unwrap()
                .keys()
                .map(String::as_str)
                .collect();
            let before = [
                "doc_id",
                "path",
                "title",
                "kind",
                "status",
                "current",
                "authority",
                "editable_by_agent",
                "evidence",
                "reason",
                "relevance",
                "approx_tokens",
                "body",
            ];
            let added: Vec<&str> = keys
                .iter()
                .copied()
                .filter(|k| !before.contains(k))
                .collect();
            assert_eq!(added, vec!["doc_tokens", "partial"]);
            assert_eq!(keys.len(), before.len() + 2);
        }
    }

    /// A rule that constrains a file is often stated away from the anchor
    /// that links the doc to the file. On the eval's goal tasks, a slice of
    /// anchoring sections alone delivered no rule more.
    #[test]
    fn a_slice_holds_the_docs_rule_sections_first() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Constraints\n\nCharges never round down.\n\n## Background\n\n{}\n### Rules\n\n## Charging\n\n[[sym:Billing::charge]] {}",
                words(300),
                words(20)
            ),
        );
        let rules =
            "# spec/pay\n[ply: lines 6-6 omitted]\n## Constraints\n\nCharges never round down.\n\n";
        let both = format!(
            "{rules}[ply: lines 11-15 omitted]\n## Charging\n\n[[sym:Billing::charge]] {}\n",
            words(20)
        );
        let docs = [("docs/pay.md", spec.as_str())];
        let ctx = smallest(&docs, |ctx| {
            ctx.slices.first().is_some_and(|s| s.sections.len() == 2)
        });
        let room = ctx.token_budget;
        let s = slice(&ctx, "spec/pay");
        assert_eq!(s.body, both);
        assert_eq!(headings(&s.sections), vec!["## Constraints", "## Charging"]);
        assert!(s.sections[0].rules && !s.sections[1].rules);

        let ctx = compile(&docs, room - 1);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(s.body, rules);
        assert_eq!(headings(&s.dropped_sections), vec!["## Charging"]);
    }

    /// A rule can name the target itself. Each range must have one
    /// unambiguous classification wherever the bundle lists it.
    #[test]
    fn a_rule_that_anchors_the_target_is_listed_once() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Rules\n[[sym:Billing]] {}\n## Fee\n[[sym:Billing::charge]]\n## History\n{}",
                words(100),
                words(300)
            ),
        );
        let docs = [("docs/pay.md", spec.as_str())];
        let kept = smallest(&docs, |ctx| {
            ctx.slices.first().is_some_and(|s| s.sections.len() == 2)
        });
        let dropped = smallest(&docs, |ctx| !ctx.slices.is_empty());
        let omitted = compile(&docs, 1);
        let rule = &kept.slices[0].sections[0];
        assert!(rule.rules);
        assert_eq!(rule.anchors, ["sym:Billing"]);
        assert_eq!(kept.slices[0].sections.len(), 2);
        assert_eq!(
            dropped.slices[0].dropped_sections,
            std::slice::from_ref(rule)
        );
        assert_eq!(omitted.omitted[0].sections, kept.slices[0].sections);
    }

    /// Frontmatter links the doc, but its anchor has no line in the body.
    /// Don't slice an unrelated lead or construct an empty range before an H2.
    #[test]
    fn frontmatter_anchors_never_claim_a_body_section() {
        for intro in ["", "# Billing\nIntro.\n"] {
            let spec = format!(
                "---\nanchors: [\"sym:Billing\"]\n---\n{intro}## History\n{}",
                words(300)
            );
            let ctx = compile(&[("docs/pay.md", &spec)], 230);
            assert!(ctx.slices.is_empty());
            assert_eq!(ctx.omitted.len(), 1);
            assert!(ctx.omitted[0].sections.is_empty());
        }
    }

    /// The first H1 is a title even when an author puts a rule or an
    /// anchor above it. Each reported range must include its own anchor.
    #[test]
    fn anchors_and_rules_before_the_title_keep_their_source_lines() {
        let spec = format!(
            "[[sym:Billing]]\n## Rules\nKeep cents.\n# Billing\n[[sym:Billing::charge]]\n## History\n{}",
            words(300)
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        let s = &ctx.slices[0];
        assert_eq!(s.body, spec.split_once("## History").unwrap().0);
        assert_eq!(s.sections.len(), 3);
        assert!(s.sections[1].rules);
        assert_eq!(s.sections[0].anchors, ["sym:Billing"]);
        assert_eq!(s.sections[2].anchors, ["sym:Billing::charge"]);
        for section in &s.sections {
            let lines = &spec.lines().collect::<Vec<_>>()[section.start_line - 1..section.end_line];
            for anchor in &section.anchors {
                assert!(lines.iter().any(|line| line.contains(anchor)));
            }
        }
    }

    /// Adding the lead can replace a longer gap marker. Trying the rule
    /// alone first would reject it even though both parts fit together.
    #[test]
    fn a_lead_shorter_than_the_gap_can_make_a_rule_fit() {
        let both = "# Pay\n[[sym:Billing]]\n## Rules\nKeep cents.\n";
        let spec = format!("{both}## History\n{}", words(300));
        let ctx = smallest(&[("docs/pay.md", &spec)], |ctx| !ctx.slices.is_empty());
        let s = &ctx.slices[0];
        assert_eq!(s.body, both);
        assert_eq!(s.sections.len(), 2);
        assert!(s.sections[1].rules);
        assert!(s.dropped_sections.is_empty());
    }

    /// A rule section can be too large to fit. The anchoring section inside
    /// it still says what the doc requires of the file.
    #[test]
    fn an_anchoring_section_inside_a_rule_section_can_fit_alone() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Decisions\n\n{}\n\n### Charging\n\n[[sym:Billing::charge]] rounds.\n\n## Background\n\n{}",
                words(300),
                words(300)
            ),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(
            s.body,
            "# spec/pay\n[ply: lines 6-6 omitted]\n## Decisions\n[ply: lines 8-10 omitted]\n### Charging\n\n[[sym:Billing::charge]] rounds.\n\n"
        );
        assert_eq!(headings(&s.dropped_sections), vec!["## Decisions"]);

        let ctx = compile(&[("docs/pay.md", &spec)], 530);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(headings(&s.sections), vec!["## Decisions"]);
        assert_eq!(s.body.matches("rounds.").count(), 1);
    }

    /// A proposal that fits whole doesn't take the room of the part of the
    /// spec in force that is about the file.
    #[test]
    fn a_current_section_comes_before_a_whole_proposal() {
        let body = |background: usize, anchor: &str| {
            format!(
                "## Background\n\n{}\n\n## Charging\n\n[[sym:Billing::charge]] {anchor}",
                words(background)
            )
        };
        let now = doc("spec/z-now", "spec", "", &body(600, "rounds."));
        let next = doc(
            "spec/a-next",
            "spec",
            "status: proposed\n",
            &body(300, "rounds up."),
        );
        let docs = [("docs/now.md", now.as_str()), ("docs/next.md", &next)];
        // One token less than the proposal needs to be whole.
        let whole = smallest(&docs, |ctx| {
            (ctx.slices.iter()).any(|s| s.doc_id == "spec/a-next" && !s.partial)
        });
        let ctx = compile(&docs, whole.token_budget - 1);
        assert_eq!(ids(&ctx), vec!["spec/z-now", "spec/a-next"]);
        assert!(slice(&ctx, "spec/z-now").partial);
        assert!(slice(&ctx, "spec/a-next").partial);
        assert!(ctx.tokens_used <= ctx.token_budget);
    }

    /// The one-pass order would slice the high-scoring spec first and leave
    /// no room for the ADR that a bundle holds whole today.
    #[test]
    fn slicing_never_takes_a_whole_doc_out_of_a_bundle() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## One\n\n[[sym:Billing::charge]] {}\n\n## Background\n\n{}\n\n## Two\n\n[[file:src/billing.rs]] {}",
                words(60),
                words(500),
                words(40)
            ),
        );
        let adr = doc(
            "adr/cents",
            "adr",
            "status: accepted\n",
            &format!("[[sym:Billing::charge]] {}", words(100)),
        );
        let docs = [("docs/pay.md", spec.as_str()), ("docs/adr.md", &adr)];
        // One token less than both of the spec's sections need.
        let both = smallest(&docs, |ctx| {
            (ctx.slices.iter()).any(|s| headings(&s.sections) == ["## One", "## Two"])
        });
        let ctx = compile(&docs, both.token_budget - 1);
        assert_eq!(ids(&ctx), vec!["spec/pay", "adr/cents"]);
        assert!(!slice(&ctx, "adr/cents").partial);
        let s = slice(&ctx, "spec/pay");
        assert!(s.partial);
        assert_eq!(headings(&s.sections), vec!["## One"]);
        assert_eq!(headings(&s.dropped_sections), vec!["## Two"]);
    }

    /// A cut could drop a rule, and Ply can't tell which lines of a rule doc
    /// state it.
    #[test]
    fn binding_invariant_and_contract_docs_are_never_sliced() {
        let sectioned = |id: &str, kind: &str, extra: &str| {
            doc(
                id,
                kind,
                extra,
                &format!(
                    "## Charging\n\n[[sym:Billing::charge]] rounds.\n\n## Background\n\n{}",
                    words(300)
                ),
            )
        };
        let spec = sectioned("spec/pay", "spec", "authority: binding\n");
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        let s = slice(&ctx, "spec/pay");
        assert!(!s.partial && s.sections.is_empty());
        assert!(ctx.over_budget);

        let inv = sectioned("inv/cents", "invariant", "authority: advisory\n");
        let contract = sectioned("contract/pay", "contract", "authority: advisory\n");
        let ctx = compile(
            &[("docs/inv.md", &inv), ("docs/contract.md", &contract)],
            300,
        );
        assert!(ctx.slices.is_empty(), "{:?}", ids(&ctx));
        assert_eq!(omitted_ids(&ctx), vec!["inv/cents", "contract/pay"]);
        assert!(ctx.omitted.iter().all(|o| o.sections.is_empty()));
    }

    /// Without the headings and gap lines, the agent couldn't tell where the
    /// section sits in the doc or which lines to read for the rest.
    #[test]
    fn a_slice_carries_its_title_parent_headings_and_gap_markers() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Part one\n\n{}\n\n## Part two\n\nIntro.\n\n### Charging\n\n[[sym:Billing::charge]] rounds.",
                words(300)
            ),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(
            s.body,
            "# spec/pay\n[ply: lines 6-10 omitted]\n## Part two\n[ply: lines 12-14 omitted]\n### Charging\n\n[[sym:Billing::charge]] rounds.\n"
        );
        assert_eq!(s.approx_tokens, s.body.len() / 4);
    }

    /// The lead is a part like any section, so an anchor there doesn't bring
    /// the whole doc.
    #[test]
    fn an_anchor_in_the_lead_slices_the_lead_not_the_whole_doc() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "[[sym:Billing::charge]] rounds.\n\n## Background\n\n{}",
                words(300)
            ),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(s.body, "# spec/pay\n\n[[sym:Billing::charge]] rounds.\n\n");
        assert_eq!(s.sections[0].heading, None);
        assert_eq!((s.sections[0].start_line, s.sections[0].end_line), (5, 8));
    }

    /// Text that the agent gets twice costs twice.
    #[test]
    fn nested_anchoring_sections_are_delivered_once() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Billing\n\n[[sym:Billing]] is the account.\n\n### Charging\n\n[[sym:Billing::charge]] rounds.\n\n## Background\n\n{}",
                words(300)
            ),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(s.body.matches("rounds.").count(), 1, "{}", s.body);
        assert_eq!(headings(&s.sections), vec!["## Billing"]);
        assert_eq!((s.sections[0].start_line, s.sections[0].end_line), (7, 14));
        assert_eq!(
            s.sections[0].anchors,
            vec!["sym:Billing", "sym:Billing::charge"]
        );
        assert!(s.dropped_sections.is_empty());

        // When the outer section is too large, the inner one can fit alone.
        let spec = spec.replace(
            "is the account.",
            &format!("is the account. {}", words(300)),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 230);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(headings(&s.sections), vec!["### Charging"]);
        assert_eq!(headings(&s.dropped_sections), vec!["## Billing"]);
    }

    /// A doc that the agent gets for another reason, such as a selected
    /// change, has no part about the file, so a cut would be a guess.
    #[test]
    fn a_doc_that_does_not_anchor_the_file_is_not_sliced() {
        let delta = doc(
            "add-mfa/spec",
            "spec",
            "status: proposed\n",
            &format!(
                "## Constraints\n\nCodes expire.\n\n## Background\n\n{}",
                words(300)
            ),
        );
        let docs = [("openspec/changes/add-mfa/spec.md", delta.as_str())];
        let ctx = compile_change(&docs, "openspec/changes/add-mfa", 230);
        assert!(ctx.slices.is_empty(), "{:?}", ids(&ctx));
        assert_eq!(omitted_ids(&ctx), vec!["add-mfa/spec"]);
        assert!(ctx.omitted[0].sections.is_empty());
    }

    /// A slice and the anchor's `section` read the same headings, so a `#`
    /// line in a code block can't cut a section short.
    #[test]
    fn sections_follow_the_parsers_heading_rules() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Charging\n\n[[sym:Billing::charge]] rounds.\n\n```text\n## Not a heading\n```\n\n~~~\n# Nor this\n~~~\n\n#hashtag isn't one either.\n\n[[file:src/billing.rs]] still charging.\n\n## Background\n\n{}",
                words(300)
            ),
        );
        let parsed = parse_document_str(Path::new("docs/pay.md"), &spec).unwrap();
        let file = parsed
            .anchors
            .iter()
            .find(|a| a.kind == AnchorKind::File)
            .unwrap();
        assert_eq!(file.section.as_deref(), Some("## Charging"));
        let ctx = compile(&[("docs/pay.md", &spec)], 270);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(headings(&s.sections), vec!["## Charging"]);
        assert_eq!(
            s.sections[0].anchors,
            vec!["sym:Billing::charge", "file:src/billing.rs"]
        );
        assert!(s.body.contains("## Not a heading") && s.body.ends_with("still charging.\n\n"));
    }

    /// The sections with the most anchors to the file say the most about it.
    #[test]
    fn when_not_every_anchoring_section_fits_the_most_anchored_come_first() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## A\n\n[[sym:Billing]] {w}\n\n## B\n\n[[sym:Billing::charge]] [[file:src/billing.rs]] {w}\n\n## C\n\n[[sym:Billing]] [[sym:Billing::charge]] [[file:src/billing.rs]] {w}\n\n## Background\n\n{}",
                words(400),
                w = words(100)
            ),
        );
        let ctx = smallest(&[("docs/pay.md", &spec)], |ctx| {
            ctx.slices.first().is_some_and(|s| s.sections.len() == 2)
        });
        let s = slice(&ctx, "spec/pay");
        assert_eq!(headings(&s.sections), vec!["## B", "## C"]);
        assert_eq!(headings(&s.dropped_sections), vec!["## A"]);

        // An outer section counts the anchors in its subsections.
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## B\n\n[[sym:Billing]] {w}\n\n## A\n\n[[sym:Billing::charge]] {w}\n\n### A1\n\n[[file:src/billing.rs]] rounds.\n\n## Background\n\n{}",
                words(400),
                w = words(100)
            ),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 270);
        let s = slice(&ctx, "spec/pay");
        assert_eq!(headings(&s.sections), vec!["## A"]);
        assert_eq!(headings(&s.dropped_sections), vec!["## B"]);
    }

    /// The agent learns which lines to read, so it doesn't have to read the
    /// whole doc to find them.
    #[test]
    fn a_doc_with_no_section_that_fits_stays_omitted_with_its_sections_listed() {
        let spec = doc(
            "spec/pay",
            "spec",
            "",
            &format!(
                "## Charging\n\n[[sym:Billing::charge]] {w}\n\n### Detail\n\n[[file:src/billing.rs]] {w}\n\n## Constraints\n\n{w}\n\n## Background\n\n{}",
                words(300),
                w = words(100)
            ),
        );
        let ctx = compile(&[("docs/pay.md", &spec)], 150);
        assert!(ctx.slices.is_empty());
        let o = &ctx.omitted[0];
        assert!(
            o.reason.ends_with("; over the token budget"),
            "{}",
            o.reason
        );
        // In the doc's order, which is the order to read them in. The
        // subsection is in its section's lines.
        assert_eq!(headings(&o.sections), vec!["## Charging", "## Constraints"]);
        let lines: Vec<(usize, usize, bool)> = (o.sections.iter())
            .map(|s| (s.start_line, s.end_line, s.rules))
            .collect();
        assert_eq!(lines, vec![(7, 14, false), (15, 18, true)]);
    }

    /// The budget is what the agent pays for the file. A slice that didn't
    /// count would let the bundle grow past it.
    #[test]
    fn slice_tokens_count_against_the_budget() {
        let now = doc(
            "spec/z-now",
            "spec",
            "",
            &format!(
                "## Background\n\n{}\n\n## Charging\n\n[[sym:Billing::charge]] rounds.",
                words(300)
            ),
        );
        let next = doc(
            "spec/a-next",
            "spec",
            "status: proposed\n",
            &format!("[[sym:Billing::charge]] {}", words(150)),
        );
        let docs = [("docs/now.md", now.as_str()), ("docs/next.md", &next)];
        let both = smallest(&docs, |ctx| holds(ctx, "spec/a-next"));
        assert!(slice(&both, "spec/z-now").partial);
        let ctx = compile(&docs, both.token_budget - 1);
        assert_eq!(ids(&ctx), vec!["spec/z-now"]);
        assert_eq!(omitted_ids(&ctx), vec!["spec/a-next"]);
        assert!(ctx.tokens_used <= ctx.token_budget);
        assert_eq!(ctx.tokens_used, ctx.markdown().len() / 4);
    }

    // Path links, Step 1 of `docs/specs/v0.3.x-doc-links-and-search.md`.

    const LINKED: &str = "[[links]]\ndoc = \"docs/pay.md\"\ncode = [\"src/billing.rs\"]\n";

    fn compile_linked(docs: &[(&str, &str)], links: &str, budget: usize) -> CompiledContext {
        let syms = SymbolIndex::from_sources(&[("src/billing.rs", CODE)]).unwrap();
        graph(docs)
            .with_links(Links::parse(links).unwrap())
            .compile_context(
                Path::new("/nonexistent"),
                &["src/billing.rs".to_string()],
                &syms,
                &PlyConfig::default(),
                Some(budget),
                None,
            )
    }

    /// A doc with no anchor, with a short rule section and a long one that
    /// states no rule.
    fn unanchored_spec() -> String {
        let body = format!(
            "## Purpose\n\n{}\n\n## Constraints\n\nCharge once.\n\n### Detail\n\nRound down.\n\n## Background\n\n{}",
            words(40),
            words(600)
        );
        doc("spec/pay", "spec", "", &body)
    }

    /// A link says that a doc is about a file, and not which part of it is.
    /// A slice of such a doc would be a guess that the bundle presents as a
    /// link, so the agent gets the doc's sections to choose from instead.
    /// The outline is paid for like any other text: a broad link over
    /// hundreds of specs would otherwise fill the bundle with headings.
    #[test]
    fn a_mapped_doc_with_no_known_section_is_omitted_with_its_outline() {
        let spec = unanchored_spec();
        let docs = [("docs/pay.md", spec.as_str())];
        assert!(!slice(&compile_linked(&docs, LINKED, 6000), "spec/pay").partial);

        // `## Constraints` is a rule section that fits, and it still isn't
        // delivered: no line says that it's about the file.
        let ctx = compile_linked(&docs, LINKED, 400);
        assert!(ctx.slices.is_empty(), "{:?}", ids(&ctx));
        let o = &ctx.omitted[0];
        assert_eq!(
            o.reason,
            "mapped to `src/billing.rs`; no section is known for these files"
        );
        assert!(o.sections.is_empty(), "{:?}", o.sections);
        let outline: Vec<(&str, usize, usize, bool)> = (o.outline.iter())
            .map(|s| {
                (
                    s.heading.as_deref().unwrap(),
                    s.start_line,
                    s.end_line,
                    s.rules,
                )
            })
            .collect();
        assert_eq!(
            outline,
            [
                ("## Purpose", 7, 10, false),
                ("## Constraints", 11, 18, true),
                ("### Detail", 15, 18, false),
                ("## Background", 19, 21, false),
            ]
        );
        // The size of a section is its text with its heading line.
        assert_eq!(o.outline[3].approx_tokens, 603);
        let text = ctx.markdown();
        assert!(
            text.contains("no section is known for these files. Its sections:\n  - `## Purpose`, lines 7-10, about 4"),
            "{text}"
        );

        // Whole or not at all, and never over the budget.
        let mut with_outline = 0;
        let mut without = 0;
        for budget in 1..400 {
            let ctx = compile_linked(&docs, LINKED, budget);
            let o = &ctx.omitted[0];
            assert_eq!(ctx.tokens_used, ctx.markdown().len() / 4, "{budget}");
            if o.outline.is_empty() {
                without += 1;
                assert!(
                    o.reason.ends_with(", and its outline doesn't fit"),
                    "{}",
                    o.reason
                );
            } else {
                with_outline += 1;
                assert_eq!(o.outline.len(), 4, "{budget}");
                assert!(ctx.tokens_used <= budget, "{budget}: {}", ctx.tokens_used);
            }
        }
        assert!(with_outline > 0 && without > 0, "{with_outline} {without}");

        // A doc that is never cut gets no outline, because an agent that
        // reads part of a rule doc can miss the rule.
        let inv = doc("inv/pay", "invariant", "authority: advisory\n", &words(600));
        let ctx = compile_linked(&[("docs/pay.md", &inv)], LINKED, 400);
        assert!(ctx.omitted[0].outline.is_empty());
        assert!(ctx.omitted[0].reason.ends_with("; over the token budget"));
    }

    /// The entry's author says which section is about the file, so that
    /// section is delivered as an anchor's section is, after the doc's rules.
    /// A heading that the doc has twice names no one section, and the title
    /// names every section. In both cases the link is about the whole doc.
    #[test]
    fn a_link_that_names_a_section_delivers_that_section() {
        let spec = unanchored_spec();
        let docs = [("docs/pay.md", spec.as_str())];
        let entry = |section: &str| format!("{LINKED}section = \"{section}\"\n");

        let ctx = compile_linked(&docs, &entry("## Purpose"), 400);
        let s = slice(&ctx, "spec/pay");
        assert!(s.partial);
        assert_eq!(headings(&s.sections), vec!["## Purpose", "## Constraints"]);
        assert!(!s.body.contains("## Background"), "{}", s.body);
        assert!(ctx.omitted.is_empty());

        // The section that states the rules is one section, listed once.
        let ctx = compile_linked(&docs, &entry("## Constraints"), 400);
        assert_eq!(
            headings(&slice(&ctx, "spec/pay").sections),
            vec!["## Constraints"]
        );

        let twice = doc(
            "spec/pay",
            "spec",
            "",
            &format!("## A\n\none\n\n## A\n\n{}", words(600)),
        );
        let ctx = compile_linked(&[("docs/pay.md", &twice)], &entry("## A"), 400);
        assert!(ctx.slices.is_empty());
        assert_eq!(headings(&ctx.omitted[0].outline), vec!["## A", "## A"]);

        // The title's section is the whole doc. An entry that names it says
        // no more than one without `section`, and the agent gets no less.
        let ctx = compile_linked(&docs, &entry("# spec/pay"), 400);
        assert!(ctx.slices.is_empty(), "{:?}", ids(&ctx));
        assert_eq!(
            ctx.omitted[0].reason,
            "mapped to `src/billing.rs`; no section is known for these files"
        );
        assert_eq!(ctx.omitted[0].outline.len(), 4);
    }

    /// An anchor names a symbol or a file, and a link can name a whole
    /// folder, so the anchored doc is the better use of the budget. Between
    /// two links, the one that spells out more of the path is the one whose
    /// author meant this file. Without the rule, the kind's weight and then
    /// the ID decide, which puts the broad spec first here.
    #[test]
    fn an_anchor_ranks_ahead_of_a_link_and_a_narrow_link_ahead_of_a_broad_one() {
        let anchored = doc("doc/z-anchored", "doc", "", "[[sym:Billing::charge]]");
        let narrow = doc("doc/y-narrow", "doc", "", "Narrow.");
        let broad = doc("spec/a-broad", "spec", "", "Broad.");
        let wider = doc("spec/b-wider", "spec", "", "Wider.");
        let links = "[[links]]\ndoc = \"docs/narrow.md\"\ncode = [\"src/billing.rs\"]\n\
                     [[links]]\ndoc = \"docs/broad.md\"\ncode = [\"src/**\"]\n\
                     [[links]]\ndoc = \"docs/wider.md\"\ncode = [\"**/*.rs\", \"lib/**\"]\n";
        let ctx = compile_linked(
            &[
                ("docs/anchored.md", &anchored),
                ("docs/narrow.md", &narrow),
                ("docs/broad.md", &broad),
                ("docs/wider.md", &wider),
            ],
            links,
            6000,
        );
        assert_eq!(
            ids(&ctx),
            vec![
                "doc/z-anchored",
                "doc/y-narrow",
                "spec/a-broad",
                "spec/b-wider"
            ]
        );
        // Only the path that matches the target is a reason.
        assert_eq!(slice(&ctx, "spec/b-wider").reason, "mapped to `**/*.rs`");
        // A doc with both is anchored, and says both.
        let both = compile_linked(&[("docs/pay.md", &anchored)], LINKED, 6000);
        assert_eq!(
            both.slices[0].reason,
            "anchors `Billing::charge`, mapped to `src/billing.rs`"
        );
    }

    /// A person declared that the rule governs the file, so the budget
    /// doesn't drop it, as it doesn't drop a rule that anchors the file.
    /// Without the link, nothing ties this doc to the file and it isn't in
    /// the bundle at all. The link doesn't make the doc binding: an advisory
    /// doc that doesn't fit is left out.
    #[test]
    fn a_binding_doc_that_a_link_names_is_required_over_the_budget() {
        let rule = doc("spec/pay", "spec", "authority: binding\n", &words(300));
        let docs = [("docs/pay.md", rule.as_str())];
        let ctx = compile_linked(&docs, LINKED, 10);
        assert_eq!(ids(&ctx), vec!["spec/pay"]);
        assert!(ctx.over_budget && !ctx.slices[0].partial);
        assert!(!ctx.slices[0].editable_by_agent);
        assert!(compile(&docs, 10).slices.is_empty());

        let advisory = doc("spec/pay", "spec", "", &words(300));
        let ctx = compile_linked(&[("docs/pay.md", &advisory)], LINKED, 10);
        assert!(ctx.slices.is_empty());
        assert_eq!(ctx.omitted[0].authority, Authority::Advisory);
    }
}
