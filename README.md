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
│   ├── ply-core/         # Epistemic Markdown parser, [[anchor]] extractor, petgraph, context compiler
│   ├── ply-ast/          # Polyglot symbol indexing & dual sig_hash / body_hash drift fingerprints
│   ├── ply-federation/   # ply-manifest.json export, ply.lock pinning, --can-i-deploy
│   ├── ply-mcp/          # Model Context Protocol server for AI coding agents
│   ├── ply-lsp/          # Bidirectional IDE hover cards, goto-definition & drift diagnostics
│   └── ply-cli/          # `ply-docs` package shipping the `ply` binary (init, check, ack, context, graph, manifest, hover, mcp)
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

# 3. Inspect the repository knowledge graph
cargo run -p ply-docs -- graph

# 4. Preview bidirectional LSP hover docs for any symbol
cargo run -p ply-docs -- hover KnowledgeGraph::compile_context

# 5. Emit exported cross-repo contracts (ply-manifest.json)
cargo run -p ply-docs -- manifest
```

---

## Roadmap

- [x] **v0.1 Workspace & Core Engine** — Epistemic frontmatter parser, `[[anchor]]` extraction, polyglot symbol resolver, dual `sig_hash`/`body_hash` drift lockfile (`.ply/anchors.lock`), token-budgeted `ply context`, and self-dogfooding CI
- [ ] **v0.2 Tree-sitter + Salsa Incremental Index** — Full `tree-sitter` grammars (Rust, TS, Python, Go, Proto, SQL) + sub-50ms incremental recomputation
- [ ] **v0.3 Live MCP & LSP Daemons** — Full stdio/HTTP MCP server (`ply mcp`) + `tower-lsp` editor server (`ply lsp`)
- [ ] **v0.4 Embedded Local UI (`ply ui`)** — Interactive Knowledge Graph, Linear-style Spec Board, Drift Heatmap, and static portal export (`ply build`)
- [ ] **v0.5 Federated Org Graph** — OCI/S3 manifest publishing (`ply publish`), `ply.lock` sync, `ply check --can-i-deploy`, and org-wide multi-repo graph aggregation

---

## License

Dual-licensed under **GNU AGPL-3.0** (`AGPL-3.0-only`) and an optional **Commercial License**. See [LICENSE](./LICENSE) and [LICENSING.md](./LICENSING.md) for details.
