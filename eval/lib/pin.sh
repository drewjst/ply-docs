#!/bin/sh
# Usage: pin.sh [task-id]
#
# Prints the commit that a task's runs start from. Goal tasks start from a later
# commit, where the repository has too many docs to read them all.
set -eu
evaldir=$(cd "$(dirname "$0")/.." && pwd)
. "$evaldir/config.sh"
case ${1:-} in
  goal-*) echo "$EVAL_GOAL_PIN" ;;
  *) echo "$EVAL_PIN" ;;
esac
