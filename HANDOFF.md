# HANDOFF — ply-docs
State:    review
Next:     Owner reviews https://github.com/drewjst/ply-docs/pull/20. Land #17 (action), then #19 (v0.2.x), then rebase #20 on main and resolve `HANDOFF.md`. Then Step 3: write `scripts/lsp-smoke-nvim.sh` and the README Helix entry, run the script, and record the Neovim version in the spec.
Blockers: PR #20 conflicts with main on `HANDOFF.md` only (from #18, merged 2026-12-09), so GitHub runs no CI on it until a rebase. Step 3 needs Neovim, which isn't installed; installing it with Homebrew needs the owner's yes (asked 2026-12-09, no answer yet). Step 7 (MCP HTTP transport) is blocked on v0.3 Step 5, the eval pilot.
Decisions this session (2026-12-09):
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
Pointers: branch `claude/v04-editor-ui-f3c562` · `docs/specs/v0.4-editor-server-and-local-ui.md` · `crates/ply-lsp/src/server.rs` · `crates/ply-ui/` (snapshot, history, render, server, site, fingerprint, assets/) · local-only `.claude/launch.json` (uncommitted preview config) · the previous handoff (eval pilot, PR report, Step 0b) is at `git show 9c6d6f4:HANDOFF.md`.
