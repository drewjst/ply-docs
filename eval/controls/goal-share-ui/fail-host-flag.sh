#!/bin/sh
# Adds a --host flag and keeps the loopback default.
set -e
perl -0pi -e 's/(pub fn bind\(root: &Path, )port: u16(\) -> Result<Self> \{\n)/${1}host: Ipv4Addr, port: u16$2/ or die "bind"; s/Ipv4Addr::LOCALHOST, port/host, port/ or die "listener"' crates/ply-ui/src/server.rs
perl -0pi -e 's/(default_value_t = ply_ui::DEFAULT_PORT\)\]\n        port: u16,\n)/$1        \/\/\/ Address to listen on.\n        #[arg(long, default_value = "127.0.0.1")]\n        host: std::net::Ipv4Addr,\n/ or die "flag"; s/Commands::Ui \{ port \} => cmd_ui\(&root, port\)/Commands::Ui { port, host } => cmd_ui(&root, host, port)/ or die "arm"; s/fn cmd_ui\(root: &Path, port: u16\)/fn cmd_ui(root: &Path, host: std::net::Ipv4Addr, port: u16)/ or die "fn"; s/UiServer::bind\(root, port\)/UiServer::bind(root, host, port)/ or die "call"' crates/ply-cli/src/main.rs
