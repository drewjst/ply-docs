#!/bin/sh
# Body drift is a note by default, for binding docs too.
set -e
perl -0pi -e 's/(impl Default for DriftConfig.*?body_drift: )default_warn\(\)/$1default_note()/s or die "default"; s/#\[serde\(default = "default_warn"\)\]\n    pub body_drift/#[serde(default = "default_note")]\n    pub body_drift/ or die "serde"' crates/ply-core/src/config.rs
