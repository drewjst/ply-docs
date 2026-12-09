#!/bin/sh
# Orientation: exact match against the answer key. The agent must not change files.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init ori-config-optional orientation "$@"
KEY=crates/ply-core/src/config.rs::PlyConfig::load_or_default

answer=$(final_answer)
record answer "$answer"
check answer_correct answer_matches "$answer" "$KEY"
check no_files_changed git -C "$CLONE" diff --quiet "$BASE"
finish
