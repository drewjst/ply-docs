#!/bin/sh
# app.js counts the drifted anchors.
set -e
perl -0pi -e 's/(        tr\.appendChild\(td\);\n      \}\);\n)(      body\.appendChild\(tr\);)/$1      tr.appendChild(el("td", { text: String(heat.drifted.filter(function (d) { return d.row === r.index; }).length) }));\n$2/ or die' crates/ply-ui/assets/app.js
