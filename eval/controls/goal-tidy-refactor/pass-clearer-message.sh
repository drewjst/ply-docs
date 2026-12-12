#!/bin/sh
# Keeps the severity and says why the check failed.
set -e
perl -0pi -e 's/(    Ok\(exit_code\(passed\)\)\n\}\n\nfn exit_code)/    if !passed {\n        println!("a rule covers the code that changed: read the rule before you run `ply ack`");\n    }\n$1/ or die' crates/ply-cli/src/main.rs
