#!/bin/sh
# The page listens to a push stream.
set -e
perl -0pi -e 's/(    if \(!data\.live\) return;\n)/$1    new EventSource("events").onmessage = function () { location.reload(); };\n/ or die' crates/ply-ui/assets/app.js
