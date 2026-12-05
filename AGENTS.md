# Agent Instructions (Stratum Dogfooding)

This repository dogfoods **Stratum** to manage its own invariants, ADRs, and specs.

- Before modifying code in `crates/`, run:
  ```bash
  cargo run -q -p stratum-cli -- context --for <target-files>
  ```
- Do **not** weaken or edit `kind: invariant` or `kind: contract` docs under `docs/invariants/` without explicit human approval.
- Before finishing any change, run:
  ```bash
  cargo run -q -p stratum-cli -- check
  cargo test
  ```
- If you intentionally changed an anchored symbol and confirmed the doc still holds, update `.stratum/anchors.lock` with `cargo run -q -p stratum-cli -- ack`.
