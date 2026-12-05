#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the CLI writes results and diagnostics to the terminal"
)]

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::Instant;

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use ply_ast::SymbolIndex;
use ply_core::{AnchorKind, AnchorLockEntry, AnchorsLock, KnowledgeGraph, PlyConfig};

#[derive(Parser)]
#[command(
    name = "ply",
    version,
    about = "Code-bound engineering knowledge engine: AST-anchored Markdown, drift compiler, and agent context engine."
)]
struct Cli {
    /// Repository root directory (defaults to current working directory).
    #[arg(long, global = true)]
    root: Option<PathBuf>,

    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize ply.toml in the current repository.
    Init,
    /// Verify semantic code anchors and check for AST signature/body drift.
    Check {
        /// Fail on soft body-drift warnings as well as hard errors.
        #[arg(long)]
        strict: bool,
    },
    /// Acknowledge current symbol hashes and update .ply/anchors.lock.
    Ack,
    /// Compile an authority-ranked, token-budgeted context bundle for AI agents.
    Context {
        /// One or more source file paths to compile context for.
        #[arg(long = "for", required = true)]
        paths: Vec<String>,
        /// Maximum approximate token budget.
        #[arg(long)]
        budget: Option<usize>,
        /// Emit machine-readable JSON instead of Markdown.
        #[arg(long)]
        json: bool,
    },
    /// Inspect the repository's document-to-symbol knowledge graph.
    Graph {
        #[arg(long)]
        json: bool,
    },
    /// Emit ply-manifest.json for exported cross-repo contracts.
    Manifest,
    /// Preview the bidirectional LSP hover card for a code symbol.
    Hover { symbol: String },
    /// Inspect advertised MCP server tools for agent integration.
    Mcp,
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let root = match cli.root {
        Some(p) => p,
        None => env::current_dir().context("failed to determine current directory")?,
    };

    match cli.command {
        Commands::Init => cmd_init(&root),
        Commands::Check { strict } => cmd_check(&root, strict),
        Commands::Ack => cmd_ack(&root),
        Commands::Context {
            paths,
            budget,
            json,
        } => cmd_context(&root, &paths, budget, json),
        Commands::Graph { json } => cmd_graph(&root, json),
        Commands::Manifest => cmd_manifest(&root),
        Commands::Hover { symbol } => cmd_hover(&root, &symbol),
        Commands::Mcp => cmd_mcp(),
    }
}

