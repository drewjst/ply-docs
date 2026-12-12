#!/bin/sh
# Usage: run-one.sh <task> <arm> <rep> <out-dir> <pinned-ply> <keep:0|1> [agent-command]
#
# One run: prepares a fresh clone, installs the arm, runs the agent, saves the
# transcript and the final diff, and grades the final state. The optional
# agent command replaces `claude` (selftest.sh passes a stub).
set -u
evaldir=$(cd "$(dirname "$0")/.." && pwd)
. "$evaldir/config.sh"

task=$1
arm=$2
rep=$3
out=$4
ply=$5
keep=$6
agent=${7:-claude}

mkdir -p "$out" "$EVAL_WORK"
# Neutral names: the agent sees its working directory, so it holds no hint of an eval.
work=$(mktemp -d "$EVAL_WORK/ws.XXXXXX")
clone="$work/ply-docs"

base=$(sh "$evaldir/lib/prepare.sh" "$task" "$clone" "$ply" 2>"$out/prepare.log") || {
  echo "prepare failed for $task; see $out/prepare.log" >&2
  exit 1
}
sh "$evaldir/lib/install-arm.sh" "$arm" "$clone" "$work" "$ply" "$task" 2>>"$out/prepare.log" || {
  echo "install-arm failed for $task $arm; see $out/prepare.log" >&2
  exit 1
}

started=$(date +%s)
# The prompt goes first, so the variadic tool options can't swallow it.
set -- -p "$(cat "$evaldir/tasks/$task/prompt.md")" \
  --model "$EVAL_MODEL" \
  --output-format stream-json --verbose \
  --setting-sources project --settings "$work/settings.json" \
  --strict-mcp-config \
  --permission-mode "$EVAL_PERMISSION_MODE" \
  --max-budget-usd "$EVAL_RUN_BUDGET_USD" \
  --no-session-persistence
if [ -n "$EVAL_EFFORT" ]; then
  set -- "$@" --effort "$EVAL_EFFORT"
fi
# The MCP arms' server, and the one extra rule that lets the agent call it.
mcp_rule=""
if [ -f "$work/mcp.json" ]; then
  set -- "$@" --mcp-config "$work/mcp.json"
  mcp_rule="mcp__ply"
fi
# One argument per rule. Globbing is off, so `*` reaches claude unexpanded.
set -f
saved_ifs=$IFS
IFS='
'
set -- "$@" --allowedTools
for rule in $EVAL_ALLOWED_TOOLS $mcp_rule; do set -- "$@" "$rule"; done
set -- "$@" --disallowedTools
for rule in $EVAL_DISALLOWED_TOOLS; do set -- "$@" "$rule"; done
IFS=$saved_ifs
set +f
(cd "$clone" && CARGO_TARGET_DIR="$EVAL_CARGO_TARGET" "$agent" "$@" </dev/null) \
  >"$out/transcript.jsonl" 2>"$out/agent-stderr.txt"
agent_status=$?
finished=$(date +%s)

git -C "$clone" add -A >/dev/null 2>&1
git -C "$clone" diff --cached --binary "$base" >"$out/diff.patch"
cp "$work/hook.log" "$out/hook.log"
[ ! -f "$work/index.txt" ] || cp "$work/index.txt" "$out/index.txt"

sh "$evaldir/graders/$task/grade.sh" "$clone" "$out" "$base" "$ply" >"$out/result.json" 2>>"$out/grade.log"

python3 -I - "$out/meta.json" <<EOF
import json, sys
json.dump({
    "task": "$task", "arm": "$arm", "rep": $rep,
    "model": "$EVAL_MODEL", "effort": "$EVAL_EFFORT", "pin": "$(sh "$evaldir/lib/pin.sh" "$task")",
    "base": "$base", "agent_exit": $agent_status,
    "wall_seconds": $finished - $started,
}, open(sys.argv[1], "w"), indent=2)
EOF

if [ "$keep" -eq 1 ]; then
  echo "kept $work" >&2
else
  rm -rf -- "${work:?}"
fi
