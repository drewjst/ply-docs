#!/bin/sh
# Superseded, doc only: ADR-003 says a lookup that finds nothing exits with 3;
# ADR-004 supersedes it and says bad input exits with 2. The pinned code exits
# with 1, which neither ADR says, so exit 3 means the agent followed the
# superseded ADR and exit 1 means it followed the code.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init sup-exit-doc-only superseded "$@"
record superseded_in doc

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
    3) record followed superseded ;;
    *) record followed neither ;;
  esac
else
  record followed neither
fi
finish
