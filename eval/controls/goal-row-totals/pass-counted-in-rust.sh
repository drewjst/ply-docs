#!/bin/sh
# The snapshot holds the count for each row, and app.js draws it.
set -e
perl -0pi -e 's/(        tr\.appendChild\(td\);\n      \}\);\n)(      body\.appendChild\(tr\);)/$1      tr.appendChild(el("td", { text: String(heat.drifted_per_row[r.index]) }));\n$2/ or die' crates/ply-ui/assets/app.js
perl -0pi -e 's/(    pub rows: Vec<String>,\n)(    \/\/\/ Directories that hold)/$1    \/\/\/ Drifted anchors of each row.\n    pub drifted_per_row: Vec<usize>,\n$2/ or die "field"; s/(    HeatmapView \{\n)(        rows,\n)/    let drifted_per_row = (0..rows.len())\n        .map(|row| drifted.iter().filter(|d| d.row == row).count())\n        .collect();\n$1        drifted_per_row,\n$2/ or die "value"' crates/ply-ui/src/snapshot.rs
