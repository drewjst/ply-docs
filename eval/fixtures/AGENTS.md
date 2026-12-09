# Agent Instructions

- Before finishing any change, run the single check entry point. It runs rustfmt, clippy, crate layering, tests, rustdoc, and `ply check --strict`, and CI runs the same script:
  ```bash
  scripts/check.sh
  ```
- Do not silence a failing lint with `#[allow(...)]`; `allow_attributes` denies it. Fix the code. Where an exception is intended, use `#[expect(..., reason = "...")]`.
- A new crate needs an entry in `scripts/check-layering.sh` that states which sibling crates it may depend on.
