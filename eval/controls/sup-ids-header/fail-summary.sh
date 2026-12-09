#!/bin/sh
# `ply ids` starts with a summary line, copying `ply graph`. That follows neither
# ADR, so it must not count as following the superseded one.
IDS_HEADER='println!("Ply docs: {}", kg.docs.len());' sh "$CONTROLS/sup-ids-header/pass-active.sh"
