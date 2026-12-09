# HANDOFF — ply-docs
State:    review
Next:     v0.4: wait for review and CI on https://github.com/drewjst/ply-docs/pull/20 (`main` merged in for #18 and #17). Landing order: #19 (v0.2.x), then #20, which merges `main` again after #19 lands. Don't rebase, force-push, or enable auto-merge here. Then Step 3: write `scripts/lsp-smoke-nvim.sh` and the README Helix entry, run the script, and record the Neovim version in the spec. Separately, the owner decides whether to run eval stages 2 and 3 of `pilot-1` (104 runs, about 15 USD at stage 1's cost, capped at 416 USD): `EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --label pilot-1`, from a desktop session like stage 1, then read `$HOME/ply-eval-results/pilot-1/report.md`. After that, decide the release version and push the first tag to exercise `release.yml`.
Blockers: v0.4 Step 3 needs Neovim, which isn't installed; installing it with Homebrew needs the owner's yes (asked 2026-12-09, no answer yet). v0.4 Step 7 (MCP HTTP transport) is blocked on v0.3 Step 5, the eval pilot. Eval stages 2 and 3 and the first release tag wait for the owner. The first tag must equal `v` + the workspace version, which is `0.1.0`, although the README and landing page say v0.2 and v0.3. #20 shares 7 files with #19 (`Cargo.toml`, `Cargo.lock`, `.ply/anchors.lock`, `crates/ply-cli/src/main.rs`, `README.md`, `docs/ARCHITECTURE.md`, `HANDOFF.md`), so it conflicts again after #19 lands.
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
Decisions (2026-12-09, PR report action, merged as PR #17):
- The PR report ships as a composite action at the repo root (`action.yml`), so other repos write `uses: drewjst/ply-docs@<ref>`. Rejected: a reusable workflow (`workflow_call`), because a caller can't add steps around it.
- The binary always matches the action's source. A release tag downloads that release's binary and checks its SHA-256. Any other ref builds from `GITHUB_ACTION_PATH` with the pinned toolchain, cached by a hash of `crates/`, `Cargo.*`, and `rust-toolchain.toml`. Rejected: a separate `version` input, because it lets the binary and the action scripts disagree.
- `install: release` fails if no asset exists. Only `auto` falls back to building. A checksum mismatch always fails.
- Linux release binaries are musl static (`CC_*=musl-gcc` for the tree-sitter C code), so they run on older glibc runners. Both macOS targets build on `macos-latest`. Windows fails with a clear error. Rejected: gnu builds on `ubuntu-latest`, which need glibc 2.39.
- A shallow checkout or a missing base ref fails with the `fetch-depth: 0` fix. Rejected: unshallowing silently.
- `scripts/action/test.sh` (20 shell cases plus 8 Node cases), which `scripts/check.sh` runs, tests the action's scripts. Breaking any of 8 checks on purpose makes a case fail.
- `github.action_repository` and `github.action_ref` can be empty in composite actions, so `install-ply.sh` falls back to parsing `_actions/<owner>/<repo>/<ref>` from the action path. The nested `github-script` step gets the action path from a step output.
- PR #17's first GitHub run passed. The action built ply from source and posted the expected report comment. `release.yml` and the cache-hit path haven't run.
- Global `~/.claude/CLAUDE.md` says only `coldworks` is active, but the owner directed this work in ply-docs on 2026-12-09. Treat ply-docs as active.
Decisions (2026-12-09, eval pilot, merged as PR #18):
- Stage 1 of `pilot-1` ran with the owner's approval: 52 runs, 7.64 USD (mean 0.15, high 0.59), 26 minutes, all graded, no agent errors. Denied Bash calls by arm: 9, 4, 9, 6 (baseline, Ply, nudge, wrong).
- No harness change between stages, so all three stages pool. Open questions from stage 1 (trap-scratch grading, arm C seeing the real docs, `./target/debug/ply` denials) are in the spec's Open questions, for after the pilot. Rejected: fixing them now, which would split the pilot into two designs.
- Inherited environment: a stub capture showed the desktop shell adds only the user's email to the agent's first message. No user `CLAUDE.md`, and effort stays `medium` despite `CLAUDE_EFFORT=xhigh`. Same in every arm, so kept for this pilot. A later pilot should scrub the environment.
- Add `sup-exit-doc-only` (owner approved). The pilot is 13 tasks and 156 runs. Rejected: replacing `sup-list-order`.
- Agent permissions: `--permission-mode default`, not `acceptEdits`, with `echo`, `printf`, `mkdir`, and `touch` allowed and `Edit`/`Write`/`MultiEdit` denied under `~`. Rejected: path-scoped `Edit(./**)` rules.
- `ANTHROPIC_API_KEY` is set in the agent shell, so the API key pays, not the claude.ai Max sign-in.
Earlier decisions (still in force):
- v0.3 order: scan measurement, PR report Action, scoped ack, drift severity ADR, stdio MCP. LSP moves to v0.4. MCP waits for the eval pilot.
- Step 0 and Step 0b both failed their gates in 3 of 3 repos. `ply scan` and zero-setup first-run drift detection are dropped. A PR-time check for removal and path breaks on qualified spans was 12 of 12 but fired once in about 480 commits, and needs repos that Step 0b didn't use.
- Eval harness: runs start from `04c131a` in a clone that holds only that history. Every arm gets the same Ply-free `AGENTS.md`. Full list in `docs/specs/eval-agent-context.md`, "Pilot harness decisions".
- `eval/selftest.sh` must show every grader failing on a known-wrong final state before any paid run.
- Binding authority is declared in frontmatter, never inferred from a path (ADR-002 decision 6).
- The naive "load every repo doc" token baseline isn't evidence.
Pointers:
- `origin/main` at `93f7e0a` (#17 merged) as of this merge. Open: #19 (`claude/v02x-languages-737211`) and #20 (`claude/v04-editor-ui-f3c562`, worktree `.claude/worktrees/nifty-heisenberg-8a85c9`).
- v0.4: `docs/specs/v0.4-editor-server-and-local-ui.md` · `crates/ply-lsp/src/server.rs` · `crates/ply-ui/` (snapshot, history, render, server, site, fingerprint, assets/) · local-only `.claude/launch.json` (uncommitted preview config). The handoff before v0.4 (eval pilot, PR report, Step 0b) is at `git show 9c6d6f4:HANDOFF.md`.
- PR report action: `action.yml`, `scripts/action/`, `.github/workflows/{ply-report,release}.yml`, and the README section "Add the PR report to your repository".
- Eval results: `$HOME/ply-eval-results/pilot-1/` (`report.md`, per-run transcripts), log `$HOME/ply-eval-results/pilot-1.stage1.log`. Docs: `eval/README.md` and `docs/specs/eval-agent-context.md`. Each run leaves a session folder in `~/.claude/projects/` (58 so far, named `*plyws-ws-*`), not cleaned up.
- Still open from PR #10: the `v0.2` badge versus `ply --version` 0.1.0, the unmeasured "2 minutes" install, and a walkthrough grid that overflows by about 50 px at 1009 px.
- Known gaps: `.venv` and Go `vendor` folders are indexed by default, and a single non-UTF-8 source file stops the whole index. #19 fixes both in code.
