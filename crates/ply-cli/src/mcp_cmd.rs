//! `ply mcp`: the read-only MCP server on standard input and output, and
//! `ply mcp --manifest`.

use std::io::{self, ErrorKind};
use std::path::Path;
use std::process::ExitCode;

use anyhow::{Context, Result};
use ply_core::query::{check, CheckOutput, DiffOutput};
use ply_core::search::{Search, SearchOutput};
use ply_core::{CompiledContext, FailOn};
use ply_mcp::Queries;

/// Answers each tool with the function behind the command of the same name,
/// so that `ply_check` and `ply check --json` can't disagree.
struct Commands;

impl Queries for Commands {
    fn context(
        &self,
        root: &Path,
        paths: &[String],
        budget: Option<usize>,
        change: Option<&str>,
    ) -> Result<CompiledContext> {
        super::compiled_context(root, paths, budget, change)
    }

    fn search(
        &self,
        root: &Path,
        query: &Search,
        path: Option<&str>,
        change: Option<&str>,
    ) -> Result<SearchOutput> {
        super::search_cmd::search(root, query, path, change)
    }

    fn check(&self, root: &Path, strict: bool) -> Result<CheckOutput> {
        Ok(CheckOutput::new(check(root)?.report, strict))
    }

    fn diff(
        &self,
        root: &Path,
        base: &str,
        fail_on: FailOn,
        include_evidence: bool,
    ) -> Result<DiffOutput> {
        let (_, _, report) = super::build_diff_report_with_syms(root, base, include_evidence)?;
        Ok(DiffOutput::new(report, fail_on))
    }
}

/// Serves the tools for the repository at `root` until the client closes
/// standard input, or prints the tools and returns when `manifest` is set.
pub fn cmd_mcp(root: &Path, manifest: bool) -> Result<ExitCode> {
    if manifest {
        let tools = ply_mcp::advertised_tools();
        println!("{}", serde_json::to_string_pretty(&tools)?);
        return Ok(ExitCode::SUCCESS);
    }
    // Standard output carries the protocol and nothing else. The queries
    // write their notes to standard error.
    match ply_mcp::serve(root, &Commands, io::stdin().lock(), io::stdout().lock()) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        // The client went away, which is how a session ends.
        Err(err) if err.kind() == ErrorKind::BrokenPipe => Ok(ExitCode::SUCCESS),
        Err(err) => Err(err).context("the MCP server stopped"),
    }
}
