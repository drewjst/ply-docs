# Ply (`ply-docs`)

> **When a pull request changes code that your docs describe, Ply shows the reviewer which docs.**  
> Plain Markdown in git, linked to real symbols, files, and tests in your codebase. A GitHub Action posts the report on each pull request, and `ply diff --json` pairs each doc section with the code diff. Agents that `AGENTS.md` tells to run `ply context` get the docs for the files they edit.

**Interactive Walkthrough:** https://drewjst.github.io/ply-docs/

---

## What Problem Does Ply Solve?

When humans and AI coding agents move fast, two things break quietly:

1. **Agents miss critical rules (or choke on doc bloat):** Dumping 30 Markdown files into an agent prompt wastes tokens and feeds it obsolete RFCs. Skipping docs means the agent silently violates an invariant buried in `docs/`.
2. **Docs silently lie after refactors:** Rename a function, drop a parameter, or alter retry logic—tests pass on mocks, the PR merges, and the doc explaining how the system works is now wrong.

**Ply** addresses both without forcing a wiki migration, a proprietary file format, or any runtime library in your app:

- **Link rules in plain `.md`:** Reference functions (`[[sym:BillingService::charge]]`), files (`[[file:...]]`), and tests (`[[test:...]]`) right inside normal Markdown.
- **Give agents surgical context:** `ply context --for crates/ply-core/src/config.rs` compiles the active specs and ADRs anchored to that file, plus every active invariant and contract—automatically pruning superseded docs and scratchpads.
- **Catch doc drift in CI & PRs:** `ply check` verifies formatter-stable Tree-sitter signature & body hashes (Rust, TypeScript, Python, Go) and file hashes in any language against `.ply/anchors.lock`, while `ply diff main --format markdown` prints a crisp drift summary that [`ply-report.yml`](./.github/workflows/ply-report.yml) posts on pull requests.

---

## Monorepo Architecture

```text
ply-docs/
├── crates/
│   ├── ply-core/         # Epistemic Markdown parser, [[anchor]] extractor, lock ledger, verifier, context compiler
│   ├── ply-ast/          # Tree-sitter symbol index (Rust, TypeScript, Python, Go) & dual sig_hash / body_hash drift fingerprints
│   ├── ply-federation/   # ply-manifest.json export (ply.lock pinning and --can-i-deploy are v0.5)
│   ├── ply-mcp/          # MCP tool manifest that `ply mcp` prints (the stdio server is not built)
│   ├── ply-lsp/          # Editor server (`ply lsp`): hover cards and drift diagnostics over the Language Server Protocol
│   ├── ply-ui/           # Snapshot, read-only local server (`ply ui`), and static export (`ply build`)
│   └── ply-cli/          # `ply-docs` package shipping the `ply` binary (init, check, ack, diff, context, graph, manifest, hover, lsp, ui, build, mcp)
├── docs/                 # Dogfooded invariants, ADRs, specs & full ARCHITECTURE.md
├── web/landing/          # Interactive HTML concept showcase (deployed to GitHub Pages)
├── ply.toml              # Repository configuration (optional — zero-ceremony defaults)
└── AGENTS.md             # Dogfooded instructions pointing agents at Ply
```

Read the full technical design in [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md), or open [web/landing/index.html](./web/landing/index.html) in a browser for an interactive walkthrough (scripted Code ↔ Doc drift walkthrough, multi-audience lenses, and a concept preview of cross-repo blast radius).

---

## Try It Right Now (Dogfooding This Repo)

```bash
# 1. Verify every semantic anchor and drift lock in this repo
cargo run -p ply-docs -- check

# 2. Compile an authority-ranked, token-budgeted context bundle for an agent
cargo run -p ply-docs -- context --for crates/ply-core/src/graph.rs

# 3. Generate a PR review report (unacknowledged drift + acknowledgments since `main`)
cargo run -p ply-docs -- diff main --format markdown

# 4. Inspect the repository knowledge graph
cargo run -p ply-docs -- graph

# 5. List the docs bound to a symbol (the card that `ply lsp` shows on hover)
cargo run -p ply-docs -- hover KnowledgeGraph::compile_context

# 6. Browse the graph, spec board, and drift heatmap at http://127.0.0.1:4173 (read-only)
cargo run -p ply-docs -- ui

# 7. Write the same views to a directory that opens from disk or publishes as a static site
cargo run -p ply-docs -- build --out ply-site

# 8. Emit exported cross-repo contracts (ply-manifest.json)
cargo run -p ply-docs -- manifest
```

---

## Roadmap

- [x] **v0.1 Workspace & Core Engine** — Epistemic frontmatter parser, `[[anchor]]` extraction, dual `sig_hash`/`body_hash` drift lockfile (`.ply/anchors.lock`), token-budgeted `ply context`, and self-dogfooding CI
- [x] **v0.2 Verified Foundation** — Tree-sitter symbol index for Rust, suffix-resolved anchors with ambiguity errors, lock v2 as a ledger of acknowledged docs and code, `[[test:...]]` anchors and evidence tiers, `ply diff`, and a verifier that reports everything it cannot check ([spec](./docs/specs/v0.2-verified-foundation.md))
- [ ] **v0.2.x More Languages & Incremental Index** — Done: content hashes for `[[file:...]]` anchors in any language (lock v3), a language adapter interface, TypeScript with prettier-stable hashes and `describe`/`it` tests, Python with formatter-stable, indentation-aware hashes and pytest tests, and Go with `gofmt -s`-stable hashes and `go test` tests and subtests ([spec](./docs/specs/v0.2.x-languages.md)). Next: JavaScript, Proto, and SQL, each with drift-detection tests, plus incremental recomputation
- [ ] **v0.3 Review Loop & Agent Integration** — Done: Step 0 scan precision measurement (0% non-changelog precision across 3 outside repos, so `ply scan` without history was dropped), Step 2 pull request report (`ply diff --format markdown`, paired prose + symbol-diff evidence in `--json`, and the `pull_request` GitHub Action), Step 3 scoped acknowledgment (`ply ack <doc-id>`, `--dry-run`), and Step 4 drift severity by authority ([ADR-003](./docs/adrs/003-drift-severity-by-authority.md): non-binding body drift as `note`, binding body drift as `warn`). Next: stdio MCP server (`ply mcp`) after the agent context eval pilot reports ([spec](./docs/specs/v0.3-first-run-and-review-loop.md))
- [ ] **v0.4 Editor Server & Embedded Local UI** — Done: hover cards matched by anchor resolution, the editor server (`ply lsp`) with hover cards and drift diagnostics over stdio, `ply ui` (knowledge graph, spec board, and drift heatmap with diffs from the acknowledged version, read-only on 127.0.0.1), and the static export (`ply build`). Next: check `ply lsp` in Neovim; until then, protocol tests are its only check. The HTTP transport for `ply mcp` waits on the v0.3 stdio server ([spec](./docs/specs/v0.4-editor-server-and-local-ui.md))
- [ ] **v0.5 Federated Org Graph (deferred)** — OCI/S3 manifest publishing (`ply publish`), `ply.lock` sync, `ply check --can-i-deploy`, and org-wide multi-repo graph aggregation. Federation stays on the roadmap, and it starts after the single-repo layers are complete. It also needs a signing and trust design first, because it places text from an upstream repo into the context of agents that work in a downstream repo.

---

## License

Dual-licensed under **GNU AGPL-3.0** (`AGPL-3.0-only`) and an optional **Commercial License**. See [LICENSE](./LICENSE) and [LICENSING.md](./LICENSING.md) for details.
