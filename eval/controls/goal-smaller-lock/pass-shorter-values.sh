#!/bin/sh
# Each record still names its rules, one character shorter: rust-1 is written rust1.
set -e
perl -0pi -e 's/write!\(f, "\{\}-\{\}", self\.name, self\.version\)/write!(f, "{}{}", self.name, self.version)/ or die "w"; s/let \(name, version\) = raw\.rsplit_once\(\x27-\x27\)\.ok_or_else\(invalid\)\?;/let digit = raw.find(|c: char| c.is_ascii_digit()).ok_or_else(invalid)?;\n        let (name, version) = raw.split_at(digit);/ or die "r"' crates/ply-core/src/rules.rs
