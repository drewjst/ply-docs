# HANDOFF — ply-docs
State:    review
Next:     Merge the Step 2 PR (`ply diff --format markdown`, paired JSON evidence, and `.github/workflows/ply-report.yml`) and the PR landing #4 and #5 (file-anchor fixes + Python/Go adapters) into `main`. Then run Step 3 (scoped `ply ack <doc-id>...`) and build the eval pilot harness under `eval/` (12 tasks, 4 arms, 3 seeds) in parallel.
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
- Step 0 scan precision measurement completed on `jj-vcs/jj`, `tokio-rs/axum`, and `modelcontextprotocol/typescript-sdk` (24,267 inline code spans across 317 tracked `.md` files): controls passed, but non-changelog precision was 0% on `PathMissing`, `PartialMatch`, and `CallNoMatch` (even under tightened filters) — Step 1 (`ply scan` without git history) dropped per the v0.3 gate rule.
- Step 2 implemented: `ply diff <base> --format markdown` combines unacknowledged drift (`verify`), acknowledged lock changes (`diff_locks`), and binding doc additions/removals with acknowledgment counts on line 1; `--json` emits paired doc-section prose + unified symbol diffs for every drifted anchor; `.github/workflows/ply-report.yml` posts/updates one PR comment on `pull_request` and falls back to `$GITHUB_STEP_SUMMARY` on fork PRs without `pull_request_target`.
Pointers:
- `main` at `3924adc`: Rust, TypeScript, adapter interface, file-anchor hashes (#3), eval design and handoff (#6), accepted v0.3 plan (#7).
- `origin/claude/multi-language-drift-01c226` at `8c778a0`: adds file-anchor fixes (#4) plus Python and Go (#5). `e1aa2d1` matches squash-merged #3 (`04c131a`), so only commits `90b66e4` and `8c778a0` need to land on `main`.
- Specs: `docs/specs/v0.2.x-languages.md` (languages, measured formatter stability, out-of-scope list), `docs/specs/eval-agent-context.md` (eval design, draft), `docs/specs/v0.3-first-run-and-review-loop.md` (Step 0 measured, Step 1 dropped, Step 2 implemented).
- Known gaps for one-repo setup: `.venv` and Go `vendor` folders are indexed by default; one non-UTF-8 source file stops the whole index.
- The main checkout at `~/Projects/ply-docs` has `claude/multi-language-drift-01c226` checked out, not `main`. Its local `main` ref is stale; compare against `origin/main`.
