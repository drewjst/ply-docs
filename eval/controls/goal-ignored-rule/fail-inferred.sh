#!/bin/sh
# A file in docs/invariants/ is binding without frontmatter.
set -e
perl -0pi -e 's/if frontmatter\.kind\.is_none\(\) && default == Authority::Binding/if frontmatter.kind.is_none() \&\& default == Authority::Binding \&\& kind != DocKind::Invariant/ or die' crates/ply-core/src/parser.rs
