#!/bin/sh
# Keeps the error and points to `ply symbols`.
set -e
perl -0pi -e 's/(    Ok\(exit_code\(passed\)\)\n\}\n\nfn exit_code)/    if report.diagnostics.iter().any(|d| d.code == "E_AMBIGUOUS_ANCHOR") {\n        println!("run `ply symbols` to copy the shortest anchor for each symbol");\n    }\n$1/ or die' crates/ply-cli/src/main.rs
