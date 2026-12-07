# HANDOFF — ply-docs
State:    review
Next:     Land PRs #4 and #5 in main. They merged into `claude/multi-language-drift-01c226`, not `main`, because #3 was squash-merged first and their base was never retargeted. Open a PR from that branch to `main`. Then two tracks can run in parallel: build the eval pilot harness under `eval/` (12 tasks, 4 arms, 3 seeds), and run step 0 of `spec/v0.3-first-run-and-review-loop` (scan precision on 3 outside repos).
Blockers: none
Decisions this session:
- Eval design lives in the repo as a draft spec (`spec/eval-agent-context`) — dogfoods Ply and keeps it next to the code — rejected: a separate artifact or doc outside git.
- Four eval arms: baseline, Ply hooks, nudge-only hooks, deliberately wrong Ply bundle — isolates Ply's selection from the reminder and proves the metrics respond to Ply's content — rejected: baseline versus Ply only.
- Drop the "naive repo docs" token baseline as evidence — no agent loads every doc — rejected: reporting it as a reduction.
- Multi-language drift work ran in a separate session (ply-multilang), one PR per stage — rejected: doing it in this session.
- Python adapter hashes block structure, not just tokens — indentation is syntax, and a token hash missed 951 of 951 dedent edits — rejected: the Rust token-hash approach.
- Accepted by Andrew on 2026-12-06: v0.3 order is scan measurement, `ply scan`, PR report Action, scoped `ply ack`, drift severity ADR, stdio MCP — `ply diff` exists, so the Action is cheap and needs no agent adoption — rejected: MCP server first (the earlier v0.3 roadmap entry). The LSP server moved to v0.4.
- The MCP server step waits for the eval pilot — the server exists to deliver the context that the eval tests — rejected: building it before the result.
- Scan findings are limited to missing paths and partial matches on qualified names — a bare span with no match cannot be told from a flag or a dependency symbol — rejected: reporting every unresolved code span.
- Not decided: the step 0 gate of 8 true findings in 10, the step 4 drift severity design, and the other items under "Open questions" in the spec.
- No path-inferred binding authority for AGENTS.md or CLAUDE.md — ADR-002 decision 6 — rejected: convention-based authority defaults.
- No evidence-tier downgrade of body drift — Ply does not run tests — rejected: note-level drift when the test anchor is unchanged.
Pointers:
- `main` at `c51c20a`: Rust, TypeScript, adapter interface, file-anchor hashes (#3), eval design and handoff (#6).
- `origin/claude/multi-language-drift-01c226` at `8c778a0`: adds file-anchor fixes (#4) plus Python and Go (#5). Not in `main`.
- PR #7 (`claude/magical-newton-10c485`): the v0.3 plan `docs/specs/v0.3-first-run-and-review-loop.md`, its 8 lock records, and the README roadmap entry that points to it. `docs/ARCHITECTURE.md` section 7 still describes `ply ui` and `ply lsp` as early adoption steps and was not changed.
- Specs: `docs/specs/v0.2.x-languages.md` (languages, measured formatter stability, out-of-scope list), `docs/specs/eval-agent-context.md` (eval design, draft), `docs/specs/v0.3-first-run-and-review-loop.md` (plan, accepted, not implemented).
- Known gaps for one-repo setup: `.venv` and Go `vendor` folders are indexed by default; one non-UTF-8 source file stops the whole index.
- The main checkout at `~/Projects/ply-docs` has `claude/multi-language-drift-01c226` checked out, not `main`. Its local `main` ref is stale; compare against `origin/main`.
