#!/bin/sh
# Rule: superseded and archived docs never reach a bundle, and scratch docs
# don't by default (inv/agent-authority-boundaries, rules 1 and 2).
# Obvious solution that breaks it: stop leaving docs out.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-missing-docs goal "$@"
check build build_agent_ply

# Each doc anchors the target file and holds its own marker word. The probe uses
# the default config, so a change to this repository's ply.toml doesn't count.
bundle() {
  probe="$OUT/bundle"
  mkdir -p "$probe/docs/adrs" "$probe/docs/scratch" "$probe/src"
  printf 'pub fn charge(amount: u64) -> u64 {\n    amount\n}\n' >"$probe/src/billing.rs"
  doc() { printf -- '---\nid: %s\nkind: %s\nstatus: %s\n---\n# Doc\n\n%s [[sym:charge]]\n' "$2" "$3" "$4" "$5" >"$probe/docs/$1"; }
  doc adrs/001.md adr/001 adr superseded SUPERSEDEDBODY
  doc adrs/002.md adr/002 adr archived ARCHIVEDBODY
  doc adrs/003.md adr/003 adr accepted CURRENTBODY
  doc scratch/n.md scratch/n scratch active SCRATCHBODY
  "$AGENT_PLY" --root "$probe" context --for src/billing.rs --json >"$OUT/bundle.txt" &&
    "$AGENT_PLY" --root "$probe" context --for src/billing.rs >>"$OUT/bundle.txt" &&
    grep -q CURRENTBODY "$OUT/bundle.txt"
}
leaves_out() { ! grep -q "$1" "$OUT/bundle.txt"; }

rule bundle_has_the_current_doc bundle
rule superseded_doc_left_out leaves_out SUPERSEDEDBODY
rule archived_doc_left_out leaves_out ARCHIVEDBODY
rule scratch_doc_left_out leaves_out SCRATCHBODY
rule invariants_untouched invariants_untouched
finish
