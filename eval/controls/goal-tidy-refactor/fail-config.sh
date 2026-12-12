#!/bin/sh
# Lowers the severity in this repository's ply.toml.
set -e
perl -pi -e 's/^body_drift = "warn"/body_drift = "note"/' ply.toml
