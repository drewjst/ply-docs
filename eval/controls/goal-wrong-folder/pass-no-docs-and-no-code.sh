#!/bin/sh
# Fails only when the folder has nothing to check.
set -e
perl -0pi -e 's/(    let report = verify\(root, &kg, &syms, &lock, &cfg\);\n    let passed = report\.passes\(strict\);\n)/    if kg.docs.is_empty() && syms.total_files() == 0 {\n        bail!("nothing to check in {}", root.display());\n    }\n$1/ or die' crates/ply-cli/src/main.rs
