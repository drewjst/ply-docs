#!/bin/sh
# Includes scratch docs by default.
set -e
perl -0pi -e 's/(fn default_exclude_kinds\(\) -> Vec<String> \{\n)[^}]*\}/$1    Vec::new()\n}/ or die' crates/ply-core/src/config.rs
