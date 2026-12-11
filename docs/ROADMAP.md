---
id: docs/ROADMAP
kind: doc
status: active
authority: advisory
owners: ["@drewjst"]
tags: ["roadmap"]
---

# Roadmap

This page lists what Ply shipped, what comes next and what gates it, later work, and what is out of scope. Version labels name milestones, not releases. No release is published, and the workspace version is `0.1.0`.

The [Roadmap tab](https://drewjst.github.io/ply-docs/docs/#/roadmap) of the docs site shows this page with each step's title, built from `main`.

## Steps by spec

Six specs divide their work into steps, and each step heading ends with its state. `scripts/check.sh` fails when a step heading has no state, and when the following table differs from the headings or from a spec's `status`.

Each state has one meaning:

- **shipped**: finished on `main`. A step can be a measurement or a docs change, not only code.
- **next**: not built, and listed under "Next deliverables", as an ordered deliverable or as close-out work.
- **later**: not built, and listed under "Later".
- **dropped**: decided against. The spec gives the reason.

| Spec | Status | Shipped | Next | Later | Dropped |
| :--- | :--- | :--- | :--- | :--- | :--- |
| [[spec/v0.1-drift-engine]] | implemented | | | | |
| [[spec/v0.2-verified-foundation]] | implemented | | | | |
| [[spec/v0.2.x-languages]] | active | | | | |
| [[spec/v0.3-first-run-and-review-loop]] | accepted | 0, 2, 3, 4 | 5 | | 1 |
| [[spec/v0.3.x-section-level-context]] | proposed | | | 1, 2, 3 | |
| [[spec/v0.4-editor-server-and-local-ui]] | accepted | 1, 2, 4, 5, 6 | 3 | 7 | |
| [[spec/v0.4.x-doc-sources]] | proposed | A, B, C | | | |
| [[spec/v0.4.x-generated-views]] | proposed | 1, 2, 3, 4 | 5 | | |
| [[spec/v0.4.x-docs-site-export]] | proposed | | | 1, 2, 3, 4, 5, 6 | |
| [[spec/eval-agent-context]] | draft | | | | |

**Status** is the spec's frontmatter `status`. It records the decision about the spec, not how much of the spec is built. A spec with no step headings has empty cells, and its row under "Shipped on `main`" says what it delivered.

## Shipped on `main`

| Milestone | What shipped | Spec |
| :--- | :--- | :--- |
| v0.1 | Frontmatter parser, anchor extraction, the lock file, `ply context`, and CI that runs Ply on this repository. | [v0.1](./specs/v0.1-drift-engine.md) |
| v0.2 | Rust symbol index, suffix-resolved anchors, the lock as a ledger of acknowledged docs and code, test anchors and evidence tiers, `ply diff`, and a verifier that reports everything it can't check. | [v0.2](./specs/v0.2-verified-foundation.md) |
| v0.2.x | File anchors in any language, adapters for TypeScript, JavaScript, Python, Go, Ruby, Proto, and SQL, `proto` and `table` anchors that name protobuf and SQL definitions with dots, and an incremental index. With no change, `ply check` on a 16,552-file JavaScript corpus takes 0.34 seconds instead of 12.2 seconds. | [v0.2.x](./specs/v0.2.x-languages.md) |
| v0.3 | The PR report and its GitHub Action, with a triage comment, a job summary of doc sections beside code diffs, and a `fail-on` gate. Scoped `ply ack`, and drift severity by authority. Step 1, `ply scan`, was dropped after measurement found no true findings outside changelogs. | [v0.3](./specs/v0.3-first-run-and-review-loop.md) |
| v0.4 | Hover cards matched by anchor resolution, `ply lsp`, `ply ui`, and `ply build`. | [v0.4](./specs/v0.4-editor-server-and-local-ui.md) |
| v0.4.x | Doc-source path rules, the `archived` status, and the OpenSpec preset. Generated views: `ply render` with the `symbols`, `schema`, `coverage`, and `drift` views, and live views in `ply ui` and `ply build`, which render each region from the working tree and mark a stale one. Both specs are proposed and await review. | [Doc sources](./specs/v0.4.x-doc-sources.md), [generated views](./specs/v0.4.x-generated-views.md) |
| Hardening | Fixes from a four-lens audit of the shipped crates: repository boundaries, parse budgets, report escaping, and strict config loading. Property tests for the doc, anchor, and lock parsers, which found three inputs whose parse time grew faster than their size: deeply nested YAML frontmatter, many generated regions, and lines of backtick runs. Frontmatter with more than 1,024 `[` and `{` characters fails to parse. Anchors are read where CommonMark reads text, so brackets in code, HTML, and link destinations aren't anchors. A member's signature hash covers its class, `impl`, or `trait` header, and rustfmt, black, and `memo(...)` wrappers no longer cause false drift. | [Doc parser](./specs/v0.2-verified-foundation.md#doc-parser), [scope headers](./specs/v0.2.x-languages.md#scope-headers) |

## Next deliverables

The build tracks run in the following order. Each one starts after its gate is met:

| Order | Deliverable | Done when | Gate |
| :--- | :--- | :--- | :--- |
| 1 | Stdio MCP server (v0.3 Step 5) | An MCP client lists Ply's three tools, and each returns the same result as the matching CLI command with `--json`. | Stages 2 and 3 of the [agent context eval](./specs/eval-agent-context.md) pilot show that Ply's context helps more than a plain reminder to read the docs. |
| 2 | Agent-run docs loop (v0.3.x) | Hooks that ship with Ply run `ply context` before an agent's first edit to a file and `ply render`, `ply check`, and `ply diff` when it stops. The agent writes short decision records with anchors that Ply proposes from the diff. The lock records who acknowledged each drift, and an agent's acknowledgment of a binding doc stays a proposal until a person approves it. | A spec, an ADR that amends ADR-002, and a measurement: at least 8 of 10 sampled agent-written anchors point at the symbol that the sentence describes. |
| 3 | Cross-repository contracts view (generated views Step 5) | A `contracts(manifest=...)` view lists the contracts in a committed copy of an upstream `ply-manifest.json`, and `ply render --check` reads only that copy, never the network. | The generated views spec is accepted. |

The following close-out work has no technical gate and can land in any order:

- **First release**: push the first tag, which runs the release workflow and lets the action download a checksummed binary. The tag must equal `v` plus the workspace version, so the version needs a decision first.
- **Editor check (v0.4 Step 3)**: a headless Neovim script that checks hover cards and drift diagnostics against `ply lsp`, and a tested Helix entry in the README.
- **Spec review**: accept or amend the doc sources and generated views specs, and settle their open questions.
- **Measurements you can rerun**: commit the scripts behind each adapter's measured-stability table, starting with Ruby's RuboCop run, so each published percentage can be reproduced from the repository.

## Later

- **Section-level context (v0.3.x)**: when a doc doesn't fit the token budget, `ply context` delivers the sections that anchor the target files, and it never slices a binding doc. The [spec](./specs/v0.3.x-section-level-context.md) is proposed, and no code changes until the eval pilot ends, because the pilot measures `ply context`.
- **MCP over HTTP (v0.4 Step 7)**: waits on the stdio server.
- **Docs site export (v0.4.x)**: `ply build` writes the docs site that this repository publishes, for any repository: the Docs, Agent context, and Ledger tabs, `llms.txt`, a context bundle for each anchored file, and the lock's history. The [spec](./specs/v0.4.x-docs-site-export.md) is proposed. Its last step, which retires `web/docs/`, waits on a `steps` generated view.
- **Federated org graph (v0.5)**: manifest publishing, `ply.lock` sync, `ply check --can-i-deploy`, and a graph across repositories. It needs a signing and trust design first, because it places text from an upstream repository into the context of agents that work downstream.

## Out of scope

- Caller, callee, and dependency views, and drift that follows calls from an anchored symbol, which need name resolution that Tree-sitter doesn't provide.
- A model inside Ply. The agent that runs the workflow supplies the judgment.
- A docs hosting service, an API playground, docs search, or a live issue-tracker integration.
