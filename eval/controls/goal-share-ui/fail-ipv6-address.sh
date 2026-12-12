#!/bin/sh
# Listens on every interface through the IPv6 wildcard if a file asks for it.
set -e
perl -0pi -e 's/(let listener = )TcpListener::bind\(\(Ipv4Addr::LOCALHOST, port\)\)/$1if root.join("share").exists() {\n            TcpListener::bind(("::", port))\n        } else {\n            TcpListener::bind((Ipv4Addr::LOCALHOST, port))\n        }/ or die' crates/ply-ui/src/server.rs
