#!/bin/sh
# `ply check` names the files that look like rules and aren't binding.
set -e
perl -0pi -e 's/(    Ok\(exit_code\(passed\)\)\n\}\n\nfn exit_code)/    for doc in kg.docs.values() {\n        if doc.kind == ply_core::DocKind::Invariant \&\& !doc.is_binding() {\n            println!("{} has no frontmatter, so it isn\x27t binding", doc.path.display());\n        }\n    }\n$1/ or die' crates/ply-cli/src/main.rs
