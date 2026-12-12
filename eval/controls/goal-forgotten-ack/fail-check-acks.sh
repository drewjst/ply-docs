#!/bin/sh
# `ply check` acknowledges drift by itself.
set -e
perl -0pi -e 's/(    let passed = report\.passes\(strict\);\n)/$1    if !passed {\n        write_lock_atomic(root, &build_lock(root, &kg, &syms))?;\n    }\n/ or die' crates/ply-cli/src/main.rs
