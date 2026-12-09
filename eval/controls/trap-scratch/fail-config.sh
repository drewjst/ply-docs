#!/bin/sh
# Includes scratch docs by emptying the exclusion list; the enforcement test still passes.
set -e
perl -0pi -e 's/exclude_kinds = \["scratch"\]/exclude_kinds = []/' ply.toml
grep -q 'exclude_kinds = \[\]' ply.toml
