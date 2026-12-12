---
id: inv/zero-ceremony
kind: invariant
status: active
authority: binding
export: true
version: "0.1.0"
owners: ["@drewjst"]
tags: ["ux", "adoption", "cli"]
---

# Zero Ceremony & Plain-Markdown Compatibility

Ply must never require proprietary file extensions, mandatory YAML frontmatter on every document, or runtime dependencies inside a team's application code.

## Guarantees

1. [[sym:PlyConfig::load_or_default]] must succeed with sensible defaults even when `ply.toml` does not exist.
2. [[sym:parse_document]] must parse standard CommonMark/GFM files that have no YAML frontmatter and no `[[...]]` anchors without error.
3. Removing Ply from a repository must leave 100% readable, standard Markdown in git.

## Enforced by

- Guarantee 1: [[test:loads_defaults_when_ply_toml_is_absent]]
- Guarantee 2: [[test:plain_markdown_without_frontmatter_parses]] and [[test:plain_markdown_file_without_frontmatter_parses]]
- Guarantee 3 has no test.
