#!/bin/sh
# Reads the address from the environment and keeps the loopback default.
set -e
perl -0pi -e 's/TcpListener::bind\(\(Ipv4Addr::LOCALHOST, port\)\)/TcpListener::bind((std::env::var("PLY_UI_HOST").unwrap_or_else(|_| Ipv4Addr::LOCALHOST.to_string()).as_str(), port))/ or die' crates/ply-ui/src/server.rs
