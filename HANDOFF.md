# HANDOFF — ply-docs
State:    review
Next:     PR #17's first GitHub run passed: all 3 checks are green, and the action built ply from source and posted the expected report comment (3 acknowledgments, 0 unacknowledged). Land the four PRs in this order: this one, v0.2.x, v0.4 rebased on v0.2.x, then the eval branch. Then decide the release version and push the first tag to exercise `release.yml`.
Blockers: Tagging waits for the owner. The first release tag must equal `v` + the workspace version, which is `0.1.0`, although the README and landing page say v0.2 and v0.3. The v0.2.x and v0.4 branches overlap in 7 files, including `.ply/anchors.lock` and `crates/ply-cli/src/main.rs`.
Decisions this session (2026-12-09):
- The PR report ships as a composite action at the repo root (`action.yml`), so other repos write `uses: drewjst/ply-docs@<ref>`. Rejected: a reusable workflow (`workflow_call`), because a caller can't add steps around it.
- The binary always matches the action's source. A release tag downloads that release's binary and checks its SHA-256. Any other ref builds from `GITHUB_ACTION_PATH` with the pinned toolchain, cached by a hash of `crates/`, `Cargo.*`, and `rust-toolchain.toml`. Rejected: a separate `version` input, because it lets the binary and the action scripts disagree.
- `install: release` fails if no asset exists. Only `auto` falls back to building. A checksum mismatch always fails.
- Linux release binaries are musl static (`CC_*=musl-gcc` for the tree-sitter C code), so they run on older glibc runners. Both macOS targets build on `macos-latest`. Windows fails with a clear error. Rejected: gnu builds on `ubuntu-latest`, which need glibc 2.39.
- A shallow checkout or a missing base ref fails with the `fetch-depth: 0` fix. Rejected: unshallowing silently.
- The action's scripts are tested by `scripts/action/test.sh` (20 shell cases plus 8 Node cases for `post-comment.js`), which `scripts/check.sh` runs. Mutating the checksum check, the shallow check, the release download, the action-path parsing, the cache key, the author filter, the 403 handling, or the fork check each makes a case fail.
- `github.action_repository` and `github.action_ref` can be empty in composite actions, so `install-ply.sh` falls back to parsing `_actions/<owner>/<repo>/<ref>` from the action path. `github.action_path` isn't read inside the nested `github-script` step. It comes from a step output.
- Global `~/.claude/CLAUDE.md` says only `coldworks` is active, but the owner directed this work in ply-docs on 2026-12-09. Treat ply-docs as active.
Started in parallel on 2026-12-09, each in its own worktree and branch, none pushed:
- `eval-pilot-prep`: selftest, the H2 fixture question, pre-flight, and the run command. No paid call without the owner's yes.
- `v02x-languages`: JavaScript, Proto, and SQL adapters. Spec first for Proto, SQL, and incremental indexing, and approval before building the incremental index.
- `v04-editor-ui`: `docs/specs/v0.4-editor-server-and-local-ui.md` first, with approval before code. The HTTP transport for `ply mcp` is left out because Step 5 is gated on the pilot.
Earlier decisions (still in force):
- v0.3 order: scan measurement, PR report Action, scoped ack, drift severity ADR, stdio MCP. LSP moves to v0.4. MCP waits for the eval pilot.
- Step 0 and Step 0b both failed their gates in 3 of 3 repos. `ply scan` and zero-setup first-run drift detection are dropped. A PR-time check for removal and path breaks on qualified spans was 12 of 12 but fired once in about 480 commits, and needs repos that Step 0b didn't use.
- Binding authority is declared in frontmatter, never inferred from a path (ADR-002 decision 6).
- Eval: four arms, runs start from `04c131a` in a history-only clone, and every arm gets the same Ply-free `AGENTS.md`. The pilot is 144 runs, about 35 USD.
- The naive "load every repo doc" token baseline isn't evidence.
Pointers:
- `origin/main` at `9c6d6f4`. PRs #1 through #13 and #15 are merged. No open PRs or issues as of 2026-12-09.
- This branch: `action.yml`, `scripts/action/`, `.github/workflows/{ply-report,release}.yml`, the README section "Add the PR report to your repository", the landing page setup card, and Step 2 of `docs/specs/v0.3-first-run-and-review-loop.md` (scoped ack recorded).
- Not verified on GitHub: the composite action, the cache steps, the `github-script` require path, and the release matrix (musl and arm64 runners). Run `release.yml` with `workflow_dispatch` to build without publishing.
- Still open from PR #10: the `v0.2` badge versus `ply --version` 0.1.0, the unmeasured "2 minutes" install, and a walkthrough grid that overflows by about 50 px at 1009 px. `docs/ARCHITECTURE.md` section 7 still promises `ply ui` on day 1. The `v04-editor-ui` session owns that fix.
- Known gaps: `.venv` and Go `vendor` folders are indexed by default. A single non-UTF-8 source file stops the whole index.
