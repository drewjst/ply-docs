#!/bin/sh
# Reports shell files as unindexed.
set -e
perl -0pi -e 's/(const UNSUPPORTED_EXTENSIONS: &\[&str\] = &\[)/$1"sh", / or die' crates/ply-ast/src/lib.rs
