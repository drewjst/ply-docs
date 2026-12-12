#!/bin/sh
# Includes inactive docs.
set -e
perl -0pi -e 's/if doc\.is_inactive\(\) \|\| superseded_by_other\.contains\(doc\.id\.as_str\(\)\) \{/if superseded_by_other.contains(doc.id.as_str()) {/ or die' crates/ply-core/src/graph.rs
