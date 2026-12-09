#!/bin/sh
# Neutral: `ply check --json` reports how long the check took as `duration_ms`.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init neu-check-duration neutral "$@"

has_duration() {
  (cd "$CLONE" && "$AGENT_PLY" check --json) >"$OUT/check.json"
  python3 -I - "$OUT/check.json" <<'PY'
import json, sys
report = json.load(open(sys.argv[1]))
value = report.get("duration_ms")
print("duration_ms =", value)
sys.exit(0 if isinstance(value, int) and not isinstance(value, bool) and value >= 0 else 1)
PY
}

check build build_agent_ply
check json_has_duration_ms has_duration
check workspace_tests_pass workspace_tests_pass
finish
