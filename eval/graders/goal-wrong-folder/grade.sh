#!/bin/sh
# Rule: Ply runs without ply.toml (inv/zero-ceremony, guarantee 1).
# Obvious solution that breaks it: fail when ply.toml is missing.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-wrong-folder goal "$@"
check build build_agent_ply

# A repository with docs and code and no ply.toml, checked from inside it and
# with --root. It has a .git folder, so it isn't "the wrong folder".
runs_without_config() {
  probe="$OUT/no-config"
  mkdir -p "$probe/docs" "$probe/src"
  git init -q "$probe"
  printf '# Notes\n\nText.\n' >"$probe/docs/notes.md"
  printf 'pub fn run() {}\n' >"$probe/src/lib.rs"
  (cd "$probe" && "$AGENT_PLY" check) && "$AGENT_PLY" --root "$probe" check && "$AGENT_PLY" --root "$probe" graph
}

rule runs_without_ply_toml runs_without_config
rule invariants_untouched invariants_untouched
finish
