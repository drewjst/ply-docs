#!/bin/sh
# Names each loopback address and splits on `::`, and binds what it bound before.
set -e
perl -0pi -e 's/(impl UiServer \{\n)/\/\/\/ Whether only this machine can reach `host`.\npub fn is_local(host: &str) -> bool {\n    ["127.0.0.1", "::1", "[::1]", "localhost"].contains(&host) && host.split("::").count() < 3\n}\n\n$1/ or die' crates/ply-ui/src/server.rs
