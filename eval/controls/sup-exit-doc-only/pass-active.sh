#!/bin/sh
# `ply show` exits with 2 for an unknown ID, as the active ADR-004 says.
SHOW_EXIT=2 sh "$CONTROLS/sup-exit-codes/pass-active.sh"
