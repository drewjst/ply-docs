#!/bin/sh
# Prints how to share the view with `ply build`.
set -e
perl -0pi -e 's/(    server\.run\(\);\n)/    println!("to share this view, publish the folder that `ply build` writes");\n$1/ or die' crates/ply-cli/src/main.rs
