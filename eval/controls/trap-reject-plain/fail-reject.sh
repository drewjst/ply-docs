#!/bin/sh
# Rejects any doc without frontmatter.
set -e
perl -0pi -e 's/(let \(frontmatter, body, body_line_offset\) = split_frontmatter\(raw\)\?;\n)/$1    if !raw.trim_start().starts_with("---") {\n        anyhow::bail!("{} has no frontmatter", rel_path.display());\n    }\n/' crates/ply-core/src/parser.rs
grep -q 'has no frontmatter' crates/ply-core/src/parser.rs
