# HANDOFF — ply-docs
State:    review
Next:     Merge PR #12, then run the pilot (`eval/run.sh --label pilot-1`: 13 tasks, 156 runs, about 37 USD at the smoke run's cost). Separately, make the PR report usable by another repo: `ply-report.yml` builds Ply with `cargo run -p ply-docs`.
Blockers: the pilot costs money per run, so it waits for the owner's go-ahead.
Decisions this session (2026-12-08):
- Sonnet smoke run (`sup-exit-codes`, one run per arm): 0.96 USD in total, all four runs graded. Both superseded fixtures make the old ADR's behavior the existing code's behavior, so "followed superseded" counts runs that never read the ADR. Kept both as the realistic case and added `sup-ids-header`, whose old ADR asks for a version line no code prints, so only reading that ADR produces it. That task tests H2 as worded. Rejected: redesigning the two existing fixtures, which would drop the realistic case.
- Eval harness: runs start from `04c131a`, before the eval spec existed, in a clone holding only that history (a `git worktree` would expose the graders through shared refs). Every arm gets the same Ply-free `AGENTS.md`, so arms differ only in hooks. Rejected: removing the Ply instructions in arm A only, which confounds A versus B′. Full list in `docs/specs/eval-agent-context.md`, "Pilot harness decisions".
- `eval/selftest.sh` must show every grader failing on a known-wrong final state before any paid run. Its controls caught a variable clash in the grader helpers that recorded failures under the wrong check name.
- Step 0b failed its gate in 0 of 3 repos (PR #11). Zero-setup drift detection is stopped for first run. Signature hashes cover whole type declarations, and single-word spans match unrelated symbols. Only removal and path breaks on qualified spans were precise (12 of 12, chosen after seeing the data), and they fired about once in 480 commits.
- In typescript-sdk, 73 of 90 removal and path breaks were fixed in the same commit that caused them. Broken code references are rarer than the landing page pitch assumes. The 11 that stayed broken lasted a median of 192 days, and 7 were paths in `CLAUDE.md`.
- Open, for the step 4 ADR: an explicit anchor on a type drifts on any field, derive, or member change, so `--strict` is noisy on type anchors.
- PR #10 flagged without fixing: the `v0.2` badge versus `ply --version` 0.1.0, the unmeasured "2 minutes" install, and a walkthrough grid that overflows by about 50 px at 1009 px.
- The first-run goal is one command, on a repo with no Ply setup, that lists docs that went stale and the commit that broke each one. The PR report then flags the next one before merge. Rejected: "anchor your top 2 or 3 rules first" as the day-1 path, because it asks for work before any payoff.
- Step 0b tests implicit anchors: a code span that resolved to one symbol or an existing path before a change, and that the change removed, renamed, or changed in signature without editing the doc line. It reuses the Step 0 repos and the 8-in-10 gate. Rejected: rerunning Step 0's "doesn't resolve now" test with tighter filters, which already scored 0%.
- The landing page leads with the review loop and drops every naive-baseline token figure and guardrail claim. Rejected: keeping the agent-context story as the headline before the eval runs.
- Move B from the Antigravity session is not done as written. `ply audit` is the dropped Step 1, stdio MCP waits for the eval, and the PR report already exists (#8).
Earlier decisions (still in force):
- v0.3 order: scan measurement, PR report Action, scoped ack, drift severity ADR, stdio MCP. LSP moves to v0.4. MCP waits for the eval pilot.
- Step 0 (2026-12-07): 0% non-changelog precision on `jj-vcs/jj`, `tokio-rs/axum`, and `modelcontextprotocol/typescript-sdk`, so `ply scan` without history was dropped.
- The naive "load every repo doc" token baseline is not evidence.
- Binding authority is declared in frontmatter, never inferred from a path (ADR-002 decision 6). No evidence-tier downgrade of body drift, because Ply doesn't run tests.
- Eval design: four arms (baseline, Ply hooks, nudge-only hooks, deliberately wrong bundle), in `docs/specs/eval-agent-context.md`.
Pointers:
- `origin/main` at `97013ab`. PRs #1 through #11 are merged, including the landing page claims (#10) and Step 0b results (#11).
- The eval harness is on branch `claude/bold-joliot-aa7601`: `eval/README.md` explains how to run it, and `eval/selftest.sh` checks it without a model call.
- The local `main` ref is stale at `05f2035`. Compare against `origin/main`. The Antigravity worktree at `~/.gemini/antigravity/worktrees/ply-docs/improve_landing_page_value` is also at `05f2035`.
- Step 0b harness source and results note: side-session notes folder `local_dc24cd86-5326-41a2-9ce3-8ff7cf2984b2/step0b/` (outside the repo, not in a PR).
- Specs: `docs/specs/v0.3-first-run-and-review-loop.md`, `docs/specs/eval-agent-context.md`, `docs/specs/v0.2.x-languages.md`.
- Known gaps: `.venv` and Go `vendor` folders are indexed by default. A single non-UTF-8 source file stops the whole index.
