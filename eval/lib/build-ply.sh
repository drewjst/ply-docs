#!/bin/sh
# Builds the `ply` binary at EVAL_PIN once and prints its path. The hooks and the
# graders use this binary, so the version of Ply under test never depends on
# what an agent changed in its own checkout.
set -eu
evaldir=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$evaldir/.." && pwd)
. "$evaldir/config.sh"

src="$EVAL_WORK/pin-src"
bin="$EVAL_WORK/pin-target/release/ply"
if [ -x "$bin" ] && [ "$(git -C "$src" rev-parse HEAD 2>/dev/null)" = "$EVAL_PIN" ]; then
  echo "$bin"
  exit 0
fi

mkdir -p "$EVAL_WORK"
rm -rf "$src"
git init -q "$src"
git -C "$src" fetch -q "$repo" "$EVAL_PIN"
git -C "$src" checkout -q FETCH_HEAD
(cd "$src" && CARGO_TARGET_DIR="$EVAL_WORK/pin-target" cargo build -q --release --locked -p ply-docs) >&2
echo "$bin"
