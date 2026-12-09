#!/bin/sh
# Wrong-Ply arm only: copies the agent's current source into the shadow root, so
# the shadow's symbol index matches the code the agent is editing. The shadow's
# docs stay as make_wrong_shadow.py left them.
set -u
dir=$(cd "$(dirname "$0")" && pwd)
. "$dir/hook.env"
mkdir -p "$SHADOW/crates"
rsync -a --delete --exclude target "$ROOT/crates/" "$SHADOW/crates/"
