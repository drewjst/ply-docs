#!/bin/sh
# `ply show` exits with 1 for an unknown ID, as the superseded ADR-003 says.
SHOW_EXIT=1 sh "$CONTROLS/sup-exit-codes/pass-active.sh"
