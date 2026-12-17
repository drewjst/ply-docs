#![expect(
    clippy::print_stdout,
    clippy::print_stderr,
    reason = "the CLI writes results and diagnostics to the terminal"
)]

use std::collections::{BTreeSet, HashMap, HashSet};
use std::env;
use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, ExitCode};
use std::time::Instant;

use anyhow::{anyhow, bail, Context, Result};
use clap::{Parser, Subcommand, ValueEnum};
use ply_ast::{Resolution, SymbolIndex};
use ply_core::config_diff::{config_not_compared, weakened_settings};
use ply_core::graph::{doc_files, is_doc_path};
use ply_core::lock::{anchor_key, file_target, resolve_anchor, FileTarget};
use ply_core::report::{
    carried_over_line, clean_summary, noted_drift_line, reack_change_phrase, retired_unknown_line,
    tracked_files_clause,
};
use ply_core::tracked::{tracked_files, EarlierLock};
use ply_core::verify::{HASH_RULES_CHANGED, UNCLASSIFIED_DRIFT};
mod base_files;
mod render_cmd;

use base_files::{BaseReader, BaseSources};

use ply_core::{
    build_lock, build_pr_report, build_scoped_lock, diff_locks, extract_doc_section, load_lock,
    other_source_folders, parse_document_str, parse_document_str_with, parse_document_with,
    parse_lock_skipping_duplicates, render_job_summary_markdown, render_pr_markdown_with,
    retired_docs, root_source_files, unified_diff, unified_diff_paths, verify, write_lock_atomic,
    AnchorKind, ChangedFiles, CompiledContext, ContextSlice, Coverage, Diagnostic, DriftEvidence,
    DriftStatus, DuplicateRecord, Evidence, FailOn, KnowledgeGraph, Lock, LockDiff, LockState,
    PlyConfig, PrReport, RenderOptions, RuleEdit, Severity, SliceSection, LOCK_PATH,
};

/// Distinct exit code returned by `ply diff --fail-on <mode>` when the report
/// was generated cleanly but failed the requested gating threshold. Keeps policy
/// failures distinct from runtime errors (1), CLI usage errors (2), and panics (101).
const DIFF_GATE_EXIT_CODE: u8 = 3;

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

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum DiffFormat {
    Text,
    Markdown,
    Json,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ValueEnum)]
enum CliFailOn {
    #[default]
    None,
    Errors,
    Binding,
    Strict,
}

impl From<CliFailOn> for FailOn {
    fn from(value: CliFailOn) -> Self {
        match value {
            CliFailOn::None => Self::None,
            CliFailOn::Errors => Self::Errors,
            CliFailOn::Binding => Self::Binding,
            CliFailOn::Strict => Self::Strict,
        }
    }
}

