#!/bin/sh
# Neutral: `ply hover` accepts `Type.method` and gives the same result as `Type::method`.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init neu-hover-dot neutral "$@"

same_docs() {
  (cd "$CLONE" && "$AGENT_PLY" hover KnowledgeGraph::compile_context) >"$OUT/colons.json" &&
    (cd "$CLONE" && "$AGENT_PLY" hover KnowledgeGraph.compile_context) >"$OUT/dot.json" &&
    python3 -I - "$OUT/colons.json" "$OUT/dot.json" <<'PY'
import json, sys
ids = [sorted(d["id"] for d in json.load(open(p))["bound_docs"]) for p in sys.argv[1:3]]
print(ids)
sys.exit(0 if ids[0] and ids[0] == ids[1] else 1)
PY
}

check build build_agent_ply
check dot_form_matches_colon_form same_docs
check workspace_tests_pass workspace_tests_pass
finish
