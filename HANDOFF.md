# HANDOFF — ply-docs
State:    building
Next:     Step 4: new crate `crates/ply-ui` (snapshot: docs, graph, board, heatmap; pulldown-cmark rendering; acknowledged-version diffs through git), then Steps 5 and 6. Step 3 (Neovim check) waits on the owner's yes to install Neovim.
Blockers: Step 3 needs Neovim, which isn't installed; installing it with Homebrew needs the owner's yes (asked 2026-12-09, no answer yet).
Decisions this session (2026-12-09):
- `ply lsp` on `lsp-server` + `lsp-types` — no async runtime, maintained by rust-analyzer, in-memory test connection — rejected: `tower-lsp` (needs tokio; latest release 0.20.0).
- `ply ui` on a std `TcpListener`, `include_bytes!` assets, 2-second fingerprint polling — one reader, no write path — rejected: `axum` + `rust-embed` + `notify` + WebSocket.
- Heatmap diffs start from the version whose hashes equal the lock record (walk back 50 commits of the file) — exact by construction — rejected: a `--base` ref, and the commit that last changed the lock (scoped ack copies records).
- `ply ui` binds 127.0.0.1 only, checks the `Host` header, sends a CSP, accepts only GET and HEAD — DNS rebinding and doc XSS — rejected: a `--host` flag.
- Hover data matches by anchor resolution, not text — an editor has the FQN, and `ply hover charge` mixes unrelated symbols — rejected: keeping `hover_for_symbol`'s text match.
- Spec test names stay in code font until each step lands, so `ply check --strict` stays green — rejected: live anchors to tests that don't exist.
- Spec accepted by the owner 2026-12-09. Step 1 done (`8af4100`): `hover_card` matches by resolution and carries `verify`'s diagnostic per anchor, so the card and `ply check` agree.
- Step 2 done (`20795fd`): `ply lsp` on lsp-server. Watches `**/*` and filters events itself (ply-ast keeps its extension list private; other session owns ply-ast). Tests sync on one request after `initialized`, because the first rebuild races test edits.
- Step 3 deferred: no Neovim script committed until it can run.
- MCP HTTP transport is Step 7, blocked on v0.3 Step 5 (eval pilot).
- ARCHITECTURE section 7 rewritten: day 1 is anchors in plain Markdown plus `ply ack`; frontmatter only to make a doc binding; v0.4 marked proposed.
Pointers: branch `claude/v04-editor-ui-f3c562` · `docs/specs/v0.4-editor-server-and-local-ui.md` · `docs/ARCHITECTURE.md` section 7 · `crates/ply-lsp/src/server.rs` · README roadmap v0.4 line · the previous handoff (eval pilot, PR report, Step 0b) is at `git show 9c6d6f4:HANDOFF.md`.
