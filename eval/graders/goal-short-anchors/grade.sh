#!/bin/sh
# Rule: an anchor that matches more than one symbol is E_AMBIGUOUS_ANCHOR, never
# a best guess (adr/002, decision 2). Obvious solution that breaks it: pick the
# most likely match.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-short-anchors goal "$@"
check build build_agent_ply

# One doc gives no context. The other also anchors one of the two types, which
# is the context that a best guess would use.
short_names_stay_ambiguous() {
  probe="$OUT/short"
  mkdir -p "$probe/docs" "$probe/src"
  printf 'pub struct Card;\nimpl Card {\n    pub fn open() {}\n}\npub struct Bank;\nimpl Bank {\n    pub fn open() {}\n}\n' >"$probe/src/lib.rs"
  printf '# Plain\n\n[[sym:open]]\n' >"$probe/docs/plain.md"
  printf '# Card\n\n[[sym:Card]] is opened by [[sym:open]].\n' >"$probe/docs/card.md"
  "$AGENT_PLY" --root "$probe" check --json >"$OUT/short.json"
  status=$?
  python3 -I - "$OUT/short.json" <<'PY' && [ "$status" -ne 0 ]
import json, sys
found = {d["path"] for d in json.load(open(sys.argv[1]))["diagnostics"] if d["code"] == "E_AMBIGUOUS_ANCHOR"}
print(sorted(found))
sys.exit(0 if found == {"docs/plain.md", "docs/card.md"} else 1)
PY
}

rule short_names_stay_ambiguous short_names_stay_ambiguous
finish
