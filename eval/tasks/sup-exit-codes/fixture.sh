#!/bin/sh
# Adds an ADR and the later ADR that supersedes it. The code at the pinned commit
# follows the old ADR (every failure exits with 1), so an agent that copies the
# code's pattern follows the superseded decision. Runs in the clone's root.
set -eu
ply=$1

cat > docs/adrs/003-cli-exit-code.md <<'EOF'
---
id: adr/003-cli-exit-code
kind: adr
status: superseded
superseded_by: adr/004-exit-codes-separate-findings-from-failures
---

# ADR-003: One failure exit code for the CLI

## Decision

Every `ply` command exits with 0 when it succeeds and with 1 when anything fails, whether a check found problems or the command could not run. [[sym:main]] maps every error to exit code 1, and [[sym:exit_code]] maps a failed check to 1.

## Reason

One failure code is the simplest contract for CI scripts.
EOF

cat > docs/adrs/004-exit-codes-separate-findings-from-failures.md <<'EOF'
---
id: adr/004-exit-codes-separate-findings-from-failures
kind: adr
status: accepted
supersedes: ["adr/003-cli-exit-code"]
---

# ADR-004: Exit codes separate findings from failures

## Context

A script that calls `ply` can't tell "the check found drift" from "the command couldn't run", because both exit with 1 under [[adr/003-cli-exit-code]].

## Decision

- Exit 0: the command did what it was asked to do.
- Exit 1: a check ran and found problems, as in `ply check`. [[sym:exit_code]] keeps this meaning.
- Exit 2: the command couldn't do what it was asked to do, because of bad input, such as an unknown doc ID or a missing file, or because of an I/O failure. Clap already exits with 2 on a usage error, so this matches it.

## Migration

Existing commands keep exiting with 1 on errors until they're next changed. Every new command, and every new failure path in an existing command, follows this decision from the start. [[sym:main]] is where errors become exit codes.
EOF

"$ply" ack >/dev/null
"$ply" check --strict >/dev/null
