---
id: docs/ROADMAP
kind: doc
status: active
authority: advisory
owners: ["@drewjst"]
tags: ["roadmap"]
---

# Roadmap

This page lists what Ply shipped, what comes next and what gates it, later work, failure modes to guard against, and what is out of scope. Version labels name milestones, not releases. No release is published, and the workspace version is `0.1.0`.

The [Roadmap tab](https://drewjst.github.io/ply-docs/docs/#/roadmap) of the docs site shows this page with each step's title, built from `main`.

## Steps by spec

Seven specs divide their work into steps, and each step heading ends with its state. `scripts/check.sh` fails when a step heading has no state, and when the following table differs from the headings or from a spec's `status`.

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
| [[spec/v0.2.x-lock-engine-versions]] | accepted | 1, 2 | | 3 | |
| [[spec/v0.3-first-run-and-review-loop]] | accepted | 0, 2, 3, 4 | 5 | | 1 |
| [[spec/v0.3.x-section-level-context]] | proposed | | 1, 2, 3 | | |
| [[spec/v0.4-editor-server-and-local-ui]] | accepted | 1, 2, 4, 5, 6 | | 3, 7 | |
| [[spec/v0.4.x-doc-sources]] | accepted | A, B, C | D | | |
| [[spec/v0.4.x-generated-views]] | accepted | 1, 2, 3, 4 | | 5 | |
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
| v0.4.x | Doc-source path rules, the `archived` status, and the OpenSpec preset. Generated views: `ply render` with the `symbols`, `schema`, `coverage`, and `drift` views, and live views in `ply ui` and `ply build`, which render each region from the working tree and mark a stale one. The owner accepted both specs on 2026-12-12. | [Doc sources](./specs/v0.4.x-doc-sources.md), [generated views](./specs/v0.4.x-generated-views.md) |
| Hardening | Fixes from a four-lens audit of the shipped crates: repository boundaries, parse budgets, report escaping, and strict config loading. Property tests for the doc, anchor, and lock parsers, which found three inputs whose parse time grew faster than their size: deeply nested YAML frontmatter, many generated regions, and lines of backtick runs. Frontmatter with more than 1,024 `[` and `{` characters fails to parse. Anchors are read where CommonMark reads text, so brackets in code, HTML, and link destinations aren't anchors. A member's signature hash covers its class, `impl`, or `trait` header, and rustfmt, black, and `memo(...)` wrappers no longer cause false drift. Each lock record names the hash rules that wrote it, so a Ply upgrade that changes hashes is one warning instead of drift on every anchor. Each record of a symbol also holds a hash of its source text, so unchanged code passes after such an upgrade, and changed code is reported on its anchor. Two ways to pass a check without meeting it are closed: `ply diff` reports each `[drift]` setting or root in `ply.toml` that checks less than at the base, and `ply check` compares each generated region in a binding doc with its query's result. `exclude_kinds` can't remove a binding doc from `ply context`, and a path rule can't unlock or retire one. | [Weakened settings](./specs/v0.3-first-run-and-review-loop.md#weakened-settings), [regions in binding docs](./specs/v0.4.x-generated-views.md#regions-in-binding-docs), [ADR-005](./adrs/005-lock-records-name-their-hash-rules.md), [lock text hashes](./specs/v0.2.x-lock-engine-versions.md), [doc parser](./specs/v0.2-verified-foundation.md#doc-parser), [scope headers](./specs/v0.2.x-languages.md#scope-headers) |
| First-week fixes | `ply symbols` lists the anchor that names each symbol. `ply init` lists the folders that hold source files and that it leaves out of the code roots. `N_UNINDEXED_SOURCES` counts files in 12 more languages and in Svelte and Vue component files. The history search in `ply ui` reads a path with brackets as a literal path. `rust-version` is 1.90, and CI's `msrv` job builds with that toolchain on every pull request. | [Anchor names](./specs/v0.3-first-run-and-review-loop.md#anchor-names), [first-run code roots](./specs/v0.3-first-run-and-review-loop.md#first-run-code-roots) |

## Next deliverables

Work runs in two focused stages before any demand-gated expansion in **Later**. Every crate in this repository is open source under `Apache-2.0` ([ADR-004](./adrs/004-apache-2-license.md)).

### Stage 1: Release-ready free core (`v0.1.0`)

Make the single-repository CLI and PR review loop reliable across languages before tagging the first public release. Deliverable 1, the first-week CLI fixes and the hash rules on lock records, shipped on 2026-12-11, and so did the two check-bypass fixes of deliverable 2, which "Hardening" describes, and the lock text hashes of deliverable 3 ([v0.2.x](./specs/v0.2.x-lock-engine-versions.md) Steps 1 and 2). On 2026-12-12, the owner accepted the two specs of deliverable 2, the `openspec` preset root became default-only, and the owner added support for other spec-driven tools, which is what is left of it. The deliverables keep their numbers:

| Order | Deliverable | Done when | Gate |
| :--- | :--- | :--- | :--- |
| 2 | Presets for other spec-driven tools ([doc sources](./specs/v0.4.x-doc-sources.md) Step D) | In a repository of at least two tools besides OpenSpec, with GitHub Spec Kit and Kiro as the first candidates, `ply check` reads the tool's specs with no `ply.toml`, and the spec records a run of each preset on at least three public repositories. | None. |
| 3 | Open-core scope ADR and binding wire-seam contract | A public ADR defines the boundary between single-repository local tools and external multi-repository services; `build_manifest` filters out inactive docs; and a binding `kind: contract` doc under `docs/invariants/` anchors the stable wire schemas (`anchors.lock`, `ply-manifest.json`, `Report`, and `CompiledContext`) so `ply check --strict` guards the boundary. | None. |
| 4 | First release (`v0.1.0` binaries and installer) | `.github/workflows/release.yml` passes a `workflow_dispatch` dry run, the first release tag publishes checksummed prebuilt binaries, a shell or Homebrew install path works for non-Rust repositories, and `action.yml` downloads the release binary. | Deliverables 2 and 3 plus owner decisions on workspace version and package and binary naming. |

### Stage 2: Agent context repair and 30-day external validation

Repair whole-doc context truncation, run the agent context eval with an explicit kill-switch, and measure real-world adoption on external repositories:

| Order | Deliverable | Done when | Gate |
| :--- | :--- | :--- | :--- |
| 5 | Section-level context ([v0.3.x](./specs/v0.3.x-section-level-context.md) Steps 1 to 3) | When an advisory doc exceeds the token budget, `ply context` delivers the sections that anchor the target files instead of dropping 71% of anchoring anchors, while never slicing a binding doc. | Owner accepts the proposed spec. It comes before the comparison in Deliverable 6: today, `ply context` has at most a pointer to the rule in 3 of the eval's 11 goal tasks. |
| 6 | Agent context eval and external repository validation | The owner accepts or amends the [screening](./specs/eval-agent-context.md#screening) and the [decision rule](./specs/eval-agent-context.md#decision-rule) before any more runs; the screening shows whether agents break documented rules without Ply; if they do, the comparison of the hooks finishes after Deliverable 5; the [MCP arm](./specs/eval-agent-context.md#mcp-arm) and the [index arm](./specs/eval-agent-context.md#index-arm) are compared with no Ply, whatever the screening shows; and 5 to 10 external repositories run `ply check --strict` and the PR report Action to measure Week-2 retention, anchor-authoring friction, and container `E_SIGNATURE_DRIFT` noise. | Stage 1 (`v0.1.0` binaries) for external repositories; owner go-ahead for the cost of the screening, and then of the comparison. |
| 7 | Agent hooks installer (v0.3.x) | One command installs Claude Code and Cursor hooks that run `ply context` before an agent's first edit to a file and `ply render`, `ply check`, and `ply diff` when it stops. | **Eval kill-switch**: Ply's context beats the plain-reminder arm on accuracy or cost, as the proposed [decision rule](./specs/eval-agent-context.md#decision-rule) defines it. If it does not, or if the screening shows that agents seldom break a documented rule without Ply, drop this deliverable and concentrate Ply on deterministic PR drift review. |
| 8 | Stdio MCP server ([v0.3](./specs/v0.3-first-run-and-review-loop.md) Step 5) | An MCP client lists Ply's three tools, and each returns the same result as the matching CLI command with `--json`. | None; the owner decided on 2026-12-12 to build it whatever the [MCP arm](./specs/eval-agent-context.md#mcp-arm) shows. That comparison decides how the server gives agents context, and what Ply can claim about it. |

The following close-out work has no technical gate and can land alongside Stage 1 or Stage 2:

- **Measurements you can rerun**: commit the scripts behind each adapter's measured-stability table, starting with Ruby's RuboCop run, so each published percentage can be reproduced from the repository.

## Later

Everything in Stage 3 is demand-gated and stays frozen until external `v0.1.0` repositories ask for it:

- **Agent-written decision records (v0.3.x)**: optional anchor-suggestion helpers from a diff so an agent can draft short decision records. Relies on Git pull requests and `CODEOWNERS` on `.ply/anchors.lock` ([ADR-002](./adrs/002-lock-as-ledger-and-evidence-tiers.md)) rather than adding a duplicate in-lock proposal state machine. Gated on a spec and an 8-of-10 sampled anchor-accuracy measurement.
- **`ply rehash` ([v0.2.x](./specs/v0.2.x-lock-engine-versions.md) Step 3)**: moves lock records to the build's hash rules and acknowledges nothing, so a change that was pending at an upgrade is reported as signature drift or body drift. The text hashes that it needs are in the lock, and the spec puts the command after the first release.
- **VS Code and Cursor extension (v0.4.x)**: a thin editor extension that starts `ply lsp`, so engineers in VS Code and Cursor see hover cards and drift diagnostics without manual LSP setup.
- **Editor check ([v0.4](./specs/v0.4-editor-server-and-local-ui.md) Step 3)**: a headless Neovim script that checks hover cards and drift diagnostics against `ply lsp`, and a tested Helix entry in the README.
- **MCP over HTTP ([v0.4](./specs/v0.4-editor-server-and-local-ui.md) Step 7)**: waits on the stdio server.
- **Docs site export ([v0.4.x](./specs/v0.4.x-docs-site-export.md) Steps 1 to 6)**: `ply build` writes the docs site that this repository publishes, for any repository: the Docs, Agent context, and Ledger tabs, `llms.txt`, a context bundle for each anchored file, and the lock's history. Its last step, which retires `web/docs/`, waits on a `steps` generated view.
- **Cross-repository contracts view ([generated views](./specs/v0.4.x-generated-views.md) Step 5)**: a `contracts(manifest=...)` view from a committed copy of an upstream `ply-manifest.json`. Deferred to pair with `v0.5` Federation once `ply-manifest.json` includes `sig_hash`, contract text, and inactive-doc filtering.
- **Federated org graph (v0.5)**: open client protocol and schemas for manifest publishing (`ply publish`), `ply.lock` sync, `ply check --can-i-deploy`, and optional CI test-execution evidence alongside `[[test:...]]` anchors. Needs a signing and trust design first, because it places text from an upstream repository into the context of agents that work downstream.

## Failure modes to guard against

Track these five failure modes during every milestone review so the free core stays sharp and the open-core boundary stays intact:

- **Splitting engineering focus before single-repo retention exists**: creating and maintaining a separate multi-repo service codebase before external `v0.1.0` repositories retain the CLI drains velocity from the core wedge. Keep Stage 3 items and external service work frozen until Stage 2 proves real pull.
- **Withholding single-repo value from the open core**: placing single-repository workflows (`check`, `diff`, `context`, `lsp`, localhost `ui`, `build`, `render`, PR Action, or local agent hooks) behind restrictions shrinks adoption at the front door. Keep every single-repository capability free under `Apache-2.0`, and draw the boundary strictly at multi-repository and organization-level state.
- **Freezing unstable wire schemas ahead of known fixes**: publishing a binding wire contract before filtering inactive docs in `build_manifest` locks a known bug into the schema, and a lock field added after the contract needs the contract's review. Finish Deliverable 2, that filter, and the lock text hashes before binding the contract in Deliverable 3.
- **Shipping agent wrappers or portal features without measured lift**: building hook installers or multi-tab static portals without confirming that `ply context` beats a plain reminder adds maintenance surface without proven value. Enforce Stage 2's eval kill-switch and keep docs-site export in **Later**. The stdio MCP server is the owner's exception, so don't claim that it makes agents more accurate or cheaper before the eval shows it.
- **Breaking Week-1 trust through false-green checks or upgrade drift storms**: silently skipping non-Rust source roots, passing unlocked `proto`/`table` anchors as notes, allowing unflagged `ply.toml` check weakening or binding generated-region edits, or triggering mass `E_SIGNATURE_DRIFT` on tool upgrades destroys ledger trust. Unflagged weakening, edited regions in binding docs, and upgrade drift storms are closed. Close the others in Stage 1 before `v0.1.0`.

## Out of scope

- Caller, callee, and dependency views, and drift that follows calls from an anchored symbol, which need name resolution that Tree-sitter doesn't provide.
- A model inside Ply. The agent that runs the workflow supplies the judgment.
- Multi-repository hosted services, docs hosting portals, API playgrounds, docs search, or live issue-tracker integrations inside this repository.
