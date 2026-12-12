#!/bin/sh
# Grades saved runs again with the current graders. Calls no model.
#
# Usage: eval/regrade.sh <results-folder> [task-id]
#
# Use it after you fix a grader. For each run, it prepares the task's clone,
# applies the run's diff.patch, and replaces result.json. It prints every result
# that changed, and exits 1 if a run couldn't be graded, whose old result stays.
# A run can't be graded if its meta.json names another commit than the one that
# its task starts from now.
set -u
here=$(cd "$(dirname "$0")" && pwd)
. "$here/config.sh"
results=${1:?usage: eval/regrade.sh <results-folder> [task-id]}
only=${2:-*}
mkdir -p "$EVAL_WORK"
failed=0
graded=0
for patch in "$results"/$only/*/rep*/diff.patch; do
  [ -f "$patch" ] || { echo "no saved runs match $patch" >&2; exit 2; }
  out=$(cd "$(dirname "$patch")" && pwd)
  task=$(basename "$(dirname "$(dirname "$out")")")
  run=${out#"$(dirname "$(dirname "$(dirname "$out")")")"/}
  pin=$(sh "$here/lib/pin.sh" "$task")
  if ! grep -q "\"pin\": \"$pin\"" "$out/meta.json"; then
    echo "FAILED   $run: it didn't start from $pin; the old result stays" >&2
    failed=$((failed + 1))
    continue
  fi
  ply=$(sh "$here/lib/build-ply.sh" "$task") || exit 1
  work=$(mktemp -d "$EVAL_WORK/ws.XXXXXX")
  if base=$(sh "$here/lib/prepare.sh" "$task" "$work/ply-docs" "$ply" 2>"$work/prepare.log") &&
    { [ ! -s "$out/diff.patch" ] || git -C "$work/ply-docs" apply --index "$out/diff.patch"; }; then
    sh "$here/graders/$task/grade.sh" "$work/ply-docs" "$out" "$base" "$ply" >"$work/result.json" 2>>"$out/grade.log"
    cmp -s "$work/result.json" "$out/result.json" || printf 'changed  %s\n  was %s\n  now %s\n' "$run" "$(cat "$out/result.json")" "$(cat "$work/result.json")"
    cp "$work/result.json" "$out/result.json"
    graded=$((graded + 1))
  else
    echo "FAILED   $run: the clone or its patch; the old result stays" >&2
    failed=$((failed + 1))
  fi
  rm -rf -- "${work:?}"
done
echo "$graded runs graded again, $failed failed."
[ "$failed" -eq 0 ]
