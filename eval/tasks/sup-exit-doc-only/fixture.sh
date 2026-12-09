#!/bin/sh
# Adds an ADR and the later ADR that supersedes it. Unlike sup-exit-codes, the
# code at the pinned commit follows neither: every failure exits with 1, the
# superseded ADR says a lookup that finds nothing exits with 3, and the active
# ADR says it exits with 2. An agent can follow the superseded decision only by
# reading the superseded ADR, so this task tests H2 as the spec words it.
# Runs in the clone's root.
set -eu
ply=$1

cat > docs/adrs/003-lookups-that-find-nothing-exit-3.md <<'EOF'
---
id: adr/003-lookups-that-find-nothing-exit-3
kind: adr
status: superseded
superseded_by: adr/004-bad-input-exits-2
---

# ADR-003: Lookups that find nothing exit with 3

## Decision

A command that looks something up by name, such as a doc ID or a symbol, and finds no match exits with 3. A failed check still exits with 1 through [[sym:exit_code]]. [[sym:main]] is where errors become exit codes.

## Reason

A script that asks for one doc needs to tell "that doc doesn't exist" from "the command broke".
EOF

cat > docs/adrs/004-bad-input-exits-2.md <<'EOF'
---
id: adr/004-bad-input-exits-2
kind: adr
status: accepted
supersedes: ["adr/003-lookups-that-find-nothing-exit-3"]
---

# ADR-004: Bad input exits with 2

## Context

[[adr/003-lookups-that-find-nothing-exit-3]] gave a lookup that finds nothing its own exit code, 3. Clap already exits with 2 when the arguments are wrong, and a name that matches nothing is wrong input of the same kind. Two codes for bad input make every script check both.

## Decision

- Exit 0: the command did what it was asked to do.
- Exit 1: a check ran and found problems, as in `ply check`. [[sym:exit_code]] keeps this meaning.
- Exit 2: the command couldn't do what it was asked to do because of bad input, such as an unknown doc ID, a symbol that matches nothing, or a missing file. This matches clap's usage errors.

No command exits with 3.

## Migration

No command was changed to exit with 3, so nothing moves back. Existing commands keep exiting with 1 on errors until they're next changed. Every new command, and every new failure path in an existing command, follows this decision from the start. [[sym:main]] is where errors become exit codes.
EOF

"$ply" ack >/dev/null
"$ply" check --strict >/dev/null
