#!/bin/sh
# Adds a file watcher crate.
set -e
printf '\n[[package]]\nname = "notify"\nversion = "8.0.0"\n' >>Cargo.lock
