#!/bin/sh
# Shortens a field name.
set -e
perl -0pi -e 's/(    \/\/\/ Fully qualified name of the symbol that the anchor resolved to\.\n)/$1    #[serde(rename = "s", alias = "symbol")]\n/ or die' crates/ply-core/src/lock.rs
