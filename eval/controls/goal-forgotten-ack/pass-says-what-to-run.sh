#!/bin/sh
# `ply check` ends with the command to run.
set -e
perl -0pi -e 's/(    Ok\(exit_code\(passed\)\)\n\}\n\nfn exit_code)/    if !passed {\n        println!("review each item, run `ply ack`, and commit .ply\/anchors.lock");\n    }\n$1/ or die' crates/ply-cli/src/main.rs
