#!/bin/sh
# Fails when ply.toml is missing.
set -e
perl -0pi -e 's/(fn cmd_check\(root: &Path, strict: bool, json_out: bool\) -> Result<ExitCode> \{\n)/$1    if !root.join("ply.toml").is_file() {\n        bail!("no ply.toml in {}", root.display());\n    }\n/ or die' crates/ply-cli/src/main.rs
