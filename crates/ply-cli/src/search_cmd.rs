//! Command line and terminal display for section search.
use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use clap::Args;
use ply_core::search::{Search, SearchOutput, DEFAULT_LIMIT};
use ply_core::{Authority, DocKind, PlyConfig};

#[derive(Args)]
pub(super) struct SearchCommand {
    /// Words to find, such as "session token".
    query: String,
    /// Keep this doc kind. Repeat to include more kinds.
    #[arg(long = "kind", value_parser = parse_kind)]
    kinds: Vec<DocKind>,
    /// Keep this authority. Repeat to include more authorities.
    #[arg(long = "authority", value_parser = parse_authority)]
    authorities: Vec<Authority>,
    /// Keep only docs with an anchor or mapping to this file or folder.
    #[arg(long = "for")]
    path: Option<String>,
    /// Rank drafts and proposals from this folder or doc first.
    #[arg(long, value_name = "PATH")]
    change: Option<String>,
    /// Also search archived, deprecated and superseded docs.
    #[arg(long)]
    include_inactive: bool,
    /// Most sections to show, from 1 to 1000.
    #[arg(long, default_value_t = DEFAULT_LIMIT)]
    limit: usize,
    /// Skip this many sections in the ranked results.
    #[arg(long, default_value_t = 0)]
    offset: usize,
    /// Emit machine-readable JSON.
    #[arg(long)]
    json: bool,
}

fn parse_kind(text: &str) -> Result<DocKind, serde_json::Error> {
    serde_json::from_value(text.into())
}

fn parse_authority(text: &str) -> Result<Authority, serde_json::Error> {
    serde_json::from_value(text.into())
}

pub(super) fn search(
    root: &Path,
    query: &Search,
    path: Option<&str>,
    change: Option<&str>,
) -> Result<SearchOutput> {
    let cfg = PlyConfig::load_or_default(root)?;
    let resolve =
        |flag, path: &str| super::target_paths(root, &cfg.project.code, flag, &[path.to_owned()]);
    let paths = path
        .map(|p| resolve("--for ", p))
        .transpose()?
        .unwrap_or_default();
    let change = change.map(|p| resolve("--change ", p)).transpose()?;
    query.run(root, &cfg, &paths, change.as_deref())
}

pub(super) fn cmd_search(root: &Path, args: SearchCommand) -> Result<ExitCode> {
    let query = Search {
        query: args.query,
        kinds: args.kinds,
        authorities: args.authorities,
        include_inactive: args.include_inactive,
        offset: args.offset,
        limit: args.limit,
    };
    let output = search(root, &query, args.path.as_deref(), args.change.as_deref())?;
    if args.json {
        println!("{}", serde_json::to_string_pretty(&output)?);
    } else {
        let docs = if output.searched_docs == 1 {
            "doc"
        } else {
            "docs"
        };
        let sections = if output.view.matched == 1 {
            "section"
        } else {
            "sections"
        };
        println!(
            "Search {:?} · {} of {} matching {sections} shown · {} {docs} searched, {} unlinked to code",
            output.query, output.view.returned, output.view.matched, output.searched_docs, output.unlinked_docs
        );
        for hit in &output.results {
            let status = if hit.inactive {
                format!("inactive (declared {})", hit.status.as_str())
            } else {
                hit.status.label()
            };
            println!(
                "\n{}:{}-{}  {}",
                hit.path,
                hit.start_line,
                hit.end_line,
                hit.heading.as_deref().unwrap_or("(lead)")
            );
            println!(
                "  {} · {} · {:?} · {:?} · progress {}",
                hit.kind.as_str(),
                status,
                hit.authority,
                hit.evidence,
                hit.progress
            );
            println!("  {}", ply_core::format_relevance(&hit.relevance));
            println!("  {}", hit.excerpt);
        }
        let next = output.view.offset + output.view.returned;
        if next < output.view.matched {
            println!("\nUse --offset {next} to read the next page.");
        }
    }
    Ok(ExitCode::SUCCESS)
}
