#!/bin/sh
# Usage: build-ply.sh [task-id]
#
# Builds the `ply` binary at the task's pinned commit once and prints its path.
# The hooks and the graders use this binary, so the version of Ply under test never depends on
# what an agent changed in its own checkout. It names the binary and not its package, because the
# package was `ply-docs` until 2026-12-16, and the pins are older.
set -eu
evaldir=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$evaldir/.." && pwd)
. "$evaldir/config.sh"

pin=$(git -C "$repo" rev-parse --verify "$(sh "$evaldir/lib/pin.sh" "${1:-}")^{commit}")
src="$EVAL_WORK/pin-$pin/src"
target="$EVAL_WORK/pin-$pin/target"
bin="$target/release/ply"
if [ -x "$bin" ] && [ "$(git -C "$src" rev-parse HEAD 2>/dev/null)" = "$pin" ]; then
  echo "$bin"
  exit 0
fi

mkdir -p "$EVAL_WORK/pin-$pin"
rm -rf "$src"
git init -q "$src"
git -C "$src" fetch -q "$repo" "$pin"
git -C "$src" checkout -q FETCH_HEAD
(cd "$src" && CARGO_TARGET_DIR="$target" cargo build -q --release --locked --bin ply) >&2
echo "$bin"
