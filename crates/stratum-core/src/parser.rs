use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};

use crate::model::{
    Anchor, AnchorKind, DocFrontmatter, DocKind, DocStatus, Document, GraphQueryBlock,
};

/// Parses a Markdown document (with optional YAML frontmatter) into a typed Stratum `Document`.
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
    let authority = frontmatter
        .authority
        .unwrap_or_else(|| kind.default_authority());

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

fn infer_kind_from_path(rel_path: &Path) -> DocKind {
    let s = rel_path.to_string_lossy().to_lowercase();
    if s.contains("invariant") {
        DocKind::Invariant
    } else if s.contains("contract") {
        DocKind::Contract
    } else if s.contains("adr") {
        DocKind::Adr
    } else if s.contains("spec") || s.contains("rfc") {
        DocKind::Spec
    } else if s.contains("runbook") {
        DocKind::Runbook
    } else if s.contains("scratch") {
        DocKind::Scratch
    } else {
        DocKind::Doc
    }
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
                if trimmed == "```stratum-graph" {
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

```stratum-graph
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
}
