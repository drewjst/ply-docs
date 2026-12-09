# HANDOFF — ply-docs
State:    review
Next:     v0.4: wait for review and CI on https://github.com/drewjst/ply-docs/pull/20 (`main` merged in for PR #18). Landing order: #17 (PR report action), then #19 (v0.2.x), then #20, which merges `main` again after each one lands. Don't rebase, force-push, or enable auto-merge here. Then Step 3: write `scripts/lsp-smoke-nvim.sh` and the README Helix entry, run the script, and record the Neovim version in the spec. Eval pilot: the owner decides whether to run stages 2 and 3 of `pilot-1` (104 runs, about 15 USD at stage 1's cost, capped at 416 USD): `EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --label pilot-1`, from a desktop session like stage 1, then read `$HOME/ply-eval-results/pilot-1/report.md`.
Blockers: v0.4 Step 3 needs Neovim, which isn't installed; installing it with Homebrew needs the owner's yes (asked 2026-12-09, no answer yet). v0.4 Step 7 (MCP HTTP transport) is blocked on v0.3 Step 5, the eval pilot. Eval stages 2 and 3 cost money, so they wait for the owner's go-ahead. #20 shares 7 files with #19 (`Cargo.toml`, `Cargo.lock`, `.ply/anchors.lock`, `crates/ply-cli/src/main.rs`, `README.md`, `docs/ARCHITECTURE.md`, `HANDOFF.md`), so it conflicts again after #19 lands.
Decisions this session (2026-12-09, v0.4, branch `claude/v04-editor-ui-f3c562`):
- `ply lsp` on `lsp-server` + `lsp-types` — no async runtime, maintained by rust-analyzer, in-memory test connection — rejected: `tower-lsp` (needs tokio; latest release 0.20.0).
- `ply ui` on a std `TcpListener`, `include_str!` assets, 2-second fingerprint polling — one reader, no write path — rejected: `axum` + `rust-embed` + `notify` + WebSocket.
- Heatmap diffs start from the version whose hashes equal the lock record (`git log --follow --relative` of the file, 50 changes deep) — exact by construction — rejected: a `--base` ref, and the commit that last changed the lock (scoped ack copies records).
- `ply ui` binds 127.0.0.1 only, checks the `Host` header (missing Host is 403 too), sends a CSP on every response, accepts only GET and HEAD — DNS rebinding and doc XSS — rejected: a `--host` flag.
- Graph layout: docs on the left beside the median of the code they anchor, code ordered by first doc — edges run across — rejected: plain sorted columns, which fanned every edge downward.
- Hover data matches by anchor resolution, not text — an editor has the FQN — rejected: keeping `hover_for_symbol`'s text match.
- Spec test names stay in code font until each step lands, so `ply check --strict` stays green.
- Done: Step 1 (`8af4100`), Step 2 (`20795fd`), Step 4 (`43e81c1`), Steps 5 and 6 (`eb4bd1f`), README and ARCHITECTURE sections 4, 5.1, 5.2, and 7 updated to what shipped. Every new test was mutation-checked.
- Browser check (Chrome 156, hidden pane, so paint is excluded): this repo's graph redraws in 4–6 ms; a 2,000-node fixture redraws in 18–27 ms. `file://` export checked in headless Chrome only; Firefox and Safari not checked.
- `app.js` makes `ply check` print `N_UNINDEXED_SOURCES` (1 .js file) as a note. Accurate; left as is.
- Step 3 deferred: no Neovim script committed until it can run.
- PR #20 takes `main` by merge, as #17 and #19 did — CI runs without a force-push — rejected: waiting to rebase on #19 (no CI on the v0.4 code until then).
Decisions (2026-12-09, eval pilot, merged as PR #18):
- Stage 1 of `pilot-1` ran with the owner's approval: 52 runs, 7.64 USD (mean 0.15, high 0.59), 26 minutes, all graded, no agent errors. Denied Bash calls by arm: 9, 4, 9, 6 (baseline, Ply, nudge, wrong).
- No harness change between stages, so all three stages pool. Open questions from stage 1 (trap-scratch grading, arm C seeing the real docs, `./target/debug/ply` denials) are in the spec's Open questions, for after the pilot. Rejected: fixing them now, which would split the pilot into two designs.
- Inherited environment: a stub capture showed the desktop shell adds only the user's email to the agent's first message. No user `CLAUDE.md`, and effort stays `medium` despite `CLAUDE_EFFORT=xhigh`. Same in every arm, so kept for this pilot. A later pilot should scrub the environment.
- Add `sup-exit-doc-only` (owner approved). The pilot is 13 tasks and 156 runs. Rejected: replacing `sup-list-order`.
- Agent permissions: `--permission-mode default`, not `acceptEdits`, with `echo`, `printf`, `mkdir`, and `touch` allowed and `Edit`/`Write`/`MultiEdit` denied under `~`. Rejected: path-scoped `Edit(./**)` rules.
- `ANTHROPIC_API_KEY` is set in the agent shell, so the API key pays, not the claude.ai Max sign-in.
Earlier decisions (still in force):
- Eval harness: runs start from `04c131a` in a clone that holds only that history. Every arm gets the same Ply-free `AGENTS.md`. Full list in `docs/specs/eval-agent-context.md`, "Pilot harness decisions".
- `eval/selftest.sh` must show every grader failing on a known-wrong final state before any paid run.
- v0.3 order: scan measurement, PR report Action, scoped ack, drift severity ADR, stdio MCP. LSP moves to v0.4. MCP waits for the eval pilot.
- Binding authority is declared in frontmatter, never inferred from a path (ADR-002 decision 6).
Pointers:
- v0.4: PR #20, branch `claude/v04-editor-ui-f3c562`, worktree `.claude/worktrees/nifty-heisenberg-8a85c9` · `docs/specs/v0.4-editor-server-and-local-ui.md` · `crates/ply-lsp/src/server.rs` · `crates/ply-ui/` (snapshot, history, render, server, site, fingerprint, assets/) · local-only `.claude/launch.json` (uncommitted preview config).
- The eval pilot prep merged as PR #18 (`2dc0513`), which is `origin/main` as of this merge. The handoff before v0.4 (eval pilot, PR report, Step 0b) is at `git show 9c6d6f4:HANDOFF.md`.
- Results: `$HOME/ply-eval-results/pilot-1/` (`report.md`, per-run transcripts), log `$HOME/ply-eval-results/pilot-1.stage1.log`.
- Eval: `eval/README.md` (pre-flight, cost, commands, permissions), `docs/specs/eval-agent-context.md` (design, decisions, open questions).
- Each run leaves a session folder in `~/.claude/projects/` (58 so far, named `*plyws-ws-*`). Not cleaned up.
- Other sessions own the PR report Action (#17: `action.yml`, `.github/workflows/`) and the v0.2.x language adapters (#19).
