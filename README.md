# Ply (`ply-docs`)

> **When a pull request changes code that your docs describe, Ply shows the reviewer which docs.**
> Plain Markdown in git, linked to real symbols, files, and tests in your codebase. Ply reports drift in the pull request, in your editor, and in a local or static docs site. Agents that `AGENTS.md` tells to run `ply context` get the docs for the files they edit.

**Interactive walkthrough:** https://drewjst.github.io/ply-docs/

**Docs site:** https://drewjst.github.io/ply-docs/docs/ shows this repository's docs, the context that `ply context` gives an agent for each source file, and the doc-to-code graph. Ply builds it on every push to `main`.

---

## What Ply does

When people and coding agents change code fast, two things break quietly:

1. **Agents miss rules or drown in docs**: pasting every Markdown file into a prompt wastes tokens and feeds the agent obsolete decisions. Skipping the docs means the agent breaks an invariant that it never read.
2. **Docs go stale after refactors**: someone renames a function or changes retry logic, the tests pass, the pull request merges, and the doc that explains the system is wrong.

Ply works on both problems with plain Markdown and a CLI. It adds no runtime library to your application and no file format of its own:

- **Anchors**: a doc links to code with `[[sym:BillingService::charge]]`, `[[file:...]]`, and `[[test:...]]` inside ordinary Markdown.
- **Drift checks**: `ply check` compares formatter-stable Tree-sitter hashes of each anchored symbol's signature and body, and content hashes of anchored files, against `.ply/anchors.lock`. Symbol anchors work in Rust, TypeScript, JavaScript, Python, Go, Ruby, Proto, and SQL. File anchors work in any language.
- **Pull request report**: `ply diff` turns the same comparison into a report, and a [GitHub Action](#add-the-pr-report-to-your-repository) posts it on each pull request.
- **Agent context**: `ply context --for <file>` returns the docs anchored to that file inside a token budget, with active invariants and contracts ranked first. It leaves out superseded, deprecated, and archived docs and scratch notes, and it lists any doc that didn't fit as omitted.
- **Generated views**: `ply render` writes symbol, schema, coverage, and drift inventories into your docs, and `ply render --check` fails when one is stale.
- **Editor and browser**: `ply lsp` shows hover cards and drift diagnostics in an editor, `ply ui` serves a read-only graph, spec board, and drift heatmap, and `ply build` writes the same views as a static site.

Ply doesn't judge whether a doc is still true. It reports that the code a doc cites changed, shows the evidence, and records each acknowledgment in `.ply/anchors.lock`, where a reviewer sees it in the diff.

---

## Install

Ply builds with Rust 1.100 or later. No release binary is published, so install from source:

```bash
cargo install --locked --git https://github.com/drewjst/ply-docs ply-docs
```

The command installs the `ply` binary.

---

## Get started in your repository

A doc is a Markdown file under a doc root: `docs`, `rfcs`, or `adrs` by default. Frontmatter is optional. A doc without frontmatter is advisory, so a change to the body of a symbol that it cites is only a note, and `ply check --strict` passes. To make a rule that fails the build when its code changes, declare it binding:

```markdown
---
id: inv/config-length
kind: invariant
status: active
---

# Config parsing

[[sym:parse_config]] returns the length of the input.
```

To start checking docs, follow these steps:

1. In the repository root, run `ply init`. Ply writes `ply.toml` and prints the code roots it chose. Those are the default roots, `src`, `crates`, and `packages`, that exist. If none of them exists and the repository root holds a manifest, such as `go.mod`, `package.json`, `pyproject.toml`, `Cargo.toml`, or `Gemfile`, or a source file that Ply indexes, the code root is the repository root. If the roots don't hold your code, edit `code` in `ply.toml`. The file is optional.
2. Add a doc with an anchor, such as the preceding example, under `docs/`.
3. Run `ply ack`. Ply records the current docs and code in `.ply/anchors.lock`. Commit the lock.
4. In CI, run `ply check --strict`. It fails when an anchor breaks, a signature changes, an anchored file changes, a binding doc's code changes, or someone edits a binding doc's text, until you review the doc and run `ply ack` again.
5. Optional: [add the PR report](#add-the-pr-report-to-your-repository) to your pull requests.

After you confirm that a doc still holds, run `ply ack <doc-id>` to acknowledge only that doc.

### Frontmatter and anchors

The following fields and anchors are supported:

- **`kind`**: `invariant`, `contract`, `spec`, `adr`, `runbook`, `view`, `scratch`, or `doc`. Without frontmatter, Ply infers the kind from folder names.
- **`authority`**: `binding`, `advisory`, `historical`, or `ephemeral`. Invariants and contracts default to binding, specs, runbooks, and docs to advisory, ADRs to historical, and views and scratch notes to ephemeral. Ply never infers binding authority from a path. For the reasons, see [ADR-002](./docs/adrs/002-lock-as-ledger-and-evidence-tiers.md).
- **`status`**: `superseded`, `deprecated`, and `archived` docs are inactive. They leave the lock and agent context.
- **Anchors**: `ply check` verifies `sym`, `file`, and `test` anchors. It parses `route`, `proto`, `table`, and `ext` anchors and reports them as unverified notes. A `[[doc-id]]` link points to another doc, and a broken link is an error.

### Drift severity

By default, `ply check` reports the following:

| Change since the last `ply ack` | Binding doc | Other docs |
| :--- | :--- | :--- |
| An anchor no longer resolves | Error | Error |
| A symbol's signature changed | Error | Error |
| A symbol's body changed | Warning | Note |
| An anchored file's content changed | Warning | Warning |
| The doc's own text changed | Warning | Not tracked |

The `[drift]` table in `ply.toml` sets each severity. For the reasoning, see [ADR-003](./docs/adrs/003-drift-severity-by-authority.md).

Drift is per symbol. Ply hashes each anchored symbol's own text and doesn't follow calls, so if an anchored function delegates its rule to a helper, a change to the helper isn't drift on that anchor. Anchor the function that holds the rule, or anchor the helper too.

---

## Commands

| Command | What it does |
| :--- | :--- |
| `ply init` | Writes `ply.toml`, unless the file exists, with the code roots that exist, and prints them. |
| `ply check` | Resolves every anchor and compares hashes with `.ply/anchors.lock`. `--strict` fails on warnings too. `--json` prints the report. |
| `ply ack [DOC_ID...]` | Records the current docs and code in the lock, for the whole repository or for the named docs. `--dry-run` shows what it would record. |
| `ply diff <base>` | Shows unacknowledged drift and lock changes since a git ref. `--format` takes `text`, `markdown`, or `json`, and the JSON pairs each doc section with the code diff. `--summary-out <file>` writes the full job summary, and `--fail-on` exits with code 3 when findings reach a threshold. |
| `ply context --for <file>...` | Prints the docs that govern the files, ranked by authority, inside the `--budget` token limit. |
| `ply graph` | Prints the doc-to-symbol graph. |
| `ply hover <symbol>` | Lists the docs bound to a symbol: the card that `ply lsp` shows on hover. |
| `ply lsp` | Runs the editor server over standard input and output, with hover cards and drift diagnostics. |
| `ply ui` | Serves the graph, spec board, and drift heatmap at `http://127.0.0.1:4173`. It's read-only and listens on loopback only. |
| `ply build --out <dir>` | Writes the same views to a directory that opens from disk or publishes as a static site. The default directory is `ply-site`. |
| `ply render` | Writes the result of each `ply-graph` query into its doc. `--check` writes nothing and fails if any result is stale. |
| `ply manifest` | Prints `ply-manifest.json`, the contracts that this repository exports. |
| `ply mcp` | Prints the MCP tools that the planned server offers. The server isn't built. |

Every command takes `--root <dir>` to run on another repository.

---

## Configure Ply

`ply.toml` is optional, and an unknown key fails the load, so a typo can't silently uncheck docs. This repository's file shows the main tables:

```toml
[project]
name = "ply"
docs = ["docs"]     # doc roots; default: docs, rfcs, adrs
code = ["crates"]   # code roots; default: src, crates, packages

[drift]
broken_anchor = "error"
signature_drift = "error"
body_drift = "warn"

[agent]
default_token_budget = 6000
exclude_kinds = ["scratch"]
always_include_kinds = ["invariant", "contract"]
```

When `code` in `ply.toml` names a folder that doesn't exist, `ply check` reports an `N_MISSING_CODE_ROOT` note for it. A note doesn't fail `--strict`. Without `ply.toml`, or when it doesn't set `code`, Ply reads the default roots that exist and reports nothing about the others.

### Read docs from other tools

A `[sources]` table sets `kind`, `status`, and locking for docs by path, which suits tools that keep docs in folders without frontmatter. Ply tests a doc's path against your rules in order, then against the rules of each preset, and the first match wins. Frontmatter in a file overrides a rule field by field. A rule can't set `authority`, or the kind `invariant` or `contract`.

```toml
[sources]
presets = ["openspec"]      # the default; set presets = [] to turn it off

[[sources.rules]]
path = "notes/archive/**"
status = "archived"
lock = false                # leave these docs' anchors out of the lock
```

The `openspec` preset reads an [OpenSpec](https://github.com/Fission-AI/OpenSpec) folder as follows:

| Path | Read as |
| :--- | :--- |
| `openspec/changes/archive/**` | Archived: not locked, left out of agent context, shown in the board's **Archived** column. |
| `openspec/changes/**` | Proposed and unlocked: in agent context, with anchors resolved but not locked. |
| `openspec/specs/**/spec.md` | An active, advisory spec. |

When `openspec/specs` or `openspec/changes` exists, Ply adds `openspec` to the doc roots, even if `ply.toml` lists its own roots. OpenSpec files carry no anchors, so the preset gives you lifecycle and context pruning, not drift checks. Drift checks start when you add anchors to a living spec. For details, see the [doc sources spec](./docs/specs/v0.4.x-doc-sources.md).

---

## Generate views in your docs

A `ply-graph` block holds one query. `ply render` writes the query's result into the same doc, directly after the block, between two HTML comments that Markdown renderers hide:

````markdown
```ply-graph
symbols(path="crates/ply-cli/src", name="cmd_*", kind=fn)
```

<!-- ply:generated begin: edit the query above, then run ply render -->

| Symbol | Kind | File |
| :--- | :--- | :--- |
| `ply_docs::cmd_ack` | fn | `crates/ply-cli/src/main.rs` |

<!-- ply:generated end -->
````

Four views exist: `symbols`, `schema`, `coverage`, and `drift`. A generated region is plain Markdown in git, so it stays readable after Ply is removed. Ply leaves the region out of a binding doc's text hash, and the region produces no anchors. Edit the query, never the region. To keep regions current, run `ply render --check` in CI. Caller, callee, and dependency views aren't available, because Tree-sitter gives no name resolution. For the query grammar, see the [generated views spec](./docs/specs/v0.4.x-generated-views.md).

---

## Try it on this repository

This repository runs Ply on its own docs. From a clone, run any of the following commands:

```bash
# Verify every anchor and lock record
cargo run -p ply-docs -- check

# Compile a token-budgeted context bundle for an agent
cargo run -p ply-docs -- context --for crates/ply-core/src/graph.rs

# Print the PR report for changes since main
cargo run -p ply-docs -- diff main --format markdown

# List the docs bound to a symbol
cargo run -p ply-docs -- hover KnowledgeGraph::compile_context

# Check that every generated view is current
cargo run -p ply-docs -- render --check

# Browse the graph, spec board, and drift heatmap at http://127.0.0.1:4173
cargo run -p ply-docs -- ui

# Write the same views to ply-site/
cargo run -p ply-docs -- build --out ply-site
```

---

## Add the PR report to your repository

The PR report action runs `ply diff` on each pull request. It writes the full report to the job summary, with each drifted doc section next to the code diff, and it creates or updates one triage comment on the pull request. By default, drift doesn't fail the job. To fail the job on drift, set the `fail-on` input, or run `ply check --strict` in CI.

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

- **Release tag**: if you pin the action to a release tag, such as `drewjst/ply-docs@v0.1.0`, it downloads the prebuilt binary for that tag and checks its SHA-256 checksum. The release workflow builds binaries for Linux and macOS on x86_64 and ARM64. No release is published, so pin a branch or a commit.
- **Branch or commit**: if you pin the action to a branch or a commit SHA, it builds `ply` from that source with the pinned Rust toolchain. The runner caches the binary by a hash of the source, so the build runs once for each version. It also caches the compiled dependencies by `Cargo.lock` and the toolchain, so a new version recompiles only Ply's own crates.

GitHub scopes a cache to the branch that saved it, and a pull request can also restore caches from its base branch. A run on a pull request alone never fills the cache for the next pull request. To share it, also run the workflow on pushes to the default branch, with `base: ${{ github.event.before }}` and `comment: false` for that event. This repository's [`ply-report.yml`](.github/workflows/ply-report.yml) does that.

Windows runners aren't supported.

The action accepts the following inputs:

| Input | Default | Description |
| :--- | :--- | :--- |
| `base` | `origin/<base branch>` | Git ref to compare against. Set it for events other than `pull_request`. |
| `working-directory` | `.` | Directory to run `ply` in. Ply looks for `ply.toml` from there up to the repository root. |
| `comment` | `true` | Set to `false` to skip the comment. The full report always goes to the job summary. |
| `link-files` | `true` | Set to `false` to omit clickable GitHub file and line links in the report. |
| `quiet-when-clean` | `false` | Set to `true` to skip a new comment when the change touches nothing documented. The action still updates an existing Ply comment to say that all is clear. |
| `fail-on` | `none` | Threshold of unacknowledged findings that fails the job. `errors` fails on broken links and signature changes. `binding` also fails on drift in, or edits to, binding docs. `strict` fails on any error or warning. `none` never fails. |
| `install` | `auto` | `auto` downloads the release binary when the action is pinned to a release tag and builds from source otherwise. `release` only downloads. `source` only builds. |
| `github-token` | `github.token` | Token that writes the comment. It needs the `pull-requests: write` permission. |
| `comment-author` | `github-actions[bot]` | Login that posts the comment. Change it only when `github-token` isn't the default token. |

For a pull request from a fork, GitHub gives the workflow a read-only token, so the report goes to the job summary only. The action doesn't use `pull_request_target`.

The action sets two outputs: `report-path`, the path to the comment's Markdown, and `summary-path`, the path to the job summary's Markdown.

---

## Use the editor server

`ply lsp` speaks the Language Server Protocol over standard input and output. To use it, configure your editor's generic language server client to start `ply lsp` in the repository root. Hover over an anchored symbol to see the docs bound to it, and save a change to see drift diagnostics.

Only protocol tests check the server. No editor has run it end to end. VS Code, Cursor, and Zed start a language server only from an extension, and Ply ships none.

---

## Repository layout

```text
ply-docs/
├── crates/
│   ├── ply-core/         # Markdown parser, anchors, doc-source rules, lock, verifier, context compiler, generated views
│   ├── ply-ast/          # Tree-sitter symbol index for eight languages, signature and body hashes, incremental cache
│   ├── ply-federation/   # ply-manifest.json export
│   ├── ply-mcp/          # MCP tool manifest that `ply mcp` prints
│   ├── ply-lsp/          # Editor server (`ply lsp`)
│   ├── ply-ui/           # Local UI (`ply ui`) and static export (`ply build`)
│   └── ply-cli/          # `ply-docs` package that ships the `ply` binary
├── docs/                 # This repository's invariants, ADRs, specs, and ARCHITECTURE.md
├── eval/                 # Harness that measures whether Ply's context helps coding agents
├── web/landing/          # Interactive walkthrough, deployed to GitHub Pages
├── web/docs/             # Docs site that scripts/site/build-docs.js fills with `ply build` and `ply context` output
├── action.yml            # GitHub Action that posts the PR report
├── ply.toml              # This repository's Ply configuration
└── AGENTS.md             # Instructions that point agents at Ply
```

For the technical design, see [docs/ARCHITECTURE.md](./docs/ARCHITECTURE.md).

---

## Status and roadmap

Version labels name milestones, not releases. No release is published, and the workspace version is `0.1.0`.

### Shipped on `main`

| Milestone | What shipped | Spec |
| :--- | :--- | :--- |
| v0.1 | Frontmatter parser, anchor extraction, the lock file, `ply context`, and CI that runs Ply on this repository. | [v0.1](./docs/specs/v0.1-drift-engine.md) |
| v0.2 | Rust symbol index, suffix-resolved anchors, the lock as a ledger of acknowledged docs and code, test anchors and evidence tiers, `ply diff`, and a verifier that reports everything it can't check. | [v0.2](./docs/specs/v0.2-verified-foundation.md) |
| v0.2.x | File anchors in any language, adapters for TypeScript, JavaScript, Python, Go, Ruby, Proto, and SQL, and an incremental index. With no change, `ply check` on a 16,552-file JavaScript corpus takes 0.34 seconds instead of 12.2 seconds. | [v0.2.x](./docs/specs/v0.2.x-languages.md) |
| v0.3, Steps 0 and 2 to 4 | The PR report and its GitHub Action, with a triage comment, a job summary of doc sections beside code diffs, and a `fail-on` gate. Scoped `ply ack`, and drift severity by authority. Step 1, `ply scan`, was dropped after measurement found no true findings outside changelogs. | [v0.3](./docs/specs/v0.3-first-run-and-review-loop.md) |
| v0.4, Steps 1, 2, and 4 to 6 | Hover cards matched by anchor resolution, `ply lsp`, `ply ui`, and `ply build`. | [v0.4](./docs/specs/v0.4-editor-server-and-local-ui.md) |
| v0.4.x | Doc-source path rules, the `archived` status, and the OpenSpec preset. Generated views: `ply render` with the `symbols`, `schema`, `coverage`, and `drift` views, and live views in `ply ui` and `ply build`, which render each region from the working tree and mark a stale one. Both specs are proposed and await review. | [Doc sources](./docs/specs/v0.4.x-doc-sources.md), [generated views](./docs/specs/v0.4.x-generated-views.md) |
| Hardening | Fixes from a four-lens audit of the shipped crates: repository boundaries, parse budgets, report escaping, and strict config loading. Property tests for the doc, anchor, and lock parsers, which found three inputs whose parse time grew faster than their size: deeply nested YAML frontmatter, many generated regions, and lines of backtick runs. Frontmatter with more than 1,024 `[` and `{` characters fails to parse. | [Doc parser](./docs/specs/v0.2-verified-foundation.md#doc-parser) |

### Next deliverables

The build tracks run in the following order. Each one starts after its gate is met:

| Order | Deliverable | Done when | Gate |
| :--- | :--- | :--- | :--- |
| 1 | Stdio MCP server (v0.3 Step 5) | An MCP client lists Ply's three tools, and each returns the same result as the matching CLI command with `--json`. | Stages 2 and 3 of the [agent context eval](./docs/specs/eval-agent-context.md) pilot show that Ply's context helps more than a plain reminder to read the docs. |
| 2 | Agent-run docs loop (v0.3.x) | Hooks that ship with Ply run `ply context` before an agent's first edit to a file and `ply render`, `ply check`, and `ply diff` when it stops. The agent writes short decision records with anchors that Ply proposes from the diff. The lock records who acknowledged each drift, and an agent's acknowledgment of a binding doc stays a proposal until a person approves it. | A spec, an ADR that amends ADR-002, and a measurement: at least 8 of 10 sampled agent-written anchors point at the symbol that the sentence describes. |
| 3 | Cross-repository contracts view (generated views Step 5) | A `contracts(manifest=...)` view lists the contracts in a committed copy of an upstream `ply-manifest.json`, and `ply render --check` reads only that copy, never the network. | The generated views spec is accepted. |

The following close-out work has no technical gate and can land in any order:

- **First release**: push the first tag, which runs the release workflow and lets the action download a checksummed binary. The tag must equal `v` plus the workspace version, so the version needs a decision first.
- **Editor check (v0.4 Step 3)**: a headless Neovim script that checks hover cards and drift diagnostics against `ply lsp`, and a tested Helix entry in this README.
- **Spec review**: accept or amend the doc sources and generated views specs, and settle their open questions.
- **Measurements you can rerun**: commit the scripts behind each adapter's measured-stability table, starting with Ruby's RuboCop run, so each published percentage can be reproduced from the repository.

### Later

- **Section-level context (v0.3.x)**: when a doc doesn't fit the token budget, `ply context` delivers the sections that anchor the target files, and it never slices a binding doc. The [spec](./docs/specs/v0.3.x-section-level-context.md) is proposed, and no code changes until the eval pilot ends, because the pilot measures `ply context`.
- **MCP over HTTP (v0.4 Step 7)**: waits on the stdio server.
- **Federated org graph (v0.5)**: manifest publishing, `ply.lock` sync, `ply check --can-i-deploy`, and a graph across repositories. It needs a signing and trust design first, because it places text from an upstream repository into the context of agents that work downstream.

### Out of scope

- Caller, callee, and dependency views, and drift that follows calls from an anchored symbol, which need name resolution that Tree-sitter doesn't provide.
- A model inside Ply. The agent that runs the workflow supplies the judgment.
- A hosted docs site, an API playground, docs search, or a live issue-tracker integration.

---

## License

Dual-licensed under **GNU AGPL-3.0** (`AGPL-3.0-only`) and an optional **Commercial License**. See [LICENSE](./LICENSE) and [LICENSING.md](./LICENSING.md) for details.
