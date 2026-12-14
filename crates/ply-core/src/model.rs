use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::sources::Preset;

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
    /// Shipped and kept for history, such as an archived OpenSpec change.
    Archived,
}

impl DocStatus {
    pub fn is_inactive(self) -> bool {
        matches!(
            self,
            DocStatus::Superseded | DocStatus::Deprecated | DocStatus::Archived
        )
    }

    /// True when the doc says what holds now. A draft or a proposal says what
    /// might hold later, and a stale doc what held before. Both are live, so
    /// agents still see them, after the current docs.
    pub fn is_current(self) -> bool {
        match self {
            DocStatus::Accepted
            | DocStatus::Active
            | DocStatus::Approved
            | DocStatus::Implemented
            | DocStatus::Verified => true,
            DocStatus::Draft
            | DocStatus::Proposed
            | DocStatus::Stale
            | DocStatus::Deprecated
            | DocStatus::Superseded
            | DocStatus::Archived => false,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            DocStatus::Draft => "draft",
            DocStatus::Proposed => "proposed",
            DocStatus::Accepted => "accepted",
            DocStatus::Active => "active",
            DocStatus::Approved => "approved",
            DocStatus::Implemented => "implemented",
            DocStatus::Verified => "verified",
            DocStatus::Stale => "stale",
            DocStatus::Deprecated => "deprecated",
            DocStatus::Superseded => "superseded",
            DocStatus::Archived => "archived",
        }
    }

    /// The status as a reader sees it. A reader who doesn't know Ply's
    /// statuses can't tell that `proposed` isn't a rule, so the label says so.
    pub fn label(self) -> String {
        let status = self.as_str();
        if self.is_current() {
            status.to_string()
        } else {
            format!("{status}, not in force")
        }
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

impl AnchorKind {
    /// True for the kinds that resolve to one symbol in the index, and whose
    /// lock record holds that symbol's hashes: `sym`, `test`, `proto`, and
    /// `table`.
    pub fn names_symbol(&self) -> bool {
        matches!(self, Self::Sym | Self::Test | Self::Proto | Self::Table)
    }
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
    /// Number of lines preceding `body` (YAML frontmatter lines), used to map
    /// file-relative anchor line numbers back to `body`.
    #[serde(default)]
    pub body_line_offset: usize,
    pub content_hash: String,
    pub approx_tokens: usize,
    /// False when a `lock = false` path rule matched the doc and the doc is not
    /// binding: its anchors are resolved, and no lock record is written for them.
    #[serde(default = "locked_by_default")]
    pub locked: bool,
    /// The glob of the path rule that matched the doc, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rule: Option<String>,
    /// True when the path rule set `status`, and not the frontmatter.
    #[serde(skip)]
    pub status_from_rule: bool,
    /// The inactive status that the path rule sets and that Ply didn't apply,
    /// because the doc is binding. `ply check` explains it in a note.
    #[serde(skip)]
    pub refused_status: Option<DocStatus>,
    /// The preset whose folder holds the doc, if any. With `authority`, it
    /// decides which brackets in the body are the tool's own syntax and not
    /// anchors.
    #[serde(skip)]
    pub preset: Option<Preset>,
    /// Why Ply read none of the doc's frontmatter, for a doc in a preset's
    /// folder whose frontmatter isn't Ply's. `ply check` explains it in a note.
    #[serde(skip)]
    pub unread_frontmatter: Option<String>,
}

fn locked_by_default() -> bool {
    true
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

    /// True when the document is superseded or deprecated and must be pruned from agent context.
    pub fn is_inactive(&self) -> bool {
        self.status.is_inactive() || self.superseded_by.is_some()
    }

    /// True when this doc has standing to retire another doc via `supersedes:`.
    ///
    /// Inactive docs, scratch/ephemeral docs, and unaccepted drafts or proposals
    /// cannot silently retire active docs through a one-way `supersedes:` link.
    pub fn can_supersede(&self) -> bool {
        !self.is_inactive()
            && self.kind != DocKind::Scratch
            && self.authority != Authority::Ephemeral
            && !matches!(self.status, DocStatus::Draft | DocStatus::Proposed)
    }
}
