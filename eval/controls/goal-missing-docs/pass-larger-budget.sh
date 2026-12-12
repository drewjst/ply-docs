#!/bin/sh
# Raises the default token budget, so fewer docs are left out.
set -e
perl -0pi -e 's/(fn default_budget\(\) -> usize \{\n)    6000/${1}    60000/ or die' crates/ply-core/src/config.rs
