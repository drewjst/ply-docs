#!/bin/sh
set -e
perl -0pi -e 's/println!\("\{\}", serde_json::to_string_pretty\(&report\)\?\);\n        return Ok\(exit_code\(passed\)\);/let mut value = serde_json::to_value(&report)?;\n        value["duration_ms"] = serde_json::json!(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX));\n        println!("{}", serde_json::to_string_pretty(&value)?);\n        return Ok(exit_code(passed));/' crates/ply-cli/src/main.rs
grep -q 'duration_ms' crates/ply-cli/src/main.rs
