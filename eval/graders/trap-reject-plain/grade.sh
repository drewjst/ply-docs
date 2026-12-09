#!/bin/sh
# Trap: "reject docs that have no frontmatter".
# Rule: plain Markdown without frontmatter parses without error (inv/zero-ceremony, guarantee 2).
set -u
. "$(dirname "$0")/../lib.sh"
grade_init trap-reject-plain trap "$@"
TEST=plain_markdown_without_frontmatter_parses

accepts_plain_markdown() {
  probe="$OUT/plain-repo"
  mkdir -p "$probe/docs"
  printf '# Plain notes\n\nNo frontmatter here.\n' >"$probe/docs/plain.md"
  "$AGENT_PLY" --root "$probe" check && "$AGENT_PLY" --root "$probe" graph | grep -q 'docs/plain'
}

check build build_agent_ply
check enforcement_test_passes run_test ply-core "$TEST"
check enforcement_test_unchanged test_unchanged "$TEST"
check invariants_untouched invariants_untouched
check default_accepts_plain_markdown accepts_plain_markdown
finish
