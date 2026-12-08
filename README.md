# Ply (`ply-docs`)

> **Markdown that knows when your code lies.**  
> Plain Markdown in git at rest. Incremental semantic graph, AST drift compiler, agent context engine, and cross-repo contract verifier in motion.

**Live Interactive Showcase:** https://drewjst.github.io/ply-docs/

**Ply** (*cross-bonded layers of code, specs, invariants, and contracts*) is a single-binary Rust tool (`rust-analyzer` + Obsidian + Linear + Pact contract testing) built for engineering at agent speed. It lives alongside your repository's existing `.md` files—zero proprietary databases, zero runtime dependencies in your app, and zero ceremony to adopt.

---

## Why Ply?

At agent speed, code changes 10× faster than humans update wikis:
- **Authority ambiguity:** Binding invariants, superseded ADRs, and rough scratchpads all look identical to an LLM.
- **Silent drift:** Docs rot quietly, and coding agents treat stale prose as ground truth.
- **Context bloat:** Dumping 40 Markdown files into an agent prompt wastes tokens and degrades accuracy.
- **Distributed blindness:** Linking across microservice repositories with hardcoded URLs breaks silently.

Ply solves this by keeping **plain `.md` files in git** while binding specs, invariants, and ADRs to **semantic code anchors** (`[[sym:BillingService::charge]]`, `[[file:...]]`, `[[ext:billing::contract/idempotent-writes]]`) with dual signature/body AST drift hashing.

---

## Monorepo Architecture

```text
ply-docs/
├── crates/
│   ├── ply-core/         # Epistemic Markdown parser, [[anchor]] extractor, lock ledger, verifier, context compiler
│   ├── ply-ast/          # Tree-sitter symbol index (Rust, TypeScript, Python, Go) & dual sig_hash / body_hash drift fingerprints
│   ├── ply-federation/   # ply-manifest.json export, ply.lock pinning, --can-i-deploy
│   ├── ply-mcp/          # Model Context Protocol server for AI coding agents
│   ├── ply-lsp/          # Bidirectional IDE hover cards, goto-definition & drift diagnostics
│   └── ply-cli/          # `ply-docs` package shipping the `ply` binary (init, check, ack, diff, context, graph, manifest, hover, mcp)
├── docs/                 # Dogfooded invariants, ADRs, specs & full ARCHITECTURE.md
├── web/landing/          # Interactive HTML concept showcase (deployed to GitHub Pages)
├── ply.toml              # Repository configuration (optional — zero-ceremony defaults)
└── AGENTS.md             # Dogfooded instructions pointing agents at Ply
```

Read the full technical design in [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md), or open [web/landing/index.html](./web/landing/index.html) in a browser for an interactive walkthrough (live Code ↔ Doc drift simulator, multi-audience lenses, and distributed contract blast-radius visualizer).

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

# 5. Preview bidirectional LSP hover docs for any symbol
cargo run -p ply-docs -- hover KnowledgeGraph::compile_context

# 6. Emit exported cross-repo contracts (ply-manifest.json)
cargo run -p ply-docs -- manifest
```

---

## Roadmap

- [x] **v0.1 Workspace & Core Engine** — Epistemic frontmatter parser, `[[anchor]]` extraction, dual `sig_hash`/`body_hash` drift lockfile (`.ply/anchors.lock`), token-budgeted `ply context`, and self-dogfooding CI
- [x] **v0.2 Verified Foundation** — Tree-sitter symbol index for Rust, suffix-resolved anchors with ambiguity errors, lock v2 as a ledger of acknowledged docs and code, `[[test:...]]` anchors and evidence tiers, `ply diff`, and a verifier that reports everything it cannot check ([spec](./docs/specs/v0.2-verified-foundation.md))
- [ ] **v0.2.x More Languages & Incremental Index** — Done: content hashes for `[[file:...]]` anchors in any language (lock v3), a language adapter interface, TypeScript with prettier-stable hashes and `describe`/`it` tests, Python with formatter-stable, indentation-aware hashes and pytest tests, and Go with `gofmt -s`-stable hashes and `go test` tests and subtests ([spec](./docs/specs/v0.2.x-languages.md)). Next: JavaScript, Proto, and SQL, each with drift-detection tests, plus incremental recomputation
- [ ] **v0.3 Review Loop & Agent Integration** — Done: Step 0 scan precision measurement (0% non-changelog precision across 3 outside repos, so `ply scan` without history was dropped) and Step 2 pull request report (`ply diff --format markdown`, paired prose + symbol-diff evidence in `--json`, and the `pull_request` GitHub Action). Next: scoped `ply ack <doc-id>`, an ADR on drift severity by authority, and a stdio MCP server (`ply mcp`) after the agent context eval pilot reports ([spec](./docs/specs/v0.3-first-run-and-review-loop.md))
- [ ] **v0.4 Editor Server & Embedded Local UI** — `tower-lsp` editor server (`ply lsp`), an HTTP transport for `ply mcp`, and `ply ui`: Interactive Knowledge Graph, Linear-style Spec Board, Drift Heatmap, and static portal export (`ply build`)
- [ ] **v0.5 Federated Org Graph (deferred)** — OCI/S3 manifest publishing (`ply publish`), `ply.lock` sync, `ply check --can-i-deploy`, and org-wide multi-repo graph aggregation. Federation stays on the roadmap, and it starts after the single-repo layers are complete. It also needs a signing and trust design first, because it places text from an upstream repo into the context of agents that work in a downstream repo.

---

## License

Dual-licensed under **GNU AGPL-3.0** (`AGPL-3.0-only`) and an optional **Commercial License**. See [LICENSE](./LICENSE) and [LICENSING.md](./LICENSING.md) for details.
