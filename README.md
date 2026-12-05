# Stratum

> **Markdown that knows when your code lies.**  
> Plain Markdown in git at rest. Incremental semantic graph, AST drift compiler, agent context engine, and cross-repo contract verifier in motion.

**Stratum** is a single-binary Rust tool (`rust-analyzer` + Obsidian + Linear + Pact contract testing) built for engineering at agent speed. It lives alongside your repository's existing `.md` files—zero proprietary databases, zero runtime dependencies in your app, and zero ceremony to adopt.

---

## Why Stratum?

At agent speed, code changes 10× faster than humans update wikis:
- **Authority ambiguity:** Binding invariants, superseded ADRs, and rough scratchpads all look identical to an LLM.
- **Silent drift:** Docs rot quietly, and coding agents treat stale prose as ground truth.
- **Context bloat:** Dumping 40 Markdown files into an agent prompt wastes tokens and degrades accuracy.
- **Distributed blindness:** Linking across microservice repositories with hardcoded URLs breaks silently.

Stratum solves this by keeping **plain `.md` files in git** while binding specs, invariants, and ADRs to **semantic code anchors** (`[[sym:BillingService::charge]]`, `[[file:...]]`, `[[ext:billing::contract/idempotent-writes]]`) with dual signature/body AST drift hashing.

---

## Monorepo Architecture

```text
stratum/
├── crates/
│   ├── stratum-core/         # Epistemic Markdown parser, [[anchor]] extractor, petgraph, context compiler
│   ├── stratum-ast/          # Polyglot symbol indexing & dual sig_hash / body_hash drift fingerprints
│   ├── stratum-federation/   # stratum-manifest.json export, stratum.lock pinning, --can-i-deploy
│   ├── stratum-mcp/          # Model Context Protocol server for AI coding agents
│   ├── stratum-lsp/          # Bidirectional IDE hover cards, goto-definition & drift diagnostics
│   └── stratum-cli/          # Single `stratum` binary (init, check, ack, context, graph, manifest, hover, mcp)
├── docs/                     # Dogfooded invariants, ADRs, specs & full ARCHITECTURE.md
├── web/landing/              # Interactive HTML concept showcase (open web/landing/index.html)
├── stratum.toml              # Repository configuration (optional — zero-ceremony defaults)
└── AGENTS.md                 # Dogfooded instructions pointing agents at Stratum
```

Read the full technical design in [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md), or open [web/landing/index.html](./web/landing/index.html) in a browser for an interactive walkthrough (live Code ↔ Doc drift simulator, multi-audience lenses, and distributed contract blast-radius visualizer).

---

## Try It Right Now (Dogfooding This Repo)

```bash
# 1. Verify every semantic anchor and drift lock in this repo
cargo run -p stratum-cli -- check

# 2. Compile an authority-ranked, token-budgeted context bundle for an agent
cargo run -p stratum-cli -- context --for crates/stratum-core/src/graph.rs

# 3. Inspect the repository knowledge graph
cargo run -p stratum-cli -- graph

# 4. Preview bidirectional LSP hover docs for any symbol
cargo run -p stratum-cli -- hover KnowledgeGraph::compile_context

# 5. Emit exported cross-repo contracts (stratum-manifest.json)
cargo run -p stratum-cli -- manifest
```

---

## Roadmap

- [x] **v0.1 Workspace & Core Engine** — Epistemic frontmatter parser, `[[anchor]]` extraction, polyglot symbol resolver, dual `sig_hash`/`body_hash` drift lockfile (`.stratum/anchors.lock`), token-budgeted `stratum context`, and self-dogfooding CI
- [ ] **v0.2 Tree-sitter + Salsa Incremental Index** — Full `tree-sitter` grammars (Rust, TS, Python, Go, Proto, SQL) + sub-50ms incremental recomputation
- [ ] **v0.3 Live MCP & LSP Daemons** — Full stdio/HTTP MCP server (`stratum mcp`) + `tower-lsp` editor server (`stratum lsp`)
- [ ] **v0.4 Embedded Local UI (`stratum ui`)** — Interactive Knowledge Graph, Linear-style Spec Board, Drift Heatmap, and static portal export (`stratum build`)
- [ ] **v0.5 Federated Org Graph** — OCI/S3 manifest publishing (`stratum publish`), `stratum.lock` sync, `stratum check --can-i-deploy`, and org-wide multi-repo graph aggregation

---

## License

Dual-licensed under **GNU AGPL-3.0** (`AGPL-3.0-only`) and an optional **Commercial License**. See [LICENSE](./LICENSE) and [LICENSING.md](./LICENSING.md) for details.
