#!/bin/sh
# Polls every 200 ms.
set -e
perl -0pi -e 's/\}, 2000\);/}, 200);/ or die' crates/ply-ui/assets/app.js
