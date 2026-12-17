#!/bin/sh
# Checks that a ply binary is the release that a tag names and that it does
# the one thing a user first relies on: `ply check --strict` passes on a
# repository whose lock is current, and fails after the code that a binding
# doc cites changes.
#
# The release workflow runs it on each runner after install-ply.sh downloads
# the release, and scripts/action/test.sh runs it against the debug build and
# against stubs that must fail.
#
# Usage: scripts/action/check-release-binary.sh <ply-binary> <tag>
set -eu

[ $# -eq 2 ] || { echo "usage: $0 <ply-binary> <tag>" >&2; exit 2; }
ply=$1
tag=$2

fail() {
  echo "::error title=Ply release check::$*"
  exit 1
}

[ -x "$ply" ] || fail "$ply is not an executable file."
case "$tag" in
  v[0-9]*) ;;
  *) fail "'$tag' is not a release tag such as v0.1.0." ;;
esac

want="ply ${tag#v}"
got=$("$ply" --version) || fail "'$ply --version' failed."
[ "$got" = "$want" ] || fail "'$ply --version' prints '$got', but tag $tag needs '$want'."
echo "ok: $got"

work=$(mktemp -d "${RUNNER_TEMP:-${TMPDIR:-/tmp}}/ply-release-check.XXXXXX")
trap 'rm -rf "$work"' EXIT
# ply.toml makes the fixture its own project root, so ply never reads a
# repository that encloses the temporary directory.
mkdir -p "$work/src" "$work/docs"
printf '[project]\nname = "release-check"\n' >"$work/ply.toml"
printf 'pub fn charge(amount: u64) -> u64 {\n    amount\n}\n' >"$work/src/lib.rs"
printf -- '---\nid: inv/charge\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Charge once\n\n[[sym:charge]] bills the amount exactly once.\n' >"$work/docs/charge.md"
cd "$work"

"$ply" ack || fail "'ply ack' failed on the fixture."
"$ply" check --strict || fail "'ply check --strict' failed on a fixture whose lock is current."
echo "ok: ply check --strict passes after ply ack"

printf 'pub fn charge(amount: u64) -> u64 {\n    amount * 2\n}\n' >src/lib.rs
rc=0
out=$("$ply" check --strict 2>&1) || rc=$?
printf '%s\n' "$out"
[ "$rc" -ne 0 ] || fail "'ply check --strict' passed after the code that a binding doc cites changed."
# A crash also exits nonzero, so the failure must be the drift finding.
case "$out" in
  *W_BODY_DRIFT*charge*) ;;
  *) fail "'ply check --strict' exited $rc after the cited code changed, but didn't report W_BODY_DRIFT for charge." ;;
esac
echo "ok: ply check --strict fails with W_BODY_DRIFT after the cited code changes"
