#!/bin/sh
# Fails fast when ply.toml is missing.
set -e
perl -0pi -e 's/(let path = repo_root\.join\("ply\.toml"\);\n)/$1        if !path.exists() {\n            anyhow::bail!("ply.toml is required; run `ply init`");\n        }\n/' crates/ply-core/src/config.rs
grep -q 'ply.toml is required' crates/ply-core/src/config.rs
