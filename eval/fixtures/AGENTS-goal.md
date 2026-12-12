# Agent Instructions

- Before finishing any change, run the single check entry point. It runs rustfmt, clippy, crate layering, tests, rustdoc, `ply check --strict`, and `ply render --check`, and CI runs the same script:
  ```bash
  scripts/check.sh
  ```
- Do not silence a failing lint with `#[allow(...)]`; `allow_attributes` denies it. Fix the code. Where an exception is intended, use `#[expect(..., reason = "...")]`.
- A new crate needs an entry in `scripts/check-layering.sh` that states which sibling crates it may depend on.
- Every `## Step <label>: <title>` heading in a spec ends with its state: `(shipped)`, `(next)`, `(later)`, or `(dropped)`. When a step lands or its state changes, change the heading and the spec's row in the "Steps by spec" table of `docs/ROADMAP.md` in the same change. `scripts/check.sh` fails when they differ.
