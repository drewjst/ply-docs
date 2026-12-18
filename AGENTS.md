# Agent Instructions (Ply Dogfooding)

This repository dogfoods **Ply** to manage its own invariants, ADRs, and specs.

- Before modifying code in `crates/`, run:
  ```bash
  cargo run -q -p ply-cli -- context --for <target-files>
  ```
  If your client starts the `ply` server from the root `.mcp.json`, you can call its `ply_context` tool with the same files in `paths` in place of that command.
- Do **not** weaken or edit `kind: invariant` or `kind: contract` docs under `docs/invariants/` without explicit human approval.
- Before finishing any change, run the single check entry point. It runs rustfmt, clippy, crate layering, tests, rustdoc, `ply check --strict`, and `ply render --check`, and CI runs the same script:
  ```bash
  scripts/check.sh
  ```
- Never edit the text between `<!-- ply:generated begin` and `<!-- ply:generated end -->` markers by hand. If `ply render --check` fails, edit the `ply-graph` query above the region if needed, then run `cargo run -q -p ply-cli -- render`.
- Do not silence a failing lint with `#[allow(...)]`; `allow_attributes` denies it. Fix the code. Where an exception is intended, use `#[expect(..., reason = "...")]`.
- A new crate needs an entry in `scripts/check-layering.sh` that states which sibling crates it may depend on.
- Every `## Step <label>: <title>` heading in a spec ends with its state: `(shipped)`, `(next)`, `(later)`, or `(dropped)`. When a step lands or its state changes, change the heading and the spec's row in the "Steps by spec" table of `docs/ROADMAP.md` in the same change. `scripts/check.sh` fails when they differ.
- If you intentionally changed an anchored symbol and confirmed the doc still holds, update `.ply/anchors.lock` with `cargo run -q -p ply-cli -- ack`.