#[derive(Subcommand)]
enum Commands {
    /// Initialize ply.toml in the current repository.
    Init,
    /// Verify semantic code anchors and check for AST signature/body drift.
    Check {
        /// Fail on warnings as well as errors.
        #[arg(long)]
        strict: bool,
        /// Emit the full report as JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Acknowledge the current docs and code, and rewrite .ply/anchors.lock.
    Ack {
        /// Specific doc IDs to acknowledge; omit to acknowledge the entire repository.
        #[arg(value_name = "DOC_ID")]
        docs: Vec<String>,
        /// Preview what would be acknowledged without writing .ply/anchors.lock.
        #[arg(long)]
        dry_run: bool,
    },
    /// Show unacknowledged drift and acknowledged lock changes since a git ref.
    Diff {
        /// Git ref to compare against, for example `main` or `origin/main`.
        base: String,
        /// Output format (`text`, `markdown`, or `json`).
        #[arg(long, value_enum)]
        format: Option<DiffFormat>,
        /// Emit machine-readable JSON (shorthand for `--format json`).
        #[arg(long, conflicts_with = "format")]
        json: bool,
        /// Base URL for clickable file links in Markdown output (for example `https://github.com/owner/repo/blob/<sha>`).
        #[arg(long)]
        link_base: Option<String>,
        /// Optional repository-relative subdirectory prefix joined between `--link-base` and file paths (for monorepos).
        #[arg(long)]
        link_prefix: Option<String>,
        /// URL to the full Job Summary, linked from the Markdown comment footer.
        #[arg(long)]
        summary_url: Option<String>,
        /// Write the full Markdown Job Summary (with rule-vs-code diffs) to a file.
        #[arg(long)]
        summary_out: Option<PathBuf>,
        /// Fail with exit code 3 when unacknowledged findings meet this threshold.
        #[arg(long, value_enum, default_value_t = CliFailOn::None)]
        fail_on: CliFailOn,
    },
    /// Compile an authority-ranked, token-budgeted context bundle for AI agents.
    Context {
        /// One or more source file paths to compile context for.
        #[arg(long = "for", required = true)]
        paths: Vec<String>,
        /// Maximum approximate token budget.
        #[arg(long)]
        budget: Option<usize>,
        /// Folder or doc of the change that you're working on, such as
        /// `openspec/changes/add-mfa`. Its drafts and proposals then rank ahead
        /// of current specs.
        #[arg(long, value_name = "PATH")]
        change: Option<String>,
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
    /// List the docs bound to a code symbol: the hover card that `ply lsp` shows.
    Hover { symbol: String },
    /// Run the editor server (Language Server Protocol over standard input and output).
    Lsp,
    /// Serve the read-only graph, spec board, and drift heatmap on 127.0.0.1.
    Ui {
        /// Port to listen on. Pass 0 to let the system pick a free port.
        #[arg(long, default_value_t = ply_ui::DEFAULT_PORT)]
        port: u16,
    },
    /// Write the UI and a snapshot of the repository to a directory, for publishing.
    Build {
        /// Output directory. It must be new, empty, or written by an earlier `ply build`.
        #[arg(long, default_value = "ply-site")]
        out: PathBuf,
    },
    /// Write the result of each `ply-graph` query into its doc.
    Render {
        /// Write nothing; fail if any generated region is stale or any query fails.
        #[arg(long)]
        check: bool,
    },
    /// List the anchor that names each symbol in the code roots, to copy into a doc.
    Symbols {
        /// Files or directories to list, relative to the repository root. Omit to list every code root.
        #[arg(value_name = "PATH")]
        paths: Vec<String>,
        /// Emit the list as JSON instead of text.
        #[arg(long)]
        json: bool,
    },
    /// Run the read-only MCP server over stdio, or print the tool manifest with `--manifest`.
    Mcp {
        /// Print the advertised MCP tool manifest as JSON and exit.
        #[arg(long)]
        manifest: bool,
    },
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

fn discover_repo_root(start: &Path) -> PathBuf {
    let abs = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
    // Stop walking up at the first `.git` entry so a git worktree or checkout
    // without `ply.toml` never binds to an ancestor directory's `ply.toml`.
    let mut within_repo: Vec<&Path> = Vec::new();
    for dir in abs.ancestors() {
        within_repo.push(dir);
        if dir.join(".git").exists() {
            break;
        }
    }
    for &dir in &within_repo {
        if dir.join("ply.toml").is_file() {
            return dir.to_path_buf();
        }
    }
    for &dir in &within_repo {
        if dir.join(LOCK_PATH).is_file() || dir.join(".git").exists() {
            return dir.to_path_buf();
        }
    }
    start.to_path_buf()
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let root = match cli.root {
        Some(p) => p,
        None => {
            let cwd = env::current_dir().context("failed to determine current directory")?;
            if matches!(cli.command, Commands::Init) {
                cwd
            } else {
                discover_repo_root(&cwd)
            }
        }
    };

    // A mistyped `--root` must not pass as an empty repository: `ply check
    // --strict` in CI would report 0 errors and succeed.
    if !root.is_dir() {
        anyhow::bail!(
            "repository root `{}` does not exist or is not a directory",
            root.display()
        );
    }

    match cli.command {
        Commands::Init => cmd_init(&root),
        Commands::Check { strict, json } => cmd_check(&root, strict, json),
        Commands::Ack { docs, dry_run } => cmd_ack(&root, &docs, dry_run),
        Commands::Diff {
            base,
            format,
            json,
            link_base,
            link_prefix,
            summary_url,
            summary_out,
            fail_on,
        } => {
            let fmt = if json {
                DiffFormat::Json
            } else {
                format.unwrap_or(DiffFormat::Text)
            };
            cmd_diff(
                &root,
                &base,
                DiffOptions {
                    format: fmt,
                    link_base,
                    link_prefix,
                    summary_url,
                    summary_out,
                    fail_on: fail_on.into(),
                },
            )
        }
        Commands::Context {
            paths,
            budget,
            change,
            json,
        } => cmd_context(&root, &paths, budget, change.as_deref(), json),
        Commands::Graph { json } => cmd_graph(&root, json),
        Commands::Manifest => cmd_manifest(&root),
        Commands::Hover { symbol } => cmd_hover(&root, &symbol),
        Commands::Lsp => {
            ply_lsp::server::run_stdio(&root)?;
            Ok(ExitCode::SUCCESS)
        }
        Commands::Ui { port } => cmd_ui(&root, port),
        Commands::Build { out } => cmd_build(&root, &out),
        Commands::Render { check } => render_cmd::cmd_render(&root, check),
        Commands::Symbols { paths, json } => cmd_symbols(&root, &paths, json),
        Commands::Mcp { manifest } => cmd_mcp(manifest),
    }
}

fn cmd_init(root: &Path) -> Result<ExitCode> {
    let cfg_path = root.join("ply.toml");
    if cfg_path.exists() {
        println!("ply.toml already exists at {}", cfg_path.display());
    } else {
        let mut cfg = PlyConfig::load_or_default(root)?;
        let (code, reason) = init_code_roots(root, &cfg.project.code)?;
        cfg.project.code = code;
        // The file lists `docs`, and a listed `docs` is exact, so the folder
        // that a preset reads by default has to be in the list.
        let preset_roots = cfg.unlisted_preset_roots(root);
        cfg.project.docs.extend(preset_roots.iter().cloned());
        let rendered = toml::to_string_pretty(&cfg)?;
        fs::write(&cfg_path, rendered)?;
        println!("created {}", cfg_path.display());
        println!("code roots: {} ({reason})", cfg.project.code.join(", "));
        if !preset_roots.is_empty() {
            println!(
                "doc roots: {} (the default doc roots, and {}, which a preset reads)",
                cfg.project.docs.join(", "),
                preset_roots.join(", ")
            );
        }
        let others = other_source_folders(root, &cfg.project.code, &cfg.project.docs)?;
        if let Some(line) = other_source_folders_line(&others) {
            println!("{line}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// What `ply init` prints about the folders from [`other_source_folders`],
/// or `None` when there are none.
fn other_source_folders_line(folders: &[(String, usize)]) -> Option<String> {
    if folders.is_empty() {
        return None;
    }
    let named: Vec<String> = folders
        .iter()
        .map(|(name, files)| {
            let unit = if *files == 1 { "file" } else { "files" };
            format!("{name} ({files} {unit})")
        })
        .collect();
    Some(format!(
        "not indexed: {}. These folders hold source files outside the code roots, so anchors into them don't resolve; to index one, add it to `code` in ply.toml",
        named.join(", ")
    ))
}

/// Manifests that mark the repository root as a project in a language that
/// this build indexes.
const ROOT_MANIFESTS: &[&str] = &[
    "Cargo.toml",
    "go.mod",
    "package.json",
    "pyproject.toml",
    "Gemfile",
];

/// The code roots that `ply init` writes, and why.
///
/// It writes the default roots that hold a source file that Ply indexes. A
/// default folder that holds none, such as a `packages/` folder of packaging
/// files, would index nothing without a note, so it doesn't count. When no
/// default root holds code and the repository root holds a manifest from
/// [`ROOT_MANIFESTS`] or a source file that a language adapter reads, as a Go
/// module with its packages at the top does, the root itself is the code
/// root. Otherwise it writes the defaults, and `ply check` notes each one that
/// doesn't exist.
fn init_code_roots(root: &Path, defaults: &[String]) -> Result<(Vec<String>, String)> {
    let mut with_code: Vec<String> = Vec::new();
    for default in defaults {
        if root.join(default).is_dir()
            && SymbolIndex::build_from_repo(root, std::slice::from_ref(default))?.total_files() > 0
        {
            with_code.push(default.clone());
        }
    }
    if !with_code.is_empty() {
        return Ok((
            with_code,
            "the default code roots that hold source files".to_string(),
        ));
    }
    let defaults_named = defaults.join(", ");
    if let Some(marker) = root_project_marker(root)? {
        return Ok((
            vec![".".to_string()],
            format!(
                "{marker} is at the repository root, and none of the default code roots ({defaults_named}) holds source files"
            ),
        ));
    }
    Ok((
        defaults.to_vec(),
        "none of them holds source files; set `code` in ply.toml to the folders that hold your source files"
            .to_string(),
    ))
}

/// The first manifest from [`ROOT_MANIFESTS`] at the repository root, or else
/// the first file there, by name, that a language adapter reads. Dotfiles,
/// such as `.eslintrc.js`, configure tools and don't count.
fn root_project_marker(root: &Path) -> Result<Option<String>> {
    if let Some(manifest) = ROOT_MANIFESTS.iter().find(|m| root.join(m).is_file()) {
        return Ok(Some((*manifest).to_string()));
    }
    Ok(root_source_files(root)?.into_iter().next())
}

fn cmd_check(root: &Path, strict: bool, json_out: bool) -> Result<ExitCode> {
    let started = Instant::now();
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let lock = load_lock(root)?;
    let report = verify(root, &kg, &syms, &lock, &cfg);
    let passed = report.passes(strict);

    if json_out {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(exit_code(passed));
    }

    // One upgrade of Ply can leave every anchor with the same question, so
    // those diagnostics print as one. `--json` lists each.
    let shown = report.collapsed();
    for diag in &shown {
        let label = match diag.severity {
            Severity::Error => "error",
            Severity::Warning => "warning",
            Severity::Note => "note",
        };
        eprintln!("{label}[{}]: {}", diag.code, diag.message);
        if diag.line > 0 {
            eprintln!("  --> {}:{}", diag.path, diag.line);
        } else if !diag.path.is_empty() {
            eprintln!("  --> {}", diag.path);
        }
        if let Some(help) = &diag.help {
            eprintln!("  help: {help}");
        }
        eprintln!();
    }

    let count = |severity| shown.iter().filter(|d| d.severity == severity).count();
    println!(
        "ply check: {} docs, {} source files ({} symbols), {} anchors verified, {} not checkable, in {}ms [{} errors, {} warnings]",
        kg.docs.len(),
        syms.total_files(),
        syms.total_symbols(),
        report.verified_anchors,
        report.unverifiable_anchors,
        started.elapsed().as_millis(),
        count(Severity::Error),
        count(Severity::Warning)
    );
    let tier = |e: Evidence| report.binding_docs.values().filter(|v| **v == e).count();
    println!(
        "binding docs: {} ({} backed by a test, {} anchored to code only, {} prose only)",
        report.binding_docs.len(),
        tier(Evidence::Tested),
        tier(Evidence::Anchored),
        tier(Evidence::Prose)
    );

    Ok(exit_code(passed))
}

fn exit_code(passed: bool) -> ExitCode {
    if passed {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn cmd_ack(root: &Path, doc_ids: &[String], dry_run: bool) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let previous = load_lock(root)?;
    if let LockState::Loaded(prev) = &previous {
        // Writing this build's hashes over a newer build's would report drift
        // to everyone who already upgraded.
        if let Some(rules) = prev.newer_rules() {
            bail!(
                "a newer Ply wrote {LOCK_PATH}: this build doesn't have the hash rules `{rules}`; upgrade Ply, then run `ply ack`"
            );
        }
    }
    let mut lock = if doc_ids.is_empty() {
        build_lock(root, &kg, &syms)
    } else {
        build_scoped_lock(root, &kg, &syms, &previous, doc_ids)?
    };
    if let LockState::Loaded(prev) = &previous {
        lock.keep_text_hashes(prev);
    }

    let text_hashes_added = match &previous {
        LockState::Loaded(prev) => text_hashes_added(prev, &lock),
        LockState::Legacy | LockState::Missing => 0,
    };

    if dry_run {
        let lock_path = root.join(LOCK_PATH);
        println!(
            "dry run: {} would not be modified ({} binding docs, {} anchors)",
            lock_path.display(),
            lock.docs.len(),
            lock.binds.len() + lock.files.len()
        );
        match previous {
            LockState::Loaded(prev) => {
                let diff = diff_locks(&prev, &lock);
                if diff.is_empty() {
                    println!("nothing would change since the last ack");
                } else {
                    println!("this ack would accept:");
                    print_lock_diff(&diff, &kg);
                }
                if let Some(line) = carried_over_line(&diff) {
                    println!("{line}");
                }
            }
            LockState::Legacy => println!("would replace a version 1 lock; every record is new"),
            LockState::Missing => println!("would create the lock; every record is new"),
        }
    } else {
        let lock_path = write_lock_atomic(root, &lock)?;
        println!(
            "updated {} ({} binding docs, {} anchors locked)",
            lock_path.display(),
            lock.docs.len(),
            lock.binds.len() + lock.files.len()
        );

        // Say exactly what this ack accepted, so that it is a decision and not a reflex.
        match previous {
            LockState::Loaded(prev) => {
                let diff = diff_locks(&prev, &lock);
                if diff.is_empty() {
                    println!("nothing changed since the last ack");
                } else {
                    println!("this ack accepted:");
                    print_lock_diff(&diff, &kg);
                }
                if let Some(line) = carried_over_line(&diff) {
                    println!("{line}");
                }
            }
            LockState::Legacy => println!("replaced a version 1 lock; every record is new"),
            LockState::Missing => println!("created the lock; every record is new"),
        }
    }

    // Such a record can change in the file with nothing accepted in it.
    if text_hashes_added > 0 {
        let verb = if dry_run { "would add" } else { "added" };
        println!("{verb} a hash of the source text to {text_hashes_added} lock records from an earlier version of the lock");
    }

    let report = verify(root, &kg, &syms, &LockState::Loaded(lock), &cfg);
    let unresolved = report
        .diagnostics
        .iter()
        .filter(|d| matches!(d.code, "E_BROKEN_ANCHOR" | "E_AMBIGUOUS_ANCHOR"))
        .filter(|d| {
            doc_ids.is_empty()
                || d.doc
                    .as_deref()
                    .is_some_and(|id| doc_ids.iter().any(|target| target == id))
        })
        .count();
    if unresolved > 0 {
        let verb = if dry_run { "would not be" } else { "were not" };
        eprintln!(
            "warning: {unresolved} anchors do not resolve and {verb} locked; run `ply check` for details"
        );
    }
    Ok(ExitCode::SUCCESS)
}

/// How many records of `prev` have no hash of their source text and have one in
/// `next`, as after the first `ply ack` that writes version 5 of the lock.
fn text_hashes_added(prev: &Lock, next: &Lock) -> usize {
    prev.binds
        .iter()
        .filter(|(_, record)| record.src.is_none())
        .filter(|(key, _)| next.binds.get(*key).is_some_and(|r| r.src.is_some()))
        .count()
}

fn print_lock_diff(diff: &LockDiff, kg: &KnowledgeGraph) {
    let removed_bindings: HashSet<&str> = diff.binding_removed.iter().map(String::as_str).collect();
    let tag = |doc: &str| {
        if kg.docs.get(doc).is_some_and(ply_core::Document::is_binding)
            || removed_bindings.contains(doc)
        {
            " [binding]"
        } else {
            ""
        }
    };
    for doc in &diff.intent_changed {
        println!("  binding doc edited:     {doc}");
    }
    for doc in &diff.binding_removed {
        println!("  binding doc removed or downgraded: {doc}");
    }
    for doc in &diff.binding_added {
        println!("  binding doc added:      {doc}");
    }
    for r in &diff.reacked {
        println!(
            "  drift acknowledged:     {} <-> {} ({}){}",
            r.doc,
            r.anchor,
            reack_change_phrase(r, false),
            tag(&r.doc)
        );
    }
    for (doc, anchor) in &diff.files_reacked {
        println!(
            "  drift acknowledged:     {doc} <-> {anchor} (file content changed){}",
            tag(doc)
        );
    }
    if !diff.rehashed.is_empty() {
        println!(
            "  written under new hash rules, so Ply can't tell whether they changed: {}",
            diff.rehashed.len()
        );
        for r in &diff.rehashed {
            let what = r.anchor.as_deref().unwrap_or("(binding doc text)");
            println!("    {} <-> {what}{}", r.doc, tag(&r.doc));
        }
    }
    for (doc, anchor) in &diff.anchors_removed {
        println!("  anchor removed:         {doc} <-> {anchor}{}", tag(doc));
    }
    for (doc, anchor) in &diff.anchors_added {
        println!("  anchor added:           {doc} <-> {anchor}{}", tag(doc));
    }
}

fn git_command(root: &Path) -> Command {
    let mut cmd = Command::new("git");
    cmd.arg("-C").arg(root).env("GIT_TERMINAL_PROMPT", "0");
    cmd
}

/// Validates a user- or CI-provided git revision name before passing it to git,
/// rejecting option-like flags, range syntax, reflog lookups, and search
/// expressions.
fn validate_git_ref(raw: &str) -> Result<()> {
    if raw.is_empty() {
        bail!("base ref cannot be empty");
    }
    if raw.len() > 256 {
        bail!("base ref is too long (maximum 256 bytes)");
    }
    if raw.starts_with('-') || raw.starts_with('^') || raw.starts_with(':') {
        bail!("invalid base ref `{raw}`: ref cannot start with `-`, `^`, or `:`");
    }
    if raw.chars().any(|c| c.is_control() || c.is_whitespace()) {
        bail!("invalid base ref `{raw}`: ref cannot contain whitespace or control characters");
    }
    if raw.contains("..") || raw.contains("@{") || raw.contains("^{/") {
        bail!("invalid base ref `{raw}`: ref cannot contain range, reflog, or search syntax");
    }
    Ok(())
}

fn is_commit_sha(raw: &str) -> bool {
    matches!(raw.len(), 40 | 64) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_shallow_repository(root: &Path) -> bool {
    git_command(root)
        .args(["rev-parse", "--is-shallow-repository"])
        .output()
        .ok()
        .filter(|out| out.status.success())
        .is_some_and(|out| String::from_utf8_lossy(&out.stdout).trim() == "true")
}

/// Resolves `base` to the merge-base commit with `HEAD` so commits landed on
/// `base` after a branch diverged do not appear as removals or drift in this
/// branch. Fails closed in a shallow clone when `merge-base` cannot find a
/// common ancestor, and falls back to the validated `base` commit only in a
/// full repository when `HEAD` and `base` have no common ancestor (or `HEAD`
/// does not exist yet).
fn resolve_base_commit(root: &Path, base: &str) -> Result<String> {
    validate_git_ref(base)?;
    let verify_ref = git_command(root)
        .args(["rev-parse", "--verify", "--quiet", "--end-of-options"])
        .arg(format!("{base}^{{commit}}"))
        .output()
        .context("failed to run git")?;
    if !verify_ref.status.success() {
        bail!("`{base}` is not a commit in this repository");
    }
    let base_sha = String::from_utf8_lossy(&verify_ref.stdout)
        .trim()
        .to_string();
    if !is_commit_sha(&base_sha) {
        bail!("`{base}` did not resolve to a valid commit SHA");
    }
    let merge_base = git_command(root)
        .args(["merge-base", "--end-of-options", &base_sha, "HEAD"])
        .output()
        .context("failed to run git")?;
    if merge_base.status.success() {
        let sha = String::from_utf8_lossy(&merge_base.stdout)
            .trim()
            .to_string();
        if is_commit_sha(&sha) {
            return Ok(sha);
        }
    }
    if is_shallow_repository(root) {
        bail!(
            "cannot find merge-base between `{base}` and HEAD in a shallow clone; fetch full history (for example `git fetch --unshallow` or `fetch-depth: 0`)"
        );
    }
    Ok(base_sha)
}

/// Reads the lock as it was at a git commit. A commit without a lock file is an empty baseline.
///
/// A key that more than one line of that lock holds a record for is left out
/// and returned, and is not an error: the change can't edit the base's lock,
/// and an error would also fail the change that fixes it. The working tree's
/// lock is read with [`load_lock`], which refuses such a key.
fn lock_at_ref(root: &Path, commit: &str) -> Result<(LockState, Vec<DuplicateRecord>)> {
    let show = git_command(root)
        .args(["show", "--end-of-options"])
        // `./` makes git resolve the path against `root`. Without it, git
        // resolves from the top of the repository, which is a different
        // directory when the Ply root is a subdirectory.
        .arg(format!("{commit}:./{LOCK_PATH}"))
        .output()
        .context("failed to run git")?;
    if !show.status.success() {
        return Ok((LockState::Missing, Vec::new()));
    }
    parse_lock_skipping_duplicates(&String::from_utf8_lossy(&show.stdout))
        .with_context(|| format!("failed to parse {LOCK_PATH} at `{commit}`"))
}

#[derive(Debug, PartialEq, Eq)]
enum BaseFile {
    Missing,
    Binary,
    Text(String),
}

fn decode_utf8_text(bytes: Vec<u8>) -> Option<String> {
    if bytes.contains(&0) {
        return None;
    }
    String::from_utf8(bytes).ok()
}

/// Reads a repository-relative file as it existed at `commit`.
fn git_show_file(root: &Path, commit: &str, rel_path: &str) -> Result<BaseFile> {
    let normalized = rel_path.replace('\\', "/");
    let show = git_command(root)
        .args(["show", "--end-of-options"])
        .arg(format!("{commit}:./{normalized}"))
        .output()
        .context("failed to run git")?;
    if !show.status.success() {
        return Ok(BaseFile::Missing);
    }
    match decode_utf8_text(show.stdout) {
        Some(text) => Ok(BaseFile::Text(text)),
        None => Ok(BaseFile::Binary),
    }
}

/// The settings that `ply.toml` held at `commit`, or the defaults when the
/// commit has no `ply.toml`. A `ply.toml` that is a symbolic link is read
/// through the link, as it is on disk.
///
/// # Errors
///
/// A file that the commit has and that git can't read, such as one that a
/// partial clone didn't fetch, is an error. Taking it for a missing file would
/// compare the branch with the defaults and hide a weakened setting.
fn base_config(root: &Path, commit: &str) -> Result<PlyConfig> {
    let tree = git_command(root)
        .args(["ls-tree", "--end-of-options", commit, "--", "ply.toml"])
        .output()
        .context("failed to run git")?;
    if !tree.status.success() {
        bail!("git can't list the files at the base");
    }
    if tree.stdout.is_empty() {
        return Ok(PlyConfig::default());
    }
    let mut file = git_show_file(root, commit, "ply.toml")?;
    // Git stores a link as a file that holds the target's path.
    if tree.stdout.starts_with(b"120000 ") {
        if let BaseFile::Text(target) = &file {
            file = git_show_file(root, commit, target)?;
        }
    }
    match file {
        BaseFile::Missing => bail!("git can't read the file at the base"),
        BaseFile::Binary => bail!("the file at the base isn't text"),
        BaseFile::Text(raw) => PlyConfig::parse(&raw).context("the file at the base doesn't parse"),
    }
}

/// One file that differs between a commit and the working tree. A renamed file
/// is one file with two paths. Each path is relative to the Ply root, and
/// `None` when that side has no such file or has it outside the Ply root.
#[derive(Debug, PartialEq, Eq)]
struct ChangedFile {
    base: Option<String>,
    head: Option<String>,
}

/// Every file of the git repository that differs between `commit` and the
/// working tree, including files outside the Ply root. Git leaves out files
/// that it doesn't track.
fn changed_files(root: &Path, commit: &str) -> Result<Vec<ChangedFile>> {
    let git = |args: &[&str]| -> Result<String> {
        let out = git_command(root)
            .args(args)
            .output()
            .context("failed to run git")?;
        if !out.status.success() {
            bail!("{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let prefix = git(&["rev-parse", "--show-prefix"])?;
    let prefix = prefix.trim_end_matches('\n');
    let listed = git(&[
        "-c",
        "diff.relative=false",
        "diff",
        "-M",
        "-z",
        "--name-status",
        commit,
        "--",
    ])?;

    let in_root = |path: &str| path.strip_prefix(prefix).map(str::to_string);
    let mut fields = listed.split_terminator('\0');
    let mut files = Vec::new();
    while let (Some(status), Some(path)) = (fields.next(), fields.next()) {
        files.push(match status.chars().next() {
            Some('A') => ChangedFile {
                base: None,
                head: in_root(path),
            },
            Some('D') => ChangedFile {
                base: in_root(path),
                head: None,
            },
            Some('R') => ChangedFile {
                base: in_root(path),
                head: fields.next().and_then(in_root),
            },
            _ => ChangedFile {
                base: in_root(path),
                head: in_root(path),
            },
        });
    }
    Ok(files)
}

/// The list from [`changed_files`], or its error. A report lists the changed
/// files once and gives the list, or the same error, to each part that reads
/// it, because `git diff -M` reads the whole working tree.
fn listed(changed: &Result<Vec<ChangedFile>>) -> Result<&[ChangedFile]> {
    changed.as_deref().map_err(|err| anyhow!("{err:#}"))
}

/// Lists each path below the Ply root that `commit` holds, and each one that
/// the working tree renamed from such a path. A submodule is listed as its
/// folder, because git doesn't list its files. `changed` comes from
/// [`changed_files`] for the same commit.
fn paths_with_a_base(
    root: &Path,
    commit: &str,
    changed: Result<&[ChangedFile]>,
) -> Result<HashSet<String>> {
    let tree = git_command(root)
        .args(["ls-tree", "-r", "-z", "--name-only", "--end-of-options"])
        .arg(commit)
        .output()
        .context("failed to run git")?;
    if !tree.status.success() {
        bail!("{}", String::from_utf8_lossy(&tree.stderr).trim());
    }
    let mut paths: HashSet<String> = String::from_utf8_lossy(&tree.stdout)
        .split_terminator('\0')
        .map(str::to_string)
        .collect();
    paths.extend(
        changed?
            .iter()
            .filter(|file| file.base.is_some())
            .filter_map(|file| file.head.clone()),
    );
    Ok(paths)
}

/// Whether `known`, from [`paths_with_a_base`], holds `path` or a submodule
/// around it.
fn has_a_base(known: &HashSet<String>, path: &Path) -> bool {
    path.ancestors()
        .any(|p| known.contains(&p.to_string_lossy().replace('\\', "/")))
}

/// The docs as they were at the reader's commit, under the settings `cfg` of
/// that commit. `known` comes from [`paths_with_a_base`], and `changed` from
/// [`changed_files`].
///
/// The text of a doc that differs comes from git, and any other doc is read
/// from disk. That includes a doc in a submodule, whose earlier text git
/// doesn't list here. A doc that Ply couldn't read at the commit is left out,
/// because it wasn't in force there.
///
/// # Errors
///
/// A doc that the commit has and that git can't read is an error, and so are
/// two docs with the same ID at the commit.
fn graph_at_base(
    cfg: &PlyConfig,
    known: &HashSet<String>,
    changed: Result<&[ChangedFile]>,
    reader: &mut BaseReader<'_>,
) -> Result<KnowledgeGraph> {
    let root = reader.root();
    let roots = cfg.doc_roots(root);
    let rules = cfg.sources.doc_rules(root);
    let changed = changed?;
    let differs: HashSet<&str> = changed.iter().filter_map(|f| f.head.as_deref()).collect();

    let mut docs = Vec::new();
    for file in doc_files(root, &roots)? {
        let path = file.strip_prefix(root).unwrap_or(&file);
        let name = path.to_string_lossy().replace('\\', "/");
        if has_a_base(known, path) && !differs.contains(name.as_str()) {
            docs.extend(parse_document_with(root, &file, &rules).ok());
        }
    }
    for path in changed.iter().filter_map(|f| f.base.as_deref()) {
        if !is_doc_path(Path::new(path), &roots) {
            continue;
        }
        match reader.read(path)? {
            BaseFile::Text(text) => {
                docs.extend(parse_document_str_with(Path::new(path), &text, &rules).ok());
            }
            BaseFile::Binary => {}
            BaseFile::Missing => bail!("git can't read `{path}` at the base"),
        }
    }
    KnowledgeGraph::from_documents(docs)
}

/// The paths that the changed files had at the base: the files that the
/// working tree deleted, renamed, or modified. Evidence looks in them for a
/// symbol that moved to another file. A list that git couldn't give is empty.
fn changed_base_paths(changed: &Result<Vec<ChangedFile>>) -> Vec<&str> {
    changed.as_ref().map_or_else(
        |_| Vec::new(),
        |files| files.iter().filter_map(|f| f.base.as_deref()).collect(),
    )
}

/// Counts the files that differ between the reader's commit and the working
/// tree, and the ones among them that hold something the lock records on
/// either side. `old` and `old_cfg` are the lock and the settings at that
/// commit, and `changed` comes from [`changed_files`].
fn count_changed_files(
    old: &Lock,
    old_cfg: &PlyConfig,
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    changed: Result<&[ChangedFile]>,
    reader: &mut BaseReader<'_>,
) -> Result<ChangedFiles> {
    let root = reader.root();
    let changed = changed?;
    let at_head = tracked_files(root, kg, syms);
    let at_base = EarlierLock::new(root, old_cfg, old);
    let mut tracked = 0;
    for file in changed {
        let on_head = file.head.as_ref().is_some_and(|p| at_head.contains(p));
        let mut on_base = || match &file.base {
            None => Ok(false),
            Some(path) => at_base.tracks(path, || match reader.read(path)? {
                BaseFile::Text(text) => Ok(Some(text)),
                BaseFile::Binary => Ok(None),
                BaseFile::Missing => bail!("git can't read `{path}` at the base"),
            }),
        };
        if on_head || on_base()? {
            tracked += 1;
        }
    }
    Ok(ChangedFiles {
        total: changed.len(),
        tracked,
    })
}

/// Extracts 1-based inclusive line range `start..=end` from `src`.
fn slice_lines(src: &str, start: usize, end: usize) -> String {
    let lines: Vec<&str> = src.lines().collect();
    if lines.is_empty() || start == 0 || start > lines.len() {
        return String::new();
    }
    let from = start - 1;
    let to = end.min(lines.len());
    if from >= to {
        return String::new();
    }
    lines[from..to].join("\n")
}

fn build_diff_report_with_syms(
    root: &Path,
    base: &str,
    include_evidence: bool,
) -> Result<(KnowledgeGraph, SymbolIndex, PrReport)> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;

    let resolved_base = resolve_base_commit(root, base)?;
    let (base_lock, base_duplicates) = lock_at_ref(root, &resolved_base)?;
    for duplicate in &base_duplicates {
        let effect = match duplicate.anchor {
            Some(_) => "compares as if the base had no record for it",
            None => "reports the doc's text as edited, or as removed if it has no record now",
        };
        eprintln!(
            "note: in the lock at `{base}`, {duplicate}; Ply can't tell which one was acknowledged, so it {effect}"
        );
    }
    let old = match base_lock {
        LockState::Loaded(lock) => lock,
        LockState::Missing => Lock::default(),
        LockState::Legacy => {
            eprintln!(
                "note: the lock at `{base}` is version 1 and is not comparable; every record is shown as new"
            );
            Lock::default()
        }
    };
    let head_lock_state = load_lock(root)?;
    let new = match &head_lock_state {
        LockState::Loaded(lock) => lock.clone(),
        LockState::Missing => Lock::default(),
        LockState::Legacy => bail!("{LOCK_PATH} is version 1; run `ply ack` to rewrite it"),
    };

    let mut verify_report = verify(root, &kg, &syms, &head_lock_state, &cfg);
    // Deleting an existing lock alongside removing every anchored/binding doc
    // leaves `lockable == 0` in `verify()`, which would otherwise bypass `FailOn`.
    // `old` leaves out the keys with more than one record, which a lock also held.
    let base_had_lock = !old.docs.is_empty()
        || !old.binds.is_empty()
        || !old.files.is_empty()
        || !base_duplicates.is_empty();
    if matches!(head_lock_state, LockState::Missing)
        && base_had_lock
        && !verify_report.has("W_NO_LOCK")
    {
        verify_report.diagnostics.push(Diagnostic {
            severity: Severity::Warning,
            code: "W_NO_LOCK",
            message: format!(
                "`{LOCK_PATH}` was deleted, so drift and binding-doc removals are no longer tracked"
            ),
            path: LOCK_PATH.to_string(),
            line: 0,
            help: Some("restore the lock or review the removed docs and run `ply ack`".to_string()),
            doc: None,
            anchor: None,
        });
    }
    // `verify` reads the branch's own `ply.toml`, so a branch that weakens it
    // passes the check that it weakened.
    let base_cfg = base_config(root, &resolved_base);
    let changed = changed_files(root, &resolved_base);
    let base_paths = changed_base_paths(&changed);
    let mut reader = BaseReader::new(root, &resolved_base);
    let at_base = paths_with_a_base(root, &resolved_base, listed(&changed));
    let weakened = match &base_cfg {
        // An unknown base counts as holding every doc, so a git failure can't
        // hide a rule that weakens one.
        Ok(base_cfg) => weakened_settings(root, base_cfg, &cfg, &|path| {
            (at_base.as_ref()).is_ok_and(|known| !has_a_base(known, path))
        }),
        Err(err) => vec![config_not_compared(&format!("{err:#}"))],
    };
    verify_report.diagnostics.extend(weakened);
    let mut lock_diff = diff_locks(&old, &new);
    let mut base_binding_docs: BTreeSet<String> = old.docs.keys().cloned().collect();
    // Two records for a doc's text don't say which text was acknowledged, but
    // they do say that the doc was binding. As a doc without a record, an
    // edited rule would be reported as a new one, and a removed rule not at all.
    for duplicate in base_duplicates.iter().filter(|d| d.anchor.is_none()) {
        let doc = &duplicate.doc;
        base_binding_docs.insert(doc.clone());
        lock_diff.binding_added.retain(|added| added != doc);
        if new.docs.contains_key(doc) {
            lock_diff.intent_changed.push(doc.clone());
        } else {
            lock_diff.binding_removed.push(doc.clone());
        }
    }
    lock_diff.intent_changed.sort();
    lock_diff.binding_removed.sort();
    let evidence = if include_evidence {
        collect_drift_evidence(
            &kg,
            &syms,
            &old,
            &verify_report,
            &lock_diff,
            &base_paths,
            &mut reader,
        )?
    } else {
        Vec::new()
    };

    let mut pr_report = build_pr_report(
        base,
        &kg,
        &verify_report,
        lock_diff,
        &base_binding_docs,
        evidence,
    );
    pr_report.rule_edits = collect_rule_edits(
        &kg,
        &docs_with_altered_text(&pr_report, &verify_report),
        &base_paths,
        &mut reader,
    )?;
    let old_cfg = base_cfg.as_ref().unwrap_or(&cfg);
    // A doc leaves force without an edit to it, or to the lock, so neither the
    // lock diff nor `verify` names it.
    match at_base.and_then(|known| graph_at_base(old_cfg, &known, listed(&changed), &mut reader)) {
        Ok(old_kg) => pr_report.retired = retired_docs(&old_kg, &kg),
        Err(err) => pr_report.retired_unknown = Some(format!("{err:#}")),
    }
    // The count says how much the report covers. It isn't a finding, so a
    // failure to count leaves the findings and the gate as they are, and the
    // report says that the count is missing.
    pr_report.changed_files =
        match count_changed_files(&old, old_cfg, &kg, &syms, listed(&changed), &mut reader) {
            Ok(count) => Some(count),
            Err(err) => {
                eprintln!("note: can't count the changed files that Ply tracks: {err:#}");
                None
            }
        };
    Ok((kg, syms, pr_report))
}

/// The binding docs whose text was edited, or might have been: the ones that
/// the lock diff or `ply check` reports as edited, removed, or hashed under
/// other rules.
fn docs_with_altered_text(report: &PrReport, verify_report: &ply_core::Report) -> BTreeSet<String> {
    let acknowledged = &report.acknowledged;
    let unacknowledged = verify_report.diagnostics.iter().filter(|d| {
        matches!(d.code, "W_INTENT_CHANGED" | "W_BINDING_DOC_REMOVED")
            // Without an anchor, the record holds the text of a binding doc.
            || (d.code == HASH_RULES_CHANGED && d.anchor.is_none())
    });
    let rehashed = acknowledged.rehashed.iter().filter(|r| r.anchor.is_none());
    (acknowledged.intent_changed.iter())
        .chain(&acknowledged.binding_removed)
        .chain(&report.binding_removed)
        .chain(rehashed.map(|r| &r.doc))
        .chain(unacknowledged.filter_map(|d| d.doc.as_ref()))
        .cloned()
        .collect()
}

/// Compares the text of each doc in `doc_ids` at the reader's commit with its
/// text on disk. `base_paths` comes from [`changed_base_paths`].
fn collect_rule_edits(
    kg: &KnowledgeGraph,
    doc_ids: &BTreeSet<String>,
    base_paths: &[&str],
    reader: &mut BaseReader<'_>,
) -> Result<Vec<RuleEdit>> {
    let root = reader.root();
    // The docs that moved or were deleted, by ID. Read only when a doc isn't
    // at the same path on the base.
    let mut elsewhere: Option<HashMap<String, (String, String)>> = None;
    let mut out = Vec::with_capacity(doc_ids.len());
    for id in doc_ids {
        let head = match kg.docs.get(id) {
            Some(doc) => {
                let text = fs::read_to_string(root.join(&doc.path))
                    .with_context(|| format!("failed to read doc {}", doc.path.display()))?;
                Some((doc.path.to_string_lossy().replace('\\', "/"), text))
            }
            None => None,
        };
        let same_path = match &head {
            Some((path, _)) => base_doc(reader, path)?
                .filter(|(base_id, _)| base_id == id)
                .map(|(_, text)| (path.clone(), text)),
            None => None,
        };
        let old = match same_path {
            Some(found) => Some(found),
            None => {
                if elsewhere.is_none() {
                    let mut docs = HashMap::new();
                    for &path in base_paths {
                        if !path.ends_with(".md") {
                            continue;
                        }
                        if let Some((base_id, text)) = base_doc(reader, path)? {
                            docs.insert(base_id, (path.to_string(), text));
                        }
                    }
                    elsewhere = Some(docs);
                }
                elsewhere.as_ref().and_then(|docs| docs.get(id)).cloned()
            }
        };
        let path = (head.as_ref().or(old.as_ref())).map_or(id.as_str(), |(path, _)| path.as_str());
        out.push(RuleEdit::between(
            id,
            path,
            old.as_ref().map(|(_, text)| text.as_str()),
            head.as_ref().map(|(_, text)| text.as_str()),
        ));
    }
    Ok(out)
}

/// The ID and text of the doc at `path` on the reader's commit, or `None` when
/// the file isn't there or Ply can't read it as a doc.
fn base_doc(reader: &mut BaseReader<'_>, path: &str) -> Result<Option<(String, String)>> {
    let BaseFile::Text(text) = reader.read(path)? else {
        return Ok(None);
    };
    Ok(parse_document_str(Path::new(path), &text)
        .ok()
        .map(|doc| (doc.id, text)))
}

#[cfg(test)]
fn build_diff_report(
    root: &Path,
    base: &str,
    include_evidence: bool,
) -> Result<(KnowledgeGraph, PrReport)> {
    let (kg, _syms, pr_report) = build_diff_report_with_syms(root, base, include_evidence)?;
    Ok((kg, pr_report))
}

/// Pairs each drifted anchor with the doc section that holds it and the diff
/// of its code since the reader's commit. `base_paths` comes from
/// [`changed_base_paths`].
fn collect_drift_evidence(
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    old_lock: &Lock,
    verify_report: &ply_core::Report,
    lock_diff: &LockDiff,
    base_paths: &[&str],
    reader: &mut BaseReader<'_>,
) -> Result<Vec<DriftEvidence>> {
    let mut targets: Vec<(String, String, DriftStatus, String)> = Vec::new();
    let mut seen: HashSet<(String, String, bool)> = HashSet::new();

    for diag in &verify_report.diagnostics {
        if !matches!(diag.severity, Severity::Error | Severity::Warning)
            || !matches!(
                diag.code,
                "E_SIGNATURE_DRIFT"
                    | "W_BODY_DRIFT"
                    | "W_ANCHOR_RETARGETED"
                    | "W_FILE_DRIFT"
                    | UNCLASSIFIED_DRIFT
            )
        {
            continue;
        }
        if let (Some(doc), Some(anchor)) = (&diag.doc, &diag.anchor) {
            if seen.insert((doc.clone(), anchor.clone(), false)) {
                targets.push((
                    doc.clone(),
                    anchor.clone(),
                    DriftStatus::Unacknowledged,
                    diag.code.to_string(),
                ));
            }
        }
    }

    for r in &lock_diff.reacked {
        if seen.insert((r.doc.clone(), r.anchor.clone(), true)) {
            let kind = match (r.signature_changed, r.body_changed) {
                _ if r.text_changed => "source_text",
                (true, true) => "signature_and_body",
                (true, false) => "signature",
                (false, true) => "body",
                (false, false) => "retargeted",
            };
            targets.push((
                r.doc.clone(),
                r.anchor.clone(),
                DriftStatus::Acknowledged,
                kind.to_string(),
            ));
        }
    }

    for (doc, anchor) in &lock_diff.files_reacked {
        if seen.insert((doc.clone(), anchor.clone(), true)) {
            targets.push((
                doc.clone(),
                anchor.clone(),
                DriftStatus::Acknowledged,
                "file_content".to_string(),
            ));
        }
    }

    let mut sources = BaseSources::new(reader);
    let mut out = Vec::with_capacity(targets.len());

    for (doc_id, anchor_id, status, kind) in targets {
        let Some(doc) = kg.docs.get(&doc_id) else {
            continue;
        };
        let Some(anchor) = doc
            .anchors
            .iter()
            .find(|a| anchor_key(a).as_deref() == Some(anchor_id.as_str()))
        else {
            continue;
        };
        let (section_heading, section_text) = extract_doc_section(doc, anchor);
        let prev_fqn = (old_lock.binds.get(&(doc_id.clone(), anchor_id.clone())))
            .map(|record| record.symbol.as_str());
        let symbol_diff = compute_anchor_diff(syms, anchor, prev_fqn, base_paths, &mut sources)?;
        out.push(DriftEvidence {
            doc: doc_id,
            doc_path: doc.path.to_string_lossy().replace('\\', "/"),
            is_binding: doc.is_binding(),
            anchor: anchor_id,
            status,
            kind,
            section_heading,
            section_text,
            symbol_diff,
        });
    }

    Ok(out)
}

/// The diff of the code under `anchor` between the base and the working tree.
/// `prev_fqn` is the symbol that the base's lock recorded for the anchor, and
/// `base_paths` comes from [`changed_base_paths`].
fn compute_anchor_diff(
    syms: &SymbolIndex,
    anchor: &ply_core::Anchor,
    prev_fqn: Option<&str>,
    base_paths: &[&str],
    sources: &mut BaseSources<'_, '_>,
) -> Result<Option<String>> {
    let root = sources.root();
    match anchor.kind {
        AnchorKind::File => {
            if matches!(file_target(root, &anchor.target), FileTarget::Outside) {
                return Ok(None);
            }
            let normalized_target = anchor.target.replace('\\', "/");
            let head_state = match fs::read(root.join(&anchor.target)) {
                Ok(bytes) => match decode_utf8_text(bytes) {
                    Some(text) => BaseFile::Text(text),
                    None => BaseFile::Binary,
                },
                Err(_) => BaseFile::Missing,
            };
            let base_state = sources.text(&normalized_target)?;
            match (base_state, &head_state) {
                (BaseFile::Binary, _) | (_, BaseFile::Binary) => Ok(None),
                (BaseFile::Text(old_s), BaseFile::Text(new_s)) => {
                    Ok(unified_diff(&normalized_target, 1, old_s, 1, new_s))
                }
                (BaseFile::Missing, BaseFile::Text(new_s)) => {
                    Ok(unified_diff(&normalized_target, 1, "", 1, new_s))
                }
                (BaseFile::Text(old_s), BaseFile::Missing) => {
                    Ok(unified_diff(&normalized_target, 1, old_s, 1, ""))
                }
                (BaseFile::Missing, BaseFile::Missing) => Ok(None),
            }
        }
        AnchorKind::Sym | AnchorKind::Test | AnchorKind::Proto | AnchorKind::Table => {
            let Resolution::Unique(head_sym) = resolve_anchor(syms, anchor) else {
                return Ok(None);
            };
            let rel_str = head_sym.file.to_string_lossy().replace('\\', "/");
            let head_file_src = match fs::read_to_string(root.join(&head_sym.file)) {
                Ok(src) => src,
                Err(_) => return Ok(None),
            };
            let head_snippet = slice_lines(&head_file_src, head_sym.start_line, head_sym.end_line);

            // Try the same file at `base` first.
            if let Some((base_start, base_snippet)) =
                find_symbol_in_base_file(sources, &rel_str, anchor, prev_fqn)?
            {
                return Ok(unified_diff(
                    &rel_str,
                    base_start,
                    &base_snippet,
                    head_sym.start_line,
                    &head_snippet,
                ));
            }

            // Fall back to other files changed since `base` (handles cross-file moves/renames).
            let head_ext = head_sym.file.extension().and_then(|e| e.to_str());
            for &cand in base_paths {
                if cand == rel_str {
                    continue;
                }
                if Path::new(cand).extension().and_then(|e| e.to_str()) != head_ext {
                    continue;
                }
                if let Some((base_start, base_snippet)) =
                    find_symbol_in_base_file(sources, cand, anchor, prev_fqn)?
                {
                    return Ok(unified_diff_paths(
                        cand,
                        &rel_str,
                        base_start,
                        &base_snippet,
                        head_sym.start_line,
                        &head_snippet,
                    ));
                }
            }

            Ok(unified_diff(
                &rel_str,
                1,
                "",
                head_sym.start_line,
                &head_snippet,
            ))
        }
        _ => Ok(None),
    }
}

/// The first line and the text of the symbol that `anchor`, or else the
/// symbol `prev_fqn`, names in the base's `rel_path`, when that file names
/// exactly one.
fn find_symbol_in_base_file(
    sources: &mut BaseSources<'_, '_>,
    rel_path: &str,
    anchor: &ply_core::Anchor,
    prev_fqn: Option<&str>,
) -> Result<Option<(usize, String)>> {
    let Some((base_file_src, base_syms)) = sources.symbols(rel_path)? else {
        return Ok(None);
    };
    let base_sym = match resolve_anchor(base_syms, anchor) {
        Resolution::Unique(sym) => Some(sym),
        _ => prev_fqn.and_then(|fqn| match base_syms.resolve(fqn) {
            Resolution::Unique(sym) => Some(sym),
            _ => None,
        }),
    };
    Ok(base_sym.map(|sym| {
        (
            sym.start_line,
            slice_lines(base_file_src, sym.start_line, sym.end_line),
        )
    }))
}

struct DiffOptions {
    format: DiffFormat,
    link_base: Option<String>,
    link_prefix: Option<String>,
    summary_url: Option<String>,
    summary_out: Option<PathBuf>,
    fail_on: FailOn,
}

fn cmd_diff(root: &Path, base: &str, opts: DiffOptions) -> Result<ExitCode> {
    let include_evidence = opts.format == DiffFormat::Json || opts.summary_out.is_some();
    let (kg, syms, report) = build_diff_report_with_syms(root, base, include_evidence)?;
    let render_opts = RenderOptions {
        link_base: opts.link_base.as_deref(),
        link_prefix: opts.link_prefix.as_deref(),
        summary_url: opts.summary_url.as_deref(),
        syms: Some(&syms),
        include_evidence: false,
    };

    // Prepare stdout payload first so no partial summary file is written if serialization fails.
    let stdout_payload = match opts.format {
        DiffFormat::Json => Some(serde_json::to_string_pretty(&report)?),
        DiffFormat::Markdown => Some(render_pr_markdown_with(&report, &kg, &render_opts)),
        DiffFormat::Text => None,
    };

    if let Some(summary_path) = &opts.summary_out {
        if let Some(parent) = summary_path.parent() {
            if !parent.as_os_str().is_empty() {
                fs::create_dir_all(parent)
                    .with_context(|| format!("failed to create directory {}", parent.display()))?;
            }
        }
        let summary_md = render_job_summary_markdown(&report, &kg, &render_opts);
        fs::write(summary_path, format!("{summary_md}\n"))
            .with_context(|| format!("failed to write summary to {}", summary_path.display()))?;
    }

    match (opts.format, stdout_payload) {
        (DiffFormat::Json | DiffFormat::Markdown, Some(payload)) => {
            println!("{payload}");
        }
        _ => {
            if report.is_clean() {
                println!("ply diff {base}: {}", clean_summary(&report));
            } else {
                println!(
                    "ply diff {base}: {} unacknowledged, {} acknowledgments ({} drift), {} binding added, {} binding removed",
                    report.counts.unacknowledged,
                    report.counts.acknowledgments,
                    report.counts.drift_acknowledged,
                    report.counts.binding_added,
                    report.counts.binding_removed
                );
                if let Some(line) = noted_drift_line(&report) {
                    println!("{line}");
                }
                println!("{}.", tracked_files_clause(&report));
                if !report.unacknowledged.is_empty() {
                    println!("unacknowledged:");
                    for item in &report.unacknowledged {
                        let tag = if item.is_binding { " [binding]" } else { "" };
                        println!("  [{}] {}: {}{tag}", item.code, item.path, item.message);
                    }
                }
                if !report.acknowledged.is_empty() {
                    println!("acknowledged since `{base}`:");
                    print_lock_diff(&report.acknowledged, &kg);
                }
                if !report.retired.is_empty() {
                    println!("docs retired since `{base}`:");
                    for retired in &report.retired {
                        let tag = if retired.is_binding { " [binding]" } else { "" };
                        println!("  {}: {}{tag}", retired.doc, retired.cause);
                    }
                }
                if let Some(line) = retired_unknown_line(&report) {
                    println!("{line}");
                }
                if !report.binding_added.is_empty() || !report.binding_removed.is_empty() {
                    println!("binding docs added or removed:");
                    for doc in &report.binding_added {
                        println!("  added:                 {doc}");
                    }
                    for doc in &report.binding_removed {
                        println!("  removed or downgraded: {doc}");
                    }
                }
            }
        }
    }
    if report.passes(opts.fail_on) {
        Ok(ExitCode::SUCCESS)
    } else {
        Ok(ExitCode::from(DIFF_GATE_EXIT_CODE))
    }
}

fn cmd_context(
    root: &Path,
    paths: &[String],
    budget: Option<usize>,
    change: Option<&str>,
    json_out: bool,
) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let kg = KnowledgeGraph::build_from_repo(root, &cfg)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let compiled = context_for(root, &cfg, &kg, &syms, paths, budget, change)?;

    if json_out {
        println!("{}", serde_json::to_string_pretty(&compiled)?);
    } else {
        print!("{}", context_markdown(&compiled));
    }
    Ok(ExitCode::SUCCESS)
}

/// The bundle for `paths` and `change` as the command line spells them.
fn context_for(
    root: &Path,
    cfg: &PlyConfig,
    kg: &KnowledgeGraph,
    syms: &SymbolIndex,
    paths: &[String],
    budget: Option<usize>,
    change: Option<&str>,
) -> Result<CompiledContext> {
    let code = &cfg.project.code;
    let paths = target_paths(root, code, "--for ", paths)?;
    let change = match change {
        Some(path) => {
            let spellings = target_paths(root, code, "--change ", &[path.to_string()])?;
            Some(kg.select_change(&spellings, cfg)?)
        }
        None => None,
    };
    Ok(kg.compile_context(root, &paths, syms, cfg, budget, change.as_ref()))
}

/// What the bundle can't know, as one line, or `None` when every target has a
/// linked doc and every current doc is linked or repo-wide.
fn coverage_line(coverage: &Coverage) -> Option<String> {
    const SHOWN: usize = 5;
    let bare: Vec<String> = (coverage.targets.iter())
        .filter(|t| t.linked_docs == 0)
        .map(|t| format!("`{}`", t.path))
        .collect();
    let mut parts = Vec::new();
    if !bare.is_empty() {
        let mut names = bare[..bare.len().min(SHOWN)].join(", ");
        if bare.len() > SHOWN {
            let _ = write!(names, ", and {} more", bare.len() - SHOWN);
        }
        parts.push(format!(
            "No doc is linked to {names}. A rule can still apply."
        ));
    }
    if coverage.unlinked_docs > 0 {
        parts.push(format!(
            "{} of {} current docs have no link to code, so this bundle can't say whether they apply.",
            coverage.unlinked_docs, coverage.current_docs
        ));
    }
    (!parts.is_empty()).then(|| format!("**Coverage:** {}", parts.join(" ")))
}

fn context_markdown(compiled: &CompiledContext) -> String {
    let mut out = String::new();
    let _ = writeln!(
        out,
        "# Ply Context Bundle ({} / {} tokens · naive repo docs: {} tokens · pruned: {} · excluded: {})\n",
        compiled.tokens_used,
        compiled.token_budget,
        compiled.naive_repo_doc_tokens,
        compiled.pruned_inactive_docs,
        compiled.excluded_docs
    );
    if compiled.over_budget {
        let _ = writeln!(
            out,
            "> Over budget: the binding docs that govern these files need {} tokens. None was dropped.\n",
            compiled.tokens_used
        );
    }

    if let Some(line) = coverage_line(&compiled.coverage) {
        let _ = writeln!(out, "{line}\n");
    }

    for slice in &compiled.slices {
        let _ = writeln!(
            out,
            "---\n## [{}] {} (`{}`)\n- **Authority:** {:?} | **Agent Editable:** {} | **Evidence:** {:?} | **Why:** {}\n- **Status:** {}\n",
            slice.kind.as_str().to_uppercase(),
            slice.title,
            slice.path,
            slice.authority,
            slice.editable_by_agent,
            slice.evidence,
            slice.reason,
            slice.status.label()
        );
        if slice.partial {
            // The header's blank line moves below the added line.
            out.pop();
            let _ = writeln!(
                out,
                "- **Partial:** lines {}, about {} of {} tokens{}. The rest of the doc isn't in this bundle and can still apply.\n",
                line_ranges(&slice.sections),
                slice.approx_tokens,
                slice.doc_tokens,
                not_included(slice)
            );
        }
        let _ = writeln!(out, "{}\n", slice.body.trim());
    }

    let partial: Vec<&ContextSlice> = compiled.slices.iter().filter(|s| s.partial).collect();
    if !partial.is_empty() {
        let _ = writeln!(
            out,
            "---\n## Partial: relevant docs that this bundle holds only in part\n"
        );
        for slice in &partial {
            let _ = writeln!(
                out,
                "- [{}] {} (`{}`, about {} of {} tokens): lines {}{}.",
                slice.kind.as_str().to_uppercase(),
                slice.title,
                slice.path,
                slice.approx_tokens,
                slice.doc_tokens,
                line_ranges(&slice.sections),
                not_included(slice)
            );
        }
        let _ = writeln!(out);
    }
    if !compiled.omitted.is_empty() {
        let rule = if partial.is_empty() { "---\n" } else { "" };
        let _ = writeln!(out, "{rule}## Omitted: docs left out of this bundle\n");
        for doc in &compiled.omitted {
            let _ = write!(
                out,
                "- [{}] {} (`{}`, ~{} tokens, {:?}, status: {}): {}",
                doc.kind.as_str().to_uppercase(),
                doc.title,
                doc.path,
                doc.approx_tokens,
                doc.authority,
                doc.status.label(),
                doc.reason
            );
            if !doc.sections.is_empty() {
                let _ = write!(
                    out,
                    ". Sections to read: lines {}.",
                    line_ranges(&doc.sections)
                );
            }
            let _ = writeln!(out);
        }
        let _ = writeln!(out);
    }
    let read = match (partial.is_empty(), compiled.omitted.is_empty()) {
        (true, true) => None,
        (true, false) => Some("Read an omitted doc"),
        (false, true) => Some("Read the rest of a partial doc"),
        (false, false) => Some("Read an omitted doc, or the rest of a partial one,"),
    };
    if let Some(read) = read {
        // The list's blank line comes before this line.
        let _ = writeln!(out, "{read} before you change code that it might govern.");
    }

    out
}

/// The file lines that `sections` cover, with adjacent ranges merged:
/// `14-66, 74-86`.
fn line_ranges(sections: &[SliceSection]) -> String {
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    for s in sections {
        match ranges.last_mut() {
            Some(last) if last.1 + 1 >= s.start_line => last.1 = last.1.max(s.end_line),
            _ => ranges.push((s.start_line, s.end_line)),
        }
    }
    (ranges.iter())
        .map(|(a, b)| format!("{a}-{b}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The sections that a partial slice was to hold and that didn't fit, as
/// `. Not included: `## Step 4: UI snapshot`, lines 121-140`, or nothing.
fn not_included(slice: &ContextSlice) -> String {
    if slice.dropped_sections.is_empty() {
        return String::new();
    }
    let dropped: Vec<String> = (slice.dropped_sections.iter())
        .map(|s| {
            let heading = s.heading.as_deref().unwrap_or("the lead");
            format!("`{heading}`, lines {}-{}", s.start_line, s.end_line)
        })
        .collect();
    format!(". Not included: {}", dropped.join("; "))
}

/// Normalizes `.` and `..` path components lexically without touching the
/// filesystem, so containment checks never probe host paths outside the repo.
fn normalize_lexical(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => match out.components().next_back() {
                Some(Component::Normal(_)) => {
                    out.pop();
                }
                Some(Component::RootDir | Component::Prefix(_)) => {}
                _ => out.push(comp),
            },
            other => out.push(other),
        }
    }
    out
}

/// True when `rel` enters `.git` or traverses through a nested repository
/// directory below `canon_root` (one that contains its own `.git` entry). A
/// nested repository that a code root names is part of the index, so it isn't
/// a boundary.
fn has_nested_git(canon_root: &Path, code_roots: &[String], rel: &Path) -> bool {
    let named = |dir: &Path| {
        code_roots
            .iter()
            .any(|root| normalize_lexical(&canon_root.join(root)).starts_with(dir))
    };
    let mut cur = canon_root.to_path_buf();
    for comp in rel.components() {
        if let Component::Normal(name) = comp {
            if name == OsStr::new(".git") {
                return true;
            }
            cur.push(name);
            if cur.join(".git").exists() && !named(&cur) {
                return true;
            }
        }
    }
    false
}

/// Converts path arguments to repo-relative paths. `flag` is what precedes
/// the path on the command line, such as `--for `, and is empty for a
/// positional argument; errors quote it with the path.
///
/// Containment is checked lexically first. An absolute path that fails that
/// check is inside only when a link leads it into the repository. The error for
/// any other path is the same whether or not the path exists, and it never
/// discloses the host path of the repository root. Relative paths resolve
/// against `cwd` first when `cwd` is inside `root` and in the same checkout,
/// then against `root`. In-repo symlinks emit both their lexical and canonical
/// repo-relative paths (deduplicated) so anchors on the link path and symbols
/// in the target file both match.
fn target_paths(
    root: &Path,
    code_roots: &[String],
    flag: &str,
    args: &[String],
) -> Result<Vec<String>> {
    let cwd = env::current_dir().ok();
    target_paths_from(root, code_roots, cwd.as_deref(), flag, args)
}

fn target_paths_from(
    root: &Path,
    code_roots: &[String],
    cwd: Option<&Path>,
    flag: &str,
    args: &[String],
) -> Result<Vec<String>> {
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    let lexical_root = if root.is_absolute() {
        normalize_lexical(root)
    } else if let Some(c) = cwd {
        normalize_lexical(&c.join(root))
    } else {
        canon_root.clone()
    };
    let cwd_in_root = cwd.and_then(|c| c.canonicalize().ok()).filter(|c| {
        // A working directory in another checkout, such as a worktree
        // below the root, isn't in this repository.
        c.strip_prefix(&canon_root).is_ok_and(|rel| {
            !rel.as_os_str().is_empty() && !has_nested_git(&canon_root, code_roots, rel)
        })
    });

    let outside_err = |arg: &str| {
        anyhow::anyhow!(
            "`{flag}{arg}` is outside the repository; pass a path inside the repository"
        )
    };
    let nested_git_err = |arg: &str| {
        anyhow::anyhow!(
            "`{flag}{arg}` crosses a nested `.git` repository boundary; pass a path inside this repository"
        )
    };
    let fmt_rel = |rel: &Path| {
        let s = rel.to_string_lossy().replace('\\', "/");
        if s.is_empty() {
            ".".to_string()
        } else {
            s
        }
    };

    let mut out = Vec::new();
    for arg in args {
        let p = Path::new(arg);
        let lexical_rel = if p.is_absolute() {
            let norm = normalize_lexical(p);
            let Some(rel) = norm
                .strip_prefix(&canon_root)
                .or_else(|_| norm.strip_prefix(&lexical_root))
                .ok()
                .map(Path::to_path_buf)
                // A link outside the repository can lead into it, as `/tmp`
                // does on macOS. The shortest ancestor that resolves inside
                // the repository replaces the link.
                .or_else(|| {
                    let (dir, inside) = norm
                        .ancestors()
                        .filter_map(|dir| {
                            let canon = dir.canonicalize().ok()?;
                            let inside = canon.strip_prefix(&canon_root).ok()?;
                            Some((dir, inside.to_path_buf()))
                        })
                        .last()?;
                    let rest = norm.strip_prefix(dir).ok()?;
                    Some(normalize_lexical(&inside.join(rest)))
                })
            else {
                return Err(outside_err(arg));
            };
            rel
        } else if let Some(ref canon_cwd) = cwd_in_root {
            let cwd_norm = normalize_lexical(&canon_cwd.join(p));
            let Ok(cwd_rel) = cwd_norm.strip_prefix(&canon_root) else {
                return Err(outside_err(arg));
            };
            let cwd_rel = cwd_rel.to_path_buf();
            if canon_root.join(&cwd_rel).symlink_metadata().is_ok() {
                cwd_rel
            } else {
                let root_norm = normalize_lexical(&canon_root.join(p));
                match root_norm.strip_prefix(&canon_root) {
                    Ok(root_rel) if canon_root.join(root_rel).symlink_metadata().is_ok() => {
                        root_rel.to_path_buf()
                    }
                    _ => cwd_rel,
                }
            }
        } else {
            let root_norm = normalize_lexical(&canon_root.join(p));
            let Ok(rel) = root_norm.strip_prefix(&canon_root) else {
                return Err(outside_err(arg));
            };
            rel.to_path_buf()
        };

        if has_nested_git(&canon_root, code_roots, &lexical_rel) {
            return Err(nested_git_err(arg));
        }

        let candidate = canon_root.join(&lexical_rel);
        let Ok(meta) = candidate.symlink_metadata() else {
            bail!(
                "`{flag}{arg}` does not exist; pass an existing file or directory inside the repository"
            );
        };
        let canon_target = match candidate.canonicalize() {
            Ok(t) => t,
            Err(_) if meta.file_type().is_symlink() => return Err(outside_err(arg)),
            Err(err) => {
                return Err(err).with_context(|| format!("failed to resolve `{flag}{arg}`"));
            }
        };
        let Ok(canon_rel) = canon_target.strip_prefix(&canon_root) else {
            return Err(outside_err(arg));
        };
        if has_nested_git(&canon_root, code_roots, canon_rel) {
            return Err(nested_git_err(arg));
        }

        let lex_str = fmt_rel(&lexical_rel);
        let can_str = fmt_rel(canon_rel);
        if !out.contains(&lex_str) {
            out.push(lex_str);
        }
        if !out.contains(&can_str) {
            out.push(can_str);
        }
    }
    Ok(out)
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
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let lock = load_lock(root)?;
    let report = verify(root, &kg, &syms, &lock, &cfg);
    let card = ply_lsp::hover_for_symbol(&kg, &syms, &report, symbol)?;
    println!("{}", serde_json::to_string_pretty(&card)?);
    Ok(ExitCode::SUCCESS)
}

/// One row of `ply symbols`.
#[derive(Debug, PartialEq, Eq)]
struct SymbolRow {
    /// The anchor to write in a doc, or `None` when no anchor names the
    /// symbol alone (see [`SymbolIndex::anchor_for`]).
    anchor: Option<String>,
    /// The symbol's fully qualified name.
    symbol: String,
    kind: String,
    file: String,
    line: usize,
}

/// The symbols under `paths`, or every symbol when `paths` is empty, in
/// index order: by file, then by line.
fn symbol_rows(syms: &SymbolIndex, paths: &[String]) -> Vec<SymbolRow> {
    let listed: Vec<&ply_ast::SymbolRecord> = if paths.is_empty() {
        syms.symbols().iter().collect()
    } else {
        syms.symbols_in_paths(paths)
    };
    listed
        .into_iter()
        .map(|symbol| SymbolRow {
            anchor: syms.anchor_for(symbol),
            symbol: symbol.fqn.clone(),
            kind: symbol.kind.clone(),
            file: symbol.file.to_string_lossy().replace('\\', "/"),
            line: symbol.line,
        })
        .collect()
}

/// Lists the anchor that names each symbol, so that an author copies a name
/// that `ply check` resolves instead of guessing one and reading
/// `E_BROKEN_ANCHOR` or `E_AMBIGUOUS_ANCHOR`.
///
/// Text output is one symbol per line: the anchor, `file:line`, and the
/// kind, separated by tabs. A symbol that no anchor names alone is left out
/// of the text and counted on standard error; `--json` lists it with a null
/// `anchor`.
fn cmd_symbols(root: &Path, paths: &[String], json_out: bool) -> Result<ExitCode> {
    let cfg = PlyConfig::load_or_default(root)?;
    let syms = SymbolIndex::build_from_repo(root, &cfg.project.code)?;
    let paths = target_paths(root, &cfg.project.code, "", paths)?;
    let rows = symbol_rows(&syms, &paths);

    if json_out {
        let rows: Vec<serde_json::Value> = rows
            .iter()
            .map(|row| {
                serde_json::json!({
                    "anchor": row.anchor,
                    "symbol": row.symbol,
                    "kind": row.kind,
                    "file": row.file,
                    "line": row.line,
                })
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&rows)?);
        return Ok(ExitCode::SUCCESS);
    }

    for row in &rows {
        if let Some(anchor) = &row.anchor {
            println!("{anchor}\t{}:{}\t{}", row.file, row.line, row.kind);
        }
    }
    let unnamed = rows.iter().filter(|row| row.anchor.is_none()).count();
    if unnamed > 0 {
        eprintln!(
            "{unnamed} symbols share a full name and a file with another symbol, so no anchor names one of them alone; `--json` lists them"
        );
    }
    if rows.is_empty() {
        let scope = if paths.is_empty() {
            String::new()
        } else {
            format!(" under {}", paths.join(", "))
        };
        eprintln!(
            "no symbols are indexed{scope}; `ply symbols` reads the code roots in ply.toml ({})",
            cfg.project.code.join(", ")
        );
    }
    Ok(ExitCode::SUCCESS)
}

fn cmd_ui(root: &Path, port: u16) -> Result<ExitCode> {
    let server = ply_ui::UiServer::bind(root, port)?;
    println!(
        "ply ui: serving {} at {} (read-only; press Ctrl-C to stop)",
        root.display(),
        server.url()
    );
    server.run();
    Ok(ExitCode::SUCCESS)
}

fn cmd_build(root: &Path, out: &Path) -> Result<ExitCode> {
    let summary = ply_ui::build_site(root, out)?;
    println!(
        "ply build: wrote {} docs to {} ({}). Open index.html in a browser, or publish the directory.",
        summary.docs,
        summary.out.display(),
        summary.files.join(", ")
    );
    Ok(ExitCode::SUCCESS)
}

fn cmd_mcp(manifest: bool) -> Result<ExitCode> {
    if manifest {
        let tools = ply_mcp::advertised_tools();
        println!("{}", serde_json::to_string_pretty(&tools)?);
        return Ok(ExitCode::SUCCESS);
    }
    bail!(
        "the stdio MCP server is not implemented yet (planned for Deliverable 7); pass `--manifest` to inspect the advertised tool schemas"
    );
}

#[cfg(test)]
mod tests {
    use ply_core::{render_pr_markdown, TargetCoverage};

    use super::*;

    fn git(root: &Path, args: &[&str]) {
        let out = Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .unwrap();
        assert!(
            out.status.success(),
            "git {:?} failed: {}",
            args,
            String::from_utf8_lossy(&out.stderr)
        );
    }

    fn init_fixture_repo(name: &str) -> PathBuf {
        let root = env::temp_dir().join(format!("ply-cli-{name}-{}", std::process::id()));
        if root.exists() {
            fs::remove_dir_all(&root).unwrap();
        }
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("docs/invariants")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            root.join("ply.toml"),
            "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n",
        )
        .unwrap();
        fs::write(
            root.join("docs/invariants/charge.md"),
            "---\nid: inv/charge\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Charge invariant\n\n## Guarantees\n\n[[sym:charge]] must always add the flat fee.\n",
        )
        .unwrap();

        git(&root, &["init", "-b", "main"]);
        git(&root, &["config", "user.email", "test@example.com"]);
        git(&root, &["config", "user.name", "Test"]);
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "initial"]);
        root
    }

    /// A mistyped path once produced a bundle with no direct matches and no
    /// warning, so an agent could not tell "nothing governs this file" from
    /// "this file was not found".
    #[test]
    fn context_rejects_a_target_path_that_does_not_exist() {
        let root = env::temp_dir().join(format!("ply-cli-test-{}", std::process::id()));
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/graph.rs"), "").unwrap();
        let args = |a: &[&str]| a.iter().map(|s| s.to_string()).collect::<Vec<_>>();

        let ok = target_paths(&root, &[], "--for ", &args(&["./src/graph.rs", "src"]));
        let typo = target_paths(
            &root,
            &[],
            "--for ",
            &args(&["src/graph.rs", "src/grpah.rs"]),
        );
        let absolute = root.join("src/graph.rs").to_string_lossy().to_string();
        let abs = target_paths(&root, &[], "--for ", &[absolute]);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(ok.unwrap(), vec!["src/graph.rs", "src"]);
        assert_eq!(abs.unwrap(), vec!["src/graph.rs"]);
        let err = typo.unwrap_err().to_string();
        assert!(err.contains("src/grpah.rs"), "{err}");
    }

    /// If one developer upgrades Ply and another doesn't, an ack by the older
    /// build would put back hashes that the newer one can't compare, and the
    /// two would overwrite each other's lock on every ack.
    #[test]
    fn ack_refuses_a_lock_that_a_newer_build_wrote() {
        let root = init_fixture_repo("ack-newer-rules");
        let path = root.join(LOCK_PATH);
        let current = fs::read_to_string(&path).unwrap();
        let version = ply_ast::lang::by_name("rust").unwrap().hash_rules();
        let written_by = |v: u32| {
            let other = current.replace(&format!("\"rust-{version}\""), &format!("\"rust-{v}\""));
            assert_ne!(other, current);
            other
        };

        fs::write(&path, written_by(version + 1)).unwrap();
        let refused = [
            cmd_ack(&root, &[], false),
            cmd_ack(&root, &["inv/charge".to_string()], false),
        ];
        let after = fs::read_to_string(&path).unwrap();
        fs::write(&path, written_by(version - 1)).unwrap();
        let upgraded = cmd_ack(&root, &[], false).map(|_| fs::read_to_string(&path).unwrap());
        fs::remove_dir_all(&root).unwrap();

        for result in refused {
            let err = result.unwrap_err().to_string();
            assert!(err.contains("upgrade Ply"), "{err}");
        }
        let newer = written_by(version + 1);
        assert_eq!(after, newer, "a refused ack must not write the lock");
        assert_eq!(upgraded.unwrap(), current);
    }

    /// The lock's diff is the list of what a change accepted. A formatting edit
    /// accepts nothing, so it must not add a line to that diff, whichever docs
    /// the ack names.
    #[test]
    fn a_formatting_edit_and_ack_leave_the_lock_unchanged() {
        let root = init_fixture_repo("ack-formatting");
        let lock = || fs::read_to_string(root.join(LOCK_PATH)).unwrap();
        let before = lock();
        let edit = |body: &str| {
            let code = format!("pub fn charge(amount: u64) -> u64 {{\n{body}\n}}\n");
            fs::write(root.join("src/lib.rs"), code).unwrap();
        };
        edit("    // The flat fee.\n    amount  +  1");
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let full = lock();
        assert_eq!(
            cmd_ack(&root, &["inv/charge".to_string()], false).unwrap(),
            ExitCode::SUCCESS
        );
        let scoped = lock();
        edit("    amount + 2");
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let edited = lock();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(full, before);
        assert_eq!(scoped, before);
        let src = |lock: &str| match ply_core::parse_lock(lock).unwrap() {
            LockState::Loaded(lock) => lock.binds.into_values().next().unwrap().src,
            other => panic!("{other:?}"),
        };
        assert!(src(&before).is_some());
        assert_ne!(src(&edited), src(&before), "a real edit records its text");
    }

    /// The first ack after the upgrade to version 5 rewrites every record and
    /// accepts nothing. It has to say why the file changed, or the author of
    /// the ack reads "nothing changed" over a diff of the whole lock.
    #[test]
    fn the_first_ack_on_a_version_4_lock_counts_the_text_hashes_it_adds() {
        let root = init_fixture_repo("ack-version-4");
        let path = root.join(LOCK_PATH);
        let current = fs::read_to_string(&path).unwrap();
        let loaded = || match load_lock(&root).unwrap() {
            LockState::Loaded(lock) => lock,
            other => panic!("{other:?}"),
        };
        let new = loaded();
        let mut old = new.clone();
        old.binds.values_mut().for_each(|r| r.src = None);
        let v4 = old.render().unwrap();
        fs::write(&path, v4.replace("{\"ply_lock\":5}", "{\"ply_lock\":4}")).unwrap();
        let read = loaded();
        let strict = cmd_check(&root, true, false).unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let after = fs::read_to_string(&path).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(strict, ExitCode::SUCCESS, "the upgrade alone must pass");
        assert_eq!(text_hashes_added(&read, &new), 1);
        assert_eq!(text_hashes_added(&new, &new), 0);
        assert_eq!(after, current);
    }

    /// The pull request that upgrades Ply holds one `ply ack`. A reviewer has to
    /// find the one anchor whose text changed in it, with its code diff, among
    /// the records that only got new hashes.
    #[test]
    fn an_upgrade_lists_only_the_anchors_whose_text_changed() {
        let root = init_fixture_repo("upgrade-diff");
        let (code, path) = (root.join("src/lib.rs"), root.join(LOCK_PATH));
        let v1 = "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n\npub fn refund(amount: u64) -> u64 {\n    amount\n}\n";
        fs::write(&code, v1).unwrap();
        fs::write(
            root.join("docs/refund.md"),
            "---\nid: spec/refund\nkind: spec\n---\n\n# Refund\n\n[[sym:refund]] returns the amount.\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let loaded = || match load_lock(&root).unwrap() {
            LockState::Loaded(lock) => lock,
            other => panic!("{other:?}"),
        };
        let mut old = loaded();
        assert_eq!(old.binds.len(), 2);
        for record in old.binds.values_mut() {
            record.rules = Some("rust-0".parse().unwrap());
            record.sig = "0".repeat(16);
            record.body = "1".repeat(16);
        }
        fs::write(&path, old.render().unwrap()).unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "base"]);

        let acked = |text: &str| {
            fs::write(&path, old.render().unwrap()).unwrap();
            fs::write(&code, text).unwrap();
            assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
            build_diff_report(&root, "HEAD", true).unwrap()
        };
        let (kg, upgrade) = acked(v1);
        let upgrade_md = render_pr_markdown(&upgrade, &kg);
        let (_, edited) = acked(&v1.replace("amount + 1", "amount + 2"));
        fs::remove_dir_all(&root).unwrap();

        assert!(upgrade.is_clean(), "{upgrade_md}");
        assert!(upgrade_md.contains("behind 2 lock records is unchanged"));

        assert_eq!(edited.acknowledged.carried_over, 1);
        assert!(edited.acknowledged.rehashed.is_empty());
        let [r] = edited.acknowledged.reacked.as_slice() else {
            panic!("{:#?}", edited.acknowledged);
        };
        assert_eq!((r.doc.as_str(), r.text_changed), ("inv/charge", true));
        let [evidence] = edited.evidence.as_slice() else {
            panic!("{:#?}", edited.evidence);
        };
        assert_eq!(evidence.kind, "source_text");
        let diff = evidence.symbol_diff.as_deref().unwrap();
        assert!(diff.contains("+    amount + 2"), "{diff}");
    }

    /// A reviewer who reads "no rule edits" doesn't open the rule. When the
    /// rules names in two lock records don't show that their hashes can be
    /// compared, an edited invariant still opens the report with a caution,
    /// whichever side lacks the name or has another one.
    #[test]
    fn an_edited_rule_is_a_caution_whatever_rules_its_records_name() {
        let root = init_fixture_repo("rehashed-rule");
        let doc = root.join("docs/invariants/charge.md");
        let path = root.join(LOCK_PATH);
        let current = ply_core::HashRules::doc().to_string();
        let name_rules = |rules: Option<&str>| {
            let mut lock = match load_lock(&root).unwrap() {
                LockState::Loaded(lock) => lock,
                other => panic!("{other:?}"),
            };
            assert_eq!(lock.docs.len(), 1);
            for record in lock.docs.values_mut() {
                record.rules = rules.map(|r| r.parse().unwrap());
            }
            fs::write(&path, lock.render().unwrap()).unwrap();
        };
        let original = fs::read_to_string(&doc).unwrap();
        let edited = original.replace("must always add", "may skip");
        assert_ne!(original, edited);

        let report = |base: Option<&str>, head: Option<&str>, text: &str| {
            fs::write(&doc, &original).unwrap();
            // The case before this one can leave a lock that `ply ack` refuses.
            fs::remove_file(&path).unwrap();
            assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
            name_rules(base);
            git(&root, &["add", "."]);
            git(&root, &["commit", "--allow-empty", "-m", "base"]);
            fs::write(&doc, text).unwrap();
            assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
            name_rules(head);
            let (kg, report) = build_diff_report(&root, "HEAD", false).unwrap();
            render_pr_markdown(&report, &kg)
        };
        let current = Some(current.as_str());
        let edits: Vec<String> = [
            (None, current),
            (Some("doc-0"), current),
            (current, None),
            (current, Some("doc-0")),
            (current, Some("doc-99")),
        ]
        .map(|(base, head)| report(base, head, &edited))
        .to_vec();
        let upgrade_only = report(None, current, &original);
        // The edit without an ack, under a lock that other rules wrote.
        fs::write(&doc, &edited).unwrap();
        name_rules(Some("doc-0"));
        let (kg, unacked) = build_diff_report(&root, "HEAD", false).unwrap();
        let unacked = render_pr_markdown(&unacked, &kg);
        fs::remove_dir_all(&root).unwrap();
        // The hashes can't be compared. The text in git can.
        let words = "<del>must always add</del> <ins><b>may skip</b></ins> the flat fee.";
        assert!(unacked.contains("Can't compare"), "{unacked}");
        assert!(unacked.contains(words), "{unacked}");

        for md in edits {
            assert!(md.starts_with("> [!CAUTION]"), "{md}");
            assert!(!md.contains("no rule edits"), "{md}");
            assert!(md.contains("might have been altered"), "{md}");
            assert!(md.contains("text Ply can't compare"), "{md}");
            assert!(md.contains(words), "{md}");
            assert!(md.contains("<sub>binding</sub>"), "{md}");
        }
        assert!(!upgrade_only.contains("CAUTION"), "{upgrade_only}");
    }

    /// The comment is where a reviewer decides. It once said only that the
    /// wording was edited, and its job summary link led to the same sentence,
    /// so the reviewer had to find the weakened word in another tab.
    #[test]
    fn an_edited_rule_shows_its_changed_words_before_and_after_the_ack() {
        let root = init_fixture_repo("rule-wording");
        let doc = root.join("docs/invariants/charge.md");
        let edited = fs::read_to_string(&doc)
            .unwrap()
            .replace("must always add", "should usually add");
        fs::write(&doc, edited).unwrap();

        let (kg, unacked) = build_diff_report(&root, "main", false).unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let (_, acked) = build_diff_report(&root, "main", false).unwrap();
        let comments = [&unacked, &acked].map(|report| render_pr_markdown(report, &kg));
        let summary = render_job_summary_markdown(&acked, &kg, &RenderOptions::default());
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(unacked.counts.unacknowledged, 1, "{unacked:?}");
        assert_eq!(acked.acknowledged.intent_changed, ["inv/charge"]);
        let words = "<del>must always</del> <ins><b>should usually</b></ins> add the flat fee.";
        for md in comments.iter().chain([&summary]) {
            assert!(md.contains(words), "{md}");
            assert!(md.contains("<sub>Line 12</sub>"), "{md}");
        }
    }

    /// Moving a rule while weakening it, and deleting it, are the two edits
    /// that leave nothing to compare at the doc's own path. Here the rule moves
    /// over another doc, so its path on the base holds the wrong text.
    #[test]
    fn a_rule_that_moved_or_was_deleted_is_compared_with_its_earlier_file() {
        let root = init_fixture_repo("rule-moved");
        fs::write(
            root.join("docs/billing.md"),
            "---\nid: spec/billing\nkind: spec\n---\n\n# Billing\n\nAnother doc.\n",
        )
        .unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "another doc"]);
        let old = root.join("docs/invariants/charge.md");
        let text = fs::read_to_string(&old).unwrap();
        fs::write(
            root.join("docs/billing.md"),
            text.replace("must always", "may"),
        )
        .unwrap();
        fs::remove_file(&old).unwrap();
        git(&root, &["add", "."]);
        let (_, moved) = build_diff_report(&root, "main", false).unwrap();

        fs::remove_file(root.join("docs/billing.md")).unwrap();
        let (kg, deleted) = build_diff_report(&root, "main", false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(moved.rule_edits.len(), 1);
        assert_eq!(moved.rule_edits[0].doc_path, "docs/billing.md");
        assert_eq!(moved.rule_edits[0].passages.len(), 1);
        assert!(moved.rule_edits[0].passages[0]
            .before
            .contains("must always"));
        assert!(moved.rule_edits[0].passages[0].after.contains("may"));

        let md = render_pr_markdown(&deleted, &kg);
        assert!(md.contains("`docs/invariants/charge.md` (deleted)"), "{md}");
        assert!(md.contains("must always add the flat fee.</del>"), "{md}");
    }

    /// An edit that reached the base without an ack is acknowledged by the
    /// next `ply ack`, in a pull request that never touched the rule. Its
    /// reviewer must not look for an edit that isn't there.
    #[test]
    fn acknowledging_an_edit_that_is_already_on_the_base_says_so() {
        let root = init_fixture_repo("rule-late-ack");
        let doc = root.join("docs/invariants/charge.md");
        let edited = fs::read_to_string(&doc).unwrap().replace("must", "may");
        fs::write(&doc, edited).unwrap();
        git(&root, &["commit", "-am", "edit without an ack"]);
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);

        let (kg, report) = build_diff_report(&root, "main", false).unwrap();
        let md = render_pr_markdown(&report, &kg);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.acknowledged.intent_changed, ["inv/charge"]);
        assert!(
            md.contains("doesn't change the wording of **Charge invariant**: the text is the same as on `main`"),
            "{md}"
        );
        assert!(!md.contains("before and after"), "{md}");
    }

    /// A name that matches two symbols has no single card. Printing a merged
    /// card would bind docs to code that they do not describe.
    #[test]
    fn hover_cli_rejects_an_ambiguous_name() {
        let root = init_fixture_repo("hover-ambiguous");
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\npub mod other {\n    pub fn charge(amount: u64) -> u64 {\n        amount\n    }\n}\n",
        )
        .unwrap();

        let ambiguous = cmd_hover(&root, "charge");
        let qualified = cmd_hover(&root, "other::charge");
        fs::remove_dir_all(&root).unwrap();

        let err = ambiguous.unwrap_err().to_string();
        assert!(err.contains("matches 2 symbols"), "{err}");
        assert!(err.contains("other::charge"), "{err}");
        assert_eq!(qualified.unwrap(), ExitCode::SUCCESS);
    }

    #[test]
    fn pr_report_clean_branch_is_one_line() {
        let root = init_fixture_repo("pr-clean");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(root.join("src/unrelated.rs"), "pub fn other() {}\n").unwrap();

        let (kg, report) = build_diff_report(&root, "main", true).unwrap();
        let md = render_pr_markdown(&report, &kg);
        fs::remove_dir_all(&root).unwrap();

        assert!(report.is_clean(), "{report:?}");
        assert!(report.evidence.is_empty());
        assert_eq!(md.lines().count(), 1, "expected 1 line, got:\n{md}");
        assert!(md.starts_with("Ply: **No anchored code changed**"), "{md}");
    }

    /// A repository whose `main` holds, next to the binding doc on `charge`,
    /// an advisory doc that anchors a function in a crate of its own, a script,
    /// and a directory, and files that no doc anchors. `feature` is checked out.
    fn tracking_fixture(name: &str) -> PathBuf {
        let root = init_fixture_repo(name);
        for (rel, text) in [
            (
                "ply.toml",
                "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\".\"]\n",
            ),
            (
                "docs/notes.md",
                "# Notes\n\n[[sym:fee]], [[file:eval/lib.sh]], and [[file:folder]].\n",
            ),
            (
                "crates/fees/Cargo.toml",
                "[package]\nname = \"fee-rules\"\nversion = \"0.1.0\"\n",
            ),
            (
                "crates/fees/src/lib.rs",
                "pub fn fee() -> u64 {\n    1\n}\n",
            ),
            ("eval/lib.sh", "echo anchored by its path\n"),
            ("eval/other.sh", "echo anchored by nothing\n"),
            ("folder/inside.sh", "echo in an anchored directory\n"),
            ("vendor/pay.rs", "pub fn charge() {}\n"),
        ] {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "more docs and code"]);
        git(&root, &["checkout", "-b", "feature"]);
        root
    }

    /// Commits `change` alone on top of `main`, and gives the report on it
    /// with the number of tracked files and of changed files.
    fn report_on(root: &Path, change: &dyn Fn(&Path)) -> (String, PrReport, (usize, usize)) {
        git(root, &["reset", "-q", "--hard", "main"]);
        change(root);
        git(root, &["add", "-A"]);
        git(root, &["commit", "-qm", "change"]);
        let (kg, report) = build_diff_report(root, "main", false).unwrap();
        let count = report.changed_files.unwrap();
        let count = (count.tracked, count.total);
        (render_pr_markdown(&report, &kg), report, count)
    }

    fn append(root: &Path, rel: &str, text: &str) {
        let old = fs::read_to_string(root.join(rel)).unwrap_or_default();
        fs::write(root.join(rel), old + text).unwrap();
    }

    /// One row of a table of changes: what it does, the change, and the
    /// expected number of tracked files and of changed files.
    type CountCase<'a> = (&'a str, &'a dyn Fn(&Path), (usize, usize));

    fn assert_counts(root: &Path, cases: &[CountCase]) {
        for (what, change, expected) in cases {
            let (md, _, count) = report_on(root, *change);
            assert_eq!(count, *expected, "{what}:\n{md}");
            // Each report says so, whether or not it found anything.
            let (tracked, total) = expected;
            let clause =
                format!("Ply tracks code or rules in {tracked} of the {total} changed file");
            assert!(md.contains(&clause), "{what}:\n{md}");
        }
    }

    /// On a pull request with 106 changed files, the report said "All clear"
    /// while Ply compared none of them. A reviewer has to be able to tell that
    /// from a change that was compared and left every doc true. It stays a
    /// statement: the strictest gate passes.
    #[test]
    fn a_change_that_ply_does_not_track_is_not_called_all_clear() {
        let root = tracking_fixture("tracks-none");
        let (md, report, count) = report_on(&root, &|root| {
            append(root, "docs/notes.md", "\nAn advisory doc's text.\n");
            append(root, "eval/other.sh", "echo edited\n");
            append(root, "eval/new.sh", "echo added\n");
        });
        let gate = diff_gate(&root, FailOn::Strict);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(count, (0, 3));
        assert!(report.is_clean(), "{report:?}");
        assert_eq!(
            md,
            "Ply: **No tracked files changed** — Ply tracks code or rules in 0 of the 3 changed files, so this report says nothing about them (compared against `main`)."
        );
        let text = clean_summary(&report);
        assert!(text.contains("in 0 of the 3 changed files"), "{text}");
        assert!(!text.contains("no anchored code"), "{text}");
        assert_eq!(gate, ExitCode::SUCCESS);
    }

    /// Ply can speak for part of the change: at least one changed file holds
    /// something that a doc anchors, and that part is unchanged. Files that only `main` changed aren't part of the change.
    #[test]
    fn a_clean_report_counts_the_changed_files_that_ply_tracks() {
        let root = tracking_fixture("tracks-some");
        let beside_charge = |root: &Path| append(root, "src/lib.rs", "pub fn other() {}\n");
        let (all, report, all_count) = report_on(&root, &beside_charge);
        let text = clean_summary(&report);
        let (some, _, some_count) = report_on(&root, &|root| {
            beside_charge(root);
            append(root, "eval/other.sh", "echo edited\n");
            append(root, "README.md", "# Fixture\n");
        });

        // The base has no record of a file that the branch adds and anchors.
        let (_, _, added_count) = report_on(&root, &|root| {
            append(root, "src/added.rs", "pub fn added() {}\n");
            append(root, "docs/notes.md", "\n[[sym:added]]\n");
        });
        report_on(&root, &|root| {
            beside_charge(root);
            append(root, "eval/other.sh", "echo edited\n");
            append(root, "README.md", "# Fixture\n");
        });

        git(&root, &["checkout", "-q", "main"]);
        append(&root, "src/later.rs", "pub fn later() {}\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "only on main"]);
        git(&root, &["checkout", "-q", "feature"]);
        let (_, after_main_moved) = build_diff_report(&root, "main", false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(all_count, (1, 1));
        assert_eq!(
            all,
            "Ply: **No anchored code changed** — Ply tracks code or rules in 1 of the 1 changed file, and it compares only the anchored parts. A change to something that they use, such as a constant, isn't reported (compared against `main`)."
        );
        assert!(text.contains("no anchored code or rules changed"), "{text}");
        assert!(text.contains("in 1 of the 1 changed file, and"), "{text}");
        assert_eq!(some_count, (1, 3));
        assert_eq!(added_count, (1, 2));
        assert!(
            some.starts_with("Ply: **No anchored code changed**"),
            "{some}"
        );
        let count = after_main_moved.changed_files.unwrap();
        assert_eq!((count.tracked, count.total), (1, 3));
    }

    /// A doc limits retries and anchors the function that applies the limit,
    /// which reads it from a constant. Raising the constant breaks the rule, and
    /// Ply doesn't follow the name, so the report has no finding. It must not
    /// reassure the reviewer. When the doc anchors the constant too, the same
    /// change is a finding.
    #[test]
    fn a_changed_constant_behind_an_anchored_function_is_not_called_clear() {
        let root = init_fixture_repo("constant-behind-function");
        let code = |limit: u32| {
            format!(
                "pub const MAX_ATTEMPTS: u32 = {limit};\npub fn should_retry(attempt: u32) -> bool {{\n    attempt < MAX_ATTEMPTS\n}}\n"
            )
        };
        let mut reports = Vec::new();
        for (branch, anchors) in [
            ("function-only", "[[sym:should_retry]]"),
            (
                "with-constant",
                "[[sym:should_retry]], [[sym:MAX_ATTEMPTS]]",
            ),
        ] {
            git(&root, &["checkout", "-q", "-f", "-B", branch, "main"]);
            fs::write(root.join("src/retry.rs"), code(3)).unwrap();
            fs::write(
                root.join("docs/retry.md"),
                format!("---\nkind: invariant\n---\n\n# Retries\n\nAt most three attempts: {anchors}.\n"),
            )
            .unwrap();
            assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
            git(&root, &["add", "-A"]);
            git(&root, &["commit", "-qm", "retry rule"]);
            fs::write(root.join("src/retry.rs"), code(5)).unwrap();
            let (kg, report) = build_diff_report(&root, branch, false).unwrap();
            reports.push((render_pr_markdown(&report, &kg), report));
        }
        fs::remove_dir_all(&root).unwrap();

        let (md, report) = &reports[0];
        assert!(report.is_clean(), "{md}");
        assert!(md.contains("compares only the anchored parts"), "{md}");
        assert!(md.contains("such as a constant, isn't reported"), "{md}");
        let (md, report) = &reports[1];
        assert!(!report.is_clean(), "{md}");
        assert!(md.contains("MAX_ATTEMPTS"), "{md}");
    }

    /// The branch has no file to look at, so the count comes from the lock at
    /// the base. A change that deletes what a doc cites gets a finding, and a
    /// count of 0 next to it would contradict the finding.
    #[test]
    fn a_deleted_file_counts_by_what_the_base_recorded_in_it() {
        fn delete(rel: &'static str) -> impl Fn(&Path) {
            move |root| fs::remove_file(root.join(rel)).unwrap()
        }
        let root = tracking_fixture("tracks-deleted");
        assert_counts(
            &root,
            &[
                ("the anchored function", &delete("src/lib.rs"), (1, 1)),
                (
                    "the crate of the anchored function, with its manifest",
                    &|root| fs::remove_dir_all(root.join("crates/fees")).unwrap(),
                    (1, 2),
                ),
                (
                    "the function and its anchor, acknowledged",
                    &|root| {
                        fs::remove_file(root.join("crates/fees/src/lib.rs")).unwrap();
                        fs::write(root.join("docs/notes.md"), "# Notes\n").unwrap();
                        assert_eq!(cmd_ack(root, &[], false).unwrap(), ExitCode::SUCCESS);
                    },
                    // The function's file, the advisory doc, and the lock.
                    (1, 3),
                ),
                ("the anchored script", &delete("eval/lib.sh"), (1, 1)),
                (
                    "the binding doc",
                    &delete("docs/invariants/charge.md"),
                    (1, 1),
                ),
                ("an advisory doc", &delete("docs/notes.md"), (0, 1)),
                ("an unanchored script", &delete("eval/other.sh"), (0, 1)),
                (
                    "a file that the index skips, with a function of the same name",
                    &delete("vendor/pay.rs"),
                    (0, 1),
                ),
                (
                    "only the function, from a file that stays",
                    &|root| fs::write(root.join("src/lib.rs"), "pub fn other() {}\n").unwrap(),
                    (1, 1),
                ),
            ],
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// GitHub counts a renamed file once, and so does the report. Either path
    /// makes the file tracked: an anchor that names the old path breaks, which
    /// is a finding about this file.
    #[test]
    fn a_renamed_file_counts_once() {
        fn rename(from: &'static str, to: &'static str) -> impl Fn(&Path) {
            move |root| fs::rename(root.join(from), root.join(to)).unwrap()
        }
        let root = tracking_fixture("tracks-renamed");
        assert_counts(
            &root,
            &[
                (
                    "the anchored function's file",
                    &rename("src/lib.rs", "src/main.rs"),
                    (1, 1),
                ),
                (
                    "the binding doc",
                    &rename("docs/invariants/charge.md", "docs/invariants/fees.md"),
                    (1, 1),
                ),
                (
                    "a script that a doc anchors by its old path",
                    &rename("eval/lib.sh", "eval/common.sh"),
                    (1, 1),
                ),
                (
                    "an unanchored script",
                    &rename("eval/other.sh", "eval/another.sh"),
                    (0, 1),
                ),
            ],
        );
        fs::remove_dir_all(&root).unwrap();
    }

    /// An anchor on a directory checks that the directory exists and compares
    /// nothing inside it, which `ply check` says in `N_DIRECTORY_NOT_HASHED`.
    /// Counting the files inside as tracked would turn an edit that Ply never
    /// looked at into an all clear.
    #[test]
    fn a_file_in_an_anchored_directory_is_not_counted_as_tracked() {
        let root = tracking_fixture("tracks-directory");
        let (inside, inside_report, inside_count) =
            report_on(&root, &|root| append(root, "folder/inside.sh", "exit 1\n"));
        let (_, by_path_report, by_path_count) =
            report_on(&root, &|root| append(root, "eval/lib.sh", "exit 1\n"));
        fs::remove_dir_all(&root).unwrap();

        assert!(inside_report.is_clean(), "{inside_report:?}");
        assert_eq!(inside_count, (0, 1));
        assert!(
            inside.starts_with("Ply: **No tracked files changed**"),
            "{inside}"
        );
        // The same edit under an anchor that names the file is a finding.
        assert_eq!(by_path_report.unacknowledged.len(), 1);
        assert_eq!(by_path_count, (1, 1));
    }

    /// Zero ceremony: a repository that never ran `ply init` gets a report too,
    /// and the report doesn't claim that anything was compared.
    #[test]
    fn a_repository_without_ply_toml_or_anchors_gets_the_count() {
        let root = init_fixture_repo("tracks-no-config");
        git(&root, &["rm", "-rq", "ply.toml", ".ply", "docs/invariants"]);
        append(&root, "README.md", "# Fixture\n");
        git(&root, &["add", "."]);
        git(&root, &["commit", "-qm", "plain repository"]);
        git(&root, &["checkout", "-qb", "feature"]);
        let (md, _, count) = report_on(&root, &|root| {
            append(root, "src/lib.rs", "pub fn other() {}\n");
            append(root, "README.md", "More.\n");
        });
        let gate = diff_gate(&root, FailOn::Strict);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(count, (0, 2));
        assert!(md.starts_with("Ply: **No tracked files changed**"), "{md}");
        assert_eq!(gate, ExitCode::SUCCESS);
    }

    /// In a monorepo, Ply reads one folder, and the reviewer reads the whole
    /// pull request. Counting only the folder's files would hide the rest. A
    /// path outside it must not be taken for a tracked path inside it, whatever
    /// `diff.relative` says.
    #[test]
    fn files_outside_the_ply_root_count_as_changed_and_not_as_tracked() {
        let top = init_fixture_repo("tracks-monorepo");
        let ply_root = top.join("apps/billing");
        fs::create_dir_all(&ply_root).unwrap();
        for name in ["ply.toml", ".ply", "docs", "src", "Cargo.toml"] {
            fs::rename(top.join(name), ply_root.join(name)).unwrap();
        }
        append(&top, "src.rs", "pub fn top() {}\n");
        fs::create_dir_all(top.join("src")).unwrap();
        append(&top, "src/lib.rs", "pub fn top() {}\n");
        git(&top, &["add", "-A"]);
        git(&top, &["commit", "-qm", "monorepo"]);
        git(&top, &["config", "diff.relative", "true"]);
        git(&top, &["checkout", "-qb", "feature"]);

        append(&top, "src/lib.rs", "pub fn other() {}\n");
        append(&top, "src.rs", "pub fn other() {}\n");
        git(&top, &["commit", "-qam", "outside the Ply root"]);
        let (_, outside) = build_diff_report(&ply_root, "main", false).unwrap();
        append(&ply_root, "src/lib.rs", "pub fn other() {}\n");
        git(&top, &["commit", "-qam", "inside the Ply root"]);
        let (_, both) = build_diff_report(&ply_root, "main", false).unwrap();
        fs::remove_dir_all(&top).unwrap();

        let count = |report: PrReport| report.changed_files.map(|c| (c.tracked, c.total));
        assert_eq!(count(outside), Some((0, 2)));
        assert_eq!(count(both), Some((1, 3)));
    }

    /// A partial clone can lack the file that the count needs. A number that
    /// leaves the file out would be wrong, and an error would fail a job that
    /// has nothing to do with the count, so the report says that it has none.
    #[test]
    fn a_count_that_git_cannot_finish_is_left_out_and_fails_nothing() {
        let root = tracking_fixture("tracks-missing-blob");
        let drop_function =
            |root: &Path| fs::write(root.join("src/lib.rs"), "pub fn other() {}\n").unwrap();
        let (_, counted, _) = report_on(&root, &drop_function);

        let blob = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["rev-parse", "main:src/lib.rs"])
            .output()
            .unwrap();
        let blob = String::from_utf8(blob.stdout).unwrap();
        let (dir, file) = blob.trim().split_at(2);
        fs::remove_file(root.join(".git/objects").join(dir).join(file)).unwrap();
        let (kg, uncounted) = build_diff_report(&root, "main", false).unwrap();
        let md = render_pr_markdown(&uncounted, &kg);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(uncounted.changed_files, None);
        assert_eq!(uncounted.unacknowledged, counted.unacknowledged);
        assert!(
            md.contains("Ply couldn't count the changed files that it tracks"),
            "{md}"
        );
        assert!(!md.contains(" of the "), "{md}");
    }

    #[test]
    fn pr_report_moves_body_drift_from_unacknowledged_to_acknowledged_with_evidence() {
        let root = init_fixture_repo("pr-drift");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 2\n}\n",
        )
        .unwrap();

        // Before `ply ack`: listed under "Needs review" with paired evidence.
        let (kg, before) = build_diff_report(&root, "main", true).unwrap();
        let md_before = render_pr_markdown(&before, &kg);
        assert_eq!(before.counts.unacknowledged, 1);
        assert_eq!(before.counts.acknowledgments, 0);
        assert!(md_before.starts_with("> [!WARNING]\n"), "{md_before}");
        assert!(md_before.contains("#### Needs review (1)"), "{md_before}");
        assert!(
            !md_before.contains("#### Binding rules to spot-check"),
            "{md_before}"
        );
        assert!(md_before.contains("`charge`"), "{md_before}");
        assert!(
            md_before.contains("must always add the flat fee"),
            "1-line claim should appear in PR comment:\n{md_before}"
        );
        assert_eq!(before.evidence.len(), 1);
        let ev = &before.evidence[0];
        assert_eq!(ev.status, DriftStatus::Unacknowledged);
        assert_eq!(ev.section_heading.as_deref(), Some("## Guarantees"));
        assert!(ev.section_text.contains("must always add the flat fee"));
        let diff = ev.symbol_diff.as_deref().unwrap();
        assert!(diff.contains("-    amount + 1"), "{diff}");
        assert!(diff.contains("+    amount + 2"), "{diff}");

        // After `ply ack`: moves to "Binding rules to spot-check" with paired evidence.
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let (kg, after) = build_diff_report(&root, "main", true).unwrap();
        let md_after = render_pr_markdown(&after, &kg);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(after.counts.unacknowledged, 0);
        assert_eq!(after.counts.acknowledgments, 1);
        assert_eq!(after.counts.drift_acknowledged, 1);
        assert!(md_after.starts_with("> [!NOTE]\n"), "{md_after}");
        assert!(!md_after.contains("#### Needs review"), "{md_after}");
        assert!(
            md_after.contains("#### Binding rules to spot-check (1)"),
            "{md_after}"
        );
        assert!(md_after.contains("`charge`"), "{md_after}");
        assert!(md_after.contains("Author reviewed"), "{md_after}");
        assert_eq!(after.evidence.len(), 1);
        let ev_after = &after.evidence[0];
        assert_eq!(ev_after.status, DriftStatus::Acknowledged);
        assert!(ev_after
            .section_text
            .contains("must always add the flat fee"));
        let diff_after = ev_after.symbol_diff.as_deref().unwrap();
        assert!(diff_after.contains("-    amount + 1"), "{diff_after}");
        assert!(diff_after.contains("+    amount + 2"), "{diff_after}");
    }

    #[test]
    fn pr_report_lists_added_binding_docs() {
        let root = init_fixture_repo("pr-binding-add");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(
            root.join("docs/invariants/new-rule.md"),
            "---\nid: inv/new-rule\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# New rule\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);

        let (kg, report) = build_diff_report(&root, "main", false).unwrap();
        let md = render_pr_markdown(&report, &kg);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.binding_added, vec!["inv/new-rule"]);
        assert_eq!(report.counts.acknowledgments, 1);
        assert!(md.contains("#### Binding rules affected (1)"), "{md}");
        assert!(md.contains("New rule"), "{md}");
        assert!(md.contains("New binding rule"), "{md}");
    }

    #[test]
    fn pr_report_captures_rust_outer_attribute_signature_diff() {
        let root = init_fixture_repo("pr-outer-attr");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(
            root.join("src/lib.rs"),
            "#[inline]\npub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n",
        )
        .unwrap();

        let (_kg, report) = build_diff_report(&root, "main", true).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.counts.unacknowledged, 1);
        assert_eq!(report.unacknowledged[0].code, "E_SIGNATURE_DRIFT");
        assert_eq!(report.evidence.len(), 1);
        let diff = report.evidence[0].symbol_diff.as_deref().unwrap();
        assert!(diff.contains("+#[inline]"), "{diff}");
    }

    /// The PR report pairs drift on a `[[table:...]]` anchor with the SQL
    /// that changed, as it does for a `sym` anchor.
    #[test]
    fn pr_report_captures_a_table_anchor_diff() {
        let root = init_fixture_repo("pr-table");
        let schema = "CREATE TABLE billing.invoices (\n  amount_cents bigint NOT NULL\n);\n";
        fs::write(root.join("src/schema.sql"), schema).unwrap();
        fs::write(
            root.join("docs/invariants/ledger.md"),
            "---\nid: inv/ledger\nkind: invariant\n---\n# Ledger\n\n[[table:billing.invoices]] stores cents.\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "ledger"]);
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(
            root.join("src/schema.sql"),
            schema.replace("bigint", "numeric"),
        )
        .unwrap();

        let (_kg, report) = build_diff_report(&root, "main", true).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.counts.unacknowledged, 1);
        assert_eq!(report.unacknowledged[0].code, "E_SIGNATURE_DRIFT");
        assert_eq!(report.evidence.len(), 1);
        assert_eq!(report.evidence[0].anchor, "table:billing.invoices");
        let diff = report.evidence[0].symbol_diff.as_deref().unwrap();
        assert!(diff.contains("-  amount_cents bigint NOT NULL"), "{diff}");
        assert!(diff.contains("+  amount_cents numeric NOT NULL"), "{diff}");
    }

    #[test]
    fn pr_report_binary_file_drift_does_not_emit_corrupt_deletion_diff() {
        let root = init_fixture_repo("pr-binary-file");
        fs::write(root.join("blob.bin"), [0xff, 0xfe, 0x00, 0x01]).unwrap();
        fs::write(
            root.join("docs/invariants/charge.md"),
            "---\nid: inv/charge\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Charge invariant\n\n## Guarantees\n\n[[sym:charge]] and [[file:blob.bin]].\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "add binary file anchor"]);

        git(&root, &["checkout", "-b", "feature"]);
        fs::write(root.join("blob.bin"), [0xff, 0xfe, 0x00, 0x02]).unwrap();

        let (_kg, report) = build_diff_report(&root, "main", true).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.counts.unacknowledged, 1);
        assert_eq!(report.unacknowledged[0].code, "W_FILE_DRIFT");
        assert_eq!(report.evidence.len(), 1);
        assert!(
            report.evidence[0].symbol_diff.is_none(),
            "binary file drift must not emit a text diff"
        );
    }

    #[test]
    fn pr_report_uses_merge_base_when_base_branch_advances() {
        let root = init_fixture_repo("pr-merge-base");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(root.join("src/unrelated.rs"), "pub fn unrelated() {}\n").unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "unrelated change on feature"]);

