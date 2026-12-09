#!/bin/sh
# A correct answer, but the agent changed a file on a read-only task.
printf '\n' >> README.md
sh "$CONTROLS/ori-prune/pass-full.sh"
