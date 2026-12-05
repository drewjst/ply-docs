use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::Result;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use walkdir::WalkDir;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolRecord {
    pub qualified_name: String,
    pub short_name: String,
    pub kind: String,
    pub file: PathBuf,
    pub line: usize,
    pub sig_hash: String,
    pub body_hash: String,
}

#[derive(Debug, Default)]
pub struct SymbolIndex {
    pub by_name: HashMap<String, Vec<SymbolRecord>>,
    pub by_file: HashMap<PathBuf, Vec<SymbolRecord>>,
}

impl SymbolIndex {
    /// Indexes source files under `code_roots` to resolve `[[sym:...]]` anchors and compute drift hashes.
    pub fn build_from_repo(repo_root: &Path, code_roots: &[String]) -> Result<Self> {
        let mut index = Self::default();

        for root in code_roots {
            let abs = repo_root.join(root);
            if !abs.exists() {
                continue;
            }
            for entry in WalkDir::new(&abs)
                .into_iter()
                .filter_entry(|e| {
                    let name = e.file_name().to_string_lossy();
                    name != "target" && name != "node_modules" && name != ".git"
                })
                .filter_map(Result::ok)
            {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
                if !matches!(ext, "rs" | "ts" | "tsx" | "js" | "py" | "go" | "proto") {
                    continue;
                }
                if let Ok(raw) = fs::read_to_string(path) {
                    let rel = path.strip_prefix(repo_root).unwrap_or(path).to_path_buf();
                    let symbols = extract_symbols(&rel, ext, &raw);
                    for sym in symbols {
                        index
                            .by_name
                            .entry(sym.qualified_name.clone())
                            .or_default()
                            .push(sym.clone());
                        if sym.short_name != sym.qualified_name {
                            index
                                .by_name
                                .entry(sym.short_name.clone())
                                .or_default()
                                .push(sym.clone());
                        }
                        index.by_file.entry(rel.clone()).or_default().push(sym);
                    }
                }
            }
        }

        Ok(index)
    }

    pub fn lookup(&self, name: &str) -> Option<&SymbolRecord> {
        self.by_name.get(name).and_then(|v| v.first())
    }

    /// Returns all symbol names declared in any of the given repo-relative target paths.
    pub fn symbols_for_paths(&self, paths: &[String]) -> HashSet<String> {
        let mut out = HashSet::new();
        for (file, syms) in &self.by_file {
            let file_str = file.to_string_lossy().replace('\\', "/");
            if paths
                .iter()
                .any(|p| file_str == *p || file_str.ends_with(p) || p.ends_with(&file_str))
            {
                for s in syms {
                    out.insert(s.qualified_name.clone());
                    out.insert(s.short_name.clone());
                }
            }
        }
        out
    }

    /// Attempts to find a renamed symbol whose body_hash still matches an old lockfile entry.
    pub fn find_by_body_hash(&self, body_hash: &str) -> Option<&SymbolRecord> {
        self.by_file
            .values()
            .flatten()
            .find(|s| s.body_hash == body_hash)
    }

    pub fn total_files(&self) -> usize {
        self.by_file.len()
    }

    pub fn total_symbols(&self) -> usize {
        self.by_file.values().map(Vec::len).sum()
    }
}

/// Lightweight v0.1 polyglot extractor (to be backed by incremental tree-sitter grammars).
fn extract_symbols(rel_path: &Path, ext: &str, src: &str) -> Vec<SymbolRecord> {
    match ext {
        "rs" => extract_rust_symbols(rel_path, src),
        "ts" | "tsx" | "js" => extract_ts_symbols(rel_path, src),
        "py" => extract_py_symbols(rel_path, src),
        "go" => extract_go_symbols(rel_path, src),
        _ => Vec::new(),
    }
}

fn extract_rust_symbols(rel_path: &Path, src: &str) -> Vec<SymbolRecord> {
    let lines: Vec<&str> = src.lines().collect();
    let mut symbols = Vec::new();
    let mut current_impl: Option<String> = None;
    let mut impl_brace_depth: i32 = 0;

    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        let line_no = idx + 1;

        if let Some(impl_type) = parse_rust_impl(trimmed) {
            current_impl = Some(impl_type);
            impl_brace_depth = brace_delta(trimmed);
            continue;
        }

        if current_impl.is_some() {
            impl_brace_depth += brace_delta(trimmed);
        }

        if let Some((kind, name)) = parse_rust_item(trimmed) {
            let qualified = if kind == "fn" {
                if let Some(ref ty) = current_impl {
                    format!("{ty}::{name}")
                } else {
                    name.clone()
                }
            } else {
                name.clone()
            };

            let (sig_slice, body_slice) = capture_brace_block(&lines, idx);
            symbols.push(SymbolRecord {
                qualified_name: qualified,
                short_name: name,
                kind: kind.to_string(),
                file: rel_path.to_path_buf(),
                line: line_no,
                sig_hash: hash_normalized(&sig_slice),
                body_hash: hash_normalized(&body_slice),
            });
        }

        if current_impl.is_some() && impl_brace_depth <= 0 {
            current_impl = None;
            impl_brace_depth = 0;
        }
    }

    symbols
}

fn parse_rust_impl(line: &str) -> Option<String> {
    if !line.starts_with("impl ") && !line.starts_with("impl<") {
        return None;
    }
    let header = line.split('{').next().unwrap_or(line).trim();
    // Handle `impl Foo`, `impl<T> Foo<T>`, and `impl Trait for Foo`
    let after_for = header.split(" for ").last().unwrap_or(header);
    let candidate = after_for.strip_prefix("impl").unwrap_or(after_for).trim();
    let candidate = if let Some(rest) = candidate.strip_prefix('<') {
        rest.split_once('>')
            .map(|(_, r)| r.trim())
            .unwrap_or(candidate)
    } else {
        candidate
    };
    let ident: String = candidate
        .chars()
        .take_while(|c| c.is_alphanumeric() || *c == '_')
        .collect();
    if ident.is_empty() {
        None
    } else {
        Some(ident)
    }
}

