---
id: adr/001-rust-monorepo-and-agpl
kind: adr
status: superseded
authority: historical
superseded_by: adr/004-apache-2-license
owners: ["@drewjst"]
tags: ["architecture", "rust", "licensing"]
---

# ADR-001: Single-Binary Rust Workspace & AGPL-3.0 Dual Licensing

## Context

Ply must deliver sub-50ms incremental anchor verification on every save, pre-commit hook, LSP hover, and agent tool call—with zero runtime dependencies inside target repositories. It also needs a licensing model that encourages bottoms-up open-source adoption while preventing proprietary SaaS repackaging.

## Decision

1. Structure Ply as a Rust Cargo workspace monorepo (`ply-core`, `ply-ast`, `ply-federation`, `ply-mcp`, `ply-lsp`, `ply-docs`) anchored at [[file:Cargo.toml]].
2. License all crates under **GNU AGPL-3.0** (`AGPL-3.0-only`) with an optional Commercial License documented in [[file:LICENSING.md]].

## Consequences

- Teams install one static binary (`ply`) with zero Node/Python runtime overhead.
- Contributors and companies can freely run Ply internally while hosted commercial derivatives must contribute back or obtain a commercial license.
