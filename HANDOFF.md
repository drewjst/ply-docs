# HANDOFF — ply-docs
State:    review
Next:     Review and merge the Step 0b PR (https://github.com/drewjst/ply-docs/pull/11, branch `claude/step0b-implicit-anchors-b9ce9b`, results in the v0.3 spec). Then run Step 3 (scoped `ply ack <doc-id>...`) and build the eval pilot harness under `eval/` (12 tasks, 4 arms, 3 seeds) in parallel.
Blockers: none
Decisions this session:
- Step 0b measured (500 first-parent commits per repo): replay precision axum 0/50, jj 0/20, typescript-sdk 12/61 (11/11 on removal/path breaks, 1/50 on signature changes); first-run blame variant found 1 missing-reference finding in three repos (false) and 0/150 sampled signature findings true — gate fails in 0 of 3 — signature hash covers whole type declarations and single-word spans match by accident. Recommendation: stop the first-run variant; retry the PR-time check only as removal/path breaks on qualified spans, measured on fresh repos (12/12 true here, but 12 events in 5,740 commits and chosen after seeing the data).
- Breaking commit is named by first-parent bisection on whether the span resolves — the per-file `git log` walk named an axum commit that only moved the file; bisection named the control commit for 44 of 44 control findings — rejected: per-file walk.
- Step 0b harness is a new throwaway Rust crate outside the repo (scratchpad `harness/`, source copied to the side-session notes folder); the Step 0 harness was not kept — rejected: rebuilding it under the repo.
- Step 0b indexes by blob with a copy of `SymbolIndex::resolve`, checked against `build_from_repo` + `resolve` at each Step 0 commit — a full index per commit for 500 commits is too slow — rejected: a fresh `build_from_repo` per commit.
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
- `origin/main` at `39c2ba0`: Rust, TypeScript, Python, and Go adapters, file-anchor hashes and fixes (#3, #9), eval design (#6), v0.3 plan (#7), Step 2 PR report and Step 0 results (#8), landing page update.
- Step 0b harness source and results note: side-session notes folder `local_dc24cd86-5326-41a2-9ce3-8ff7cf2984b2/step0b/` (outside the repo, not in the PR).
- Specs: `docs/specs/v0.2.x-languages.md` (languages, measured formatter stability, out-of-scope list), `docs/specs/eval-agent-context.md` (eval design, draft), `docs/specs/v0.3-first-run-and-review-loop.md` (Step 0 and Step 0b measured and failed the gate, Step 1 dropped, Step 2 implemented).
- Known gaps for one-repo setup: `.venv` and Go `vendor` folders are indexed by default; one non-UTF-8 source file stops the whole index.
- The main checkout at `~/Projects/ply-docs` has `claude/multi-language-drift-01c226` checked out, not `main`. Its local `main` ref is stale; compare against `origin/main`.
