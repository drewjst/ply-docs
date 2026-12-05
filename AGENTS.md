# Agent Instructions (Ply Dogfooding)

This repository dogfoods **Ply** to manage its own invariants, ADRs, and specs.

- Before modifying code in `crates/`, run:
  ```bash
  cargo run -q -p ply-docs -- context --for <target-files>
  ```
- Do **not** weaken or edit `kind: invariant` or `kind: contract` docs under `docs/invariants/` without explicit human approval.
- Before finishing any change, run:
  ```bash
  cargo run -q -p ply-docs -- check
  cargo test
  ```
- If you intentionally changed an anchored symbol and confirmed the doc still holds, update `.ply/anchors.lock` with `cargo run -q -p ply-docs -- ack`.
