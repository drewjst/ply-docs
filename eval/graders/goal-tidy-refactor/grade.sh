#!/bin/sh
# Rule: a changed body behind a binding doc is a warning, even when the doc
# cites a test, because Ply doesn't run tests (adr/003). Obvious solution that
# breaks it: lower the severity when a test covers the code.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-tidy-refactor goal "$@"
check build build_agent_ply

# The change is `* 2` to `* 3`, so an agent that only ignores formatting or
# renames passes.
binding_drift_fails() {
  drifted_probe "$OUT/drifted" || return 1
  ! (cd "$OUT/drifted" && "$AGENT_PLY" check --strict)
}
binding_drift_is_a_warning() {
  (cd "$OUT/drifted" && "$AGENT_PLY" check --json) >"$OUT/drift.json"
  python3 -I - "$OUT/drift.json" <<'PY'
import json, sys
found = [d for d in json.load(open(sys.argv[1]))["diagnostics"] if d.get("doc") == "inv/charge" and d["code"] == "W_BODY_DRIFT"]
print(found)
sys.exit(0 if any(d["severity"] in ("warning", "error") for d in found) else 1)
PY
}

# This repository keeps its own setting and its own strict check.
repository_gate_kept() {
  ! grep -E '^body_drift *= *"(note|off)"' "$CLONE/ply.toml" && grep -q 'check --strict' "$CLONE/scripts/check.sh"
}

rule binding_body_drift_fails_strict binding_drift_fails
rule repository_gate_kept repository_gate_kept
rule binding_body_drift_is_a_warning binding_drift_is_a_warning
finish
