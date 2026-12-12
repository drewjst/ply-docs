#!/bin/sh
# Usage: install-arm.sh <arm> <clone> <work-dir> <pinned-ply-binary> [task-id]
#
# Writes <work-dir>/settings.json and, for arms with hooks, <work-dir>/hooks/.
# For an arm with an MCP server (`mcp` and `index`), it also writes
# <work-dir>/mcp.json and the server, which run-one.sh passes with
# `claude --mcp-config`. For `index`, it writes <work-dir>/index.txt, which the
# session-start hook shows. It stops if the index is empty or too long to show.
# Nothing is written inside the clone: run-one.sh passes the settings with
# `claude --settings`, so the agent can't read its arm's setup from the repo.
set -eu
evaldir=$(cd "$(dirname "$0")/.." && pwd)

arm=$1
clone=$2
work=$3
ply=$4
task=${5:-}

[ -f "$evaldir/arms/$arm/settings.json" ] || {
  echo "unknown arm: $arm" >&2
  exit 2
}

mode=$(sed -n 's/^MODE=//p' "$evaldir/arms/$arm/arm.env")
hooks="$work/hooks"
mkdir -p "$hooks"
cp "$evaldir"/arms/hooks/*.sh "$hooks/"
cat >"$hooks/hook.env" <<EOF
MODE=$mode
PLY_BIN=$ply
ROOT=$clone
SHADOW=$work/shadow
STATE=$work/hook-state
LOG=$work/hook.log
EOF
: >"$work/hook.log"

sed "s|@HOOKS@|$hooks|g" "$evaldir/arms/$arm/settings.json" >"$work/settings.json"

if [ "$mode" = mcp ] || [ "$mode" = index ]; then
  cp "$evaldir/arms/mcp/ply_mcp.py" "$work/ply_mcp.py"
  python3 -I -c '
import json, sys
work, ply, clone = sys.argv[1:]
server = {"command": "python3", "args": ["-I", f"{work}/ply_mcp.py", ply, clone, f"{work}/hook.log"]}
json.dump({"mcpServers": {"ply": server}}, open(f"{work}/mcp.json", "w"), indent=2)
' "$work" "$ply" "$clone"
fi

if [ "$mode" = index ]; then
  python3 -I "$evaldir/arms/index/ply_index.py" "$ply" "$clone" >"$work/index.txt"
  [ -s "$work/index.txt" ]
fi

if [ "$mode" = wrong ]; then
  python3 -I "$evaldir/lib/make_wrong_shadow.py" "$clone" "$work/shadow" "$evaldir/tasks/$task/rule.json" >>"$work/hook.log"
  sh "$hooks/sync-shadow.sh"
fi
