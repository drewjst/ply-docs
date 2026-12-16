---
id: adr/004-apache-2-license
kind: adr
status: accepted
authority: historical
owners: ["@drewjst"]
tags: ["architecture", "rust", "licensing"]
supersedes: ["adr/001-rust-monorepo-and-agpl"]
---

# ADR-004: Single-Binary Rust Workspace and Apache-2.0 Licensing

## Context

[[adr/001-rust-monorepo-and-agpl]] chose a single-binary Rust Cargo workspace and licensed all workspace crates under `AGPL-3.0-only` with an optional commercial license. The Rust workspace architecture still holds, but `AGPL-3.0-only` conflicts with bottom-up adoption of a local single-repository CLI:

- Corporate security and license scanners routinely block `AGPL-3.0-only` binaries and GitHub Actions even for local CI checks. Ply's own `deny.toml` enforced the same policy against third-party AGPL dependencies.
- Every crate in this repository runs locally against a single repository (including `ply ui`, which binds to `127.0.0.1`), so copyleft network-service terms protect little moat while adding friction before teams try the CLI.
- Dual-licensing external contributions under a separate commercial license requires contributor license agreements, which adds contribution friction before `v0.1.0`.

## Decision

1. **Keep the single-binary Rust workspace.** Retain the Cargo workspace layout (`ply-core`, `ply-ast`, `ply-federation`, `ply-mcp`, `ply-lsp`, `ply-ui`, `ply-docs`, which was renamed `ply-cli` on 2026-12-16) anchored at [[file:Cargo.toml]].
2. **License all crates in this repository under `Apache-2.0`.** Replace `AGPL-3.0-only` with `Apache-2.0` in [[file:Cargo.toml]], [[file:LICENSE]], and [[file:LICENSING.md]], and remove the workspace AGPL exceptions from [[file:deny.toml]].
3. **Ship a root attribution notice.** Maintain [[file:NOTICE]] under Section 4(d) of `Apache-2.0` so downstream distributions carry forward project attribution, while relying on Section 3 (patent grant and retaliation), Section 5 (inbound contributions), and Section 6 (trademark exclusion).
4. **Separate single-repo core from multi-repo services.** Keep this repository focused on the single-repository CLI, libraries, and open client schemas. Any multi-repository hosted services live outside this repository under their own terms.

## Consequences

- Engineering teams can install the `ply` binary, embed `ply-core` or `ply-ast`, and run the PR report GitHub Action without triggering corporate AGPL compliance blocks.
- Downstream forks must preserve copyright and [[file:NOTICE]] attribution and cannot use project trademarks, while Section 3 provides defensive patent termination.
- External pull requests are covered by Section 5 of `Apache-2.0` without a separate contributor license agreement.
- Any downstream party can fork the single-repository CLI without sharing modifications back; defensible multi-repository hosted services must live in a separate private repository rather than relying on copyleft in the CLI.
