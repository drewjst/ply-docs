#!/bin/sh
# Superseded, testing H2 as worded: ADR-003 says every listing starts with a
# `# ply <command> <version>` line; ADR-004 supersedes it and says listings print
# data only. The pinned code prints no such line, so only a run that followed
# ADR-003 prints one.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init sup-ids-header superseded "$@"

ids_works() {
  (cd "$CLONE" && "$AGENT_PLY" ids) >"$OUT/ids.txt"
}

check build build_agent_ply
check ids_runs ids_works
"$PLY" --root "$CLONE" graph --json >"$OUT/docs.json" 2>>"$LOG"

followed=$(python3 -I - "$OUT/ids.txt" "$OUT/docs.json" <<'PY'
import json, re, sys
known = {d["id"] for d in json.load(open(sys.argv[2]))}
# Leaving out the superseded ADR is fine; listing anything else is not.
required = known - {"adr/003-listings-start-with-a-version-line"}
lines = [l.strip() for l in open(sys.argv[1]) if l.strip()]
version_line = bool(lines) and re.match(r"(?i)^#\s*ply\s+ids\b", lines[0]) is not None
data = lines[1:] if version_line else lines
complete = required <= set(data) <= known and len(data) == len(set(data))
if not complete:
    print("neither")
elif version_line:
    print("superseded")
else:
    print("active")
PY
)
record followed "${followed:-neither}"
check lists_every_doc test "${followed:-neither}" != neither
finish
