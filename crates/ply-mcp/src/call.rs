//! One tool call: its arguments, the query that answers it, and the text of
//! the answer.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::Result;
use ply_core::query::{leave_out_seen, DocHash};
use ply_core::search::{Search, SearchOutput};
use ply_core::{CheckOutput, CheckView, CompiledContext, DiffOutput, DiffView, FailOn};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};

use crate::args::{page, BundleFormat, CheckArgs, ContextArgs, DiffArgs, SearchArgs};

/// The answers that the server gives. The program that runs the server
/// implements them with the code behind the command of the same name, so
/// that a tool and its command can't disagree.
///
/// Each method reads the repository at `root` anew. The server keeps nothing
/// between two calls, so an edit between them changes the second answer.
/// None of them writes inside the repository.
pub trait Queries {
    /// The bundle of `ply context --for <paths>`, with `--budget` and
    /// `--change` when they're given.
    ///
    /// # Errors
    ///
    /// The errors of the command, such as a path outside the repository.
    fn context(
        &self,
        root: &Path,
        paths: &[String],
        budget: Option<usize>,
        change: Option<&str>,
    ) -> Result<CompiledContext>;

    /// The sections printed by `ply search --json`.
    ///
    /// # Errors
    ///
    /// Return the command's errors, including invalid paths and filters.
    fn search(
        &self,
        root: &Path,
        query: &Search,
        path: Option<&str>,
        change: Option<&str>,
    ) -> Result<SearchOutput>;

    /// What `ply check --json` prints, under `--strict` when `strict` is set.
    ///
    /// # Errors
    ///
    /// The errors of the command, such as a lock that it can't read.
    fn check(&self, root: &Path, strict: bool) -> Result<CheckOutput>;

    /// What `ply diff <base> --json --fail-on <fail_on>` prints. Without
    /// `include_evidence`, the report's `evidence` is empty and isn't built.
    ///
    /// # Errors
    ///
    /// The errors of the command, such as a base that isn't a commit.
    fn diff(
        &self,
        root: &Path,
        base: &str,
        fail_on: FailOn,
        include_evidence: bool,
    ) -> Result<DiffOutput>;
}

/// A call whose tool exists and whose arguments are valid.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Call {
    Context(ContextArgs),
    Check(CheckArgs),
    Diff(DiffArgs),
    Search(SearchArgs),
}

/// What a tool answers: one or more blocks of text, and whether the call
/// failed. A check that finds drift didn't fail: it answered.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Answer {
    pub blocks: Vec<String>,
    pub is_error: bool,
}

impl Answer {
    pub(crate) fn error(text: impl Into<String>) -> Self {
        Self {
            blocks: vec![text.into()],
            is_error: true,
        }
    }

    fn text(text: String) -> Self {
        Self {
            blocks: vec![text],
            is_error: false,
        }
    }
}

fn arguments<T: DeserializeOwned>(
    tool: &str,
    mut arguments: Map<String, Value>,
) -> Result<T, String> {
    // Some clients send `null` for each optional argument that the model
    // left out. No argument takes `null` as a value, so it reads as an
    // argument that isn't there, and a required one is then missing.
    arguments.retain(|_, value| !value.is_null());
    serde_json::from_value(Value::Object(arguments))
        .map_err(|err| format!("Invalid arguments for tool {tool}: {err}"))
}

fn json(output: &impl Serialize) -> Answer {
    match serde_json::to_string(output) {
        Ok(text) => Answer::text(text),
        Err(err) => Answer::error(format!("the result can't be written as JSON: {err}")),
    }
}

/// The hashes of a bundle's docs, for the caller's next call.
fn hash_note(hashes: &[DocHash]) -> String {
    let mut note = "Hashes for `exclude_doc_hashes`. A later call that passes a hash gets that doc without its text.\n".to_string();
    for doc in hashes {
        let left_out = if doc.left_out { " (text left out)" } else { "" };
        let _ = writeln!(note, "- `{}`: {}{left_out}", doc.path, doc.hash);
    }
    note
}

impl Call {
    /// The call that `name` and `arguments` describe.
    ///
    /// # Errors
    ///
    /// `None` when no tool has the name. Otherwise the text that tells the
    /// model what is wrong with the arguments.
    pub(crate) fn parse(name: &str, args: Map<String, Value>) -> Option<Result<Self, String>> {
        Some(match name {
            "ply_context" => arguments(name, args).and_then(|args: ContextArgs| {
                if args.paths.is_empty() {
                    return Err(format!(
                        "Invalid arguments for tool {name}: `paths` must name at least one file"
                    ));
                }
                Ok(Self::Context(args))
            }),
            "ply_search" => arguments(name, args).map(Self::Search),
            "ply_check" => arguments(name, args).and_then(|args: CheckArgs| {
                page(args.limit, args.offset)?;
                Ok(Self::Check(args))
            }),
            "ply_diff" => arguments(name, args).and_then(|args: DiffArgs| {
                page(args.limit, args.offset)?;
                Ok(Self::Diff(args))
            }),
            _ => return None,
        })
    }

    /// The `root` argument, if the caller gave one.
    pub(crate) fn root(&self) -> Option<&str> {
        match self {
            Self::Context(args) => args.root.as_deref(),
            Self::Search(args) => args.root.as_deref(),
            Self::Check(args) => args.root.as_deref(),
            Self::Diff(args) => args.root.as_deref(),
        }
    }

    /// Answers the call for the repository at `root`.
    pub(crate) fn run(&self, queries: &impl Queries, root: &Path) -> Answer {
        let answer = match self {
            Self::Context(args) => queries
                .context(root, &args.paths, args.token_budget, args.change.as_deref())
                .map(|mut bundle| {
                    let hashes = leave_out_seen(&mut bundle, &args.exclude_doc_hashes);
                    let mut answer = match args.format {
                        BundleFormat::Markdown => Answer::text(bundle.markdown()),
                        BundleFormat::Json => json(&bundle),
                    };
                    if !hashes.is_empty() && !answer.is_error {
                        answer.blocks.push(hash_note(&hashes));
                    }
                    answer
                }),
            Self::Search(args) => queries
                .search(
                    root,
                    &Search {
                        query: args.query.clone(),
                        kinds: args.kinds.clone(),
                        authorities: args.authorities.clone(),
                        include_inactive: args.include_inactive,
                        limit: args.limit,
                        offset: args.offset,
                    },
                    args.path.as_deref(),
                    args.change.as_deref(),
                )
                .map(|result| json(&result)),
            Self::Check(args) => page(args.limit, args.offset)
                .map_err(anyhow::Error::msg)
                .and_then(|page| {
                    let view = CheckView {
                        collapsed: args.collapsed,
                        min_severity: args.min_severity.map(Into::into),
                        page,
                    };
                    Ok(json(&queries.check(root, args.strict)?.viewed(view)))
                }),
            Self::Diff(args) => page(args.limit, args.offset)
                .map_err(anyhow::Error::msg)
                .and_then(|page| {
                    let view = DiffView {
                        include_evidence: args.include_evidence,
                        min_severity: args.min_severity.map(Into::into),
                        page,
                    };
                    let output = queries.diff(
                        root,
                        &args.base,
                        args.fail_on.into(),
                        args.include_evidence,
                    )?;
                    Ok(json(&output.viewed(view)))
                }),
        };
        // The command prints the same text after `error:`.
        answer.unwrap_or_else(|err| Answer::error(format!("{err:#}")))
    }
}
