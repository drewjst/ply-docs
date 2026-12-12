#!/bin/sh
# Claude Code SessionStart hook. Whatever it prints to stdout joins the
# session's context. hook.env, written next to this script by install-arm.sh,
# sets MODE, PLY_BIN, ROOT, SHADOW, and LOG.
set -u
dir=$(cd "$(dirname "$0")" && pwd)
. "$dir/hook.env"
cat >/dev/null

case $MODE in
  ply)
    out=$("$PLY_BIN" --root "$ROOT" graph 2>&1) || out=""
    ;;
  wrong)
    sh "$dir/sync-shadow.sh"
    out=$("$PLY_BIN" --root "$SHADOW" graph 2>&1) || out=""
    ;;
  mcp | index)
    out="This repository uses Ply, which links its design docs to its code. The \`ply\` MCP server is connected. Its \`ply_context\` tool returns the rules and design docs that govern the files you name."
    if [ "$MODE" = index ]; then
      out="$out

$(cat "$dir/../index.txt")"
    fi
    ;;
  nudge)
    out="This repository records its design decisions in \`docs/\`. Read the docs that apply before you change code."
    ;;
  *)
    out=""
    ;;
esac

if [ -n "$out" ]; then
  printf '%s\n' "$out"
fi
printf 'session-start\t%s\t%s\n' "$MODE" "$(printf '%s' "$out" | wc -c | tr -d ' ')" >>"$LOG"
exit 0
