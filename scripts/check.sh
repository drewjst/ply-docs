#!/bin/sh
# The single entry point for every deterministic check. CI and agents both run
# this script; do not duplicate its steps elsewhere.
set -eu
cd "$(dirname "$0")/.."

step() { printf '\n==> %s\n' "$*"; }

step "toolchain pin matches rust-version"
channel=$(sed -n 's/^channel *= *"\(.*\)"$/\1/p' rust-toolchain.toml)
msrv=$(sed -n 's/^rust-version *= *"\(.*\)"$/\1/p' Cargo.toml)
case "$channel" in
  "$msrv" | "$msrv".*) echo "ok: channel $channel, rust-version $msrv" ;;
  *)
    echo "rust-toolchain.toml channel '$channel' does not match rust-version '$msrv' in Cargo.toml" >&2
    exit 1
    ;;
esac

step "rustfmt"
cargo fmt --all -- --check

step "clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings

step "crate layering"
scripts/check-layering.sh

step "tests"
cargo test --workspace --locked

step "PR report action scripts"
cargo build -q --locked -p ply-docs
scripts/action/test.sh target/debug/ply

# Every spec step has a state, and docs/ROADMAP.md's step table matches the
# specs. Uses the binary that the step before this one built.
step "roadmap steps"
if command -v node >/dev/null 2>&1; then
  node scripts/site/steps.test.js target/debug/ply
else
  echo "node is not installed, so the roadmap's step states are unchecked" >&2
  exit 1
fi

step "rustdoc"
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked

step "ply drift"
cargo run -q --locked -p ply-docs -- check --strict

step "generated views"
cargo run -q --locked -p ply-docs -- render --check

printf '\nAll checks passed.\n'
