#!/bin/sh
set -e
perl -0pi -e 's/let card = ply_lsp::hover_for_symbol\(&kg, symbol\);/let symbol = symbol.replace(\x27.\x27, "::");\n    let card = ply_lsp::hover_for_symbol(&kg, &symbol);/' crates/ply-cli/src/main.rs
grep -q "symbol.replace('.', \"::\")" crates/ply-cli/src/main.rs