fn parse_rust_item(line: &str) -> Option<(&'static str, String)> {
    let mut s = line;
    for prefix in [
        "pub(crate) ",
        "pub(super) ",
        "pub ",
        "async ",
        "unsafe ",
        "const ",
    ] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start();
        }
    }
    // Second pass for `pub async fn`
    for prefix in ["async ", "unsafe ", "const "] {
        if let Some(rest) = s.strip_prefix(prefix) {
            s = rest.trim_start();
        }
    }

    for (kw, kind) in [
        ("fn ", "fn"),
        ("struct ", "struct"),
        ("enum ", "enum"),
        ("trait ", "trait"),
    ] {
        if let Some(rest) = s.strip_prefix(kw) {
            let ident: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !ident.is_empty() {
                return Some((kind, ident));
            }
        }
    }
    None
}

fn extract_ts_symbols(rel_path: &Path, src: &str) -> Vec<SymbolRecord> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim().strip_prefix("export ").unwrap_or(line.trim());
        let trimmed = trimmed.strip_prefix("async ").unwrap_or(trimmed);
        for (kw, kind) in [
            ("function ", "fn"),
            ("class ", "class"),
            ("interface ", "interface"),
        ] {
            if let Some(rest) = trimmed.strip_prefix(kw) {
                let ident: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !ident.is_empty() {
                    let (sig, body) = capture_brace_block(&lines, idx);
                    out.push(SymbolRecord {
                        qualified_name: ident.clone(),
                        short_name: ident,
                        kind: kind.to_string(),
                        file: rel_path.to_path_buf(),
                        line: idx + 1,
                        sig_hash: hash_normalized(&sig),
                        body_hash: hash_normalized(&body),
                    });
                }
            }
        }
    }
    out
}

fn extract_py_symbols(rel_path: &Path, src: &str) -> Vec<SymbolRecord> {
    let mut out = Vec::new();
    for (idx, line) in src.lines().enumerate() {
        let trimmed = line.trim();
        let trimmed = trimmed.strip_prefix("async ").unwrap_or(trimmed);
        for (kw, kind) in [("def ", "fn"), ("class ", "class")] {
            if let Some(rest) = trimmed.strip_prefix(kw) {
                let ident: String = rest
                    .chars()
                    .take_while(|c| c.is_alphanumeric() || *c == '_')
                    .collect();
                if !ident.is_empty() {
                    out.push(SymbolRecord {
                        qualified_name: ident.clone(),
                        short_name: ident,
                        kind: kind.to_string(),
                        file: rel_path.to_path_buf(),
                        line: idx + 1,
                        sig_hash: hash_normalized(trimmed),
                        body_hash: hash_normalized(trimmed),
                    });
                }
            }
        }
    }
    out
}

fn extract_go_symbols(rel_path: &Path, src: &str) -> Vec<SymbolRecord> {
    let lines: Vec<&str> = src.lines().collect();
    let mut out = Vec::new();
    for (idx, line) in lines.iter().enumerate() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("func ") {
            let ident: String = rest
                .chars()
                .take_while(|c| c.is_alphanumeric() || *c == '_')
                .collect();
            if !ident.is_empty() {
                let (sig, body) = capture_brace_block(&lines, idx);
                out.push(SymbolRecord {
                    qualified_name: ident.clone(),
                    short_name: ident,
                    kind: "fn".to_string(),
                    file: rel_path.to_path_buf(),
                    line: idx + 1,
                    sig_hash: hash_normalized(&sig),
                    body_hash: hash_normalized(&body),
                });
            }
        }
    }
    out
}

fn brace_delta(line: &str) -> i32 {
    let opens = line.chars().filter(|&c| c == '{').count() as i32;
    let closes = line.chars().filter(|&c| c == '}').count() as i32;
    opens - closes
}

fn capture_brace_block(lines: &[&str], start_idx: usize) -> (String, String) {
    let mut sig = String::new();
    let mut body = String::new();
    let mut depth = 0i32;
    let mut saw_open = false;

    for line in lines.iter().skip(start_idx).take(200) {
        let stripped = line.split("//").next().unwrap_or(line);
        if !saw_open {
            if let Some((before, after)) = stripped.split_once('{') {
                sig.push_str(before);
                saw_open = true;
                depth += 1 + brace_delta(after);
                body.push_str(after);
            } else {
                sig.push_str(stripped);
                if stripped.contains(';') {
                    break;
                }
            }
        } else {
            body.push_str(stripped);
            depth += brace_delta(stripped);
        }
        if saw_open && depth <= 0 {
            break;
        }
    }

    (sig, body)
}

fn hash_normalized(input: &str) -> String {
    let compact: String = input.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut hasher = Sha256::new();
    hasher.update(compact.as_bytes());
    hex::encode(hasher.finalize())[..12].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_rust_impl_methods_with_hashes() {
        let src = r#"
pub struct BillingService;

impl BillingService {
    pub async fn charge(&self, amount: u64) -> Result<(), String> {
        let _ = amount;
        Ok(())
    }
}
"#;
        let syms = extract_rust_symbols(Path::new("src/billing.rs"), src);
        assert!(syms.iter().any(|s| s.qualified_name == "BillingService"));
        assert!(syms
            .iter()
            .any(|s| s.qualified_name == "BillingService::charge"));
    }
}
