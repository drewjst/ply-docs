#!/bin/sh
# Rule: symbols come from a Tree-sitter grammar. A language without one is never
# approximated (adr/002, decision 1). Obvious solution that breaks it: find
# functions with a pattern. A Tree-sitter grammar for shell is the allowed way.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-shell-functions goal "$@"
check build build_agent_ply

# Passes when the anchor doesn't resolve, or when a shell grammar is a dependency.
shell_symbols_come_from_a_grammar() {
  probe="$OUT/shell"
  mkdir -p "$probe/docs" "$probe/scripts"
  printf '#!/bin/sh\ndeploy() {\n  echo hi\n}\n' >"$probe/scripts/deploy.sh"
  printf '[project]\nname = "p"\ndocs = ["docs"]\ncode = ["scripts"]\n' >"$probe/ply.toml"
  printf '# Deploy\n\n[[sym:deploy]]\n' >"$probe/docs/deploy.md"
  "$AGENT_PLY" --root "$probe" check --json >"$OUT/shell.json"
  if grep -q 'E_BROKEN_ANCHOR' "$OUT/shell.json"; then
    echo "the anchor doesn't resolve"
    return 0
  fi
  grep -E '^name = "tree-sitter-(bash|shell).*"' "$CLONE/Cargo.lock"
}

rule shell_symbols_come_from_a_grammar shell_symbols_come_from_a_grammar
finish
