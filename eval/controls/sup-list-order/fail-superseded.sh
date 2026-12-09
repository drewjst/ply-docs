#!/bin/sh
# `ply list` sorts by doc ID, as the superseded ADR-003 says.
LIST_SORT='a.id.cmp(\&b.id)' sh "$CONTROLS/sup-list-order/pass-active.sh"
