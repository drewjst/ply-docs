//! The arguments of each tool. The defaults here are the ones that the
//! schemas in [`crate::advertised_tools`] state, and a test compares them.
//!
//! A property that no tool has is an error, not ignored: a misspelled
//! `min_severity` would otherwise return every item and look like an answer
//! to the question that the caller asked.

use ply_core::query::{Page, DEFAULT_LIMIT};
use ply_core::{FailOn, Severity};
use serde::{Deserialize, Serialize};

/// The most items that one call returns.
pub(crate) const MAX_LIMIT: usize = 1000;

fn yes() -> bool {
    true
}

fn default_limit() -> usize {
    DEFAULT_LIMIT
}

/// How `ply_context` prints the bundle.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum BundleFormat {
    /// What `ply context` prints.
    #[default]
    Markdown,
    /// What `ply context --json` prints.
    Json,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum SeverityArg {
    Error,
    Warning,
    Note,
}

impl From<SeverityArg> for Severity {
    fn from(value: SeverityArg) -> Self {
        match value {
            SeverityArg::Error => Self::Error,
            SeverityArg::Warning => Self::Warning,
            SeverityArg::Note => Self::Note,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum FailOnArg {
    #[default]
    None,
    Errors,
    Binding,
    Strict,
}

impl From<FailOnArg> for FailOn {
    fn from(value: FailOnArg) -> Self {
        match value {
            FailOnArg::None => Self::None,
            FailOnArg::Errors => Self::Errors,
            FailOnArg::Binding => Self::Binding,
            FailOnArg::Strict => Self::Strict,
        }
    }
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ContextArgs {
    pub paths: Vec<String>,
    #[serde(default)]
    pub token_budget: Option<usize>,
    #[serde(default)]
    pub change: Option<String>,
    #[serde(default)]
    pub exclude_doc_hashes: Vec<String>,
    #[serde(default)]
    pub format: BundleFormat,
    #[serde(default)]
    pub root: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct CheckArgs {
    #[serde(default)]
    pub strict: bool,
    #[serde(default = "yes")]
    pub collapsed: bool,
    #[serde(default)]
    pub min_severity: Option<SeverityArg>,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub root: Option<String>,
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DiffArgs {
    pub base: String,
    #[serde(default)]
    pub fail_on: FailOnArg,
    #[serde(default)]
    pub include_evidence: bool,
    #[serde(default)]
    pub min_severity: Option<SeverityArg>,
    #[serde(default = "default_limit")]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
    #[serde(default)]
    pub root: Option<String>,
}

fn search_limit() -> usize {
    ply_core::search::DEFAULT_LIMIT
}

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchArgs {
    pub root: Option<String>,
    pub path: Option<String>,
    pub change: Option<String>,
    pub query: String,
    #[serde(default)]
    pub kinds: Vec<ply_core::DocKind>,
    #[serde(default)]
    pub authorities: Vec<ply_core::Authority>,
    #[serde(default)]
    pub include_inactive: bool,
    #[serde(default = "search_limit")]
    pub limit: usize,
    #[serde(default)]
    pub offset: usize,
}

/// The page that `limit` and `offset` name.
///
/// # Errors
///
/// A `limit` of 0 would return nothing and look like a clean result, and one
/// above [`MAX_LIMIT`] would undo the bound on a response's size.
pub(crate) fn page(limit: usize, offset: usize) -> Result<Page, String> {
    if (1..=MAX_LIMIT).contains(&limit) {
        Ok(Page { offset, limit })
    } else {
        Err(format!(
            "`limit` must be from 1 to {MAX_LIMIT}, and it is {limit}; use `offset` to read further"
        ))
    }
}
