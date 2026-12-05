---
id: adr/001-rust-monorepo-and-agpl
kind: adr
status: accepted
authority: historical
owners: ["@drewjst"]
tags: ["architecture", "rust", "licensing"]
---

# ADR-001: Single-Binary Rust Workspace & AGPL-3.0 Dual Licensing

## Context

Stratum must deliver sub-50ms incremental anchor verification on every save, pre-commit hook, LSP hover, and agent tool call—with zero runtime dependencies inside target repositories. It also needs a licensing model that encourages bottoms-up open-source adoption while preventing proprietary SaaS repackaging.

## Decision

1. Structure Stratum as a Rust Cargo workspace monorepo (`stratum-core`, `stratum-ast`, `stratum-federation`, `stratum-mcp`, `stratum-lsp`, `stratum-cli`) anchored at [[file:Cargo.toml]].
2. License all crates under **GNU AGPL-3.0** (`AGPL-3.0-only`) with an optional Commercial License documented in [[file:LICENSING.md]].

## Consequences

- Teams install one static binary (`stratum`) with zero Node/Python runtime overhead.
- Contributors and companies can freely run Stratum internally while hosted commercial derivatives must contribute back or obtain a commercial license.
