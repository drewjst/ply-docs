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

Stratum must never require proprietary file extensions, mandatory YAML frontmatter on every document, or runtime dependencies inside a team's application code.

## Guarantees

1. [[sym:StratumConfig::load_or_default]] must succeed with sensible defaults even when `stratum.toml` does not exist.
2. [[sym:parse_document]] must parse standard CommonMark/GFM files that have no YAML frontmatter and no `[[...]]` anchors without error.
3. Removing Stratum from a repository must leave 100% readable, standard Markdown in git.
