# HANDOFF — ply-docs
State:    review
Next:     Land PRs #4 and #5 in main. They merged into `claude/multi-language-drift-01c226`, not `main`, because #3 was squash-merged first and their base was never retargeted. Open a PR from that branch to `main`. Then build the eval pilot harness under `eval/` (12 tasks, 4 arms, 3 seeds).
Blockers: none
Decisions this session:
- Eval design lives in the repo as a draft spec (`spec/eval-agent-context`) — dogfoods Ply and keeps it next to the code — rejected: a separate artifact or doc outside git.
- Four eval arms: baseline, Ply hooks, nudge-only hooks, deliberately wrong Ply bundle — isolates Ply's selection from the reminder and proves the metrics respond to Ply's content — rejected: baseline versus Ply only.
- Drop the "naive repo docs" token baseline as evidence — no agent loads every doc — rejected: reporting it as a reduction.
- Multi-language drift work ran in a separate session (ply-multilang), one PR per stage — rejected: doing it in this session.
- Python adapter hashes block structure, not just tokens — indentation is syntax, and a token hash missed 951 of 951 dedent edits — rejected: the Rust token-hash approach.
Pointers:
- `main` at `04c131a`: Rust, TypeScript, adapter interface, file-anchor hashes (#3).
- `origin/claude/multi-language-drift-01c226` at `8c778a0`: adds file-anchor fixes (#4) plus Python and Go (#5). Not in `main`.
- Specs: `docs/specs/v0.2.x-languages.md` (languages, measured formatter stability, out-of-scope list), `docs/specs/eval-agent-context.md` (eval design, draft).
- Known gaps for one-repo setup: `.venv` and Go `vendor` folders are indexed by default; one non-UTF-8 source file stops the whole index.
- The main checkout at `~/Projects/ply-docs` has `claude/multi-language-drift-01c226` checked out, not `main`. Its local `main` ref is stale; compare against `origin/main`.
