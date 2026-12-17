#!/bin/sh
# Runs `ply diff <base> --format markdown` for the PR report action
# (action.yml), writes the full evidence report to the job summary, and sets
# `report-path`, `summary-path`, `is-clean`, and `gate-failed` outputs.
#
# Environment (set by action.yml):
#   PLY_BASE              git ref to compare against, for example origin/main
#   PLY_WORKDIR           directory to run ply in (ply finds ply.toml from there)
#   PLY_LINK_FILES        'true' (default) to emit clickable GitHub file/line links
#   PLY_QUIET_WHEN_CLEAN  'true' or 'false' (default); validated here so typos fail loud
#   PLY_FAIL_ON           gating threshold: none (default), errors, binding, strict
#   PLY_HEAD_SHA          commit SHA for blob links (falls back to GITHUB_SHA)
#   GITHUB_SERVER_URL, GITHUB_REPOSITORY, GITHUB_RUN_ID (optional, for links)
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

fail_on=${PLY_FAIL_ON:-none}
case "$fail_on" in
  none | errors | binding | strict) ;;
  *) fail "fail-on must be 'none', 'errors', 'binding', or 'strict', got '$fail_on'." ;;
esac

link_files=${PLY_LINK_FILES:-true}
case "$link_files" in
  true | false) ;;
  *) fail "link-files must be 'true' or 'false', got '$link_files'." ;;
esac

quiet_when_clean=${PLY_QUIET_WHEN_CLEAN:-false}
case "$quiet_when_clean" in
  true | false) ;;
  *) fail "quiet-when-clean must be 'true' or 'false', got '$quiet_when_clean'." ;;
esac

cd "${PLY_WORKDIR:-.}"

git rev-parse --git-dir >/dev/null 2>&1 || fail "$(pwd) is not a git checkout. Run actions/checkout before this action."

if [ "$(git rev-parse --is-shallow-repository)" = true ]; then
  fail "The checkout is shallow, so ply cannot find the merge base with $base. Set 'fetch-depth: 0' on actions/checkout."
fi

if ! git rev-parse --verify --quiet "$base^{commit}" >/dev/null; then
  fail "Base ref '$base' is not in this checkout. Set 'fetch-depth: 0' on actions/checkout, or set the action's 'base' input to a ref that exists."
fi

# Find the Ply root the same way `ply` does so blob links stay valid in
# monorepos that set `working-directory`.
ply_link_prefix() {
  git_top=$(git rev-parse --show-toplevel)
  git_top=$(cd "$git_top" && pwd -P)
  cur=$(pwd -P)
  found=""
  dir=$cur
  while :; do
    if [ -f "$dir/ply.toml" ]; then
      found=$dir
      break
    fi
    [ "$dir" = "$git_top" ] && break
    parent=$(dirname "$dir")
    [ "$parent" = "$dir" ] && break
    dir=$parent
  done
  if [ -z "$found" ]; then
    dir=$cur
    while :; do
      if [ -f "$dir/.ply/anchors.lock" ]; then
        found=$dir
        break
      fi
      [ "$dir" = "$git_top" ] && break
      parent=$(dirname "$dir")
      [ "$parent" = "$dir" ] && break
      dir=$parent
    done
  fi
  [ -z "$found" ] && found=$git_top
  case "$found" in
    "$git_top") ;;
    "$git_top"/*) printf '%s\n' "${found#"$git_top"/}" ;;
  esac
}

link_base=""
link_prefix=""
server=${GITHUB_SERVER_URL:-}
repo=${GITHUB_REPOSITORY:-}
head_sha=${PLY_HEAD_SHA:-${GITHUB_SHA:-}}
if [ "$link_files" = true ] && [ -n "$server" ] && [ -n "$repo" ] && [ -n "$head_sha" ]; then
  link_prefix=$(ply_link_prefix)
  link_base="${server%/}/${repo}/blob/${head_sha}"
fi

summary_url=""
run_id=${GITHUB_RUN_ID:-}
if [ -n "$server" ] && [ -n "$repo" ] && [ -n "$run_id" ]; then
  summary_url="${server%/}/${repo}/actions/runs/${run_id}"
fi

tmp_dir=$(mktemp -d "${RUNNER_TEMP:?RUNNER_TEMP is required}/ply-report.XXXXXX")
report="$tmp_dir/ply-report.md"
summary="$tmp_dir/ply-summary.md"

set -- diff "$base" --format markdown --summary-out "$summary" --fail-on "$fail_on"
if [ -n "$link_base" ]; then
  set -- "$@" --link-base "$link_base"
  if [ -n "$link_prefix" ]; then
    set -- "$@" --link-prefix "$link_prefix"
  fi
fi
if [ -n "$summary_url" ]; then
  set -- "$@" --summary-url "$summary_url"
fi

gate_failed=false
rc=0
ply "$@" >"$report" || rc=$?
if [ "$rc" -ne 0 ]; then
  # Exit code 3 is reserved for `--fail-on` policy gates after both Markdown
  # files were written cleanly. Any other non-zero exit (1 runtime error, 2 CLI
  # error, 101 panic, signal) fails this step immediately.
  if [ "$rc" -eq 3 ] && [ -s "$report" ] && [ -s "$summary" ] && [ "$fail_on" != "none" ]; then
    gate_failed=true
  else
    exit "$rc"
  fi
fi

# Fail closed: only mark clean when the report explicitly starts with one of the
# two lines for a change that touched nothing documented: zero binding/reference
# changes and zero advisory drift notes. The second one says that Ply tracks none
# of the changed files. `quiet-when-clean` skips the comment for both.
first_line=$(head -n 1 "$report")
case "$first_line" in
  'Ply: **No anchored code changed**'* | 'Ply: **No tracked files changed**'*) is_clean=true ;;
  *) is_clean=false ;;
esac

cat "$summary" >>"${GITHUB_STEP_SUMMARY:?GITHUB_STEP_SUMMARY is required}"
{
  printf 'report-path=%s\n' "$report"
  printf 'summary-path=%s\n' "$summary"
  printf 'is-clean=%s\n' "$is_clean"
  printf 'gate-failed=%s\n' "$gate_failed"
} >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
cat "$report"