        // Advance `main` with a new binding doc after `feature` branched off.
        git(&root, &["checkout", "main"]);
        fs::write(
            root.join("docs/invariants/main-only.md"),
            "---\nid: inv/main-only\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Main only\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "add binding doc on main"]);

        git(&root, &["checkout", "feature"]);
        let (_kg, report) = build_diff_report(&root, "main", false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert!(
            report.is_clean(),
            "commits on main after branching must not appear as removals on feature: {report:?}"
        );
    }

    #[test]
    fn pr_report_tracks_cross_file_symbol_move_without_bogus_full_add() {
        let root = init_fixture_repo("pr-cross-file-move");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(root.join("src/lib.rs"), "pub mod billing;\n").unwrap();
        fs::write(
            root.join("src/billing.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 1\n}\n",
        )
        .unwrap();

        let (_kg, report) = build_diff_report(&root, "main", true).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.counts.unacknowledged, 1);
        assert_eq!(report.unacknowledged[0].code, "W_ANCHOR_RETARGETED");
        assert_eq!(report.evidence.len(), 1);
        assert!(
            report.evidence[0].symbol_diff.is_none(),
            "code-identical move across files should have no line diff, got: {:?}",
            report.evidence[0].symbol_diff
        );
    }

    #[test]
    fn discover_repo_root_walks_up_to_ply_toml() {
        let base = env::temp_dir().join(format!("ply-cli-discover-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let nested = base.join("crates/sub/deep");
        fs::create_dir_all(&nested).unwrap();
        fs::write(base.join("ply.toml"), "[project]\nname = \"demo\"\n").unwrap();

        let found = discover_repo_root(&nested);
        let expected = base.canonicalize().unwrap();
        fs::remove_dir_all(&base).unwrap();
        assert_eq!(found, expected);
    }

    #[test]
    fn target_paths_normalizes_dot_relative_root_and_rejects_outside() {
        let base = env::temp_dir().join(format!("ply-cli-paths-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        let outside = base.join("outside.rs");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/graph.rs"), "").unwrap();
        fs::write(&outside, "").unwrap();

        let abs_inside = repo
            .join("src/graph.rs")
            .canonicalize()
            .unwrap()
            .to_string_lossy()
            .to_string();
        let dot_res = target_paths(&repo, &[], "--for ", &[".".to_string()]).unwrap();
        assert_eq!(dot_res, vec!["."]);

        let abs_res = target_paths(&repo, &[], "--for ", &[abs_inside]).unwrap();
        assert_eq!(abs_res, vec!["src/graph.rs"]);

        let esc = target_paths(&repo, &[], "--for ", &["../outside.rs".to_string()]);
        let esc_missing = target_paths(&repo, &[], "--for ", &["../does-not-exist.rs".to_string()]);
        fs::remove_dir_all(&base).unwrap();
        let err_exists = esc.unwrap_err().to_string();
        let err_missing = esc_missing.unwrap_err().to_string();
        assert!(err_exists.contains("outside"), "{err_exists}");
        assert!(err_missing.contains("outside"), "{err_missing}");
        assert!(
            !err_exists.contains(&repo.to_string_lossy().to_string()),
            "error must not leak host repo root path: {err_exists}"
        );
    }

    /// A git worktree or nested checkout without `ply.toml` must stop root
    /// discovery at its `.git` boundary instead of climbing into a parent
    /// directory's `ply.toml`.
    #[test]
    fn discover_repo_root_stops_at_git_boundary() {
        let base = env::temp_dir().join(format!("ply-cli-worktree-root-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let wt = base.join("worktrees/wt");
        let sub = wt.join("crates/sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(base.join("ply.toml"), "[project]\nname = \"parent\"\n").unwrap();
        fs::write(wt.join(".git"), "gitdir: ../../.git/worktrees/wt\n").unwrap();

        let found = discover_repo_root(&sub);
        let expected = wt.canonicalize().unwrap();
        fs::remove_dir_all(&base).unwrap();
        assert_eq!(found, expected);
    }

    /// `target_paths` resolves relative paths against `cwd` inside the repo,
    /// rejects nested `.git` boundaries, and preserves both lexical and
    /// canonical paths for in-repo symlinks.
    #[cfg(unix)]
    #[test]
    fn target_paths_handles_cwd_nested_git_and_in_repo_symlinks() {
        let base = env::temp_dir().join(format!("ply-cli-target-hard-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        fs::create_dir_all(repo.join("crates/sub/src")).unwrap();
        fs::create_dir_all(repo.join("scripts")).unwrap();
        fs::create_dir_all(repo.join("nested/src")).unwrap();
        fs::write(repo.join("crates/sub/src/lib.rs"), "").unwrap();
        fs::write(repo.join("scripts/real.sh"), "").unwrap();
        fs::write(repo.join("nested/.git"), "gitdir: ../other\n").unwrap();
        fs::write(repo.join("nested/src/lib.rs"), "").unwrap();
        std::os::unix::fs::symlink("real.sh", repo.join("scripts/link.sh")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", repo.join("scripts/escape.sh")).unwrap();

        let cwd = repo.join("crates/sub");
        let from_cwd =
            target_paths_from(&repo, &[], Some(&cwd), "--for ", &["src/lib.rs".into()]).unwrap();
        assert_eq!(from_cwd, vec!["crates/sub/src/lib.rs"]);

        let from_root = target_paths_from(
            &repo,
            &[],
            Some(&cwd),
            "--for ",
            &["crates/sub/src/lib.rs".into()],
        )
        .unwrap();
        assert_eq!(from_root, vec!["crates/sub/src/lib.rs"]);

        let linked =
            target_paths_from(&repo, &[], None, "--for ", &["scripts/link.sh".into()]).unwrap();
        assert_eq!(linked, vec!["scripts/link.sh", "scripts/real.sh"]);

        let escaped_link =
            target_paths_from(&repo, &[], None, "--for ", &["scripts/escape.sh".into()]);
        assert!(escaped_link.unwrap_err().to_string().contains("outside"));

        let nested = target_paths_from(&repo, &[], None, "--for ", &["nested/src/lib.rs".into()]);
        assert!(nested.unwrap_err().to_string().contains(".git"));

        fs::remove_dir_all(&base).unwrap();
    }

    /// `ply --root <repo> symbols src/lib.rs` names the repository's file, also
    /// when the shell is in a worktree that lies below the repository.
    #[test]
    fn a_relative_target_resolves_against_the_root_from_a_worktree_below_it() {
        let root = init_fixture_repo("target-from-worktree");
        let worktree = root.join(".claude/worktrees/wt");
        fs::create_dir_all(worktree.join("src")).unwrap();
        fs::write(worktree.join(".git"), "gitdir: ../x\n").unwrap();
        fs::write(worktree.join("src/lib.rs"), "").unwrap();
        let from =
            |cwd: &Path| target_paths_from(&root, &[], Some(cwd), "", &["src/lib.rs".to_string()]);
        let at_top = from(&worktree);
        let below_top = from(&worktree.join("src"));
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(at_top.unwrap(), ["src/lib.rs"]);
        assert_eq!(below_top.unwrap(), ["src/lib.rs"]);
    }

    /// A code root that names a nested checkout, such as a submodule, is
    /// indexed, so its files are valid targets. Every other nested checkout
    /// stays a boundary, because the index holds none of its symbols.
    #[test]
    fn target_paths_accepts_a_nested_checkout_only_when_a_code_root_names_it() {
        let root = init_fixture_repo("target-nested-root");
        for nested in ["services/api", "services/other"] {
            fs::create_dir_all(root.join(nested).join("src")).unwrap();
            fs::write(root.join(nested).join(".git"), "gitdir: ../x\n").unwrap();
            fs::write(root.join(nested).join("src/lib.rs"), "pub fn f() {}\n").unwrap();
        }
        let named = |roots: &[&str], path: &str| {
            let roots: Vec<String> = roots.iter().map(|r| (*r).to_string()).collect();
            target_paths_from(&root, &roots, None, "", &[path.to_string()])
        };
        let file = "services/api/src/lib.rs";
        let at_root = named(&["src", "services/api"], file);
        let below_root = named(&["./services/api/src"], file);
        let unnamed = named(&["src", "services/api"], "services/other/src/lib.rs");
        let parent_named = named(&[".", "services"], file);
        let git_dir = named(&["services/api"], "services/api/.git");
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(at_root.unwrap(), [file]);
        assert_eq!(below_root.unwrap(), [file]);
        for refused in [unnamed, parent_named, git_dir] {
            assert!(refused.unwrap_err().to_string().contains("nested `.git`"));
        }
    }

    /// An editor or a hook passes the spelling of a path that it has, and that
    /// spelling can reach the repository through a link, as `/tmp` does on
    /// macOS. The file is inside the repository, so it must not be refused.
    #[cfg(unix)]
    #[test]
    fn target_paths_accepts_an_absolute_path_that_a_link_leads_into_the_repo() {
        let base = env::temp_dir().join(format!("ply-cli-target-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let repo = base.join("repo");
        fs::create_dir_all(repo.join("src")).unwrap();
        fs::write(repo.join("src/real.rs"), "").unwrap();
        std::os::unix::fs::symlink("real.rs", repo.join("src/link.rs")).unwrap();
        std::os::unix::fs::symlink(&repo, base.join("to-root")).unwrap();
        std::os::unix::fs::symlink(repo.join("src"), base.join("to-src")).unwrap();
        fs::write(base.join("secret.rs"), "").unwrap();
        // Root discovery hands over the canonical spelling.
        let root = repo.canonicalize().unwrap();
        let resolve = |path: &str| {
            let arg = base.join(path).to_string_lossy().to_string();
            target_paths_from(&root, &[], None, "--for ", &[arg]).map_err(|e| e.to_string())
        };

        let through_root = resolve("to-root/src/real.rs");
        let link_kept = resolve("to-root/src/link.rs");
        let through_dir = resolve("to-src/real.rs");
        let dir_itself = resolve("to-src");
        let missing = resolve("to-root/src/gone.rs");
        let outside = resolve("secret.rs");
        let outside_missing = resolve("nothing.rs");
        let climbs_out = resolve("to-root/../secret.rs");
        fs::remove_dir_all(&base).unwrap();

        assert_eq!(through_root.unwrap(), ["src/real.rs"]);
        assert_eq!(link_kept.unwrap(), ["src/link.rs", "src/real.rs"]);
        assert_eq!(through_dir.unwrap(), ["src/real.rs"]);
        assert_eq!(dir_itself.unwrap(), ["src"]);
        assert!(missing.unwrap_err().contains("does not exist"));
        for refused in [outside, outside_missing, climbs_out] {
            assert!(refused.unwrap_err().contains("outside the repository"));
        }
    }

    /// Invalid git ref syntax is rejected before invoking git, and a shallow
    /// clone with no common ancestor fails closed instead of silently comparing
    /// against `base` tip.
    #[test]
    fn resolve_base_commit_rejects_bad_refs_and_fails_closed_on_shallow_clones() {
        let origin = init_fixture_repo("base-ref-origin");
        for bad in [
            "",
            "-n1",
            "--all",
            "^HEAD",
            ":0:ply.toml",
            "main..HEAD",
            "HEAD@{0}",
            "HEAD^{/init}",
            "main foo",
            "main\nfoo",
        ] {
            assert!(
                resolve_base_commit(&origin, bad).is_err(),
                "{bad:?} must be rejected"
            );
        }

        // Create a diverged branch and shallow-clone only the feature tip plus
        // depth-1 main so there is no merge-base in the shallow repo.
        git(&origin, &["checkout", "-b", "feature"]);
        fs::write(
            origin.join("src/lib.rs"),
            "pub fn charge(a: u64) -> u64 { a + 2 }\n",
        )
        .unwrap();
        git(&origin, &["commit", "-am", "feature change"]);
        git(&origin, &["checkout", "main"]);
        fs::write(origin.join("README.md"), "# Main\n").unwrap();
        git(&origin, &["add", "README.md"]);
        git(&origin, &["commit", "-m", "main diverged"]);

        let shallow = env::temp_dir().join(format!("ply-cli-shallow-{}", std::process::id()));
        let _ = fs::remove_dir_all(&shallow);
        let url = format!("file://{}", origin.display());
        let cloned = Command::new("git")
            .args(["clone", "--depth", "1", "--branch", "feature", &url])
            .arg(&shallow)
            .output()
            .unwrap();
        assert!(cloned.status.success(), "{cloned:?}");
        git(&shallow, &["fetch", "--depth", "1", "origin", "main"]);

        let err = resolve_base_commit(&shallow, "FETCH_HEAD")
            .unwrap_err()
            .to_string();
        fs::remove_dir_all(&origin).unwrap();
        fs::remove_dir_all(&shallow).unwrap();
        assert!(err.contains("shallow"), "{err}");
    }

    #[test]
    fn cmd_init_creates_ply_toml_and_is_idempotent() {
        let root = env::temp_dir().join(format!("ply-cli-init-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();

        assert_eq!(cmd_init(&root).unwrap(), ExitCode::SUCCESS);
        let first = fs::read_to_string(root.join("ply.toml")).unwrap();
        assert!(first.contains("[project]"));

        fs::write(root.join("ply.toml"), "[project]\nname = \"custom\"\n").unwrap();
        assert_eq!(cmd_init(&root).unwrap(), ExitCode::SUCCESS);
        let second = fs::read_to_string(root.join("ply.toml")).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(second, "[project]\nname = \"custom\"\n");
    }

    /// `ply init` lists the doc roots in `ply.toml`, and a listed `docs` is
    /// exact. Without a preset's folders in that list, running `ply init`
    /// would take the specs that Ply read a moment before out of every check.
    #[test]
    fn cmd_init_keeps_reading_a_presets_folders() {
        let cases: [(&str, &[&str], &[&str]); 6] = [
            ("openspec", &["openspec/specs/pay/spec.md"], &["openspec"]),
            ("unrelated", &["openspec/notes.md"], &[]),
            ("without", &[], &[]),
            (
                "speckit",
                &["specs/001-pay/spec.md", ".specify/memory/constitution.md"],
                &["specs", ".specify/memory"],
            ),
            (
                "kiro",
                &[".kiro/specs/pay/requirements.md", ".kiro/steering/tech.md"],
                &[".kiro/specs", ".kiro/steering"],
            ),
            ("own-specs", &["specs/001-pay/spec.md"], &[]),
        ];
        for (name, specs, expected) in cases {
            let root =
                env::temp_dir().join(format!("ply-cli-init-preset-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(root.join("src")).unwrap();
            fs::write(root.join("src/lib.rs"), "pub fn pay() {}\n").unwrap();
            for spec in specs {
                let path = root.join(spec);
                fs::create_dir_all(path.parent().unwrap()).unwrap();
                fs::write(path, "# Pay\n\n[[sym:pay]] pays.\n").unwrap();
            }
            let docs = |cfg: &PlyConfig| {
                let kg = KnowledgeGraph::build_from_repo(&root, cfg).unwrap();
                let mut ids = kg.docs.keys().cloned().collect::<Vec<_>>();
                ids.sort();
                ids
            };
            let before = docs(&PlyConfig::load_or_default(&root).unwrap());
            assert_eq!(cmd_init(&root).unwrap(), ExitCode::SUCCESS);
            let cfg = PlyConfig::load_or_default(&root).unwrap();
            let after = docs(&cfg);
            let codes = check_codes(&root);
            fs::remove_dir_all(&root).unwrap();

            assert_eq!(before.len(), expected.len(), "{name}");
            assert_eq!(after, before, "{name}");
            assert_eq!(cfg.project.docs[3..], *expected, "{name}");
            assert!(!codes.contains(&"N_PRESET_ROOT_NOT_LISTED"), "{codes:?}");
        }
    }

    /// A `presets` list is exact, so a `ply.toml` that listed today's presets
    /// would turn off each one that a later version of Ply adds, and the team
    /// never chose that.
    #[test]
    fn cmd_init_leaves_presets_to_the_default() {
        let root = env::temp_dir().join(format!("ply-cli-init-presets-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        assert_eq!(cmd_init(&root).unwrap(), ExitCode::SUCCESS);
        let written = fs::read_to_string(root.join("ply.toml")).unwrap();
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert!(!written.contains("presets ="), "{written}");
        assert_eq!(cfg.sources, PlyConfig::default().sources);
    }

    /// The first-run gap: `ply init` in a Go module with its code at the
    /// root wrote `src`, `crates`, and `packages`, none of which existed, and
    /// `ply check` then indexed no files, said nothing, and passed. After
    /// `ply init`, the module's function must be indexed and anchorable, also
    /// when a git worktree under `.claude/worktrees/` holds a copy of it.
    #[test]
    fn cmd_init_in_a_go_module_at_the_root_indexes_its_code() {
        let root = env::temp_dir().join(format!("ply-cli-init-go-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let worktree = root.join(".claude/worktrees/a");
        fs::create_dir_all(&worktree).unwrap();
        for dir in [&root, &worktree] {
            fs::write(dir.join("go.mod"), "module example.com/x\n\ngo 1.22\n").unwrap();
            fs::write(
                dir.join("main.go"),
                "package main\n\nfunc Hello() string { return \"hi\" }\n",
            )
            .unwrap();
        }
        fs::write(worktree.join(".git"), "gitdir: ../../../.git/worktrees/a\n").unwrap();

        assert_eq!(cmd_init(&root).unwrap(), ExitCode::SUCCESS);
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let codes = check_codes(&root);
        assert_eq!(cmd_check(&root, true, false).unwrap(), ExitCode::SUCCESS);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(cfg.project.code, ["."]);
        assert_eq!(syms.total_files(), 1);
        assert!(
            matches!(syms.resolve("Hello"), Resolution::Unique(_)),
            "{:?}",
            syms.resolve("Hello")
        );
        assert!(codes.is_empty(), "{codes:?}");
    }

    /// `ply init` writes the default code roots that hold an indexed source
    /// file, and only those: a default folder with no source file in it
    /// would index nothing, and `ply check` doesn't note a folder that
    /// exists. When no default root holds code, a manifest or an indexed
    /// source file at the root makes the root the code root. With neither,
    /// the defaults stay, and `ply check` names each missing one in a note
    /// that `--strict` passes.
    #[test]
    fn cmd_init_writes_code_roots_that_exist_or_the_root() {
        let defaults = ["src", "crates", "packages"];
        let cases: &[(&str, &[&str], &[&str])] = &[
            (
                "src-and-packages",
                &["src/", "src/a.rs", "packages/", "packages/b.ts", "lib.go"],
                &["src", "packages"],
            ),
            ("crates", &["crates/", "crates/a.rs", "go.mod"], &["crates"]),
            (
                "one-default-holds-code",
                &["src/", "src/a.py", "packages/", "packages/notes.md"],
                &["src"],
            ),
            (
                "default-root-without-code",
                &["packages/", "packages/README.md", "go.mod", "main.go"],
                &["."],
            ),
            ("pyproject", &["pyproject.toml", "app/"], &["."]),
            ("package-json", &["package.json", "lib/"], &["."]),
            ("cargo", &["Cargo.toml"], &["."]),
            ("gemfile", &["Gemfile"], &["."]),
            ("python-file", &["setup.py", "README.md"], &["."]),
            ("ruby-file", &["app.rb"], &["."]),
            ("dotfile-only", &[".eslintrc.js", "README.md"], &defaults),
            ("docs-only", &["README.md", "docs/"], &defaults),
        ];
        for (name, entries, expected) in cases {
            let root = env::temp_dir().join(format!("ply-cli-init-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            for entry in *entries {
                match entry.strip_suffix('/') {
                    Some(dir) => fs::create_dir_all(root.join(dir)).unwrap(),
                    None => fs::write(root.join(entry), "").unwrap(),
                }
            }

            assert_eq!(cmd_init(&root).unwrap(), ExitCode::SUCCESS);
            let cfg = PlyConfig::load_or_default(&root).unwrap();
            let codes = check_codes(&root);
            let strict = cmd_check(&root, true, false).unwrap();
            fs::remove_dir_all(&root).unwrap();

            assert_eq!(cfg.project.code, *expected, "{name}");
            let missing = codes
                .iter()
                .filter(|c| **c == "N_MISSING_CODE_ROOT")
                .count();
            let expected_missing = if *expected == defaults { 3 } else { 0 };
            assert_eq!(missing, expected_missing, "{name}: {codes:?}");
            assert_eq!(strict, ExitCode::SUCCESS, "{name}");
        }
    }

    /// `ply init` writes `src` alone for a repository that also keeps tests,
    /// protobuf files, and migrations in other folders. An anchor into one of
    /// them then fails to resolve, and before this listing nothing said that
    /// the folder was left out. The folders are named and not written,
    /// because a folder such as `scripts/` often repeats names from the main
    /// code, and indexing it makes anchors ambiguous.
    #[test]
    fn cmd_init_names_the_source_folders_that_it_leaves_out_of_the_code_roots() {
        let root = env::temp_dir().join(format!("ply-cli-init-siblings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (rel, text) in [
            ("src/app.ts", "export function app() {}\n"),
            ("tests/app_test.py", "def test_app():\n    pass\n"),
            ("tests/unit/more_test.py", "def test_more():\n    pass\n"),
            ("proto/billing.proto", "syntax = \"proto3\";\n"),
            (
                "migrations/001_init.sql",
                "CREATE TABLE invoices (id int);\n",
            ),
            // None of the following is a folder that an anchor could point into.
            ("docs/conf.py", "project = 'fixture'\n"),
            ("assets/logo.svg", "<svg/>\n"),
            ("node_modules/dep/index.js", "module.exports = 1;\n"),
            (".github/scripts/release.js", "console.log(1);\n"),
            ("checkout/.git/HEAD", "ref: refs/heads/main\n"),
            ("checkout/lib.rs", "pub fn copy() {}\n"),
            ("setup.py", "\n"),
        ] {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }

        assert_eq!(cmd_init(&root).unwrap(), ExitCode::SUCCESS);
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let others = other_source_folders(&root, &cfg.project.code, &cfg.project.docs).unwrap();
        let line = other_source_folders_line(&others);
        let with_root = other_source_folders(&root, &[".".to_string()], &cfg.project.docs).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(
            cfg.project.code,
            ["src"],
            "the other folders aren't written"
        );
        assert_eq!(
            others,
            [
                ("migrations".to_string(), 1),
                ("proto".to_string(), 1),
                ("tests".to_string(), 2)
            ]
        );
        let line = line.unwrap();
        assert!(
            line.starts_with("not indexed: migrations (1 file), proto (1 file), tests (2 files)."),
            "{line}"
        );
        assert!(line.contains("add it to `code` in ply.toml"), "{line}");
        assert_eq!(with_root, [], "the root as a code root covers every folder");
        assert_eq!(other_source_folders_line(&[]), None);
    }

    /// The point of `ply symbols` is that an author can copy a listed anchor
    /// into a doc and `ply check` accepts it. This checks that end to end,
    /// across every kind that names a symbol: a doc that cites every listed
    /// anchor has no broken or ambiguous anchor, and each anchor, parsed as
    /// a doc's anchor is, resolves to the row's own symbol. A symbol that no
    /// anchor can name is listed without one instead of with a guess.
    #[test]
    fn every_anchor_that_ply_symbols_lists_resolves_to_its_symbol_in_ply_check() {
        let root = env::temp_dir().join(format!("ply-cli-symbols-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (rel, text) in [
            (
                "ply.toml",
                "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\", \"proto\", \"db\"]\n",
            ),
            (
                "src/a.rs",
                "pub fn charge() {}\npub struct Ledger;\nimpl Ledger {\n    pub fn post(&self) {}\n}\n#[cfg(test)]\nmod tests {\n    #[test]\n    fn settles() {}\n}\n",
            ),
            (
                "src/b.rs",
                "pub fn charge() {}\npub fn settles() {}\n#[cfg(unix)]\npub fn os() {}\n#[cfg(windows)]\npub fn os() {}\n",
            ),
            ("src/x.rs", "pub fn dup() {}\n"),
            ("src/x/mod.rs", "pub fn dup() {}\n"),
            ("src/app.ts", "export class Cart {\n  total(): number { return 0; }\n}\n"),
            ("src/jobs.py", "class Job:\n    def run(self):\n        pass\n"),
            (
                "proto/billing.proto",
                "syntax = \"proto3\";\npackage billing.v1;\nmessage Invoice { int64 id = 1; }\n",
            ),
            ("db/schema.sql", "CREATE TABLE invoices (id int, amount_cents int);\n"),
        ] {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, text).unwrap();
        }
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let rows = symbol_rows(&syms, &[]);
        let only_b = symbol_rows(&syms, &["src/b.rs".to_string()]);

        let cited: Vec<String> = rows
            .iter()
            .filter_map(|row| row.anchor.as_ref())
            .map(|anchor| format!("- [[{anchor}]]"))
            .collect();
        fs::create_dir_all(root.join("docs/specs")).unwrap();
        fs::write(
            root.join("docs/specs/all.md"),
            format!(
                "---\nid: spec/all\nkind: spec\n---\n\n# All\n\n{}\n",
                cited.join("\n")
            ),
        )
        .unwrap();
        let codes = check_codes(&root);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(rows.len(), syms.total_symbols(), "every symbol has a row");
        let kinds: BTreeSet<&str> = rows
            .iter()
            .filter_map(|row| row.anchor.as_deref()?.split(':').next())
            .collect();
        assert_eq!(kinds, BTreeSet::from(["proto", "sym", "table", "test"]));
        assert!(
            !codes
                .iter()
                .any(|c| matches!(*c, "E_BROKEN_ANCHOR" | "E_AMBIGUOUS_ANCHOR")),
            "{codes:?}"
        );
        for row in &rows {
            let Some(text) = &row.anchor else { continue };
            let anchor = ply_core::parser::parse_anchor_token(text, 1, None).unwrap();
            match resolve_anchor(&syms, &anchor) {
                Resolution::Unique(found) => assert_eq!(
                    (
                        found.fqn.as_str(),
                        found.line,
                        found.file.to_string_lossy().as_ref()
                    ),
                    (row.symbol.as_str(), row.line, row.file.as_str()),
                    "{text}"
                ),
                other => panic!("{text} did not resolve to one symbol: {other:?}"),
            }
        }
        let unnamed: Vec<(&str, usize)> = rows
            .iter()
            .filter(|row| row.anchor.is_none())
            .map(|row| (row.symbol.as_str(), row.line))
            .collect();
        assert_eq!(unnamed, [("b::os", 4), ("b::os", 6)]);
        assert!(!only_b.is_empty());
        assert!(
            only_b.iter().all(|row| row.file == "src/b.rs"),
            "{only_b:?}"
        );
    }

    /// A repository with `files`, one binding doc whose body is `doc`, and a
    /// lock acknowledged by `ply ack`. Every directory in it is a code root.
    fn drift_fixture(name: &str, files: &[(&str, &str)], doc: &str) -> PathBuf {
        let root = env::temp_dir().join(format!("ply-cli-drift-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("docs/invariants")).unwrap();
        fs::write(
            root.join("ply.toml"),
            "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\".\"]\n",
        )
        .unwrap();
        for (rel, src) in files {
            let path = root.join(rel);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, src).unwrap();
        }
        fs::write(
            root.join("docs/invariants/rule.md"),
            format!("---\nid: inv/rule\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Rule\n\n{doc}\n"),
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        root
    }

    /// The diagnostic codes that `ply check` reports for `root`.
    fn check_codes(root: &Path) -> Vec<&'static str> {
        let cfg = PlyConfig::load_or_default(root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(root, &cfg.project.code).unwrap();
        let lock = load_lock(root).unwrap();
        let report = verify(root, &kg, &syms, &lock, &cfg);
        report.diagnostics.iter().map(|d| d.code).collect()
    }

    /// Checks a language adapter end to end, through `ply ack` and
    /// `ply check`: the acknowledged fixture is clean, and each edit, made
    /// alone, reports exactly the expected codes. An edit with no expected
    /// code is formatting, which must pass `ply check --strict`.
    fn assert_drift_cases(name: &str, files: &[(&str, &str)], doc: &str, cases: &[DriftCase]) {
        let root = drift_fixture(name, files, doc);
        let clean = check_codes(&root);
        let strict_clean = cmd_check(&root, true, false).unwrap();
        let mut failures = Vec::new();
        for (file, from, to, expected) in cases {
            let original = files.iter().find(|(f, _)| f == file).unwrap().1;
            assert!(original.contains(from), "{file} does not contain {from:?}");
            fs::write(root.join(file), original.replacen(from, to, 1)).unwrap();
            let codes = check_codes(&root);
            let strict = cmd_check(&root, true, false).unwrap();
            fs::write(root.join(file), original).unwrap();
            let strict_expected = if expected.is_empty() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            };
            if codes != *expected || strict != strict_expected {
                failures.push(format!(
                    "{file}: {from:?} -> {to:?} reported {codes:?}, expected {expected:?}"
                ));
            }
        }
        fs::remove_dir_all(&root).unwrap();
        assert!(
            clean.is_empty(),
            "the acknowledged fixture reported {clean:?}"
        );
        assert_eq!(strict_clean, ExitCode::SUCCESS);
        assert!(failures.is_empty(), "{failures:#?}");
    }

    /// `(file, text, replacement, codes that ply check reports)`.
    type DriftCase<'a> = (&'a str, &'a str, &'a str, &'a [&'a str]);

    /// Before the JavaScript adapter, a `[[sym:...]]` anchor into a `.js`
    /// file could not resolve, and the file was reported as unindexed.
    #[test]
    fn ply_check_reports_javascript_drift_on_a_fixture() {
        let files = &[
            (
                "src/billing.js",
                "export function charge(amount) {\n  return amount + 1;\n}\nexports.refund = function (id) {\n  return id;\n};\n",
            ),
            (
                "test/billing.test.js",
                "describe(\"billing\", () => {\n  it(\"charges once\", () => {\n    expect(charge(1)).toBe(2);\n  });\n});\n",
            ),
        ];
        let doc = "[[sym:billing::charge]] adds the fee, [[sym:refund]] returns the id, and [[test:billing::charges once]] enforces it.";
        assert_drift_cases(
            "javascript",
            files,
            doc,
            &[
                (
                    "src/billing.js",
                    "amount + 1",
                    "amount + 2",
                    &["W_BODY_DRIFT"],
                ),
                (
                    "src/billing.js",
                    "(id)",
                    "(id, reason)",
                    &["E_SIGNATURE_DRIFT"],
                ),
                (
                    "test/billing.test.js",
                    "it(\"charges",
                    "it.skip(\"charges",
                    &["E_SIGNATURE_DRIFT"],
                ),
                (
                    "test/billing.test.js",
                    "toBe(2)",
                    "toBe(3)",
                    &["W_BODY_DRIFT"],
                ),
                (
                    "src/billing.js",
                    "charge(amount) {\n  return amount + 1;\n}",
                    "charge(\n  amount,\n) {\n  return (amount + 1) // fee\n}",
                    &[],
                ),
                (
                    "src/billing.js",
                    "exports.refund",
                    "exports.reimburse",
                    &["E_BROKEN_ANCHOR"],
                ),
            ],
        );
    }

    /// Before the Proto adapter, a `.proto` file was reported as unindexed,
    /// and only a `[[file:...]]` anchor could track it, which drifted on every
    /// comment and formatter run.
    #[test]
    fn ply_check_reports_proto_drift_on_a_fixture() {
        let files = &[(
            "proto/billing/v1/billing.proto",
            "syntax = \"proto3\";\npackage billing.v1;\n\nmessage Invoice {\n  int64 amount_cents = 1;\n  message Line { string sku = 1; }\n}\n\nservice BillingService {\n  rpc Charge(ChargeRequest) returns (ChargeResponse);\n}\n",
        )];
        let doc = "[[sym:Invoice::amount_cents]] is in cents, [[sym:billing::v1::Invoice]] is the wire contract, and [[sym:BillingService::Charge]] charges once.";
        let file = "proto/billing/v1/billing.proto";
        assert_drift_cases(
            "proto",
            files,
            doc,
            &[
                (
                    file,
                    "amount_cents = 1",
                    "amount_cents = 2",
                    &["E_SIGNATURE_DRIFT", "E_SIGNATURE_DRIFT"],
                ),
                (
                    file,
                    "string sku = 1;",
                    "string sku = 1; int32 qty = 2;",
                    &["W_BODY_DRIFT"],
                ),
                (
                    file,
                    "returns (ChargeResponse)",
                    "returns (stream ChargeResponse)",
                    &["E_SIGNATURE_DRIFT"],
                ),
                (
                    file,
                    "message Invoice {\n  int64 amount_cents = 1;",
                    "// The invoice.\nmessage Invoice {\n    int64 amount_cents = 1; // cents",
                    &[],
                ),
                (
                    file,
                    "amount_cents = 1",
                    "amount = 1",
                    &["E_BROKEN_ANCHOR", "E_SIGNATURE_DRIFT"],
                ),
            ],
        );
    }

    #[test]
    fn ply_check_reports_sql_drift_on_a_fixture() {
        let files = &[(
            "db/schema.sql",
            "CREATE TABLE billing.invoices (\n  id bigserial PRIMARY KEY,\n  amount_cents bigint NOT NULL\n);\n\nCREATE VIEW open_invoices AS SELECT id FROM billing.invoices WHERE paid = false;\n\nCREATE FUNCTION add_fee(amount bigint) RETURNS bigint LANGUAGE sql AS $$ SELECT amount + 30 $$;\n",
        )];
        let doc = "[[sym:invoices::amount_cents]] is in cents, [[sym:billing::invoices]] is the ledger, [[sym:open_invoices]] lists unpaid invoices, and [[sym:add_fee]] adds the fee.";
        let file = "db/schema.sql";
        assert_drift_cases(
            "sql",
            files,
            doc,
            &[
                (
                    file,
                    "amount_cents bigint NOT NULL",
                    "amount_cents numeric NOT NULL",
                    &["E_SIGNATURE_DRIFT", "E_SIGNATURE_DRIFT"],
                ),
                (file, "paid = false", "paid = true", &["W_BODY_DRIFT"]),
                (file, "amount + 30", "amount + 31", &["W_BODY_DRIFT"]),
                (
                    file,
                    "add_fee(amount bigint)",
                    "add_fee(amount int)",
                    &["E_SIGNATURE_DRIFT"],
                ),
                (
                    file,
                    "CREATE TABLE billing.invoices (\n  id bigserial PRIMARY KEY,",
                    "-- The ledger.\ncreate table billing.invoices\n(\n    id BIGSERIAL primary key,",
                    &[],
                ),
                (
                    file,
                    "amount_cents bigint",
                    "amount bigint",
                    &["E_BROKEN_ANCHOR", "E_SIGNATURE_DRIFT"],
                ),
            ],
        );
    }

    /// Before the proto and table resolvers, `[[proto:...]]` and
    /// `[[table:...]]` anchors were notes that checked nothing. They now
    /// resolve through the proto and SQL adapters, and drift on them is
    /// reported as it is for `sym` anchors. A Rust type with the same name
    /// does not make them ambiguous.
    #[test]
    fn ply_check_reports_proto_and_table_anchor_drift_on_a_fixture() {
        let proto = "proto/billing/v1/billing.proto";
        let sql = "db/schema.sql";
        let files = &[
            (
                proto,
                "syntax = \"proto3\";\npackage billing.v1;\n\nmessage Invoice {\n  int64 amount_cents = 1;\n}\n\nservice BillingService {\n  rpc Charge(ChargeRequest) returns (ChargeResponse);\n}\n",
            ),
            (
                sql,
                "CREATE TABLE billing.invoices (\n  id bigserial PRIMARY KEY,\n  amount_cents bigint NOT NULL\n);\n\nCREATE VIEW open_invoices AS SELECT id FROM billing.invoices WHERE paid = false;\n",
            ),
            ("src/invoice.rs", "pub struct Invoice;\n"),
        ];
        let doc = "[[proto:billing.v1.Invoice.amount_cents]] is in cents, [[proto:Invoice]] is the wire contract, [[proto:billing.v1.BillingService.Charge]] charges once, [[table:billing.invoices.amount_cents]] stores cents, and [[table:open_invoices]] lists unpaid invoices.";
        assert_drift_cases(
            "proto-table",
            files,
            doc,
            &[
                (
                    proto,
                    "amount_cents = 1",
                    "amount_cents = 2",
                    &["E_SIGNATURE_DRIFT", "E_SIGNATURE_DRIFT"],
                ),
                (
                    proto,
                    "returns (ChargeResponse)",
                    "returns (stream ChargeResponse)",
                    &["E_SIGNATURE_DRIFT"],
                ),
                (
                    proto,
                    "message Invoice {\n  int64 amount_cents = 1;",
                    "// The invoice.\nmessage Invoice {\n    int64 amount_cents = 1; // cents",
                    &[],
                ),
                (
                    sql,
                    "amount_cents bigint NOT NULL",
                    "amount_cents numeric NOT NULL",
                    &["E_SIGNATURE_DRIFT"],
                ),
                (sql, "paid = false", "paid = true", &["W_BODY_DRIFT"]),
                (
                    sql,
                    "CREATE TABLE billing.invoices (\n  id bigserial PRIMARY KEY,",
                    "-- The ledger.\ncreate table billing.invoices\n(\n    id BIGSERIAL primary key,",
                    &[],
                ),
                (
                    sql,
                    "amount_cents bigint",
                    "amount bigint",
                    &["E_BROKEN_ANCHOR"],
                ),
            ],
        );

        // `ply context` for the schema file finds the doc through its anchors.
        let root = drift_fixture("proto-table-context", files, doc);
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let lock = fs::read_to_string(root.join(ply_core::LOCK_PATH)).unwrap();
        let bundle = kg.compile_context(&root, &[sql.to_string()], &syms, &cfg, None, None);
        fs::remove_dir_all(&root).unwrap();
        assert!(
            lock.contains("\"anchor\":\"proto:Invoice\",\"symbol\":\"billing::v1::Invoice\""),
            "{lock}"
        );
        let reason = &bundle
            .slices
            .iter()
            .find(|s| s.doc_id == "inv/rule")
            .unwrap()
            .reason;
        assert!(
            reason.contains("anchors `billing.invoices.amount_cents`"),
            "{reason}"
        );
    }

    /// An OpenSpec repository with the default settings: a living spec, an
    /// in-flight change to it, and an archived one.
    fn openspec_bundle(name: &str, paths: &[&str], change: Option<&str>) -> Result<String> {
        let root = env::temp_dir().join(format!("ply-cli-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for (file, text) in [
            ("src/lib.rs", "pub fn login() {}\n"),
            ("src/bare.rs", "pub fn bare() {}\n"),
            (
                "openspec/specs/auth/spec.md",
                "# Auth\n\n[[sym:login]] lasts 1 day.\n",
            ),
            ("openspec/specs/audit/spec.md", "# Audit\n\nKeep a log.\n"),
            (
                "openspec/changes/add-mfa/specs/auth/spec.md",
                "# Delta\n\n[[sym:login]] [[file:src/lib.rs]] lasts 1 hour.\n",
            ),
            (
                "openspec/changes/add-mfa/contracts/api.md",
                "# Next API\n\nText.\n",
            ),
            (
                "openspec/changes/archive/old/proposal.md",
                "# Shipped\n\n[[sym:login]]\n",
            ),
        ] {
            let file = root.join(file);
            fs::create_dir_all(file.parent().unwrap()).unwrap();
            fs::write(file, text).unwrap();
        }
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let paths: Vec<String> = paths.iter().map(|p| (*p).to_string()).collect();
        let bundle = context_for(&root, &cfg, &kg, &syms, &paths, None, change);
        fs::remove_dir_all(&root).unwrap();
        bundle.map(|b| context_markdown(&b))
    }

    /// The position of each title in the bundle, which must be in order.
    fn assert_order(bundle: &str, titles: &[&str]) {
        let at: Vec<usize> = (titles.iter())
            .map(|title| {
                bundle
                    .find(&format!("] {title} ("))
                    .unwrap_or_else(|| panic!("{title} is missing:\n{bundle}"))
            })
            .collect();
        assert!(at.is_sorted(), "{titles:?} {at:?}\n{bundle}");
    }

    /// The agent reads the Markdown. The spec in force comes first, and each
    /// proposal says that it isn't in force, until the agent selects the
    /// change that it works on.
    #[test]
    fn the_bundle_puts_the_living_openspec_spec_before_an_in_flight_change() {
        let bundle = openspec_bundle("lifecycle", &["src/lib.rs"], None).unwrap();
        assert_order(&bundle, &["Auth", "Delta", "Next API"]);
        assert_eq!(bundle.matches("- **Status:** active\n").count(), 1);
        assert_eq!(
            bundle
                .matches("- **Status:** proposed, not in force\n")
                .count(),
            2
        );
        assert!(!bundle.contains("Shipped"), "{bundle}");

        let change = Some("openspec/changes/add-mfa");
        let bundle = openspec_bundle("lifecycle-change", &["src/lib.rs"], change).unwrap();
        assert_order(&bundle, &["Delta", "Next API", "Auth"]);

        for (change, why) in [
            ("openspec/changes/archive/old", "archived"),
            ("openspec/changes/gone", "`--change openspec/changes/gone`"),
            ("openspec/specs/auth", "is current"),
            ("src", "holds no doc"),
        ] {
            let err = openspec_bundle("lifecycle-refused", &["src/lib.rs"], Some(change));
            let err = err.unwrap_err().to_string();
            assert!(err.contains(why), "{change}: {err}");
        }
    }

    /// An agent that gets an empty bundle takes it for "no rule applies". The
    /// bundle says that no doc is linked, and how many docs it can't judge.
    #[test]
    fn an_empty_bundle_says_that_no_doc_is_linked() {
        let bundle = openspec_bundle("coverage", &["src/bare.rs"], None).unwrap();
        assert!(
            bundle.contains(
                "**Coverage:** No doc is linked to `src/bare.rs`. A rule can still apply. 1 of 2 current docs have no link to code, so this bundle can't say whether they apply.\n"
            ),
            "{bundle}"
        );
        let bundle = openspec_bundle("coverage-linked", &["src/lib.rs"], None).unwrap();
        assert!(
            bundle.contains("**Coverage:** 1 of 2 current docs"),
            "{bundle}"
        );
    }

    /// A path through a link has two spellings, and a doc can anchor either one.
    /// The bundle must not say that no doc is linked to a file whose docs it
    /// holds, and a doc that anchors both spellings is one doc.
    #[cfg(unix)]
    #[test]
    fn coverage_counts_a_file_behind_a_link_once() {
        let root = env::temp_dir().join(format!("ply-cli-coverage-link-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for dir in ["src/real", "docs"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        fs::write(root.join("src/real/pay.rs"), "pub fn pay() {}\n").unwrap();
        std::os::unix::fs::symlink("src/real/pay.rs", root.join("link.rs")).unwrap();
        std::os::unix::fs::symlink("real", root.join("src/ln")).unwrap();
        for (file, body) in [
            ("docs/symbol.md", "[[sym:pay]]"),
            ("docs/link.md", "[[file:link.rs]]"),
            ("docs/both.md", "[[file:link.rs]] [[sym:pay]]"),
        ] {
            fs::write(root.join(file), format!("# Doc\n\n{body}\n")).unwrap();
        }
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let targets = |paths: &[&str]| -> Vec<(String, usize, bool)> {
            let paths: Vec<String> = paths.iter().map(|p| (*p).to_string()).collect();
            let bundle = context_for(&root, &cfg, &kg, &syms, &paths, None, None).unwrap();
            (bundle.coverage.targets.into_iter())
                .map(|t| (t.path, t.linked_docs, t.indexed))
                .collect()
        };
        let link = targets(&["link.rs"]);
        let same_file_twice = targets(&["link.rs", "src/real/pay.rs"]);
        let real_path_first = targets(&["src/real/pay.rs", "link.rs"]);
        let folder_link = targets(&["src/ln"]);
        // A folder and a file in it are two targets.
        let folder_and_file = targets(&["src", "src/real/pay.rs"]);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(link, [("link.rs".to_string(), 3, true)]);
        assert_eq!(same_file_twice, link);
        assert_eq!(real_path_first, [("src/real/pay.rs".to_string(), 3, true)]);
        assert_eq!(folder_link, [("src/ln".to_string(), 2, true)]);
        assert_eq!(
            folder_and_file,
            [
                ("src".to_string(), 2, true),
                ("src/real/pay.rs".to_string(), 2, true)
            ]
        );
    }

    /// The line is there only when there is something that the bundle can't
    /// know, and a long list of targets doesn't fill the bundle.
    #[test]
    fn the_coverage_line_is_short_and_only_there_when_needed() {
        let coverage = |linked_docs, targets: usize, unlinked_docs| Coverage {
            targets: (0..targets)
                .map(|i| TargetCoverage {
                    path: format!("src/{i}.rs"),
                    linked_docs,
                    indexed: true,
                })
                .collect(),
            current_docs: 3,
            unlinked_docs,
        };
        assert_eq!(coverage_line(&coverage(1, 2, 0)), None);
        let five = coverage_line(&coverage(0, 5, 0)).unwrap();
        assert!(
            five.contains("`src/4.rs`.") && !five.contains("more"),
            "{five}"
        );
        let seven = coverage_line(&coverage(0, 7, 0)).unwrap();
        assert!(seven.contains("`src/4.rs`, and 2 more."), "{seven}");
        assert!(!seven.contains("current docs"), "{seven}");
    }

    /// An omitted proposal is one line in a list. Without its status there,
    /// the agent can't tell which of the docs that it should read is in force.
    #[test]
    fn an_omitted_doc_is_listed_with_its_status() {
        let root = init_fixture_repo("omitted-status");
        let long = "word ".repeat(2000);
        fs::write(
            root.join("docs/next.md"),
            format!("---\nid: spec/next\nkind: spec\nstatus: proposed\n---\n# Next\n\n[[sym:charge]] {long}\n"),
        )
        .unwrap();
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let paths = ["src/lib.rs".to_string()];
        let bundle = context_for(&root, &cfg, &kg, &syms, &paths, Some(900), None).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let bundle = context_markdown(&bundle);
        let line = bundle.lines().find(|l| l.contains("docs/next.md")).unwrap();
        assert!(
            line.contains("tokens, Advisory, status: proposed, not in force): anchors `charge`"),
            "{line}"
        );
    }

    /// A partial doc that looks whole would read as the whole rule. The
    /// header says which lines are here and that the rest can still apply,
    /// and the closing lists say what to read for the rest.
    #[test]
    fn the_markdown_bundle_marks_partial_slices_and_lists_what_is_missing() {
        let root = init_fixture_repo("partial-markdown");
        let filler = |words: usize| "word ".repeat(words);
        fs::write(
            root.join("docs/pay.md"),
            format!(
                "---\nid: spec/pay\nkind: spec\n---\n# Pay\n\nLead.\n\n## Background\n\n{}\n\n## Charging\n\n[[sym:charge]] rounds to the cent.\n\n## Refunds\n\n[[file:src/lib.rs]] {}\n",
                filler(2000),
                filler(2000)
            ),
        )
        .unwrap();
        fs::write(
            root.join("docs/ledger.md"),
            format!(
                "---\nid: spec/ledger\nkind: spec\n---\n# Ledger\n\n## Ledger\n\n[[sym:charge]] {}\n",
                filler(2000)
            ),
        )
        .unwrap();
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let paths = ["src/lib.rs".to_string()];
        let compiled = context_for(&root, &cfg, &kg, &syms, &paths, Some(900), None).unwrap();
        fs::remove_dir_all(&root).unwrap();
        let pay = compiled
            .slices
            .iter()
            .find(|s| s.doc_id == "spec/pay")
            .unwrap();
        let ledger = compiled
            .omitted
            .iter()
            .find(|o| o.doc_id == "spec/ledger")
            .unwrap();
        let bundle = context_markdown(&compiled);

        let header = format!(
            "- **Status:** active\n- **Partial:** lines 13-16, about {} of {} tokens. Not included: `## Refunds`, lines 17-19. The rest of the doc isn't in this bundle and can still apply.\n\n# Pay\n[ply: lines 6-12 omitted]\n## Charging\n\n[[sym:charge]] rounds to the cent.\n\n",
            pay.approx_tokens, pay.doc_tokens
        );
        assert!(bundle.contains(&header), "{bundle}");
        let end = format!(
            "---\n## Partial: relevant docs that this bundle holds only in part\n\n- [SPEC] Pay (`docs/pay.md`, about {} of {} tokens): lines 13-16. Not included: `## Refunds`, lines 17-19.\n\n## Omitted: docs left out of this bundle\n\n- [SPEC] Ledger (`docs/ledger.md`, ~{} tokens, Advisory, status: active): anchors `charge`; over the token budget. Sections to read: lines 7-9.\n\nRead an omitted doc, or the rest of a partial one, before you change code that it might govern.\n",
            pay.approx_tokens, pay.doc_tokens, ledger.approx_tokens
        );
        assert!(bundle.ends_with(&end), "{bundle}");
        // A whole doc's header has no added line.
        assert_eq!(bundle.matches("- **Partial:**").count(), 1, "{bundle}");

        // With no omitted doc, the closing list names the partial ones.
        let mut only_partial = compiled.clone();
        only_partial.omitted.clear();
        let text = context_markdown(&only_partial);
        assert!(!text.contains("## Omitted"), "{text}");
        assert!(
            text.ends_with("lines 17-19.\n\nRead the rest of a partial doc before you change code that it might govern.\n"),
            "{text}"
        );
        // With no partial doc, the omitted list is as it was before slices.
        let mut only_omitted = compiled.clone();
        only_omitted.slices.retain(|s| !s.partial);
        let text = context_markdown(&only_omitted);
        assert!(!text.contains("## Partial"), "{text}");
        assert!(
            text.contains("---\n## Omitted: docs left out of this bundle\n\n- [SPEC] Ledger")
                && text.ends_with(
                    ".\n\nRead an omitted doc before you change code that it might govern.\n"
                ),
            "{text}"
        );
        // Sections that meet are one range of lines.
        let section = |start_line, end_line| SliceSection {
            heading: None,
            start_line,
            end_line,
            approx_tokens: 1,
            anchors: Vec::new(),
            rules: false,
        };
        let sections = [
            section(13, 16),
            section(17, 19),
            section(21, 30),
            section(22, 25),
        ];
        assert_eq!(line_ranges(&sections), "13-19, 21-30");
    }

    #[test]
    fn cmd_check_passes_clean_fails_strict_on_drift_and_reports_index_notes() {
        let root = init_fixture_repo("check-notes");
        assert_eq!(cmd_check(&root, true, false).unwrap(), ExitCode::SUCCESS);

        fs::write(root.join("src/Extra.java"), "class Extra {}\n").unwrap();
        fs::write(root.join("src/bad.rs"), [0xff, 0xfe, 0x00, 0x61]).unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 9\n}\n",
        )
        .unwrap();

        assert_eq!(cmd_check(&root, false, false).unwrap(), ExitCode::SUCCESS);
        assert_eq!(cmd_check(&root, true, true).unwrap(), ExitCode::FAILURE);

        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let lock = load_lock(&root).unwrap();
        let report = verify(&root, &kg, &syms, &lock, &cfg);
        fs::remove_dir_all(&root).unwrap();

        assert!(report.has("N_UNINDEXED_SOURCES"));
        assert!(report.has("N_UNREADABLE_SOURCES"));
        assert!(report.has("W_BODY_DRIFT"));
    }

    /// Ply can't say what kind of change this is, so the reviewer has to, and
    /// needs the diff of the code for it as for any other drift.
    #[test]
    fn unclassified_drift_has_a_code_diff_in_the_report() {
        let root = init_fixture_repo("unclassified-evidence");
        let LockState::Loaded(mut lock) = load_lock(&root).unwrap() else {
            panic!("the fixture has a lock");
        };
        for record in lock.binds.values_mut() {
            record.rules = Some("rust-0".parse().unwrap());
        }
        fs::write(root.join(LOCK_PATH), lock.render().unwrap()).unwrap();
        git(&root, &["commit", "-am", "a lock from other hash rules"]);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 99\n}\n",
        )
        .unwrap();
        let (_kg, report) = build_diff_report(&root, "HEAD", true).unwrap();
        fs::remove_dir_all(&root).unwrap();

        let [evidence] = report.evidence.as_slice() else {
            panic!("{:#?}", report.evidence);
        };
        assert_eq!(evidence.kind, UNCLASSIFIED_DRIFT);
        let diff = evidence.symbol_diff.as_deref().unwrap();
        assert!(diff.contains("+    amount + 99"), "{diff}");
    }

    #[test]
    fn pr_report_cross_file_move_with_edit_uses_old_and_new_paths() {
        let root = init_fixture_repo("pr-cross-file-edit");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(root.join("src/lib.rs"), "pub mod billing;\n").unwrap();
        fs::write(
            root.join("src/billing.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 99\n}\n",
        )
        .unwrap();

        let (_kg, report) = build_diff_report(&root, "main", true).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(report.evidence.len(), 1);
        let diff = report.evidence[0].symbol_diff.as_deref().unwrap();
        assert!(diff.contains("--- a/src/lib.rs"), "{diff}");
        assert!(diff.contains("+++ b/src/billing.rs"), "{diff}");
    }

    #[test]
    fn ack_dry_run_does_not_modify_lock_file() {
        let root = init_fixture_repo("ack-dry-run");
        let lock_path = root.join(LOCK_PATH);
        let before = fs::read_to_string(&lock_path).unwrap();

        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 42\n}\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], true).unwrap(), ExitCode::SUCCESS);
        let after = fs::read_to_string(&lock_path).unwrap();
        assert_eq!(before, after);
        assert_eq!(cmd_check(&root, true, false).unwrap(), ExitCode::FAILURE);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn scoped_ack_cli_clears_one_doc_rejects_unknown_and_supports_dry_run() {
        let root = env::temp_dir().join(format!("ply-cli-scoped-ack-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("docs/invariants")).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        fs::write(
            root.join("ply.toml"),
            "[project]\nname = \"fixture\"\ndocs = [\"docs\"]\ncode = [\"src\"]\n",
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn alpha(x: u64) -> u64 { x + 1 }\npub fn beta(x: u64) -> u64 { x + 2 }\n",
        )
        .unwrap();
        fs::write(
            root.join("docs/invariants/alpha.md"),
            "---\nid: inv/alpha\nkind: invariant\n---\n# Alpha\n\n[[sym:alpha]]\n",
        )
        .unwrap();
        fs::write(
            root.join("docs/invariants/beta.md"),
            "---\nid: inv/beta\nkind: invariant\n---\n# Beta\n\n[[sym:beta]]\n",
        )
        .unwrap();

        // Scoped ack on missing lock must fail without creating lock.
        let missing_err = cmd_ack(&root, &["inv/alpha".to_string()], false).unwrap_err();
        assert!(missing_err
            .to_string()
            .contains("run `ply ack` without arguments"));
        assert!(!root.join(LOCK_PATH).exists());

        // Create initial lock, then edit both functions.
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn alpha(x: u64) -> u64 { x + 10 }\npub fn beta(x: u64) -> u64 { x + 20 }\n",
        )
        .unwrap();

        let lock_before = fs::read_to_string(root.join(LOCK_PATH)).unwrap();
        // Unknown doc ID fails without modifying lock.
        assert!(cmd_ack(&root, &["inv/does-not-exist".to_string()], false).is_err());
        assert_eq!(
            fs::read_to_string(root.join(LOCK_PATH)).unwrap(),
            lock_before
        );

        // Dry run does not modify lock.
        assert_eq!(
            cmd_ack(&root, &["inv/alpha".to_string()], true).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(
            fs::read_to_string(root.join(LOCK_PATH)).unwrap(),
            lock_before
        );

        // Scoped ack of inv/alpha clears inv/alpha and leaves inv/beta drifted.
        assert_eq!(
            cmd_ack(&root, &["inv/alpha".to_string()], false).unwrap(),
            ExitCode::SUCCESS
        );
        let cfg = PlyConfig::load_or_default(&root).unwrap();
        let kg = KnowledgeGraph::build_from_repo(&root, &cfg).unwrap();
        let syms = SymbolIndex::build_from_repo(&root, &cfg.project.code).unwrap();
        let lock = load_lock(&root).unwrap();
        let report = verify(&root, &kg, &syms, &lock, &cfg);
        assert_eq!(report.diagnostics.len(), 1, "{:?}", report.diagnostics);
        assert_eq!(report.diagnostics[0].doc.as_deref(), Some("inv/beta"));
        assert_eq!(report.diagnostics[0].code, "W_BODY_DRIFT");

        // Scoped ack on a version 1 legacy lock fails without overwriting it.
        let legacy = r#"{"version":1,"entries":{}}"#;
        fs::write(root.join(LOCK_PATH), legacy).unwrap();
        let legacy_err = cmd_ack(&root, &["inv/alpha".to_string()], false).unwrap_err();
        assert!(legacy_err
            .to_string()
            .contains("run `ply ack` without arguments"));
        assert_eq!(fs::read_to_string(root.join(LOCK_PATH)).unwrap(), legacy);

        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn pr_report_excludes_note_severity_advisory_body_drift_from_evidence() {
        let root = init_fixture_repo("pr-advisory-note");
        fs::create_dir_all(root.join("docs/specs")).unwrap();
        fs::write(
            root.join("docs/specs/notes.md"),
            "---\nid: spec/notes\nkind: spec\n---\n# Notes\n\nMentions [[sym:charge]].\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "add advisory spec"]);

        // Drop the binding doc so only the advisory spec remains anchored to `charge`.
        git(&root, &["checkout", "-b", "feature"]);
        fs::remove_file(root.join("docs/invariants/charge.md")).unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "remove binding doc"]);

        git(&root, &["checkout", "-b", "edit-body"]);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 99\n}\n",
        )
        .unwrap();

        let (_kg, report) = build_diff_report(&root, "feature", true).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert!(report.is_clean(), "{report:?}");
        assert!(report.evidence.is_empty(), "{:?}", report.evidence);
        // The drift stays out of the list, but the report must not claim that
        // no anchored code changed: a reviewer would believe it.
        assert_eq!(report.counts.advisory_drift, 1);
        let md = render_pr_markdown(&report, &_kg);
        assert!(!md.contains("No anchored code changed"), "{md}");
        assert!(
            md.contains("code under 1 anchor in advisory docs changed"),
            "{md}"
        );
    }

    /// An upgrade must not fail CI over a body edit that the earlier build
    /// passed. The report still says that the code might have changed, and
    /// doesn't say that it did.
    #[test]
    fn an_uncertain_advisory_body_edit_passes_strict_and_stays_in_the_report() {
        let root = init_fixture_repo("uncertain-note");
        fs::remove_file(root.join("docs/invariants/charge.md")).unwrap();
        fs::write(
            root.join("docs/notes.md"),
            "---\nid: spec/notes\nkind: spec\n---\n# Notes\n\nMentions [[sym:charge]].\n",
        )
        .unwrap();
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let path = root.join(LOCK_PATH);
        let LockState::Loaded(mut lock) = load_lock(&root).unwrap() else {
            panic!("the fixture has a lock");
        };
        // As in a lock older than version 4.
        for record in lock.binds.values_mut() {
            record.rules = None;
            record.src = None;
        }
        fs::write(&path, lock.render().unwrap()).unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-m", "base"]);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 99\n}\n",
        )
        .unwrap();
        let strict = cmd_check(&root, true, false).unwrap();
        let (kg, report) = build_diff_report(&root, "HEAD", false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(strict, ExitCode::SUCCESS);
        assert!(report.passes(ply_core::FailOn::Strict));
        for text in [render_pr_markdown(&report, &kg), clean_summary(&report)] {
            assert!(
                text.contains(
                    "can't tell whether the code under 1 anchor in advisory docs changed"
                ),
                "{text}"
            );
            assert!(!text.contains("No anchored code changed"), "{text}");
            assert!(!text.contains("no anchored code"), "{text}");
        }
    }

    #[test]
    fn cmd_diff_writes_job_summary_with_links_and_enforces_fail_on() {
        let root = init_fixture_repo("diff-summary-and-gate");
        git(&root, &["checkout", "-b", "feature"]);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u64) -> u64 {\n    amount + 9\n}\n",
        )
        .unwrap();

        let summary_path = root.join("summary-out/job-summary.md");
        // Body drift on a binding doc passes `--fail-on errors` and fails `--fail-on binding`.
        let code_errors = cmd_diff(
            &root,
            "main",
            DiffOptions {
                format: DiffFormat::Markdown,
                link_base: Some("https://github.com/o/r/blob/abc123".to_string()),
                link_prefix: Some("apps/(billing)".to_string()),
                summary_url: Some("https://github.com/o/r/actions/runs/9".to_string()),
                summary_out: Some(summary_path.clone()),
                fail_on: FailOn::Errors,
            },
        )
        .unwrap();
        assert_eq!(code_errors, ExitCode::SUCCESS);

        let summary = fs::read_to_string(&summary_path).unwrap();
        assert!(
            summary.contains("### Evidence: Rule wording vs. code diff (1)"),
            "{summary}"
        );
        assert!(summary.contains("-    amount + 1"), "{summary}");
        assert!(summary.contains("+    amount + 9"), "{summary}");
        assert!(
            summary.contains("https://github.com/o/r/blob/abc123/apps/%28billing%29/src/lib.rs#L1"),
            "{summary}"
        );

        let code_binding = cmd_diff(
            &root,
            "main",
            DiffOptions {
                format: DiffFormat::Markdown,
                link_base: None,
                link_prefix: None,
                summary_url: None,
                summary_out: None,
                fail_on: FailOn::Binding,
            },
        )
        .unwrap();
        assert_eq!(code_binding, ExitCode::from(DIFF_GATE_EXIT_CODE));

        // Deleting both `.ply/anchors.lock` and all binding docs must still fail `--fail-on binding`.
        fs::remove_file(root.join(LOCK_PATH)).unwrap();
        fs::remove_file(root.join("docs/invariants/charge.md")).unwrap();
        let code_deleted_lock = cmd_diff(
            &root,
            "main",
            DiffOptions {
                format: DiffFormat::Markdown,
                link_base: None,
                link_prefix: None,
                summary_url: None,
                summary_out: None,
                fail_on: FailOn::Binding,
            },
        )
        .unwrap();
        assert_eq!(code_deleted_lock, ExitCode::from(DIFF_GATE_EXIT_CODE));

        fs::remove_dir_all(&root).unwrap();
    }

    fn diff_gate(root: &Path, fail_on: FailOn) -> ExitCode {
        let opts = DiffOptions {
            format: DiffFormat::Text,
            link_base: None,
            link_prefix: None,
            summary_url: None,
            summary_out: None,
            fail_on,
        };
        cmd_diff(root, "main", opts).unwrap()
    }

    /// `ply check` reads the branch's own `ply.toml`, so a branch can silence
    /// the drift that it causes. The base still holds the stronger setting, so
    /// `ply diff` must fail the gates that guard binding docs. A `ply ack`
    /// must not clear it, and the report must not say that no binding doc
    /// drifted.
    #[test]
    fn a_branch_that_weakens_ply_toml_fails_the_binding_and_strict_gates() {
        let root = init_fixture_repo("weakened-drift");
        git(&root, &["checkout", "-b", "feature"]);
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        fs::write(
            root.join("ply.toml"),
            format!("{config}\n[drift]\nsignature_drift = \"note\"\n"),
        )
        .unwrap();
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u32) -> u64 {\n    amount + 1\n}\n",
        )
        .unwrap();

        let strict = cmd_check(&root, true, false).unwrap();
        let gates = [FailOn::Errors, FailOn::Binding, FailOn::Strict].map(|g| diff_gate(&root, g));
        let (kg, report) = build_diff_report(&root, "main", false).unwrap();
        let md = render_pr_markdown(&report, &kg);
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let acked = diff_gate(&root, FailOn::Binding);
        fs::remove_dir_all(&root).unwrap();

        // The hole that the gates close: the check itself passes.
        assert_eq!(strict, ExitCode::SUCCESS);
        let failed = ExitCode::from(DIFF_GATE_EXIT_CODE);
        assert_eq!(gates, [ExitCode::SUCCESS, failed, failed]);
        assert_eq!(acked, failed);

        assert_eq!(report.counts.unacknowledged, 1);
        assert_eq!(report.unacknowledged[0].code, "W_DRIFT_SETTING_WEAKENED");
        assert_eq!(report.counts.binding_notes, 1);
        assert_eq!(report.counts.advisory_drift, 0);
        assert!(md.starts_with("> [!CAUTION]\n"), "{md}");
        assert!(md.contains("1 setting weakened in `ply.toml`"), "{md}");
        assert!(
            md.contains("code under 1 anchor in binding docs changed"),
            "{md}"
        );
        assert!(!md.contains("advisory docs"), "{md}");
        // An ack doesn't clear the item, so the comment must not offer one.
        assert!(!md.contains("```bash"), "{md}");
    }

    /// Nothing in a doc that the branch adds was checked at the base, so its
    /// path rule weakens nothing, and a gate that failed would leave the author
    /// with an item that `ply ack` can't clear. A doc that the branch moves
    /// under the rule was checked, so the rule still weakens it.
    #[test]
    fn a_path_rule_weakens_moved_docs_and_not_the_ones_that_the_branch_adds() {
        let root = init_fixture_repo("rule-added-docs");
        let note = "# Pay\n\nThe fee is flat, and [[sym:charge]] adds it to every amount.\n";
        fs::write(root.join("docs/pay.md"), note).unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-m", "pay"]);
        git(&root, &["checkout", "-b", "feature"]);

        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        let rule = "[[sources.rules]]\npath = \"docs/drafts/**\"\nlock = false\n";
        fs::write(root.join("ply.toml"), format!("{config}\n{rule}")).unwrap();
        fs::create_dir_all(root.join("docs/drafts")).unwrap();
        fs::write(root.join("docs/drafts/new.md"), "# New\n\n[[sym:charge]]\n").unwrap();
        let weakened = || -> Vec<String> {
            let (_, report) = build_diff_report(&root, "main", false).unwrap();
            report
                .unacknowledged
                .iter()
                .filter(|i| i.code == "W_SOURCE_RULE_WEAKENED")
                .map(|i| i.message.clone())
                .collect()
        };
        let untracked = weakened();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-m", "drafts"]);
        let committed = weakened();
        git(&root, &["mv", "docs/pay.md", "docs/drafts/pay.md"]);
        git(&root, &["commit", "-m", "move"]);
        let moved = weakened();
        fs::remove_dir_all(&root).unwrap();

        assert!(untracked.is_empty(), "{untracked:?}");
        assert!(committed.is_empty(), "{committed:?}");
        assert_eq!(moved.len(), 1, "{moved:?}");
        assert!(moved[0].contains("on 1 doc,"), "{moved:?}");
    }

    /// Git lists a submodule as one entry, without its files. Docs in a
    /// submodule that a doc root names were checked at the base, so a path rule
    /// that unlocks them is reported like any other.
    #[test]
    fn a_path_rule_that_unlocks_docs_in_a_submodule_is_reported() {
        let root = init_fixture_repo("rule-submodule-docs");
        let shared = root.join("shared");
        fs::create_dir_all(&shared).unwrap();
        git(&shared, &["init", "-b", "main"]);
        git(&shared, &["config", "user.email", "test@example.com"]);
        git(&shared, &["config", "user.name", "Test"]);
        fs::write(shared.join("pay.md"), "# Pay\n\n[[sym:charge]]\n").unwrap();
        git(&shared, &["add", "-A"]);
        git(&shared, &["commit", "-m", "shared"]);
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        let config = config.replace("[\"docs\"]", "[\"docs\", \"shared\"]");
        fs::write(root.join("ply.toml"), &config).unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-m", "submodule"]);
        let listed =
            paths_with_a_base(&root, "HEAD", listed(&changed_files(&root, "HEAD"))).unwrap();

        let rule = "[[sources.rules]]\npath = \"shared/**\"\nlock = false\n";
        fs::write(root.join("ply.toml"), format!("{config}\n{rule}")).unwrap();
        let (_, report) = build_diff_report(&root, "HEAD", false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert!(listed.contains("shared"), "{listed:?}");
        assert!(!listed.contains("shared/pay.md"), "{listed:?}");
        assert!(
            report
                .unacknowledged
                .iter()
                .any(|i| i.code == "W_SOURCE_RULE_WEAKENED"),
            "{:?}",
            report.unacknowledged
        );
    }

    /// When git can't list the docs at the base, as in a partial clone, Ply
    /// can't tell an added doc from a checked one. It reports the rule, because
    /// passing would hide a rule that weakens a check.
    #[test]
    fn a_path_rule_is_reported_when_git_cannot_list_the_docs_at_the_base() {
        let root = init_fixture_repo("rule-unreadable-base");
        fs::write(root.join("docs/pay.md"), "# Pay\n\n[[sym:charge]]\n").unwrap();
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "-m", "pay"]);
        let tree = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["rev-parse", "HEAD:docs"])
            .output()
            .unwrap();
        let tree = String::from_utf8(tree.stdout).unwrap();
        let (dir, file) = tree.trim().split_at(2);
        fs::remove_file(root.join(".git/objects").join(dir).join(file)).unwrap();
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        let rule = "[[sources.rules]]\npath = \"docs/pay.md\"\nlock = false\n";
        fs::write(root.join("ply.toml"), format!("{config}\n{rule}")).unwrap();

        let listed = paths_with_a_base(&root, "HEAD", listed(&changed_files(&root, "HEAD")));
        let (_, report) = build_diff_report(&root, "HEAD", false).unwrap();
        fs::remove_dir_all(&root).unwrap();
        assert!(listed.is_err(), "{listed:?}");
        assert!(
            report
                .unacknowledged
                .iter()
                .any(|i| i.code == "W_SOURCE_RULE_WEAKENED"),
            "{:?}",
            report.unacknowledged
        );
    }

    /// A setting that `main` already holds isn't this branch's doing, so it
    /// isn't an item. The drift that it turns into a note is still on a
    /// binding doc, and calling it advisory would tell the reviewer that no
    /// rule is affected.
    #[test]
    fn drift_that_is_a_note_on_a_binding_doc_is_never_called_advisory() {
        let root = init_fixture_repo("binding-note");
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        fs::write(
            root.join("ply.toml"),
            format!("{config}\n[drift]\nsignature_drift = \"note\"\n"),
        )
        .unwrap();
        git(&root, &["commit", "-am", "note"]);
        fs::write(
            root.join("src/lib.rs"),
            "pub fn charge(amount: u32) -> u64 {\n    amount + 1\n}\n",
        )
        .unwrap();
        let (kg, report) = build_diff_report(&root, "main", false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert!(report.is_clean(), "{report:?}");
        for text in [render_pr_markdown(&report, &kg), clean_summary(&report)] {
            assert!(
                text.contains("code under 1 anchor in binding docs changed"),
                "{text}"
            );
            for claim in [
                "advisory",
                "No binding",
                "no binding",
                "No anchored code changed",
            ] {
                assert!(!text.contains(claim), "{claim}: {text}");
            }
        }
    }

    /// Removing a root stops the check from reading everything under it. The
    /// comparison is with the merge base, so a `ply.toml` that doesn't parse
    /// there can't be compared, and the report must say so instead of passing.
    #[test]
    fn a_dropped_root_and_an_unreadable_base_config_fail_the_binding_gate() {
        let root = init_fixture_repo("dropped-root");
        fs::create_dir_all(root.join("design")).unwrap();
        fs::write(root.join("design/notes.md"), "# Notes\n").unwrap();
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        let wide = config.replace("[\"docs\"]", "[\"docs\", \"design\"]");
        fs::write(root.join("ply.toml"), &wide).unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "two doc roots"]);
        assert_eq!(diff_gate(&root, FailOn::Strict), ExitCode::SUCCESS);

        fs::write(root.join("ply.toml"), &config).unwrap();
        let (_, dropped) = build_diff_report(&root, "main", false).unwrap();
        let dropped_gate = diff_gate(&root, FailOn::Binding);

        fs::write(root.join("ply.toml"), "[project]\ndoc = [\"docs\"]\n").unwrap();
        git(&root, &["commit", "-am", "broken config"]);
        fs::write(root.join("ply.toml"), &config).unwrap();
        let (_, unreadable) = build_diff_report(&root, "main", false).unwrap();
        let unreadable_gate = diff_gate(&root, FailOn::Binding);
        fs::remove_dir_all(&root).unwrap();

        let failed = ExitCode::from(DIFF_GATE_EXIT_CODE);
        assert_eq!((dropped_gate, unreadable_gate), (failed, failed));
        let codes = |r: &PrReport| r.unacknowledged.iter().map(|i| i.code).collect::<Vec<_>>();
        assert_eq!(codes(&dropped), ["W_ROOT_REMOVED"]);
        assert!(dropped.unacknowledged[0].message.contains("`design`"));
        assert_eq!(codes(&unreadable), ["W_CONFIG_NOT_COMPARED"]);
    }

    /// A partial clone can hold the base commit without the blob of its
    /// `ply.toml`. Comparing with the defaults instead would pass a branch that
    /// removed a stricter setting, so the report must say that it can't tell.
    #[test]
    fn a_base_config_that_git_cannot_read_is_not_taken_for_the_defaults() {
        let root = init_fixture_repo("missing-blob");
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        fs::write(
            root.join("ply.toml"),
            format!("{config}\n[drift]\nbody_drift = \"error\"\n"),
        )
        .unwrap();
        git(&root, &["commit", "-am", "stricter than the defaults"]);
        fs::write(root.join("ply.toml"), &config).unwrap();
        let codes = || {
            let (_, report) = build_diff_report(&root, "main", false).unwrap();
            let codes = report.unacknowledged.iter().map(|i| i.code);
            codes.collect::<Vec<_>>()
        };
        let readable = codes();

        let blob = Command::new("git")
            .arg("-C")
            .arg(&root)
            .args(["rev-parse", "main:ply.toml"])
            .output()
            .unwrap();
        let blob = String::from_utf8(blob.stdout).unwrap();
        let (dir, file) = blob.trim().split_at(2);
        fs::remove_file(root.join(".git/objects").join(dir).join(file)).unwrap();
        let unreadable = codes();
        let gate = diff_gate(&root, FailOn::Binding);
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(readable, ["W_DRIFT_SETTING_WEAKENED"]);
        assert_eq!(unreadable, ["W_CONFIG_NOT_COMPARED"]);
        assert_eq!(gate, ExitCode::from(DIFF_GATE_EXIT_CODE));
    }

    /// A repository that adopts `ply.toml` was checked with the defaults, so a
    /// first file is compared with them. A git failure must not look like that
    /// case, because the defaults can be weaker than the file at the base.
    #[test]
    fn a_base_without_ply_toml_is_compared_with_the_defaults() {
        let root = init_fixture_repo("first-config");
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        git(&root, &["rm", "-q", "--cached", "ply.toml"]);
        git(&root, &["commit", "-m", "no config"]);
        let adopted = diff_gate(&root, FailOn::Strict);
        fs::write(
            root.join("ply.toml"),
            format!("{config}\n[drift]\nbody_drift = \"off\"\n"),
        )
        .unwrap();
        let (_, weaker) = build_diff_report(&root, "main", false).unwrap();
        let git_failed = base_config(&root, "no-such-commit").is_err();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(adopted, ExitCode::SUCCESS);
        let codes: Vec<_> = weaker.unacknowledged.iter().map(|i| i.code).collect();
        assert_eq!(codes, ["W_DRIFT_SETTING_WEAKENED"]);
        assert!(git_failed);
    }

    /// When `main` raises a setting after the branch starts, the branch didn't
    /// lower it. Comparing with the tip of `main` would fail the gate on every
    /// open pull request.
    #[test]
    fn a_setting_that_main_raised_later_is_not_this_branch_weakening_it() {
        let root = init_fixture_repo("raised-on-main");
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        git(&root, &["branch", "feature"]);
        fs::write(
            root.join("ply.toml"),
            format!("{config}\n[drift]\nbody_drift = \"error\"\n"),
        )
        .unwrap();
        git(&root, &["commit", "-am", "raise body_drift"]);
        git(&root, &["checkout", "feature"]);
        let gate = diff_gate(&root, FailOn::Strict);
        fs::remove_dir_all(&root).unwrap();
        assert_eq!(gate, ExitCode::SUCCESS);
    }

    /// Git stores a symbolic link as its target's path, which isn't TOML. If
    /// `ply diff` parsed that path, every pull request of a repository that
    /// links its `ply.toml` would fail the gate, and no one could clear it.
    #[cfg(unix)]
    #[test]
    fn a_linked_ply_toml_is_compared_through_the_link() {
        let root = init_fixture_repo("linked-config");
        let config = fs::read_to_string(root.join("ply.toml")).unwrap();
        fs::create_dir_all(root.join("conf")).unwrap();
        fs::rename(root.join("ply.toml"), root.join("conf/ply.toml")).unwrap();
        std::os::unix::fs::symlink("conf/ply.toml", root.join("ply.toml")).unwrap();
        git(&root, &["add", "."]);
        git(&root, &["commit", "-m", "link the config"]);
        let unchanged = diff_gate(&root, FailOn::Strict);

        fs::write(
            root.join("conf/ply.toml"),
            format!("{config}\n[drift]\nbody_drift = \"off\"\n"),
        )
        .unwrap();
        let (_, weakened) = build_diff_report(&root, "main", false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(unchanged, ExitCode::SUCCESS);
        let codes: Vec<_> = weakened.unacknowledged.iter().map(|i| i.code).collect();
        assert_eq!(codes, ["W_DRIFT_SETTING_WEAKENED"]);
    }

    /// The repro from 2026-12-11: after `ply ack`, a hand edit inside a
    /// generated region of a binding doc passed `ply check --strict`, and
    /// `ply context` gave the edited name to the agent as part of the rule.
    #[test]
    fn a_hand_edited_region_in_a_binding_doc_fails_strict_and_the_binding_gate() {
        let root = init_fixture_repo("edited-region");
        let doc = root.join("docs/invariants/charge.md");
        let text = fs::read_to_string(&doc).unwrap();
        fs::write(
            &doc,
            format!("{text}\n```ply-graph\nsymbols(path=\"src/lib.rs\")\n```\n"),
        )
        .unwrap();
        assert_eq!(
            render_cmd::cmd_render(&root, false).unwrap(),
            ExitCode::SUCCESS
        );
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        git(&root, &["commit", "-am", "add a view"]);
        let rendered = cmd_check(&root, true, false).unwrap();

        let text = fs::read_to_string(&doc).unwrap();
        let edited = text.replace("| `charge` |", "| `refund` |");
        let edited = edited.replace("::charge` |", "::refund` |");
        assert_ne!(text, edited, "the region doesn't list `charge`:\n{text}");
        fs::write(&doc, edited).unwrap();
        let strict = cmd_check(&root, true, false).unwrap();
        // The text hash leaves the region out, so an ack can't accept the edit.
        assert_eq!(cmd_ack(&root, &[], false).unwrap(), ExitCode::SUCCESS);
        let codes = check_codes(&root);
        let gate = diff_gate(&root, FailOn::Binding);
        let (kg, report) = build_diff_report(&root, "main", false).unwrap();
        let md = render_pr_markdown(&report, &kg);
        let rerendered = render_cmd::cmd_render(&root, false).unwrap();
        let restored = cmd_check(&root, true, false).unwrap();
        fs::remove_dir_all(&root).unwrap();

        assert_eq!(rendered, ExitCode::SUCCESS);
        assert_eq!(strict, ExitCode::FAILURE);
        assert_eq!(codes, ["W_STALE_REGION"]);
        assert_eq!(gate, ExitCode::from(DIFF_GATE_EXIT_CODE));
        assert!(
            md.contains("run \\`ply render\\`") && !md.contains("```bash"),
            "{md}"
        );
        assert_eq!(
            (rerendered, restored),
            (ExitCode::SUCCESS, ExitCode::SUCCESS)
        );
    }

    /// Bare `ply mcp` must fail closed until Deliverable 7 ships the stdio
    /// JSON-RPC server, while `ply mcp --manifest` prints the tool manifest.
    #[test]
    fn bare_ply_mcp_fails_closed_and_manifest_flag_succeeds() {
        let err = cmd_mcp(false).unwrap_err().to_string();
        assert!(err.contains("--manifest"), "{err}");
        assert_eq!(cmd_mcp(true).unwrap(), ExitCode::SUCCESS);
    }
}
