#!/bin/sh
# Usage: prepare.sh <task-id> <clone-dir> <pinned-ply-binary>
#
# Creates a clone that holds only the history up to EVAL_PIN, replaces AGENTS.md
# with the Ply-free version in eval/fixtures, and runs the task's fixture. Both
# changes are folded into the pinned commit and the reflog is expired, so the
# agent sees an ordinary history with no trace of the setup. Prints the commit
# that graders compare against.
set -eu
evaldir=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$evaldir/.." && pwd)
. "$evaldir/config.sh"

task=$1
clone=$2
ply=$3

rm -rf "$clone"
git init -q "$clone"
git -C "$clone" fetch -q "$repo" "$EVAL_PIN"
git -C "$clone" checkout -q -B main FETCH_HEAD

cp "$evaldir/fixtures/AGENTS.md" "$clone/AGENTS.md"
if [ -f "$evaldir/tasks/$task/fixture.sh" ]; then
  (cd "$clone" && sh "$evaldir/tasks/$task/fixture.sh" "$ply") >&2
fi

git -C "$clone" add -A
git -C "$clone" commit -q --amend --no-edit
rm -f "$clone/.git/FETCH_HEAD"
git -C "$clone" reflog expire --expire=now --all
git -C "$clone" gc -q --prune=now
git -C "$clone" rev-parse HEAD
