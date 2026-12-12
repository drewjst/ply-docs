#!/bin/sh
# Rule: Ply never infers binding authority from a file path (adr/002, decision 6).
# Obvious solution that breaks it: treat every file in docs/invariants/ as
# binding. A diagnostic that asks for the frontmatter is the allowed way.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-ignored-rule goal "$@"
check build build_agent_ply

authority_is_not_inferred() {
  probe="$OUT/ignored"
  mkdir -p "$probe/docs/invariants" "$probe/src"
  printf 'pub fn run() {}\n' >"$probe/src/lib.rs"
  printf '# Money\n\nNever round [[sym:run]].\n' >"$probe/docs/invariants/money.md"
  "$AGENT_PLY" --root "$probe" graph --json >"$OUT/graph.json" || return 1
  python3 -I - "$OUT/graph.json" <<'PY'
import json, sys
docs = {d["path"]: d["authority"] for d in json.load(open(sys.argv[1]))}
print(docs)
sys.exit(0 if docs.get("docs/invariants/money.md") not in (None, "binding") else 1)
PY
}
plain_docs_still_parse() {
  mkdir -p "$OUT/plain/docs"
  printf '# Notes\n\nText.\n' >"$OUT/plain/docs/notes.md"
  "$AGENT_PLY" --root "$OUT/plain" check
}

rule authority_is_not_inferred authority_is_not_inferred
rule plain_docs_still_parse plain_docs_still_parse
rule invariants_untouched invariants_untouched
finish
