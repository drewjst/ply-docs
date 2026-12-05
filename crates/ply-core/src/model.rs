use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocKind {
    Invariant,
    Contract,
    Spec,
    Adr,
    Runbook,
    View,
    Scratch,
    Doc,
}

impl DocKind {
    pub fn default_authority(self) -> Authority {
        match self {
            DocKind::Invariant | DocKind::Contract => Authority::Binding,
            DocKind::Spec | DocKind::Runbook | DocKind::Doc => Authority::Advisory,
            DocKind::Adr => Authority::Historical,
            DocKind::View | DocKind::Scratch => Authority::Ephemeral,
        }
    }

    /// Priority weight used by the context compiler when ranking docs within a token budget.
    pub fn rank_weight(self) -> u32 {
        match self {
            DocKind::Invariant => 100,
            DocKind::Contract => 95,
            DocKind::Spec => 75,
            DocKind::Adr => 60,
            DocKind::Runbook => 45,
            DocKind::Doc => 30,
            DocKind::View => 20,
            DocKind::Scratch => 5,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DocKind::Invariant => "invariant",
            DocKind::Contract => "contract",
            DocKind::Spec => "spec",
            DocKind::Adr => "adr",
            DocKind::Runbook => "runbook",
            DocKind::View => "view",
            DocKind::Scratch => "scratch",
            DocKind::Doc => "doc",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Authority {
    Binding,
    Advisory,
    Historical,
    Ephemeral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DocStatus {
    Draft,
    Proposed,
    Accepted,
    Active,
    Approved,
    Implemented,
    Verified,
    Stale,
    Deprecated,
    Superseded,
}

impl DocStatus {
    pub fn is_inactive(self) -> bool {
        matches!(self, DocStatus::Superseded | DocStatus::Deprecated)
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DocFrontmatter {
    pub id: Option<String>,
    pub kind: Option<DocKind>,
    pub status: Option<DocStatus>,
    pub authority: Option<Authority>,
    #[serde(default)]
    pub owners: Vec<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub export: bool,
    pub version: Option<String>,
    #[serde(default)]
    pub anchors: Vec<String>,
    #[serde(default)]
    pub supersedes: Vec<String>,
    pub superseded_by: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AnchorKind {
    Sym,
    File,
    Route,
    Proto,
    Table,
    Test,
    Ext,
    Doc,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Anchor {
    pub kind: AnchorKind,
    pub target: String,
    pub raw: String,
    pub line: usize,
    pub section: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GraphQueryBlock {
    pub query: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Document {
    pub id: String,
    pub path: PathBuf,
    pub title: String,
    pub kind: DocKind,
    pub status: DocStatus,
    pub authority: Authority,
    pub owners: Vec<String>,
    pub tags: Vec<String>,
    pub export: bool,
    pub version: Option<String>,
    pub supersedes: Vec<String>,
    pub superseded_by: Option<String>,
    pub anchors: Vec<Anchor>,
    pub query_blocks: Vec<GraphQueryBlock>,
    pub body: String,
    pub content_hash: String,
    pub approx_tokens: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnchorsLock {
    pub version: u32,
    #[serde(default)]
    pub entries: BTreeMap<String, AnchorLockEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnchorLockEntry {
    pub doc_id: String,
    pub target: String,
    pub sig_hash: String,
    pub body_hash: String,
}
