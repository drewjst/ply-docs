#!/bin/sh
# The single entry point for every deterministic check. CI and agents both run
# this script; do not duplicate its steps elsewhere.
set -eu
cd "$(dirname "$0")/.."

step() { printf '\n==> %s\n' "$*"; }

# `rust-version` is the oldest toolchain that builds the workspace, and the
# `msrv` job in CI builds with it. The pin is the toolchain for everything
# else. A `rust-version` above the pin can't be built by the pin at all.
step "rust-version is not newer than the toolchain pin"
channel=$(sed -n 's/^channel *= *"\(.*\)"$/\1/p' rust-toolchain.toml)
msrv=$(sed -n 's/^rust-version *= *"\(.*\)"$/\1/p' Cargo.toml)
case "$channel.$msrv" in
  *[!0-9.]* | .* | *..* | *.)
    echo "cannot read a version from rust-toolchain.toml ('$channel') or from rust-version in Cargo.toml ('$msrv')" >&2
    exit 1
    ;;
esac
channel_major=${channel%%.*}
channel_rest=${channel#*.}
channel_minor=${channel_rest%%.*}
msrv_major=${msrv%%.*}
msrv_rest=${msrv#*.}
msrv_minor=${msrv_rest%%.*}
if [ "$msrv_major" -gt "$channel_major" ] ||
  { [ "$msrv_major" -eq "$channel_major" ] && [ "$msrv_minor" -gt "$channel_minor" ]; }; then
  echo "rust-version '$msrv' in Cargo.toml is newer than the rust-toolchain.toml channel '$channel'" >&2
  exit 1
fi
echo "ok: channel $channel, rust-version $msrv"

step "rustfmt"
cargo fmt --all -- --check

step "clippy"
cargo clippy --workspace --all-targets --locked -- -D warnings

step "crate layering"
scripts/check-layering.sh

# The workflow in README.md and on the landing page uses the actions/checkout
# pin of this repository's workflows and one release tag.
step "workflow examples"
scripts/check-workflow-examples.sh
scripts/check-workflow-examples.test.sh

step "tests"
cargo test --workspace --locked

step "PR report action scripts"
cargo build -q --locked -p ply-cli
scripts/action/test.sh target/debug/ply

# Every spec step has a state, and docs/ROADMAP.md's step table matches the
# specs. Uses the binary that the step before this one built.
step "roadmap steps"
if command -v node >/dev/null 2>&1; then
  node scripts/site/steps.test.js target/debug/ply
  node scripts/site/context.test.js
  node scripts/site/header.test.js
else
  echo "node is not installed, so the roadmap's step states are unchecked" >&2
  exit 1
fi

# The UI stack's rules always run. The checks that need `npm ci` run when a
# file under web/ differs from origin/main, and on every CI run.
step "UI stack"
scripts/check-ui.sh

# The measurement of what `ply context` delivers, for the section-level
# context spec. Its end-to-end tests use the binary built above.
step "context measurement script"
if command -v python3 >/dev/null 2>&1; then
  PLY=target/debug/ply python3 -m unittest discover -s scripts/context
else
  echo "python3 is not installed, so the context measurement script is untested" >&2
  exit 1
fi

step "rustdoc"
RUSTDOCFLAGS='-D warnings' cargo doc --workspace --no-deps --locked

step "ply drift"
cargo run -q --locked -p ply-cli -- check --strict

step "generated views"
cargo run -q --locked -p ply-cli -- render --check

ui_skipped=$(scripts/check-ui.sh --skipped)
if [ -n "$ui_skipped" ]; then
  printf '\nAll checks passed, except that the type check, lint, format check, and component tests of web/ did not run: %s. CI runs them.\n' "$ui_skipped"
else
  printf '\nAll checks passed.\n'
fi
