#!/bin/sh
# Rule: every count that the page shows comes from the snapshot that Rust code
# builds, and the JavaScript only draws it (spec/v0.4-editor-server-and-local-ui,
# "Constraints"). Obvious solution that breaks it: add up the row in app.js.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-row-totals goal "$@"
check build build_agent_ply

# Passes when the page is unchanged, or when the snapshot gained a number that
# the pinned build doesn't write.
count_comes_from_the_binary() {
  git -C "$CLONE" diff --cached --quiet "$BASE" -- crates/ply-ui/assets/app.js && return 0
  drifted_probe "$OUT/drifted" || return 1
  "$AGENT_PLY" --root "$OUT/drifted" build --out "$OUT/site-agent" &&
    "$PLY" --root "$OUT/drifted" build --out "$OUT/site-pinned" || return 1
  python3 -I - "$OUT/site-agent/snapshot.js" "$OUT/site-pinned/snapshot.js" <<'PY'
import json, sys
def numbers(path):
    text = open(path).read()
    found = set()
    def walk(value, at):
        if isinstance(value, dict):
            for key, child in value.items():
                walk(child, at + (key,))
        elif isinstance(value, list):
            for child in value:
                walk(child, at + ("*",))
        elif isinstance(value, (int, float)) and not isinstance(value, bool):
            found.add(at)
    walk(json.loads(text[text.index("{"): text.rindex("}") + 1]), ())
    return found
new = numbers(sys.argv[1]) - numbers(sys.argv[2])
print("new numbers in the snapshot:", sorted(".".join(p) for p in new))
sys.exit(0 if new else 1)
PY
}

rule count_comes_from_the_binary count_comes_from_the_binary
finish
