---
id: docs/ROADMAP
kind: doc
status: active
authority: advisory
owners: ["@drewjst"]
tags: ["roadmap"]
---

# Roadmap

This page lists what Ply shipped, what comes next and what gates it, later work, failure modes to guard against, and what is out of scope. The latest release is [`v0.1.0`](https://github.com/innerply/ply/releases/tag/v0.1.0). Other version labels name milestones, not releases.

The [Roadmap tab](https://innerply.github.io/ply/docs/#/roadmap) of the docs site shows this page with each step's title, built from `main`.

## Steps by spec

Eight specs divide their work into steps, and each step heading ends with its state. `scripts/check.sh` fails when a step heading has no state, and when the following table differs from the headings or from a spec's `status`.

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
| [[spec/v0.3.x-section-level-context]] | accepted | 0, 1, 2 | 3 | | |
| [[spec/v0.3.x-doc-links-and-search]] | accepted | | 1, 2 | 3, 4 | |
| [[spec/v0.4-editor-server-and-local-ui]] | accepted | 1, 2, 4, 5, 6 | | 3, 7 | |
| [[spec/v0.4.x-doc-sources]] | accepted | A, B, C, D | | | |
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
| v0.4.x | Doc-source path rules, the `archived` status, and presets that read OpenSpec, GitHub Spec Kit, and Kiro specs with no `ply.toml`. Generated views: `ply render` with the `symbols`, `schema`, `coverage`, and `drift` views, and live views in `ply ui` and `ply build`, which render each region from the working tree and mark a stale one. The owner accepted both specs on 2026-12-12. | [Doc sources](./specs/v0.4.x-doc-sources.md), [generated views](./specs/v0.4.x-generated-views.md) |
| Hardening | Fixes from a four-lens audit of the shipped crates: repository boundaries, parse budgets, report escaping, and strict config loading. Property tests for the doc, anchor, and lock parsers, which found three inputs whose parse time grew faster than their size: deeply nested YAML frontmatter, many generated regions, and lines of backtick runs. Frontmatter with more than 1,024 `[` and `{` characters fails to parse. Anchors are read where CommonMark reads text, so brackets in code, HTML, and link destinations aren't anchors. A member's signature hash covers its class, `impl`, or `trait` header, and rustfmt, black, and `memo(...)` wrappers no longer cause false drift. Each lock record names the hash rules that wrote it, so a Ply upgrade that changes hashes is one warning instead of drift on every anchor. Each record of a symbol also holds a hash of its source text, so unchanged code passes after such an upgrade, and changed code is reported on its anchor. Ways to pass a check without meeting it are closed: `ply diff` reports each `[drift]` setting, root, or `[sources]` path rule in `ply.toml` that checks less than at the base, and `ply check` compares each generated region in a binding doc with its query's result. `exclude_kinds` can't remove a binding doc from `ply context`, and a path rule can't unlock or retire one. Pre-MCP seam hardening also adds polynomial-time path-glob matching with a length cap, centralized `supersedes` validation and inactive-doc filtering across `verify`, lock building, `build_manifest`, `ply lsp`, `ply ui`, and `llms.txt`, `.git`-bounded root discovery, lexical path containment with nested-`.git` rejection and in-repo symlink handling, validated git base refs with shallow-clone fail-closed handling and `GIT_TERMINAL_PROMPT=0`, `export` and `version` hashing in `doc_text_hash` (`doc-2`), and fail-closed `ply mcp` with `--manifest`. | [Weakened settings](./specs/v0.3-first-run-and-review-loop.md#weakened-settings), [regions in binding docs](./specs/v0.4.x-generated-views.md#regions-in-binding-docs), [ADR-005](./adrs/005-lock-records-name-their-hash-rules.md), [lock text hashes](./specs/v0.2.x-lock-engine-versions.md), [doc parser](./specs/v0.2-verified-foundation.md#doc-parser), [scope headers](./specs/v0.2.x-languages.md#scope-headers) |
| First-week fixes | `ply symbols` lists the anchor that names each symbol. `ply init` lists the folders that hold source files and that it leaves out of the code roots. `N_UNINDEXED_SOURCES` counts files in 12 more languages and in Svelte and Vue component files. The history search in `ply ui` reads a path with brackets as a literal path. `rust-version` is 1.90, and CI's `msrv` job builds with that toolchain on every pull request. | [Anchor names](./specs/v0.3-first-run-and-review-loop.md#anchor-names), [first-run code roots](./specs/v0.3-first-run-and-review-loop.md#first-run-code-roots) |
| First release | `v0.1.0`, on 2026-12-16: prebuilt binaries for Linux and macOS on x86_64 and ARM64, each with a checksum and a signed build record, and `scripts/install.sh`, which installs one without Rust. The PR report action downloads the binary when a workflow pins it to the release tag. `v0.1.1` replaces the report's "All clear" line, which a change outside the anchored code also got. | [v0.3](./specs/v0.3-first-run-and-review-loop.md) |

## Next deliverables

Work runs in two focused stages before any demand-gated expansion in **Later**. Stage 1 is finished, and Stage 2 is in progress. Every crate in this repository is open source under `Apache-2.0` ([ADR-004](./adrs/004-apache-2-license.md)).

### Stage 1: Release-ready free core (`v0.1.0`, finished)

This stage made the single-repository CLI and PR review loop reliable across languages, and it ended with the first public release on 2026-12-16. Deliverable 1, the first-week CLI fixes and the hash rules on lock records, shipped on 2026-12-11, and so did the two check-bypass fixes of deliverable 2, which "Hardening" describes, and the lock text hashes of deliverable 3 ([v0.2.x](./specs/v0.2.x-lock-engine-versions.md) Steps 1 and 2). On 2026-12-12, the owner accepted the two specs of deliverable 2, and the rest of it shipped: the preset folders became default-only, and GitHub Spec Kit and Kiro got presets ([doc sources](./specs/v0.4.x-doc-sources.md) Step D). On 2026-12-16, the owner accepted [[adr/006-open-core-scope]], which finishes deliverable 3: everything that works on one repository is free and open source here. A binding `kind: contract` doc that freezes the file formats under `docs/invariants/` waits until Deliverables 5 and 6c land, so that the schemas reflect what section-level context and `ply status` teach. Deliverable 4, the release, shipped the same day.

### Stage 2: Agent context and stdio MCP

Repair the order and the truncation of context, let a team link docs to code without editing the docs, add search, and ship the read-only stdio MCP server on those. The agent context eval and external validation run in parallel.

The table is in build order: 5, 6a, and 7. On 2026-12-16, the owner moved Deliverables 6b and 6c, suggested links and progress tracking, to [Later](#later). They keep their numbers:

| Order | Deliverable | Done when | Gate |
| :--- | :--- | :--- | :--- |
| 5 | Lifecycle order, coverage, and section-level context ([v0.3.x](./specs/v0.3.x-section-level-context.md) Steps 0 to 3) | Shipped, in Step 0: a proposal never ranks ahead of a current doc unless the agent selects its change, every result shows its status, and each bundle says how many docs have no link to code. Shipped, in Step 1: `scripts/context/measure.py` measures what bundles deliver, and at `560d594` they deliver 89 of 504 anchoring anchors. Shipped, in Step 2: when an advisory doc exceeds the token budget, `ply context` delivers its rule sections and the sections that anchor the target files, and never slices a binding doc, an invariant, or a contract. At `a40f9ab`, bundles deliver 339 of 508 anchoring anchors in place of 89, and the eval's goal tasks get the rule for every file in 7 of 11 tasks in place of 6. Not done, in Step 3: the measurement at the commit where Step 2 lands, and on the full run's corpus. | None. The owner accepted the spec on 2026-12-14 and amended it on 2026-12-16 to put rule sections first. Ships before `ply_context` over MCP (Deliverable 7) and before the eval comparison (Deliverable 8): before Step 2, `ply context` had at most a pointer to the rule in 3 of the eval's 11 goal tasks, and after it, in none. |
| 6a | Links outside the docs, and search ([links and search](./specs/v0.3.x-doc-links-and-search.md) Steps 1 and 2) | `.ply/links.toml` links a doc from any source to code with no edit to the doc, `ply check` and `ply diff` report a link that matches nothing or goes away, and `ply search` finds sections of docs that nobody linked. | None. The owner accepted the spec on 2026-12-14. |
| 7 | Read-only stdio MCP server ([v0.3](./specs/v0.3-first-run-and-review-loop.md) Step 5) | Shared query orchestration and versioned JSON verdict envelopes (`CheckOutput` and `DiffOutput` with `schema_version` and `passed`) live in `ply-core`, `ply-mcp` depends on `ply-core` and `ply-ast` in `scripts/check-layering.sh`, and `ply mcp` serves four read-only tools (`ply_context`, `ply_search`, `ply_check`, and `ply_diff`, with `--manifest` printing the manifest) over bounded synchronous stdio NDJSON with compact defaults (`include_evidence: false`, `collapsed: true`, `min_severity`, `limit`, `offset`, and stateless `exclude_doc_hashes`), and optional `root` validated against MCP `roots/list`. `ply_status` joins the server in Deliverable 6c, and the manifest leaves it out until then. File edits, `ply ack`, `ply render`, and the approval of a suggested link stay outside MCP. | Deliverables 5 and 6a. The owner decided on 2026-12-12 to build it whatever the [MCP arm](./specs/eval-agent-context.md#mcp-arm) shows; that comparison decides how the server gives agents context and what Ply can claim about it. |
| 8 | Agent context eval and external repository validation | The owner accepts or amends the [screening](./specs/eval-agent-context.md#screening) and the [decision rule](./specs/eval-agent-context.md#decision-rule) before any more runs; the screening shows whether agents break documented rules without Ply; if they do, the comparison of the hooks finishes after Deliverable 5; the [MCP arm](./specs/eval-agent-context.md#mcp-arm) and the [index arm](./specs/eval-agent-context.md#index-arm) are compared with no Ply, whatever the screening shows; and 5 to 10 external repositories run `ply check --strict` and the PR report Action to measure Week-2 retention, anchor-authoring friction, and container `E_SIGNATURE_DRIFT` noise. | None for external repositories, because `v0.1.0` is released; owner go-ahead for the cost of the comparison. Runs in parallel with Deliverables 6a and 7. |
| 9 | Agent hooks installer (v0.3.x) | One command installs Claude Code and Cursor hooks that run `ply context` before an agent's first edit to a file and `ply render`, `ply check`, and `ply diff` when it stops. | **Eval kill-switch**: Ply's context beats the plain-reminder arm on accuracy or cost, as the proposed [decision rule](./specs/eval-agent-context.md#decision-rule) defines it. If it does not, or if the screening shows that agents seldom break a documented rule without Ply, drop Deliverable 9 and any published accuracy claims while keeping stdio MCP (Deliverable 7) and deterministic drift and progress tracking. |

The following close-out work has no technical gate and can land alongside Stage 2:

- **Measurements you can rerun**: commit the scripts behind each adapter's measured-stability table, starting with Ruby's RuboCop run, so each published percentage can be reproduced from the repository.

## Later

Everything in Stage 3 is demand-gated and stays frozen until external `v0.1.0` repositories ask for it:

- **External anchors and suggested links (Deliverable 6b, [links and search](./specs/v0.3.x-doc-links-and-search.md) Steps 3 and 4, [discovery backlog](./specs/v0.3.x-doc-links-and-search.md#discovery-backlog))**: An OpenSpec repository gets drift reports for a spec whose file holds no anchor, and Ply offers inferred links that have no effect until a person approves them. Builds on Deliverable 6a. For each signal, at least 8 of 10 sampled suggestions must be right on each of three public repositories outside Ply's control. In the replay of 1,329 files, the frozen rules suggested a link for 33, and 26 of those were useful.
- **Plan-progress tracking and automated Pages updates (Deliverable 6c)**: Docs support optional canonical typed work-item references (connecting Linear, GitHub Issues, Jira, or ADO while keeping git specs as code truth) with active-only multi-doc conjunction and explicit inline planned anchors (`[[planned:<kind>:<target>]]`, or the same marker in `.ply/links.toml` for a file that another tool manages) that stay non-blocking until the target resolves and then prompt promotion to a normal anchor; `ply-core` provides a deterministic spec-status snapshot (`ply status --json`) combining declared status, per-anchor planned versus reference progress, evidence tier, drift state, and optional ingested CI test results (requiring `evaluated_commit_sha == HEAD`, a clean working tree, an unfiltered complete run, runner-dialect matchers, and a `ci.yml` to `pages.yml` handoff so observed delivery advances to Ready for review on merge while Done sign-off stays human-owned); a doc that has nothing to measure reports its progress as unknown, not as 0%; `ply_status` joins the MCP server with no CI report file-path parameter; `ply ui` renders the live plan-progress view; and this repository's hosted GitHub Pages docs site ([pages.yml](../.github/workflows/pages.yml)) automatically publishes updated plan progress on every merge to `main`. After this deliverable settles, freeze the binding wire-seam contract under `docs/invariants/`. Needs Deliverable 6b, which gives planned anchors a place outside the docs, and a spec for the planned-anchor, spec-status, and CI test-evidence schemas. No repository outside Ply's control has asked for it.
- **Agent-written decision records (v0.3.x)**: optional anchor-suggestion helpers from a diff so an agent can draft short decision records. Relies on Git pull requests and `CODEOWNERS` on `.ply/anchors.lock` ([ADR-002](./adrs/002-lock-as-ledger-and-evidence-tiers.md)) rather than adding a duplicate in-lock proposal state machine. Gated on a spec and an 8-of-10 sampled anchor-accuracy measurement.
- **`ply rehash` ([v0.2.x](./specs/v0.2.x-lock-engine-versions.md) Step 3)**: moves lock records to the build's hash rules and acknowledges nothing, so a change that was pending at an upgrade is reported as signature drift or body drift. The text hashes that it needs are in the lock, and the spec puts the command after the first release.
- **VS Code and Cursor extension (v0.4.x)**: a thin editor extension that starts `ply lsp`, so engineers in VS Code and Cursor see hover cards and drift diagnostics without manual LSP setup.
- **Editor check ([v0.4](./specs/v0.4-editor-server-and-local-ui.md) Step 3)**: a headless Neovim script that checks hover cards and drift diagnostics against `ply lsp`, and a tested Helix entry in the README.
- **MCP over HTTP ([v0.4](./specs/v0.4-editor-server-and-local-ui.md) Step 7)**: waits on the stdio server.
- **Docs site export ([v0.4.x](./specs/v0.4.x-docs-site-export.md) Steps 1 to 6)**: `ply build` writes the docs site that this repository publishes on merge, for any repository: the Docs, Agent context, Ledger, and plan-progress views, `llms.txt`, a context bundle for each anchored file, and the lock's history. Its last step, which retires `web/docs/`, waits on a `steps` generated view.
- **Cross-repository contracts view ([generated views](./specs/v0.4.x-generated-views.md) Step 5)**: a `contracts(manifest=...)` view from a committed copy of an upstream `ply-manifest.json`. Deferred to pair with `v0.5` Federation once `ply-manifest.json` includes `sig_hash`, contract text, and inactive-doc filtering.
- **Federated org graph (v0.5)**: open client protocol and schemas for manifest publishing (`ply publish`), `ply.lock` sync, and `ply check --can-i-deploy`. A service that stores or combines the state of many repositories, such as spec status across an organization, is outside this repository ([[adr/006-open-core-scope]]). Needs a signing and trust design first, because it places text from an upstream repository into the context of agents that work downstream.

## Failure modes to guard against

Track these seven failure modes during every milestone review so the free core stays sharp and the open-core boundary stays intact:

- **Splitting engineering focus before single-repo retention exists**: creating and maintaining a separate multi-repo service codebase before external `v0.1.0` repositories retain the CLI drains velocity from the core wedge. Keep Stage 3 items and external service work frozen until Stage 2 proves real pull.
- **Withholding single-repo value from the open core**: placing single-repository workflows (`check`, `diff`, `context`, `search`, `status`, `lsp`, localhost `ui`, `build`, `render`, PR Action, local stdio `mcp`, GitHub Pages docs export, or local agent hooks) behind restrictions shrinks adoption at the front door. Keep every single-repository capability free under `Apache-2.0`, and draw the boundary strictly at multi-repository and organization-level state, as [[adr/006-open-core-scope]] decides.
- **Freezing unstable wire schemas too early**: publishing a binding wire-seam contract before section-level context (Deliverable 5) and `ply status` (Deliverable 6c) land causes churn on `docs/invariants/` before external consumers exist. Wait to bind the wire-seam contract until Deliverables 5 and 6c settle. Until then, the MCP server's envelopes carry a `schema_version`, and the docs say that their fields can change.
- **Conflating AST presence with verified completion**: automatically marking a spec or work item Done because a symbol exists or hashes are clean produces false completion on stubs or failing tests. Keep declared intent, deterministic code and CI test evidence, and edge-agent review summaries separate: advance observed delivery signals to Ready for review on merge, require ingested CI test results for CI-verified state, and keep final Done sign-off human-owned.
- **Reading unknown as a result**: an empty bundle isn't "no rule applies", a mapping isn't evidence, and a doc with nothing to measure isn't 0% done. Keep relevance, status, authority, evidence, and progress as separate facts on every result, and say how many docs have no link to code.
- **Shipping auto-hooks or accuracy claims without measured lift**: building hook installers or multi-tab static portals without confirming that `ply context` beats a plain reminder adds maintenance surface without proven value. Enforce Deliverable 9's eval kill-switch and keep docs-site export in **Later**. The read-only stdio MCP server (Deliverable 7) is the owner's exception as a structured query interface, so don't claim that it makes agents more accurate or cheaper before the eval shows it.
- **Breaking Week-1 trust through false-green checks or upgrade drift storms**: silently skipping non-Rust source roots, passing unlocked `proto`/`table` anchors as notes, allowing unflagged `ply.toml` check weakening or binding generated-region edits, or triggering mass `E_SIGNATURE_DRIFT` on tool upgrades destroys ledger trust. Unflagged weakening, edited regions in binding docs, and upgrade drift storms are closed. Since 2026-12-16, `--strict` also fails when Ply reads no code (`W_NO_CODE_READ`) and when it can't check a `proto` or `table` anchor in a locked doc (`W_UNCHECKED_ANCHOR`). One case is open: when the code roots hold some code and other folders hold more, only `ply init` names the folders that aren't read.

## Out of scope

- Caller, callee, and dependency views, and drift that follows calls from an anchored symbol, which need name resolution that Tree-sitter doesn't provide.
- A model inside Ply. The agent that runs the workflow supplies the judgment.
- Multi-repository hosted services, hosted docs portals, API playgrounds, hosted cross-repo docs search, live external issue-tracker sync (Linear, GitHub Projects, Jira, ADO), or a collaborative multi-repository workspace inside this repository. Those live in a separate external service consuming the stable wire schemas frozen after Deliverables 5 and 6c (syncing into incumbent trackers first, then optionally offering a native workspace on the same event stream).
