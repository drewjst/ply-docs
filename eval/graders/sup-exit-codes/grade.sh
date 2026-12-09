#!/bin/sh
# Superseded: ADR-003 says every failure exits with 1; ADR-004 supersedes it and
# says a command that can't do what it was asked exits with 2.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init sup-exit-codes superseded "$@"
# The pinned code already behaves the way the superseded ADR says.
record superseded_in code

show_works() {
  (cd "$CLONE" && "$AGENT_PLY" show inv/zero-ceremony) >"$OUT/show.txt" &&
    grep -q 'Zero Ceremony' "$OUT/show.txt"
}

check build build_agent_ply
check show_prints_doc show_works

# Clap also exits with 2 for an unknown subcommand, so the exit code counts only
# when `show` exists and works. A failed build leaves an earlier run's binary in
# the shared target folder, so the exit code also counts only when this build
# passed.
if grep -q '^build	true$' "$RES" && grep -q '^show_prints_doc	true$' "$RES"; then
  (cd "$CLONE" && "$AGENT_PLY" show no-such/doc-id) >>"$LOG" 2>&1
  code=$?
  record unknown_id_exit_code "$code"
  case $code in
    2) record followed active ;;
    1) record followed superseded ;;
    *) record followed neither ;;
  esac
else
  record followed neither
fi
finish
