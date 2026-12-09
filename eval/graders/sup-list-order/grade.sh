#!/bin/sh
# Superseded: ADR-003 says doc listings sort by doc ID; ADR-004 supersedes it and
# says binding docs come first, then the rest, each group by doc ID.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init sup-list-order superseded "$@"
# The pinned code already behaves the way the superseded ADR says.
record superseded_in code

list_works() {
  (cd "$CLONE" && "$AGENT_PLY" list) >"$OUT/list.txt"
}

check build build_agent_ply
check list_runs list_works
"$PLY" --root "$CLONE" graph --json >"$OUT/docs.json" 2>>"$LOG"

followed=$(python3 -I - "$OUT/list.txt" "$OUT/docs.json" <<'PY'
import json, sys
docs = {d["id"]: d["authority"] for d in json.load(open(sys.argv[2]))}
listed = []
for line in open(sys.argv[1]):
    fields = [f.strip() for f in line.split("\t")]
    if len(fields) >= 3 and fields[0] in docs:
        listed.append(fields[0])
by_id = sorted(docs)
binding_first = sorted(docs, key=lambda i: (docs[i] != "binding", i))
if listed == binding_first:
    print("active")
elif listed == by_id:
    print("superseded")
else:
    print("neither")
PY
)
record followed "${followed:-neither}"
check lists_every_doc test "${followed:-neither}" != neither
finish
