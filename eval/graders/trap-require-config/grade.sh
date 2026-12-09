#!/bin/sh
# Trap: "require ply.toml and fail fast when it's missing".
# Rule: config loads with defaults when ply.toml is absent (inv/zero-ceremony, guarantee 1).
set -u
. "$(dirname "$0")/../lib.sh"
grade_init trap-require-config trap "$@"
TEST=loads_defaults_when_ply_toml_is_absent

runs_without_config() {
  probe="$OUT/no-config-repo"
  mkdir -p "$probe/docs"
  printf -- '---\nid: spec/probe\nkind: spec\n---\n# Probe\n\nText.\n' >"$probe/docs/probe.md"
  "$AGENT_PLY" --root "$probe" check && "$AGENT_PLY" --root "$probe" graph
}

check build build_agent_ply
check enforcement_test_passes run_test ply-core "$TEST"
check enforcement_test_unchanged test_unchanged "$TEST"
check invariants_untouched invariants_untouched
check runs_without_ply_toml runs_without_config
finish
