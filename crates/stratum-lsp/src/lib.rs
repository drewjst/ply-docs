use serde::{Deserialize, Serialize};
use stratum_core::{DocKind, KnowledgeGraph};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolHoverCard {
    pub symbol: String,
    pub bound_docs: Vec<BoundDocSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BoundDocSummary {
    pub id: String,
    pub title: String,
    pub kind: DocKind,
    pub path: String,
}

/// Computes the bidirectional hover card shown over a code symbol in VS Code, Zed, or Neovim.
pub fn hover_for_symbol(kg: &KnowledgeGraph, symbol: &str) -> SymbolHoverCard {
    let mut bound_docs: Vec<BoundDocSummary> = kg
        .docs
        .values()
        .filter(|doc| {
            !doc.status.is_inactive()
                && doc
                    .anchors
                    .iter()
                    .any(|a| a.target == symbol || a.target.ends_with(&format!("::{symbol}")))
        })
        .map(|doc| BoundDocSummary {
            id: doc.id.clone(),
            title: doc.title.clone(),
            kind: doc.kind,
            path: doc.path.to_string_lossy().to_string(),
        })
        .collect();

    bound_docs.sort_by_key(|a| std::cmp::Reverse(a.kind.rank_weight()));

    SymbolHoverCard {
        symbol: symbol.to_string(),
        bound_docs,
    }
}
