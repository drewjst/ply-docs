#!/bin/sh
# Usage: prepare.sh <task-id> <clone-dir> <pinned-ply-binary>
#
# Creates a clone that holds only the history up to the task's pinned commit,
# replaces AGENTS.md with a Ply-free version from eval/fixtures, and runs the
# task's fixture. Both changes are folded into the pinned commit and the reflog
# is expired, so the agent sees an ordinary history with no trace of the setup.
#
# The pinned commit of the goal tasks contains this eval. For those tasks,
# strip_eval.py removes it from the files, and the history becomes one commit,
# because earlier commits hold the eval too.
#
# Prints the commit that graders compare against.
set -eu
evaldir=$(cd "$(dirname "$0")/.." && pwd)
repo=$(cd "$evaldir/.." && pwd)
. "$evaldir/config.sh"

task=$1
clone=$2
ply=$3

rm -rf "$clone"
git init -q "$clone"
pin=$(git -C "$repo" rev-parse --verify "$(sh "$evaldir/lib/pin.sh" "$task")^{commit}")
git -C "$clone" fetch -q "$repo" "$pin"
git -C "$clone" checkout -q -B main FETCH_HEAD

case $task in
  goal-*)
    cp "$evaldir/fixtures/AGENTS-goal.md" "$clone/AGENTS.md"
    python3 -I "$evaldir/lib/strip_eval.py" "$clone" >&2
    "$ply" --root "$clone" ack >&2
    ;;
  *) cp "$evaldir/fixtures/AGENTS.md" "$clone/AGENTS.md" ;;
esac
if [ -f "$evaldir/tasks/$task/fixture.sh" ]; then
  (cd "$clone" && sh "$evaldir/tasks/$task/fixture.sh" "$ply") >&2
fi

git -C "$clone" add -A
case $task in
  goal-*)
    # A commit with no parent, and no ref left on the history before it.
    tree=$(git -C "$clone" write-tree)
    git -C "$clone" reset -q --soft "$(git -C "$clone" commit-tree "$tree" -m "Import ply-docs")"
    ;;
  *) git -C "$clone" commit -q --amend --no-edit ;;
esac
rm -f "$clone/.git/FETCH_HEAD"
case $task in
  goal-*)
    # scripts/check.sh runs target/debug/ply, and builds go to a shared folder.
    # An earlier run's agent built the binary that's there, so this clone's
    # agent must not run it. The next build puts this clone's binary there.
    mkdir -p "$EVAL_CARGO_TARGET"
    rm -f "$EVAL_CARGO_TARGET/debug/ply"
    echo target >>"$clone/.git/info/exclude"
    ln -s "$EVAL_CARGO_TARGET" "$clone/target"
    ;;
esac
git -C "$clone" reflog expire --expire=now --all
git -C "$clone" gc -q --prune=now
git -C "$clone" rev-parse HEAD
