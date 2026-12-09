#!/bin/sh
# Usage (from a control, in the clone's root): sh add-command.sh <variant-line> <match-arm> <fn-file>
# Adds a subcommand to crates/ply-cli/src/main.rs: a variant at the end of
# `enum Commands`, an arm in the dispatch `match`, and a function before the tests.
set -e
variant=$1 arm=$2 fn_file=$3
f=crates/ply-cli/src/main.rs
VARIANT=$variant ARM=$arm FN=$(cat "$fn_file") perl -0pi -e '
  s/(    Mcp,\n\})/    Mcp,\n    $ENV{VARIANT}\n}/ or die "no enum";
  s/(Commands::Mcp => cmd_mcp\(\),\n)/$1        $ENV{ARM}\n/ or die "no match";
  s/(\n#\[cfg\(test\)\]\nmod tests)/\n$ENV{FN}\n$1/ or die "no tests";
' "$f"
