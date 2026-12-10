//! `ply render` and `ply render --check`: write or verify generated views.

use std::path::Path;
use std::process::ExitCode;

use anyhow::Result;
use ply_ast::SymbolIndex;
use ply_core::render::{render_repo, write_rendered, Staleness, ViewContext};
use ply_core::{load_lock, KnowledgeGraph, PlyConfig};

pub fn cmd_render(root: &Path, check: bool) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let lock = load_lock(root)?;
    let cx = ViewContext::new(root, &cfg, &kg, &syms, &lock);
    let render = render_repo(&cx)?;

    let regions: usize = render.docs.iter().map(|d| d.regions).sum();
    for err in &render.errors {
        eprintln!("error: {err}");
    }
    if check {
        let mut stale = 0;
        for (doc, region) in render.stale() {
            stale += 1;
            let what = match region.staleness {
                Staleness::Missing => "has no generated region after it",
                Staleness::Stale => "has a generated region that differs from `ply render`",
            };
            eprintln!(
                "stale: {}:{}: the query {what}",
                doc.path.display(),
                region.line
            );
        }
        let clean = render.is_clean();
        if clean {
            println!(
                "ply render --check: {} region(s) in {} doc(s), all current",
                regions,
                render.docs.len()
            );
        } else {
            println!(
                "ply render --check: {stale} stale region(s), {} error(s); run `ply render`",
                render.errors.len()
            );
        }
        return Ok(if clean {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }

    if !render.errors.is_empty() {
        println!(
            "ply render: {} error(s); no file was written",
            render.errors.len()
        );
        return Ok(ExitCode::FAILURE);
    }
    let written = write_rendered(root, &render)?;
    for path in &written {
        println!("wrote {}", path.display());
    }
    println!(
        "ply render: {regions} region(s) in {} doc(s), {} rewritten",
        render.docs.len(),
        written.len()
    );
    Ok(ExitCode::SUCCESS)
}
