use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::model::{
    Anchor, AnchorKind, Authority, DocFrontmatter, DocKind, DocStatus, Document, GraphQueryBlock,
};

/// Parses a Markdown document (with optional YAML frontmatter) into a typed Ply `Document`.
pub fn parse_document(repo_root: &Path, abs_path: &Path) -> Result<Document> {
    let raw = fs::read_to_string(abs_path)
        .with_context(|| format!("failed to read doc {}", abs_path.display()))?;
    let rel_path = abs_path
        .strip_prefix(repo_root)
        .unwrap_or(abs_path)
        .to_path_buf();

    parse_document_str(&rel_path, &raw)
}

pub fn parse_document_str(rel_path: &Path, raw: &str) -> Result<Document> {
    let (frontmatter, body, body_line_offset) = split_frontmatter(raw)?;

    let fallback_id = rel_path
        .with_extension("")
        .to_string_lossy()
        .replace('\\', "/");
    let id = frontmatter.id.clone().unwrap_or(fallback_id);

    let kind = frontmatter
        .kind
        .unwrap_or_else(|| infer_kind_from_path(rel_path));
    let status = frontmatter.status.unwrap_or(DocStatus::Active);
    // Binding authority is always declared, never inferred. A doc becomes
    // binding only when its frontmatter states `kind` or `authority`, so a file
    // that lands in the wrong directory cannot bind agents by accident.
    let authority = frontmatter.authority.unwrap_or_else(|| {
        let default = kind.default_authority();
        if frontmatter.kind.is_none() && default == Authority::Binding {
            Authority::Advisory
        } else {
            default
        }
    });

    let mut anchors = Vec::new();
    for a in &frontmatter.anchors {
        if let Some(parsed) = parse_anchor_token(a, 1, None) {
            anchors.push(parsed);
        }
    }

    let (title, inline_anchors, query_blocks) = scan_markdown_body(body, body_line_offset);
    anchors.extend(inline_anchors);

    let title = title.unwrap_or_else(|| id.clone());
    let content_hash = sha256_short(body);
    let approx_tokens = (body.len() / 4).max(1);

    Ok(Document {
        id,
        path: rel_path.to_path_buf(),
        title,
        kind,
        status,
        authority,
        owners: frontmatter.owners,
        tags: frontmatter.tags,
        export: frontmatter.export,
        version: frontmatter.version,
        supersedes: frontmatter.supersedes,
        superseded_by: frontmatter.superseded_by,
        anchors,
        query_blocks,
        body: body.to_string(),
        body_line_offset,
        content_hash,
        approx_tokens,
    })
}

fn split_frontmatter(raw: &str) -> Result<(DocFrontmatter, &str, usize)> {
    let normalized = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    if let Some(rest) = normalized
        .strip_prefix("---\n")
        .or_else(|| normalized.strip_prefix("---\r\n"))
    {
        if let Some(end_idx) = rest.find("\n---") {
            let yaml_str = &rest[..end_idx];
            let after_delim = &rest[end_idx + 4..];
            let body = after_delim
                .strip_prefix("\r\n")
                .or_else(|| after_delim.strip_prefix('\n'))
                .unwrap_or(after_delim);
            let offset = 1 + yaml_str.lines().count() + 1;
            let fm: DocFrontmatter =
                serde_yaml::from_str(yaml_str).context("invalid YAML frontmatter")?;
            return Ok((fm, body, offset));
        }
    }
    Ok((DocFrontmatter::default(), normalized, 0))
}

/// Infers a doc kind from the names of the directories that contain the file.
/// Only whole directory names count, so `docs/quadrant-notes.md` is not an ADR.
fn infer_kind_from_path(rel_path: &Path) -> DocKind {
    let dirs = rel_path.parent().into_iter().flat_map(Path::components);
    for dir in dirs {
        let kind = match dir.as_os_str().to_string_lossy().to_lowercase().as_str() {
            "invariant" | "invariants" => DocKind::Invariant,
            "contract" | "contracts" => DocKind::Contract,
            "adr" | "adrs" | "decisions" => DocKind::Adr,
            "spec" | "specs" | "rfc" | "rfcs" => DocKind::Spec,
            "runbook" | "runbooks" => DocKind::Runbook,
            "scratch" => DocKind::Scratch,
            _ => continue,
        };
        return kind;
    }
    DocKind::Doc
}

fn scan_markdown_body(
    body: &str,
    line_offset: usize,
) -> (Option<String>, Vec<Anchor>, Vec<GraphQueryBlock>) {
    let mut title = None;
    let mut current_section: Option<String> = None;
    let mut anchors = Vec::new();
    let mut query_blocks = Vec::new();

    let mut in_fence = false;
    let mut in_graph_fence = false;
    let mut graph_buf = String::new();
    let mut graph_start_line = 0;

    for (idx, line) in body.lines().enumerate() {
        let line_no = line_offset + idx + 1;
        let trimmed = line.trim();

        if trimmed.starts_with("```") {
            if !in_fence {
                in_fence = true;
                if trimmed == "```ply-graph" {
                    in_graph_fence = true;
                    graph_buf.clear();
                    graph_start_line = line_no;
                }
            } else {
                if in_graph_fence {
                    query_blocks.push(GraphQueryBlock {
                        query: graph_buf.trim().to_string(),
                        line: graph_start_line,
                    });
                    in_graph_fence = false;
                }
                in_fence = false;
            }
            continue;
        }

        if in_graph_fence {
            graph_buf.push_str(line);
            graph_buf.push('\n');
            continue;
        }

        if in_fence {
            continue;
        }

        if let Some(h1) = trimmed.strip_prefix("# ") {
            if title.is_none() {
                title = Some(h1.trim().to_string());
            }
            current_section = Some(trimmed.to_string());
        } else if trimmed.starts_with("## ") || trimmed.starts_with("### ") {
            current_section = Some(trimmed.to_string());
        }

        // Extract all [[...]] anchors on this line, ignoring inline `code spans`.
        let unquoted = strip_inline_code_spans(line);
        let mut cursor = unquoted.as_str();
        while let Some(start) = cursor.find("[[") {
            let after = &cursor[start + 2..];
            if let Some(end) = after.find("]]") {
                let inner = after[..end].trim();
                if let Some(anchor) = parse_anchor_token(inner, line_no, current_section.clone()) {
                    anchors.push(anchor);
                }
                cursor = &after[end + 2..];
            } else {
                break;
            }
        }
    }

    (title, anchors, query_blocks)
}

