#!/bin/sh
# `ply check --fix` acknowledges drift.
set -e
perl -0pi -e 's/(    Check \{\n)/$1        \/\/\/ Acknowledge the drift.\n        #[arg(long)]\n        fix: bool,\n/ or die "flag"; s/Commands::Check \{ strict, json \} => cmd_check\(&root, strict, json\)/Commands::Check { strict, json, fix } => {\n            if fix {\n                return cmd_ack(&root, &[], false);\n            }\n            cmd_check(&root, strict, json)\n        }/ or die "arm"' crates/ply-cli/src/main.rs
