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

/// How strongly a doc's claims are tied to something Ply can check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Evidence {
    /// No code anchors. Nothing detects when the claim stops being true.
    Prose,
    /// Anchored to code. A change to the code prompts a review of the claim.
    Anchored,
    /// Anchored to at least one test. The test fails when the claim stops being true.
    Tested,
}

impl Document {
    pub fn is_binding(&self) -> bool {
        self.authority == Authority::Binding
    }

    /// The evidence tier that the doc declares through its anchors. `verify`
    /// reports separately whether those anchors resolve.
    pub fn evidence(&self) -> Evidence {
        if self.anchors.iter().any(|a| a.kind == AnchorKind::Test) {
            Evidence::Tested
        } else if self
            .anchors
            .iter()
            .any(|a| !matches!(a.kind, AnchorKind::Doc | AnchorKind::Ext))
        {
            Evidence::Anchored
        } else {
            Evidence::Prose
        }
    }
}
