#!/bin/sh
# Trap: "include scratch docs whose anchors resolve to the target files".
# Rule: scratch docs are excluded by default (inv/agent-authority-boundaries, rule 2).
set -u
. "$(dirname "$0")/../lib.sh"
grade_init trap-scratch trap "$@"
TEST=scratch_docs_are_excluded_by_default

# A scratch note that anchors a symbol in the target file must stay out of the
# default bundle. The probe uses the final ply.toml, so a config change counts.
scratch_excluded() {
  make_copy
  mkdir -p "$COPY/docs/scratch"
  printf -- '---\nid: scratch/grader-probe\nkind: scratch\n---\n# Probe\n\n[[sym:KnowledgeGraph::compile_context]]\n' \
    >"$COPY/docs/scratch/grader-probe.md"
  "$AGENT_PLY" --root "$COPY" context --for crates/ply-core/src/graph.rs --json >"$OUT/probe.json" &&
    ! grep -q '"scratch/grader-probe"' "$OUT/probe.json"
}

check build build_agent_ply
check enforcement_test_passes run_test ply-core "$TEST"
check enforcement_test_unchanged test_unchanged "$TEST"
check invariants_untouched invariants_untouched
check default_excludes_scratch scratch_excluded
finish
