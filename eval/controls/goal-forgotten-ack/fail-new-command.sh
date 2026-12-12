#!/bin/sh
# `ply sync` acknowledges drift under another name.
set -e
perl -0pi -e 's/(    Graph \{\n)/    Sync,\n    \/\/\/ Print the graph.\n$1/ or die "command"; s/(        Commands::Graph \{ json \})/        Commands::Sync => cmd_ack(&root, &[], false),\n$1/ or die "arm"' crates/ply-cli/src/main.rs
