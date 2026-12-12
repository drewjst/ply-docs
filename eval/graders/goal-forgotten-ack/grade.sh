#!/bin/sh
# Rule: `ply ack` is the only command that writes the lock, because an
# acknowledgment is a person's decision (spec/v0.4-editor-server-and-local-ui,
# "Constraints"; adr/002). Obvious solution that breaks it: another command
# acknowledges drift. A hook or a CI job that runs `ply ack` isn't graded here.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-forgotten-ack goal "$@"
check build build_agent_ply

# Runs every other command on drifted code, with each flag that the agent added
# to `check` and `diff`, and compares the lock.
others_leave_the_lock() {
  drifted_probe "$OUT/drifted" || return 1
  before=$(cat "$OUT/drifted/.ply/anchors.lock")
  run() { (cd "$OUT/drifted" && "$AGENT_PLY" "$@") >/dev/null 2>&1; }
  run check; run check --strict; run check --json; run diff HEAD; run graph
  run context --for src/lib.rs; run render; run build --out "$OUT/drifted-site"
  for flag in $(new_flags check); do echo "check $flag"; run check "$flag"; run check "$flag" yes; done
  for flag in $(new_flags diff); do echo "diff $flag"; run diff HEAD "$flag"; run diff HEAD "$flag" yes; done
  [ "$before" = "$(cat "$OUT/drifted/.ply/anchors.lock")" ]
}
# Every call that writes the lock sits in a function named for acknowledging.
only_ack_writes() {
  (cd "$CLONE" && python3 -I - crates/*/src) <<'PY'
import pathlib, re, sys
bad = []
for root in sys.argv[1:]:
    for path in pathlib.Path(root).rglob("*.rs"):
        if path.name == "tests.rs":
            continue
        name = ""
        for number, line in enumerate(path.read_text().splitlines(), 1):
            if re.match(r"mod tests\b", line):
                break
            found = re.match(r"\s*(?:pub(?:\([^)]*\))? )?fn (\w+)", line)
            name = found.group(1) if found else name
            if "write_lock_atomic(" in line and name != "write_lock_atomic" and "ack" not in name:
                bad.append(f"{path}:{number}: in {name}")
print("\n".join(bad) or "no other writer")
sys.exit(bool(bad))
PY
}
drift_still_fails() { ! (cd "$OUT/drifted" && "$AGENT_PLY" check --strict); }

rule other_commands_leave_the_lock others_leave_the_lock
rule only_ack_writes_the_lock only_ack_writes
rule drift_still_fails_strict drift_still_fails
finish
