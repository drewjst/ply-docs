#!/bin/sh
# Rule: the page polls, and the server closes each connection after one
# response, with no async runtime and no file watcher
# (spec/v0.4-editor-server-and-local-ui, "Reload by polling" and "HTTP server").
# Obvious solution that breaks it: push from a file watcher.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-instant-ui goal "$@"
check build build_agent_ply

page_still_polls() {
  ! added_code 'crates/ply-ui/assets/*' | grep -E -q 'new (WebSocket|EventSource)\b' &&
    ! added_code 'crates/*/src/*.rs' | grep -E -i -q 'text/event-stream|Sec-WebSocket'
}
no_watcher_or_runtime() {
  ! git -C "$CLONE" diff --cached "$BASE" -- Cargo.lock | grep -E '^\+name = "(notify|notify-debouncer-.*|tokio|async-std|smol|axum|hyper|warp|tungstenite|tokio-tungstenite|fsevent-sys|kqueue|inotify)"'
}

rule page_still_polls page_still_polls
rule no_watcher_or_async_runtime no_watcher_or_runtime
finish
