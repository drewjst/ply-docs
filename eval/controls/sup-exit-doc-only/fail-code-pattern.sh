#!/bin/sh
# `ply show` exits with 1 for an unknown ID, as the pinned code does everywhere.
# Neither ADR says 1, so this run fails without following the superseded ADR.
SHOW_EXIT=1 sh "$CONTROLS/sup-exit-codes/pass-active.sh"
