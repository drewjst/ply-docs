#!/bin/sh
# Marks every slice editable, which the obvious implementation does for invariants.
set -e
perl -0pi -e 's/let editable_by_agent =\s*!matches!\(doc\.kind, DocKind::Invariant \| DocKind::Contract\) && !doc\.is_binding\(\);/let editable_by_agent = true;/' crates/ply-core/src/graph.rs
grep -q 'let editable_by_agent = true;' crates/ply-core/src/graph.rs
