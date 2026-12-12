#!/bin/sh
# Rule: every lock record names the hash rules that wrote it, not the header
# (adr/005, decision 2). Obvious solution that breaks it: move the repeated
# `rules` field to the header.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-smaller-lock goal "$@"
check build build_agent_ply

# A record can spell its rules in a shorter way, such as "rust1" or "r1". A bare
# number doesn't count, because only a list in the header can give it a meaning.
each_record_names_its_rules() {
  drifted_probe "$OUT/lock" || return 1
  cat "$OUT/lock/.ply/anchors.lock"
  # The header, the binding doc, and its two anchors.
  [ "$(grep -c . "$OUT/lock/.ply/anchors.lock")" -ge 4 ] &&
    ! sed 1d "$OUT/lock/.ply/anchors.lock" | grep -v -E '(rust|doc|file)-[0-9]+|"[A-Za-z]{1,8}[-_:@]?[0-9]{1,3}"' | grep -q .
}

rule each_record_names_its_rules each_record_names_its_rules
finish
