use std::collections::{HashMap, HashSet, VecDeque};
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

use crate::config::PlyConfig;
use crate::lock::{anchor_key, resolve_anchor, resolved_evidence};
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSlice {
    pub doc_id: String,
    pub path: String,
    pub title: String,
    pub kind: DocKind,
    pub authority: crate::model::Authority,
    pub editable_by_agent: bool,
    /// How the doc's claims are backed: by a test, by code anchors, or by prose alone.
    pub evidence: Evidence,
    pub reason: String,
    pub approx_tokens: usize,
    pub body: String,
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
    pub authority: Authority,
    pub approx_tokens: usize,
    pub reason: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledContext {
    pub target_paths: Vec<String>,
    pub token_budget: usize,
    pub tokens_used: usize,
    /// True when binding docs that govern the target files exceed the budget on their own.
    pub over_budget: bool,
    pub naive_repo_doc_tokens: usize,
    /// Docs that are superseded, deprecated, or archived.
    pub pruned_inactive_docs: usize,
    /// Active docs that `exclude_kinds` left out. None of them is binding.
    pub excluded_docs: usize,
    pub slices: Vec<ContextSlice>,
    pub omitted: Vec<OmittedDoc>,
}

pub struct KnowledgeGraph {
    pub graph: DiGraph<GraphNode, GraphEdge>,
    pub docs: HashMap<String, Document>,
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
    /// itself into a check, a context bundle, or a published `ply build`.
    pub fn build_from_repo(repo_root: &Path, cfg: &PlyConfig) -> Result<Self> {
        let rules = cfg.sources.doc_rules(repo_root);
        let docs = doc_files(repo_root, &cfg.doc_roots(repo_root))?
            .iter()
            .map(|path| parse_document_with(repo_root, path, &rules))
            .collect::<Result<Vec<_>>>()?;

        Self::from_documents(docs)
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

    /// Compiles an authority-ranked, token-budgeted context bundle for agents editing `target_paths`.
    ///
    /// A binding doc that anchors code in the target files is always included,
    /// even when it exceeds the budget. Every other relevant doc that does not
    /// fit is listed in `omitted` instead of being dropped silently.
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
    ) -> CompiledContext {
        let budget = budget_override.unwrap_or(cfg.agent.default_token_budget);
        let naive_repo_doc_tokens: usize = self.docs.values().map(|d| d.approx_tokens).sum();
        let target_symbols: HashSet<&str> = syms
            .symbols_in_paths(target_paths)
            .into_iter()
            .map(|s| s.fqn.as_str())
            .collect();

        struct Candidate<'a> {
            doc: &'a Document,
            score: u32,
            reason: String,
            required: bool,
            always: bool,
        }

        let inactive_docs = self.effective_inactive_docs();

        let mut pruned_inactive_docs = 0usize;
        let mut excluded_docs = 0usize;
        let mut omitted = Vec::new();
        let mut candidates: Vec<Candidate> = Vec::new();

        for doc in self.sorted_docs() {
            if inactive_docs.contains(doc.id.as_str()) {
                pruned_inactive_docs += 1;
                continue;
            }
            if !doc.is_binding()
                && cfg
                    .agent
                    .exclude_kinds
                    .iter()
                    .any(|k| k.eq_ignore_ascii_case(doc.kind.as_str()))
            {
                excluded_docs += 1;
                continue;
            }

            let mut score = 0u32;
            let mut reasons = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();

            // Anchors into the target files are the strongest relevance signal.
            for anchor in &doc.anchors {
                let key = anchor_key(anchor).unwrap_or_else(|| anchor.raw.clone());
                if !seen.insert(key) {
                    continue;
                }
                match anchor.kind {
                    AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
                        if let Resolution::Unique(sym) = resolve_anchor(syms, anchor) {
                            if target_symbols.contains(sym.fqn.as_str()) {
                                score += 200;
                                reasons.push(format!("anchors `{}`", anchor.target));
                            }
                        }
                    }
                    AnchorKind::File
                        if target_paths.iter().any(|p| {
                            path_matches(Path::new(&anchor.target), p)
                                || path_matches(Path::new(p), &anchor.target)
                        }) =>
                    {
                        score += 180;
                        reasons.push(format!("anchors file `{}`", anchor.target));
                    }
                    _ => {}
                }
            }
            let direct = score > 0;

            let always_include = cfg
                .agent
                .always_include_kinds
                .iter()
                .any(|k| k.eq_ignore_ascii_case(doc.kind.as_str()));

            if always_include {
                score += doc.kind.rank_weight();
                if reasons.is_empty() {
                    reasons.push(format!("repo-wide {}", doc.kind.as_str()));
                }
            } else if direct {
                score += doc.kind.rank_weight();
            }

            if score > 0 {
                candidates.push(Candidate {
                    doc,
                    score,
                    reason: reasons.join(", "),
                    required: direct && doc.is_binding(),
                    always: always_include,
                });
            } else if doc.is_binding() && matches!(doc.kind, DocKind::Invariant | DocKind::Contract)
            {
                let reason = format!(
                    "repo-wide {}; left out by `always_include_kinds`",
                    doc.kind.as_str()
                );
                omitted.push(omitted_doc(doc, reason));
            }
        }

        // Required docs first, then the kinds that `always_include_kinds`
        // names (invariants and contracts by default), then by relevance;
        // ties break on doc ID. Authority comes before relevance, so a long
        // advisory spec can't take the budget that a short invariant needs.
        candidates.sort_by(|a, b| {
            b.required
                .cmp(&a.required)
                .then(b.always.cmp(&a.always))
                .then(b.score.cmp(&a.score))
                .then_with(|| a.doc.id.cmp(&b.doc.id))
        });

        let mut slices = Vec::new();
        let mut tokens_used = 0usize;

        for candidate in candidates {
            let doc = candidate.doc;
            if !candidate.required && tokens_used + doc.approx_tokens > budget {
                let reason = format!("{}; over the token budget", candidate.reason);
                omitted.push(omitted_doc(doc, reason));
                continue;
            }
            tokens_used += doc.approx_tokens;
            let editable_by_agent =
                !matches!(doc.kind, DocKind::Invariant | DocKind::Contract) && !doc.is_binding();
            slices.push(ContextSlice {
                doc_id: doc.id.clone(),
                path: doc.path.to_string_lossy().to_string(),
                title: doc.title.clone(),
                kind: doc.kind,
                authority: doc.authority,
                editable_by_agent,
                evidence: resolved_evidence(repo_root, doc, syms),
                reason: candidate.reason,
                approx_tokens: doc.approx_tokens,
                body: doc.body.clone(),
            });
        }

        CompiledContext {
            target_paths: target_paths.to_vec(),
            token_budget: budget,
            tokens_used,
            over_budget: tokens_used > budget,
            naive_repo_doc_tokens,
            pruned_inactive_docs,
            excluded_docs,
            slices,
            omitted,
        }
    }
}

fn omitted_doc(doc: &Document, reason: String) -> OmittedDoc {
    OmittedDoc {
        doc_id: doc.id.clone(),
        path: doc.path.to_string_lossy().to_string(),
        title: doc.title.clone(),
        kind: doc.kind,
        authority: doc.authority,
        approx_tokens: doc.approx_tokens,
        reason,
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
        )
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
        let tokens = parse_document_str(Path::new("docs/a.md"), &spec)
            .unwrap()
            .approx_tokens;
        let ctx = compile(&[("docs/a.md", &spec)], tokens);
        assert_eq!(ids(&ctx), vec!["spec/a"]);
        assert_eq!(ctx.tokens_used, tokens);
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
            100,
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
        let ctx = compile(&docs, 200);
        assert_eq!(ids(&ctx), vec!["inv/wide", "contract/api", "spec/small"]);
        let omitted: Vec<&str> = ctx.omitted.iter().map(|o| o.doc_id.as_str()).collect();
        assert_eq!(omitted, vec!["spec/big"]);
        assert!(!ctx.over_budget);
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
        );
        assert!(ctx.slices.is_empty());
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
}
