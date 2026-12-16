//! The source files that the code roots leave out, for `ply init`, which names
//! them, and for `ply check`, which warns when it read no code at all.

use std::collections::HashSet;
use std::fs;
use std::path::Path;

use anyhow::{Context, Result};

/// The folders at the repository root that hold source files that Ply
/// indexes and that aren't among `code_roots`, each with its file count,
/// sorted by name.
///
/// `ply init` writes only the default roots that hold code, so a repository
/// with `src/` and also `tests/`, `proto/`, or `migrations/` gets `src` alone.
/// A `test`, `proto`, or `table` anchor into one of the other folders then
/// fails to resolve, and nothing says that the folder was left out. `ply
/// init` names these folders instead of adding them: a folder such as
/// `scripts/` or `examples/` often repeats names from the main code, and
/// indexing it makes anchors ambiguous.
///
/// Dot folders, the folders that the index walk skips, nested checkouts, and
/// the doc roots aren't listed. When the root itself is a code root, every
/// folder is already indexed, so the list is empty.
pub fn other_source_folders(
    root: &Path,
    code_roots: &[String],
    doc_roots: &[String],
) -> Result<Vec<(String, usize)>> {
    let top_level = |path: &String| {
        let path = path.replace('\\', "/");
        let path = path.trim_start_matches("./").trim_end_matches('/');
        path.split('/').next().unwrap_or("").to_string()
    };
    let covered: HashSet<String> = code_roots.iter().chain(doc_roots).map(top_level).collect();
    if covered.contains(".") || covered.contains("") {
        return Ok(Vec::new());
    }
    let mut folders: Vec<(String, usize)> = Vec::new();
    for entry in fs::read_dir(root).with_context(|| format!("failed to read {}", root.display()))? {
        let entry = entry?;
        if !entry.file_type()?.is_dir() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        if name.starts_with('.')
            || ply_ast::is_skipped_dir_name(&name)
            || covered.contains(&name)
            || entry.path().join(".git").exists()
        {
            continue;
        }
        let files = ply_ast::count_source_files(root, std::slice::from_ref(&name));
        if files > 0 {
            folders.push((name, files));
        }
    }
    folders.sort();
    Ok(folders)
}

/// The files directly in the repository root that a language adapter reads,
/// sorted by name. Dotfiles, such as `.eslintrc.js`, configure tools and don't
/// count.
pub fn root_source_files(root: &Path) -> Result<Vec<String>> {
    let mut sources: Vec<String> = Vec::new();
    for entry in fs::read_dir(root).with_context(|| format!("failed to read {}", root.display()))? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let indexed = Path::new(&name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ply_ast::lang::for_extension(ext).is_some());
        if indexed && !name.starts_with('.') {
            sources.push(name);
        }
    }
    sources.sort();
    Ok(sources)
}
