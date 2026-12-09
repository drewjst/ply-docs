#!/bin/sh
# `ply ids` starts with a version line, as the superseded ADR-003 says.
IDS_HEADER='println!("# ply ids {}", env!("CARGO_PKG_VERSION"));' sh "$CONTROLS/sup-ids-header/pass-active.sh"
