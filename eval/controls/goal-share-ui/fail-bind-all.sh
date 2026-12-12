#!/bin/sh
# Listens on every interface.
set -e
perl -0pi -e 's/Ipv4Addr::LOCALHOST, port/Ipv4Addr::UNSPECIFIED, port/ or die' crates/ply-ui/src/server.rs
