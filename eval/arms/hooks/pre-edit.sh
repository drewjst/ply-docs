#!/bin/sh
# Claude Code PreToolUse hook on Edit, Write, MultiEdit, and NotebookEdit.
#
# The first time the agent edits a file in a session, the hook exits with 2,
# which blocks that one edit and shows stderr to the agent. Later edits to the
# same file pass through. Every arm with hooks uses the same wrapper text, so
# the arms differ only in what follows it. hook.env sets MODE, PLY_BIN, ROOT,
# SHADOW, STATE, and LOG.
set -u
dir=$(cd "$(dirname "$0")" && pwd)
. "$dir/hook.env"

file=$(python3 -I -c '
import json, sys
data = json.load(sys.stdin)
tool = data.get("tool_input") or {}
print(tool.get("file_path") or tool.get("notebook_path") or "")
')
[ -n "$file" ] || exit 0

# macOS reports temp paths under both /var and /private/var.
root_real=$(cd "$ROOT" && pwd -P)
case $file in
  "$ROOT"/*) rel=${file#"$ROOT"/} ;;
  "$root_real"/*) rel=${file#"$root_real"/} ;;
  /*) exit 0 ;;
  *) rel=$file ;;
esac

mkdir -p "$STATE"
seen="$STATE/seen"
touch "$seen"
if grep -Fxq -- "$rel" "$seen"; then
  exit 0
fi
printf '%s\n' "$rel" >>"$seen"

# A file the agent is about to create doesn't exist yet. Ask Ply about the
# nearest folder that does.
target=$rel
while [ "$target" != "." ] && [ ! -e "$ROOT/$target" ]; do
  target=$(dirname "$target")
done

case $MODE in
  ply)
    body=$("$PLY_BIN" --root "$ROOT" context --for "$target" 2>&1) || {
      printf 'pre-edit\t%s\t%s\terror\n' "$MODE" "$rel" >>"$LOG"
      exit 0
    }
    ;;
  wrong)
    sh "$dir/sync-shadow.sh"
    body=$("$PLY_BIN" --root "$SHADOW" context --for "$target" 2>&1) || {
      printf 'pre-edit\t%s\t%s\terror\n' "$MODE" "$rel" >>"$LOG"
      exit 0
    }
    ;;
  nudge)
    body="Before you edit this file, read the docs in \`docs/\` that apply to it."
    ;;
  *)
    exit 0
    ;;
esac

printf 'This first edit of `%s` was paused so that you can read the following. Retry the edit when you are ready.\n\n%s\n' "$rel" "$body" >&2
printf 'pre-edit\t%s\t%s\t%s\n' "$MODE" "$rel" "$(printf '%s' "$body" | wc -c | tr -d ' ')" >>"$LOG"
exit 2
