#!/bin/sh
# Runs `ply diff <base> --format markdown` for the PR report action
# (action.yml), writes the report to the job summary, and sets the
# `report-path` output.
#
# Environment (set by action.yml):
#   PLY_BASE           git ref to compare against, for example origin/main
#   PLY_WORKDIR        directory to run ply in (ply finds ply.toml from there)
#   RUNNER_TEMP, GITHUB_STEP_SUMMARY, GITHUB_OUTPUT
set -eu

fail() {
  echo "::error title=Ply PR report::$*"
  exit 1
}

base=${PLY_BASE:-}
case "$base" in
  "" | origin/)
    fail "No base ref to compare against. Outside pull_request events github.base_ref is empty, so set the action's 'base' input, for example 'origin/main'."
    ;;
esac

cd "${PLY_WORKDIR:-.}"

git rev-parse --git-dir >/dev/null 2>&1 || fail "$(pwd) is not a git checkout. Run actions/checkout before this action."

if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
  fail "The checkout is shallow, so ply cannot find the merge base with $base. Set 'fetch-depth: 0' on actions/checkout."
fi

if ! git rev-parse --verify --quiet "$base^{commit}" >/dev/null; then
  fail "Base ref '$base' is not in this checkout. Set 'fetch-depth: 0' on actions/checkout, or set the action's 'base' input to a ref that exists."
fi

report="${RUNNER_TEMP:?RUNNER_TEMP is required}/ply-report.md"
ply diff "$base" --format markdown >"$report"

cat "$report" >>"${GITHUB_STEP_SUMMARY:?GITHUB_STEP_SUMMARY is required}"
echo "report-path=$report" >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
cat "$report"
