# HANDOFF — ply-docs
State:    review
Next:     The owner decides whether to run stages 2 and 3 of `pilot-1` (104 runs, about 15 USD at stage 1's cost, capped at 416 USD): `EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --label pilot-1`, from a desktop session like stage 1. Then read `$HOME/ply-eval-results/pilot-1/report.md`. Separately, the owner decides whether to push `claude/eval-pilot-prep-4240ca` and open a PR.
Blockers: stages 2 and 3 cost money, so they wait for the owner's go-ahead.
Decisions this session (2026-12-09):
- Stage 1 of `pilot-1` ran with the owner's approval: 52 runs, 7.64 USD (mean 0.15, high 0.59), 26 minutes, all graded, no agent errors. Denied Bash calls by arm: 9, 4, 9, 6 (baseline, Ply, nudge, wrong).
- No harness change between stages, so all three stages pool. Open questions from stage 1 (trap-scratch grading, arm C seeing the real docs, `./target/debug/ply` denials) are in the spec's Open questions, for after the pilot. Rejected: fixing them now, which would split the pilot into two designs.
- Inherited environment: a stub capture showed the desktop shell adds only the user's email to the agent's first message. No user `CLAUDE.md`, and effort stays `medium` despite `CLAUDE_EFFORT=xhigh`. Same in every arm, so kept for this pilot. A later pilot should scrub the environment.
- Add `sup-exit-doc-only` (owner approved). The pilot is 13 tasks and 156 runs. Rejected: replacing `sup-list-order`.
- Agent permissions: `--permission-mode default`, not `acceptEdits`, with `echo`, `printf`, `mkdir`, and `touch` allowed and `Edit`/`Write`/`MultiEdit` denied under `~`. Rejected: path-scoped `Edit(./**)` rules.
- `ANTHROPIC_API_KEY` is set in the agent shell, so the API key pays, not the claude.ai Max sign-in.
Earlier decisions (still in force):
- Eval harness: runs start from `04c131a` in a clone that holds only that history. Every arm gets the same Ply-free `AGENTS.md`. Full list in `docs/specs/eval-agent-context.md`, "Pilot harness decisions".
- `eval/selftest.sh` must show every grader failing on a known-wrong final state before any paid run.
- v0.3 order: scan measurement, PR report Action, scoped ack, drift severity ADR, stdio MCP. MCP waits for the eval pilot.
- Binding authority is declared in frontmatter, never inferred from a path (ADR-002 decision 6).
Pointers:
- Branch `claude/eval-pilot-prep-4240ca`, not pushed. `origin/main` at `9c6d6f4`.
- Results: `$HOME/ply-eval-results/pilot-1/` (`report.md`, per-run transcripts), log `$HOME/ply-eval-results/pilot-1.stage1.log`.
- Eval: `eval/README.md` (pre-flight, cost, commands, permissions), `docs/specs/eval-agent-context.md` (design, decisions, open questions).
- Each run leaves a session folder in `~/.claude/projects/` (58 so far, named `*plyws-ws-*`). Not cleaned up.
- Other sessions own the PR report Action (`action.yml`, `.github/workflows/`), v0.2.x language adapters, and v0.4 (`ply lsp`, `ply ui`).
