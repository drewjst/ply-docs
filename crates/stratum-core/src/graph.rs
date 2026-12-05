use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use petgraph::graph::{DiGraph, NodeIndex};
use serde::{Deserialize, Serialize};
use walkdir::WalkDir;

use crate::config::StratumConfig;
use crate::model::{AnchorKind, DocKind, Document};
use crate::parser::parse_document;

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
    pub reason: String,
    pub approx_tokens: usize,
    pub body: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompiledContext {
    pub target_paths: Vec<String>,
    pub token_budget: usize,
    pub tokens_used: usize,
    pub naive_repo_doc_tokens: usize,
    pub pruned_inactive_docs: usize,
    pub slices: Vec<ContextSlice>,
}

pub struct KnowledgeGraph {
    pub graph: DiGraph<GraphNode, GraphEdge>,
    pub docs: HashMap<String, Document>,
    node_map: HashMap<String, NodeIndex>,
}

impl KnowledgeGraph {
    /// Walks configured documentation directories and compiles the in-memory knowledge graph.
    pub fn build_from_repo(repo_root: &Path, cfg: &StratumConfig) -> Result<Self> {
        let mut docs = HashMap::new();

        for doc_root in &cfg.project.docs {
            let abs_root = repo_root.join(doc_root);
            if !abs_root.exists() {
                continue;
            }
            for entry in WalkDir::new(&abs_root).into_iter().filter_map(Result::ok) {
                let path = entry.path();
                if path.is_file() && path.extension().and_then(|e| e.to_str()) == Some("md") {
                    let doc = parse_document(repo_root, path)?;
                    docs.insert(doc.id.clone(), doc);
                }
            }
        }

        let mut kg = Self {
            graph: DiGraph::new(),
            docs,
            node_map: HashMap::new(),
        };
        kg.wire_edges();
        Ok(kg)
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
        let docs_snapshot: Vec<Document> = self.docs.values().cloned().collect();
        for doc in docs_snapshot {
            let doc_idx = self.intern(format!("doc:{}", doc.id), GraphNode::Doc(doc.id.clone()));

            for sup in &doc.supersedes {
                let target_idx = self.intern(format!("doc:{sup}"), GraphNode::Doc(sup.clone()));
                self.graph
                    .add_edge(doc_idx, target_idx, GraphEdge::Supersedes);
            }

            for anchor in &doc.anchors {
                match anchor.kind {
                    AnchorKind::Sym => {
                        let sym_idx = self.intern(
                            format!("sym:{}", anchor.target),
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
    pub fn compile_context(
        &self,
        target_paths: &[String],
        symbols_in_targets: &HashSet<String>,
        cfg: &StratumConfig,
        budget_override: Option<usize>,
    ) -> CompiledContext {
        let budget = budget_override.unwrap_or(cfg.agent.default_token_budget);
        let naive_repo_doc_tokens: usize = self.docs.values().map(|d| d.approx_tokens).sum();

        let mut pruned_inactive_docs = 0usize;
        let mut candidates: Vec<(u32, String, &Document)> = Vec::new();

        for doc in self.docs.values() {
            if doc.status.is_inactive() || doc.superseded_by.is_some() {
                pruned_inactive_docs += 1;
                continue;
            }
            if cfg
                .agent
                .exclude_kinds
                .iter()
                .any(|k| k.eq_ignore_ascii_case(doc.kind.as_str()))
            {
                pruned_inactive_docs += 1;
                continue;
            }

            let mut score = 0u32;
            let mut reasons = Vec::new();

            // Direct symbol or file anchor matches get highest relevance.
            for anchor in &doc.anchors {
                match anchor.kind {
                    AnchorKind::Sym if symbols_in_targets.contains(&anchor.target) => {
                        score += 200;
                        reasons.push(format!("anchors symbol `{}`", anchor.target));
                    }
                    AnchorKind::File
                        if target_paths
                            .iter()
                            .any(|p| p.ends_with(&anchor.target) || anchor.target.ends_with(p)) =>
                    {
                        score += 180;
                        reasons.push(format!("anchors file `{}`", anchor.target));
                    }
                    _ => {}
                }
            }

            let always_include = cfg
                .agent
                .always_include_kinds
                .iter()
                .any(|k| k.eq_ignore_ascii_case(doc.kind.as_str()));

            if always_include {
                score += doc.kind.rank_weight();
                if reasons.is_empty() {
                    reasons.push(format!("repo-wide binding {}", doc.kind.as_str()));
                }
            } else if score > 0 {
                score += doc.kind.rank_weight();
            }

            if score > 0 {
                candidates.push((score, reasons.join(", "), doc));
            }
        }

        // Highest authority & relevance first; deterministic tie-breaker by doc ID.
        candidates.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.2.id.cmp(&b.2.id)));

        let mut slices = Vec::new();
        let mut tokens_used = 0usize;

        for (_score, reason, doc) in candidates {
            if tokens_used + doc.approx_tokens > budget && !slices.is_empty() {
                continue;
            }
            tokens_used += doc.approx_tokens;
            let editable_by_agent = !matches!(doc.kind, DocKind::Invariant | DocKind::Contract);
            slices.push(ContextSlice {
                doc_id: doc.id.clone(),
                path: doc.path.to_string_lossy().to_string(),
                title: doc.title.clone(),
                kind: doc.kind,
                authority: doc.authority,
                editable_by_agent,
                reason,
                approx_tokens: doc.approx_tokens,
                body: doc.body.clone(),
            });
        }

        CompiledContext {
            target_paths: target_paths.to_vec(),
            token_budget: budget,
            tokens_used,
            naive_repo_doc_tokens,
            pruned_inactive_docs,
            slices,
        }
    }
}
