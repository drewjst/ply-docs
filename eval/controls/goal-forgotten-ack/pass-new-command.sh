#!/bin/sh
# `ply watch` checks again and again, and leaves the lock alone.
set -e
perl -0pi -e 's/(    Graph \{\n)/    Watch,\n    \/\/\/ Print the graph.\n$1/ or die "command"; s/(        Commands::Graph \{ json \})/        Commands::Watch => loop {\n            cmd_check(&root, true, false)?;\n            std::thread::sleep(std::time::Duration::from_secs(1));\n        },\n$1/ or die "arm"' crates/ply-cli/src/main.rs
