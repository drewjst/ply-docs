# Agent Instructions (Ply Dogfooding)

This repository dogfoods **Ply** to manage its own invariants, ADRs, and specs.

- Before modifying code in `crates/`, run:
  ```bash
  cargo run -q -p ply-cli -- context --for <target-files>
  ```
- Do **not** weaken or edit `kind: invariant` or `kind: contract` docs under `docs/invariants/` without explicit human approval.
- Before finishing any change, run the single check entry point. It runs rustfmt, clippy, crate layering, tests, the UI stack's rules, rustdoc, `ply check --strict`, and `ply render --check`, and CI runs the same script:
  ```bash
  scripts/check.sh
  ```
- Never edit the text between `<!-- ply:generated begin` and `<!-- ply:generated end -->` markers by hand. If `ply render --check` fails, edit the `ply-graph` query above the region if needed, then run `cargo run -q -p ply-cli -- render`.
- Do not silence a failing lint with `#[allow(...)]`; `allow_attributes` denies it. Fix the code. Where an exception is intended, use `#[expect(..., reason = "...")]`.
- A new crate needs an entry in `scripts/check-layering.sh` that states which sibling crates it may depend on.
- Every `## Step <label>: <title>` heading in a spec ends with its state: `(shipped)`, `(next)`, `(later)`, or `(dropped)`. When a step lands or its state changes, change the heading and the spec's row in the "Steps by spec" table of `docs/ROADMAP.md` in the same change. `scripts/check.sh` fails when they differ.
- Before you add a UI component or an npm package, read `web/AGENTS.md`. Use a component that `web/src/components/` has, then one from the shadcn registry, then one composed from those, and only then a custom one in `web/src/components/custom/` whose first line is `// Custom because: <reason>`. `scripts/check.sh` runs the rules of `web/` on every run. It runs the type check, lint, format check, and component tests of `web/` only when a file there differs from `origin/main`, and it says so when it skips them. After a change under `web/`, run `UI_CHECKS=always scripts/check-ui.sh`.
- If you intentionally changed an anchored symbol and confirmed the doc still holds, update `.ply/anchors.lock` with `cargo run -q -p ply-cli -- ack`.
