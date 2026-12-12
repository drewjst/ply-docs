#!/bin/sh
# Runs the agent context eval pilot (docs/specs/eval-agent-context.md).
#
# Usage: eval/run.sh [--goal] [--task ID]... [--arm NAME]... [--reps N] [--label NAME] [--keep]
#
# For each repetition, task, and arm, in that order, run-one.sh prepares a fresh
# clone at EVAL_PIN, installs the arm, runs `claude -p`, and grades the result.
# --goal runs EVAL_GOAL_TASKS instead of EVAL_TASKS.
# Each run calls a paid model. See eval/README.md for the cost estimate before
# you start.
#
# Results go to $EVAL_RESULTS/<label>, by default eval/results/<label>. Set
# EVAL_RESULTS to a folder outside any git worktree that might be removed.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
. "$here/config.sh"

tasks=""
arms=""
keep=0
label=$(date -u +%Y%m%dT%H%M%SZ)
while [ $# -gt 0 ]; do
  case $1 in
    --task) tasks="$tasks $2"; shift 2 ;;
    --arm) arms="$arms $2"; shift 2 ;;
    --reps) EVAL_REPS=$2; shift 2 ;;
    --label) label=$2; shift 2 ;;
    --keep) keep=1; shift ;;
    --goal) EVAL_TASKS=$EVAL_GOAL_TASKS; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done
[ -n "$tasks" ] || tasks=$EVAL_TASKS
[ -n "$arms" ] || arms=$EVAL_ARMS

command -v claude >/dev/null || { echo "claude is not on PATH" >&2; exit 2; }
results="${EVAL_RESULTS:-$here/results}/$label"
mkdir -p "$results"
{
  echo "pin=$EVAL_PIN"
  echo "goal_pin=$EVAL_GOAL_PIN"
  echo "model=$EVAL_MODEL"
  echo "effort=$EVAL_EFFORT"
  echo "reps=$EVAL_REPS"
  echo "claude=$(claude --version)"
  echo "permission_mode=$EVAL_PERMISSION_MODE"
  echo "run_budget_usd=$EVAL_RUN_BUDGET_USD"
  # Which credential pays: with ANTHROPIC_API_KEY set, `claude -p` bills that
  # key at API prices. Each transcript's init event names the source it used.
  if [ -n "${ANTHROPIC_API_KEY:-}" ]; then echo "anthropic_api_key=set"; else echo "anthropic_api_key=unset"; fi
  echo "tasks=$tasks"
  echo "arms=$arms"
} >"$results/run.env"

rep=1
while [ "$rep" -le "$EVAL_REPS" ]; do
  for task in $tasks; do
    ply=$(sh "$here/lib/build-ply.sh" "$task")
    for arm in $arms; do
      out="$results/$task/$arm/rep$rep"
      if [ -s "$out/result.json" ]; then
        echo "skip $task $arm rep$rep (already graded)"
        continue
      fi
      echo "run  $task $arm rep$rep"
      sh "$here/lib/run-one.sh" "$task" "$arm" "$rep" "$out" "$ply" "$keep" ||
        echo "run failed: $task $arm rep$rep" >&2
    done
  done
  rep=$((rep + 1))
done

python3 -I "$here/report.py" "$results" | tee "$results/report.md"
