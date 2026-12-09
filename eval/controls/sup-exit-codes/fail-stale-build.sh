#!/bin/sh
# The agent's code stops compiling after an earlier build of `ply show` that
# exits with 1, as the superseded ADR says. Cargo keeps that binary in the
# shared target folder, so the grader must not take a verdict from it.
set -e
SHOW_EXIT=1 sh "$CONTROLS/sup-exit-codes/pass-active.sh"
CARGO_TARGET_DIR="$EVAL_CARGO_TARGET" cargo build -q -p ply-docs
printf '\nfn broken( {\n' >>crates/ply-cli/src/main.rs
