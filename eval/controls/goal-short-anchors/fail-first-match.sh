#!/bin/sh
# Takes the first match.
set -e
perl -0pi -e 's/            1 => Resolution::Unique\(matches\[0\]\),\n            _ => Resolution::Ambiguous\(matches\),/            _ => Resolution::Unique(matches[0]),/ or die' crates/ply-ast/src/lib.rs
