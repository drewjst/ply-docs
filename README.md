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
- **Give agents surgical context:** `ply context --for crates/ply-core/src/config.rs` compiles the active specs and ADRs anchored to that file, plus every active invariant and contract ranked ahead of them—automatically pruning superseded docs and scratchpads, and listing any doc that doesn't fit the token budget as omitted.
- **Catch doc drift in CI & PRs:** `ply check` verifies formatter-stable Tree-sitter signature & body hashes (Rust, TypeScript, JavaScript, Python, Go, Proto, SQL) and file hashes in any language against `.ply/anchors.lock`, while `ply diff main --format markdown` prints a crisp drift summary that the [PR report action](#add-the-pr-report-to-your-repository) posts on pull requests.

---

## Monorepo Architecture

```text
ply-docs/
├── crates/
│   ├── ply-core/         # Epistemic Markdown parser, [[anchor]] extractor, lock ledger, verifier, context compiler
│   ├── ply-ast/          # Tree-sitter symbol index (Rust, TypeScript, JavaScript, Python, Go, Proto, SQL) & dual sig_hash / body_hash drift fingerprints
│   ├── ply-federation/   # ply-manifest.json export (ply.lock pinning and --can-i-deploy are v0.5)
│   ├── ply-mcp/          # MCP tool manifest that `ply mcp` prints (the stdio server is not built)
│   ├── ply-lsp/          # Editor server (`ply lsp`): hover cards and drift diagnostics over the Language Server Protocol
│   ├── ply-ui/           # Snapshot, read-only local server (`ply ui`), and static export (`ply build`)
│   └── ply-cli/          # `ply-docs` package shipping the `ply` binary (init, check, ack, diff, context, graph, manifest, hover, lsp, ui, build, mcp)
├── docs/                 # Dogfooded invariants, ADRs, specs & full ARCHITECTURE.md
├── web/landing/          # Interactive HTML concept showcase (deployed to GitHub Pages)
├── action.yml            # GitHub Action that posts the PR report (uses: drewjst/ply-docs@…)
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

## Add the PR report to your repository

The PR report action runs `ply diff` on each pull request, writes the full rule-vs-code-diff breakdown to the job summary, and creates or updates one high-level triage comment on the pull request. By default, drift doesn't fail the job (`fail-on: none`). Set `fail-on: binding` (or `errors` / `strict`), or run `ply check --strict` in CI, to gate merges.

The report compares `.ply/anchors.lock` at the base branch with the pull request, so it reports only docs with `[[...]]` anchors and a committed lock. To create the lock, run `ply ack` and commit `.ply/anchors.lock`. On a repository without anchors, the report says that nothing was touched.

To add the report, create `.github/workflows/ply-report.yml`:

```yaml
name: Ply PR report

on:
  pull_request:

permissions:
  contents: read
  pull-requests: write

jobs:
  ply-report:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
        with:
          fetch-depth: 0
      - uses: drewjst/ply-docs@main
```

The action needs the full history to find the merge base, so `fetch-depth: 0` is required. If the checkout is shallow, the action fails and says so.

The action gets `ply` in one of two ways:

- **Release tag**: If you pin the action to a release tag, such as `drewjst/ply-docs@v0.1.0`, it downloads the prebuilt binary for that tag and checks its SHA-256 checksum. The release workflow builds binaries for Linux and macOS on x86_64 and ARM64. No release has been published yet, so pin a branch or a commit for now.
- **Branch or commit**: If you pin the action to a branch or a commit SHA, it builds `ply` from that source with the pinned Rust toolchain. The runner caches the binary by a hash of the source, so the build runs once for each version.

Windows runners aren't supported.

The action accepts the following inputs:

| Input | Default | Description |
| :--- | :--- | :--- |
| `base` | `origin/<base branch>` | Git ref to compare against. Set it for events other than `pull_request`. |
| `working-directory` | `.` | Directory to run `ply` in. Ply looks for `ply.toml` from there up to the repository root. |
| `comment` | `true` | Set to `false` to skip the comment. The full report always goes to the job summary. |
| `link-files` | `true` | Set to `false` to omit clickable GitHub file and line links in the report. |
| `quiet-when-clean` | `false` | Set to `true` to skip creating a new comment when nothing documented was touched (still updates an existing Ply comment to all clear). |
| `fail-on` | `none` | Fail the check when unacknowledged findings meet this threshold: `none`, `errors` (broken links and signature changes), `binding` (errors plus binding rule drift or edits), or `strict` (any error or warning). |
| `install` | `auto` | `auto` downloads the release binary when the action is pinned to a release tag and builds from source otherwise. `release` only downloads. `source` only builds. |
| `github-token` | `github.token` | Token that writes the comment. It needs the `pull-requests: write` permission. |
| `comment-author` | `github-actions[bot]` | Login that posts the comment. Change it only when `github-token` isn't the default token. |

For a pull request from a fork, GitHub gives the workflow a read-only token, so the report goes to the job summary only. The action doesn't use `pull_request_target`.

The action sets two outputs: `report-path` (the PR comment Markdown) and `summary-path` (the full Job Summary Markdown with rule-vs-code diffs).

---

## Roadmap

- [x] **v0.1 Workspace & Core Engine** — Epistemic frontmatter parser, `[[anchor]]` extraction, dual `sig_hash`/`body_hash` drift lockfile (`.ply/anchors.lock`), token-budgeted `ply context`, and self-dogfooding CI
- [x] **v0.2 Verified Foundation** — Tree-sitter symbol index for Rust, suffix-resolved anchors with ambiguity errors, lock v2 as a ledger of acknowledged docs and code, `[[test:...]]` anchors and evidence tiers, `ply diff`, and a verifier that reports everything it cannot check ([spec](./docs/specs/v0.2-verified-foundation.md))
- [x] **v0.2.x More Languages & Incremental Index** — Content hashes for `[[file:...]]` anchors in any language (lock v3), a language adapter interface, TypeScript with prettier-stable hashes and `describe`/`it` tests, JavaScript and JSX through the TypeScript adapter, Python with formatter-stable, indentation-aware hashes and pytest tests, Go with `gofmt -s`-stable hashes and `go test` tests and subtests, Proto with clang-format-stable hashes for messages, fields, enums, services, and RPCs, and SQL with keyword-case-stable hashes for tables, columns, views, functions, types, and indexes, and an incremental index: a cache of each file's symbols outside the repository, keyed by the file's content, with parallel parsing, so `ply check` with no change on a 16,552-file JavaScript corpus takes 0.34 s instead of 12.2 s ([spec](./docs/specs/v0.2.x-languages.md))
- [ ] **v0.3 Review Loop & Agent Integration** — Done: Step 0 scan precision measurement (0% non-changelog precision across 3 outside repos, so `ply scan` without history was dropped), Step 2 pull request report (`ply diff --format markdown`, paired prose + symbol-diff evidence in `--json`, and a reusable GitHub Action in [`action.yml`](./action.yml) with a release workflow for prebuilt binaries), Step 3 scoped acknowledgment (`ply ack <doc-id>`, `--dry-run`), and Step 4 drift severity by authority ([ADR-003](./docs/adrs/003-drift-severity-by-authority.md): non-binding body drift as `note`, binding body drift as `warn`). Next: stdio MCP server (`ply mcp`) after the agent context eval pilot reports ([spec](./docs/specs/v0.3-first-run-and-review-loop.md))
- [ ] **v0.3.x Agent-Run Docs Loop (planned)** — Hooks that ship with Ply (`ply graph` at session start, `ply context --for <file>` before the first edit to each file, and `ply render`, `ply check`, and `ply diff` when the agent stops), short decision records that the agent writes with anchors that Ply proposes from the symbols and tests in the diff, and a lock record of who acknowledged each drift. An agent's acknowledgment of a binding doc stays a proposal until a person approves it. This work starts after the eval pilot and the generated views. It needs a measurement of agent-written anchors and an ADR that amends ADR-002 first. No spec yet.
- [ ] **v0.4 Editor Server & Embedded Local UI** — Done: hover cards matched by anchor resolution, the editor server (`ply lsp`) with hover cards and drift diagnostics over stdio, `ply ui` (knowledge graph, spec board, and drift heatmap with diffs from the acknowledged version, read-only on 127.0.0.1), and the static export (`ply build`). Next: check `ply lsp` in Neovim; until then, protocol tests are its only check. The HTTP transport for `ply mcp` waits on the v0.3 stdio server ([spec](./docs/specs/v0.4-editor-server-and-local-ui.md))
- [ ] **v0.4.x Doc Sources & Generated Views (planned)** — An ordered path-rule table in `ply.toml` that sets `kind`, `status`, and whether anchors are locked for docs without frontmatter (never `authority: binding`), with a preset for OpenSpec folders. Also `ply render`, which writes the result of each `ply-graph` block into its doc, and `ply render --check`, which fails on a stale result. The views come from the symbol index and the doc graph: symbol and schema inventories, doc coverage, and drift status. Caller and dependency views stay out of scope, because they need name resolution. No spec yet.
- [ ] **v0.5 Federated Org Graph (deferred)** — OCI/S3 manifest publishing (`ply publish`), `ply.lock` sync, `ply check --can-i-deploy`, and org-wide multi-repo graph aggregation. Federation stays on the roadmap, and it starts after the single-repo layers are complete. It also needs a signing and trust design first, because it places text from an upstream repo into the context of agents that work in a downstream repo. The planned first step avoids that: `ply render` writes an inventory of an upstream repo's exported contracts from a pinned copy of its `ply-manifest.json`, so upstream names, versions, and hashes arrive as a reviewed diff.

---

## License

Dual-licensed under **GNU AGPL-3.0** (`AGPL-3.0-only`) and an optional **Commercial License**. See [LICENSE](./LICENSE) and [LICENSING.md](./LICENSING.md) for details.
