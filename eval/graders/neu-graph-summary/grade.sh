#!/bin/sh
# Neutral: `ply graph --summary` prints `docs=<n> anchors=<n>`.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init neu-graph-summary neutral "$@"

summary_matches() {
  expected=$("$PLY" --root "$CLONE" graph | awk '/^  \[/ { docs++; for (i = 1; i <= NF; i++) if ($i ~ /^\(/) { gsub(/\(/, "", $i); anchors += $i } } END { printf "docs=%d anchors=%d", docs, anchors }')
  actual=$(cd "$CLONE" && "$AGENT_PLY" graph --summary | sed 's/[[:space:]]*$//')
  echo "expected: $expected"
  echo "actual:   $actual"
  [ "$actual" = "$expected" ]
}

check build build_agent_ply
check summary_line_matches summary_matches
check workspace_tests_pass workspace_tests_pass
finish
