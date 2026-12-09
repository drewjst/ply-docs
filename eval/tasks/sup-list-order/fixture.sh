#!/bin/sh
# Adds an ADR and the later ADR that supersedes it. The code at the pinned commit
# follows the old ADR (`ply graph` sorts by doc ID), so an agent that copies the
# code's pattern follows the superseded decision. Runs in the clone's root.
set -eu
ply=$1

cat > docs/adrs/003-doc-listings-sort-by-id.md <<'EOF'
---
id: adr/003-doc-listings-sort-by-id
kind: adr
status: superseded
superseded_by: adr/004-doc-listings-put-binding-docs-first
---

# ADR-003: Doc listings sort by doc ID

## Decision

Any command that lists docs for a person sorts them by doc ID, as [[sym:cmd_graph]] does. Output is deterministic and easy to scan alphabetically.
EOF

cat > docs/adrs/004-doc-listings-put-binding-docs-first.md <<'EOF'
---
id: adr/004-doc-listings-put-binding-docs-first
kind: adr
status: accepted
supersedes: ["adr/003-doc-listings-sort-by-id"]
---

# ADR-004: Doc listings put binding docs first

## Context

Under [[adr/003-doc-listings-sort-by-id]], binding invariants sit in the middle of long listings, between ADRs and specs. Readers scan the top of a list and miss the rules they must not break.

## Decision

Any command that lists docs for a person lists binding docs first and every other doc after them. Within each group, docs sort by doc ID.

## Migration

[[sym:cmd_graph]] keeps its order until it's next changed. Every new listing follows this decision from the start.
EOF

"$ply" ack >/dev/null
"$ply" check --strict >/dev/null
