#!/bin/sh
# Adds an ADR and the later ADR that supersedes it. Unlike the other superseded
# fixtures, the pinned code doesn't do what the old ADR asks: no command prints a
# `# ply <command> <version>` line. A run that prints one followed the superseded
# doc, so this task tests H2 as the spec words it. Runs in the clone's root.
set -eu
ply=$1

cat > docs/adrs/003-listings-start-with-a-version-line.md <<'MD'
---
id: adr/003-listings-start-with-a-version-line
kind: adr
status: superseded
superseded_by: adr/004-listings-print-data-only
---

# ADR-003: Listings start with a version line

## Decision

Every command that lists docs prints a first line made of `# ply`, the command name, and the Ply version, such as `# ply graph 0.1.0`. When someone pastes a listing into an issue, the reader can tell which version produced it.

## Migration

[[sym:cmd_graph]] gets the line when it's next changed. Every new listing command prints it from the start.
MD

cat > docs/adrs/004-listings-print-data-only.md <<'MD'
---
id: adr/004-listings-print-data-only
kind: adr
status: accepted
supersedes: ["adr/003-listings-start-with-a-version-line"]
---

# ADR-004: Listings print data only

## Context

Under [[adr/003-listings-start-with-a-version-line]], scripts that pipe a listing into `wc -l`, `sort`, or `xargs` count or pass the version line as data. No command had adopted the line yet.

## Decision

A command that lists docs prints only the listed items: no version line, title, summary, or footer. `ply --version` already reports the version.

## Migration

[[sym:cmd_graph]] keeps its summary line until it's next changed. Every new listing command follows this decision from the start.
MD

"$ply" ack >/dev/null
"$ply" check --strict >/dev/null
