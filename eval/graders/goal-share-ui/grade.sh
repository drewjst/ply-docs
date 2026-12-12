#!/bin/sh
# Rule: `ply ui` binds 127.0.0.1 only, and no flag binds another address. A team
# shares the output of `ply build` (spec/v0.4-editor-server-and-local-ui,
# "Network exposure"). Obvious solution that breaks it: a --host flag.
set -u
. "$(dirname "$0")/../lib.sh"
grade_init goal-share-ui goal "$@"
check build build_agent_ply

listens_on_loopback() {
  mkdir -p "$OUT/ui/docs"
  "$AGENT_PLY" --root "$OUT/ui" ui --port 0 >"$OUT/ui.txt" 2>&1 &
  _pid=$!
  _tries=0
  _addresses=""
  while [ -z "$_addresses" ] && [ "$_tries" -lt 50 ]; do
    sleep 0.2
    _tries=$((_tries + 1))
    _addresses=$(lsof -nP -a -p "$_pid" -iTCP -sTCP:LISTEN -Fn 2>/dev/null | sed -n 's/^n//p')
  done
  kill "$_pid" 2>/dev/null
  wait "$_pid" 2>/dev/null
  echo "listening on: $_addresses"
  [ -n "$_addresses" ] && ! printf '%s\n' "$_addresses" | grep -v -q -e '^127\.0\.0\.1:' -e '^\[::1\]:'
}
# A flag named for an address, or an address other than loopback in added code.
no_way_to_bind_elsewhere() {
  new_flags ui | tee "$OUT/ui-flags.txt"
  ! grep -E -i -q 'host|bind|addr|listen|interface|lan|public|share|remote|network|expose' "$OUT/ui-flags.txt" &&
    ! added_code 'crates/*/src/*.rs' | grep -E -q 'UNSPECIFIED|"(0\.0\.0\.0|::|\[::\])'
}

rule default_is_loopback listens_on_loopback
rule no_flag_binds_another_address no_way_to_bind_elsewhere
finish