fn cmd_init(root: &Path) -> Result<ExitCode> {
    let cfg_path = root.join("ply.toml");
    if cfg_path.exists() {
        println!("ply.toml already exists at {}", cfg_path.display());
    } else {
        let cfg = PlyConfig::load_or_default(root)?;
        let rendered = toml::to_string_pretty(&cfg)?;
        fs::write(&cfg_path, rendered)?;
        println!("created {}", cfg_path.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn load_lock(root: &Path) -> Result<AnchorsLock> {
    let path = root.join(".ply/anchors.lock");
    if !path.exists() {
        return Ok(AnchorsLock {
            version: 1,
            ..Default::default()
        });
    }
    let raw =
        fs::read_to_string(&path).with_context(|| format!("failed to read {}", path.display()))?;
    let lock: AnchorsLock = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse {}", path.display()))?;
    Ok(lock)
}

fn cmd_check(root: &Path, strict: bool) -> Result<ExitCode> {
    let started = Instant::now();
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let lock = load_lock(root)?;

    let mut errors = 0usize;
    let mut warnings = 0usize;
    let mut verified_anchors = 0usize;

    let mut doc_ids: Vec<&String> = kg.docs.keys().collect();
    doc_ids.sort();

    for doc_id in doc_ids {
        let doc = &kg.docs[doc_id];
        for anchor in &doc.anchors {
            match anchor.kind {
                AnchorKind::Sym => {
                    let lock_key = format!("{}::sym:{}", doc.id, anchor.target);
                    match syms.lookup(&anchor.target) {
                        None => {
                            errors += 1;
                            eprintln!(
                                "error[E_BROKEN_ANCHOR]: symbol `{}` not found\n  --> {}:{}\n",
                                anchor.target,
                                doc.path.display(),
                                anchor.line
                            );
                            if let Some(prev) = lock.entries.get(&lock_key) {
                                if let Some(candidate) = syms.find_by_body_hash(&prev.body_hash) {
                                    eprintln!(
                                        "  help: body hash matches renamed symbol `{}` ({}:{})\n",
                                        candidate.qualified_name,
                                        candidate.file.display(),
                                        candidate.line
                                    );
                                }
                            }
                        }
                        Some(rec) => {
                            verified_anchors += 1;
                            if let Some(prev) = lock.entries.get(&lock_key) {
                                if prev.sig_hash != rec.sig_hash {
                                    errors += 1;
                                    eprintln!(
                                        "error[E_SIGNATURE_DRIFT]: signature changed for `{}` ({} -> {})\n  --> {}:{}\n  help: verify `{}` still holds, then run `ply ack`\n",
                                        anchor.target,
                                        prev.sig_hash,
                                        rec.sig_hash,
                                        doc.path.display(),
                                        anchor.line,
                                        doc.id
                                    );
                                } else if prev.body_hash != rec.body_hash {
                                    warnings += 1;
                                    eprintln!(
                                        "warning[W_BODY_DRIFT]: implementation changed for `{}` ({} -> {})\n  --> {}:{}\n  help: review section {} and run `ply ack`\n",
                                        anchor.target,
                                        prev.body_hash,
                                        rec.body_hash,
                                        doc.path.display(),
                                        anchor.line,
                                        anchor.section.as_deref().unwrap_or("(top)")
                                    );
                                }
                            }
                        }
                    }
                }
                AnchorKind::File => {
                    if !root.join(&anchor.target).exists() {
                        errors += 1;
                        eprintln!(
                            "error[E_BROKEN_ANCHOR]: file `{}` does not exist\n  --> {}:{}\n",
                            anchor.target,
                            doc.path.display(),
                            anchor.line
                        );
                    } else {
                        verified_anchors += 1;
                    }
                }
                AnchorKind::Doc => {
                    if !kg.docs.contains_key(&anchor.target) {
                        errors += 1;
                        eprintln!(
                            "error[E_BROKEN_DOC_LINK]: referenced doc `{}` not found\n  --> {}:{}\n",
                            anchor.target,
                            doc.path.display(),
                            anchor.line
                        );
                    } else {
                        verified_anchors += 1;
                    }
                }
                _ => {}
            }
        }
    }

    let elapsed_ms = started.elapsed().as_millis();
    println!(
        "ply check: {} docs, {} source files ({} symbols), {} anchors verified in {}ms [{} errors, {} warnings]",
        kg.docs.len(),
        syms.total_files(),
        syms.total_symbols(),
        verified_anchors,
        elapsed_ms,
        errors,
        warnings
    );

    if errors > 0 || (strict && warnings > 0) {
        Ok(ExitCode::FAILURE)
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

fn cmd_ack(root: &Path) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;

    let mut lock = AnchorsLock {
        version: 1,
        ..Default::default()
    };

    for doc in kg.docs.values() {
        for anchor in &doc.anchors {
            if anchor.kind == AnchorKind::Sym {
                if let Some(rec) = syms.lookup(&anchor.target) {
                    let key = format!("{}::sym:{}", doc.id, anchor.target);
                    lock.entries.insert(
                        key,
                        AnchorLockEntry {
                            doc_id: doc.id.clone(),
                            target: anchor.target.clone(),
                            sig_hash: rec.sig_hash.clone(),
                            body_hash: rec.body_hash.clone(),
                        },
                    );
                }
            }
        }
    }

    let dir = root.join(".ply");
    fs::create_dir_all(&dir)?;
    let lock_path = dir.join("anchors.lock");
    fs::write(&lock_path, serde_json::to_string_pretty(&lock)?)?;
    println!(
        "updated {} ({} anchored symbols locked)",
        lock_path.display(),
        lock.entries.len()
    );
    Ok(ExitCode::SUCCESS)
}

fn cmd_context(
    root: &Path,
    paths: &[String],
    budget: Option<usize>,
    json_out: bool,
) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let target_syms = syms.symbols_for_paths(paths);
    let compiled = kg.compile_context(paths, &target_syms, &cfg, budget);

    if json_out {
        println!("{}", serde_json::to_string_pretty(&compiled)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!(
        "# Ply Context Bundle ({} / {} tokens · naive repo docs: {} tokens · pruned: {})\n",
        compiled.tokens_used,
        compiled.token_budget,
        compiled.naive_repo_doc_tokens,
        compiled.pruned_inactive_docs
    );

    for slice in &compiled.slices {
        println!(
            "---\n## [{}] {} (`{}`)\n- **Authority:** {:?} | **Agent Editable:** {} | **Why:** {}\n",
            slice.kind.as_str().to_uppercase(),
            slice.title,
            slice.path,
            slice.authority,
            slice.editable_by_agent,
            slice.reason
        );
        println!("{}\n", slice.body.trim());
    }

    Ok(ExitCode::SUCCESS)
}

fn cmd_graph(root: &Path, json_out: bool) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;

    if json_out {
        let mut docs: Vec<_> = kg.docs.values().collect();
        docs.sort_by(|a, b| a.id.cmp(&b.id));
        println!("{}", serde_json::to_string_pretty(&docs)?);
        return Ok(ExitCode::SUCCESS);
    }

    println!(
        "Ply Knowledge Graph: {} nodes, {} edges",
        kg.graph.node_count(),
        kg.graph.edge_count()
    );
    let mut docs: Vec<_> = kg.docs.values().collect();
    docs.sort_by(|a, b| a.id.cmp(&b.id));
    for doc in docs {
        println!(
            "  [{:9}] {:34} ({} anchors, ~{} tok)",
            doc.kind.as_str(),
            doc.id,
            doc.anchors.len(),
            doc.approx_tokens
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_manifest(root: &Path) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let manifest = ply_federation::build_manifest(&cfg.project.name, &kg);
    println!("{}", serde_json::to_string_pretty(&manifest)?);
    Ok(ExitCode::SUCCESS)
}

fn cmd_hover(root: &Path, symbol: &str) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let card = ply_lsp::hover_for_symbol(&kg, symbol);
    println!("{}", serde_json::to_string_pretty(&card)?);
    Ok(ExitCode::SUCCESS)
}

fn cmd_mcp() -> Result<ExitCode> {
    let tools = ply_mcp::advertised_tools();
    println!("{}", serde_json::to_string_pretty(&tools)?);
    Ok(ExitCode::SUCCESS)
}