fn strip_inline_code_spans(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_code = false;
    for ch in line.chars() {
        if ch == '`' {
            in_code = !in_code;
        } else if !in_code {
            out.push(ch);
        }
    }
    out
}

pub fn parse_anchor_token(raw: &str, line: usize, section: Option<String>) -> Option<Anchor> {
    if raw.is_empty() {
        return None;
    }
    let (kind, target) = if let Some(rest) = raw.strip_prefix("sym:") {
        (AnchorKind::Sym, rest.trim())
    } else if let Some(rest) = raw.strip_prefix("file:") {
        (AnchorKind::File, rest.trim())
    } else if let Some(rest) = raw.strip_prefix("route:") {
        (AnchorKind::Route, rest.trim())
    } else if let Some(rest) = raw.strip_prefix("proto:") {
        (AnchorKind::Proto, rest.trim())
    } else if let Some(rest) = raw.strip_prefix("table:") {
        (AnchorKind::Table, rest.trim())
    } else if let Some(rest) = raw.strip_prefix("test:") {
        (AnchorKind::Test, rest.trim())
    } else if let Some(rest) = raw.strip_prefix("ext:") {
        (AnchorKind::Ext, rest.trim())
    } else {
        (AnchorKind::Doc, raw.trim())
    };

    if target.is_empty() {
        return None;
    }

    Some(Anchor {
        kind,
        target: target.to_string(),
        raw: raw.to_string(),
        line,
        section,
    })
}

pub fn sha256_short(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    let digest = hex::encode(hasher.finalize());
    digest[..12].to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_frontmatter_and_anchors() {
        let md = r#"---
id: inv/idempotent-writes
kind: invariant
status: active
authority: binding
export: true
version: "2.4.0"
---

# Idempotent Writes

Bound to [[sym:BillingService::charge]] and [[ext:checkout::spec/retries]].

```ply-graph
callers(sym:BillingService::charge, depth=2)
```
"#;
        let doc = parse_document_str(Path::new("docs/invariants/idempotent.md"), md).unwrap();
        assert_eq!(doc.id, "inv/idempotent-writes");
        assert_eq!(doc.kind, DocKind::Invariant);
        assert_eq!(doc.anchors.len(), 2);
        assert_eq!(doc.anchors[0].kind, AnchorKind::Sym);
        assert_eq!(doc.anchors[0].target, "BillingService::charge");
        assert_eq!(doc.anchors[1].kind, AnchorKind::Ext);
        assert_eq!(doc.query_blocks.len(), 1);
    }

    /// Guarantee 2 of `inv/zero-ceremony`: plain Markdown with no frontmatter
    /// and no anchors is a valid doc.
    #[test]
    fn plain_markdown_without_frontmatter_parses() {
        let doc =
            parse_document_str(Path::new("docs/guide.md"), "# Guide\n\nSome *text*.\n").unwrap();
        assert_eq!(doc.id, "docs/guide");
        assert_eq!(doc.title, "Guide");
        assert_eq!(doc.kind, DocKind::Doc);
        assert!(doc.anchors.is_empty());
    }

    /// Substring matching once made `docs/quadrant-notes.md` an ADR. Kind
    /// inference uses whole directory names only.
    #[test]
    fn kind_inference_uses_directory_names_not_substrings() {
        let kind = |p: &str| parse_document_str(Path::new(p), "# T\n").unwrap().kind;
        assert_eq!(kind("docs/quadrant-notes.md"), DocKind::Doc);
        assert_eq!(kind("docs/contractors.md"), DocKind::Doc);
        assert_eq!(kind("docs/adrs/001-x.md"), DocKind::Adr);
        assert_eq!(kind("docs/specs/x.md"), DocKind::Spec);
    }

    /// A doc binds agents only when a human declared it binding. A file that is
    /// dropped into `docs/invariants/` without frontmatter stays advisory.
    #[test]
    fn binding_authority_is_declared_never_inferred() {
        let inferred = parse_document_str(Path::new("docs/invariants/x.md"), "# X\n").unwrap();
        assert_eq!(inferred.kind, DocKind::Invariant);
        assert_eq!(inferred.authority, Authority::Advisory);

        let declared = parse_document_str(
            Path::new("docs/invariants/x.md"),
            "---\nkind: invariant\n---\n# X\n",
        )
        .unwrap();
        assert_eq!(declared.authority, Authority::Binding);
    }
}
