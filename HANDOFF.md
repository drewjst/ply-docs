# HANDOFF — ply-docs
State:    review
Next:     The owner decides whether to spend on the pilot (about 37 USD at the smoke run's cost, likely more, capped at 624 USD). On a yes, run stage 1, `EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --label pilot-1 --reps 1` (52 runs), read `report.md`, then rerun without `--reps 1` for the other 104 runs. Separately, the owner decides whether to push `claude/eval-pilot-prep-4240ca` and open a PR.
Blockers: the pilot costs money per run, so it waits for the owner's go-ahead.
Decisions this session (2026-12-09):
- Add `sup-exit-doc-only`, a superseded fixture where only the old ADR holds the superseded behavior (exit 3), the active ADR says exit 2, and the pinned code exits 1. It tests H2 as worded. The owner approved it. The pilot becomes 13 tasks and 156 runs. The report splits superseded rows into "in code" and "doc only". Rejected: replacing `sup-list-order`, which is the only superseded task about ordering.
- Agent permissions: `--permission-mode default`, not `acceptEdits`, with `echo`, `printf`, `mkdir`, and `touch` allowed and `Edit`/`Write`/`MultiEdit` denied under `~`. Checked with the real `claude` CLI against a local stub API (`eval/lib/stub_api.py`), with no model call. `acceptEdits` approved Bash writes inside the clone (`cat > f <<EOF`, `echo >> f`, `cp`, `mv`, `rm`), which skip the edit hook, and the bare `Write` rule allowed writes under `~`. Rejected: path-scoped `Edit(./**)` rules, which let Bash redirect writes through and miss the clone because of `/var` versus `/private/var`.
- Six of the smoke run's nine Bash denials failed only for `echo`. An unquoted `$?` and `$(...)` stay denied by the CLI before any rule applies. The report counts denials per arm.
- The smoke run's raw transcripts are gone: the `bold-joliot-aa7601` worktree was removed on 2026-12-09 with `eval/results/` inside it. Its numbers are recorded in the spec. `EVAL_RESULTS` puts pilot results outside any worktree.
- Pre-flight: model `claude-sonnet-5-5`, Claude Code 2.1.330 (same as the smoke run). `ANTHROPIC_API_KEY` is set in the agent shell, so the API key pays at API prices, not the claude.ai Max sign-in.
Earlier decisions (still in force):
- Eval harness: runs start from `04c131a` in a clone that holds only that history. Every arm gets the same Ply-free `AGENTS.md`. Full list in `docs/specs/eval-agent-context.md`, "Pilot harness decisions".
- `eval/selftest.sh` must show every grader failing on a known-wrong final state before any paid run.
- v0.3 order: scan measurement, PR report Action, scoped ack, drift severity ADR, stdio MCP. MCP waits for the eval pilot.
- Binding authority is declared in frontmatter, never inferred from a path (ADR-002 decision 6).
Pointers:
- Branch `claude/eval-pilot-prep-4240ca`, not pushed. `origin/main` at `9c6d6f4`.
- Eval: `eval/README.md` (pre-flight, cost, commands, permissions), `docs/specs/eval-agent-context.md` (design and decisions).
- `eval/selftest.sh` passed 62 of 62 on 2026-12-09, and `scripts/check.sh` passed.
- Other sessions own the PR report Action (`action.yml`, `.github/workflows/`), v0.2.x language adapters, and v0.4 (`ply lsp`, `ply ui`).
