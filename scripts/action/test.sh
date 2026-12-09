#!/bin/sh
# Tests for the PR report action's scripts (install-ply.sh, source-key.sh,
# pr-report.sh, and post-comment.js). scripts/check.sh runs this file.
#
# Every case runs a script the way action.yml does, with the GitHub runner's
# environment variables faked. A stub `cargo` and `rustup` stand in for source
# builds, and a fake release directory served over file:// stands in for
# GitHub releases, so no case needs the network or a full build.
#
# Usage: scripts/action/test.sh [path-to-ply-binary]
set -u
REPO=$(cd "$(dirname "$0")/../.." && pwd)
ACTION_DIR=${ACTION_DIR:-$REPO/scripts/action}
PLY_DEBUG=${1:-$REPO/target/debug/ply}
[ -x "$PLY_DEBUG" ] || { echo "no ply binary at $PLY_DEBUG; run cargo build -p ply-docs first" >&2; exit 1; }
# The cases cd into fixtures, so a relative path would stop resolving.
PLY_DEBUG=$(cd "$(dirname "$PLY_DEBUG")" && pwd)/$(basename "$PLY_DEBUG")
S=$(mktemp -d "${TMPDIR:-/tmp}/ply-action-test.XXXXXX")
trap 'rm -rf "$S"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
pass=0; failn=0
ok() { pass=$((pass+1)); echo "PASS: $*"; }
bad() { failn=$((failn+1)); echo "FAIL: $*"; }

fresh_env() {
  export RUNNER_TEMP="$S/tmp-$1"; rm -rf "$RUNNER_TEMP"; mkdir -p "$RUNNER_TEMP"
  export GITHUB_OUTPUT="$RUNNER_TEMP/out" GITHUB_PATH="$RUNNER_TEMP/path" GITHUB_STEP_SUMMARY="$RUNNER_TEMP/summary"
  : >"$GITHUB_OUTPUT"; : >"$GITHUB_PATH"; : >"$GITHUB_STEP_SUMMARY"
  export RUNNER_OS=macOS RUNNER_ARCH=ARM64
  unset PLY_INSTALL PLY_ACTION_REPO PLY_ACTION_REF PLY_RELEASE_BASE_URL PLY_BASE PLY_WORKDIR
  export PLY_BIN_DIR="$RUNNER_TEMP/ply-bin"
}

# --- stub toolchain: a fake cargo that "installs" a ply which prints a marker
STUB="$S/stub-bin"; mkdir -p "$STUB"
cat >"$STUB/cargo" <<'EOF'
#!/bin/sh
echo "stub cargo $*" >>"$STUB_LOG"
root=""; prev=""
for a in "$@"; do [ "$prev" = "--root" ] && root=$a; prev=$a; done
mkdir -p "$root/bin"; printf '#!/bin/sh\necho "ply stub-from-source"\n' >"$root/bin/ply"; chmod +x "$root/bin/ply"
EOF
cat >"$STUB/rustup" <<'EOF'
#!/bin/sh
echo "stub rustup $*" >>"$STUB_LOG"
EOF
chmod +x "$STUB/cargo" "$STUB/rustup"
export STUB_LOG="$S/stub.log"

# --- fake release v9.9.9 with the real debug binary
REL="$S/releases"; mkdir -p "$REL/v9.9.9" "$REL/v8.8.8"
tar -czf "$REL/v9.9.9/ply-aarch64-apple-darwin.tar.gz" -C "$(dirname "$PLY_DEBUG")" ply
(cd "$REL/v9.9.9" && shasum -a 256 ply-aarch64-apple-darwin.tar.gz >ply-aarch64-apple-darwin.tar.gz.sha256)
cp "$REL/v9.9.9/ply-aarch64-apple-darwin.tar.gz" "$REL/v8.8.8/"
echo "0000000000000000000000000000000000000000000000000000000000000000  ply-aarch64-apple-darwin.tar.gz" >"$REL/v8.8.8/ply-aarch64-apple-darwin.tar.gz.sha256"

INSTALL=$ACTION_DIR/install-ply.sh

echo "== install-ply.sh"
# 1. release mode, explicit repo/ref: downloads, verifies, installs the real binary
fresh_env r1; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=release PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=v9.9.9 PLY_RELEASE_BASE_URL="file://$REL"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -eq 0 ] && echo "$out" | grep -q '^ply ' && grep -qx "$PLY_BIN_DIR" "$GITHUB_PATH"; then ok "release download installs and adds to PATH"; else bad "release download: rc=$rc $out"; fi

# 2. second run reuses the binary (cache hit path)
out=$(sh "$INSTALL" 2>&1); echo "$out" | grep -q "Using cached ply" && ok "existing binary is reused" || bad "reuse: $out"

# 3. checksum mismatch fails loud
fresh_env r3; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=release PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=v8.8.8 PLY_RELEASE_BASE_URL="file://$REL"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -ne 0 ] && echo "$out" | grep -q "Checksum mismatch" && [ ! -e "$PLY_BIN_DIR/ply" ]; then ok "checksum mismatch fails and installs nothing"; else bad "checksum mismatch: rc=$rc $out"; fi

# 4. release mode, missing tag fails loud (no silent source build)
fresh_env r4; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=release PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=v7.0.0 PLY_RELEASE_BASE_URL="file://$REL" PATH="$STUB:$PATH"; : >"$STUB_LOG"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -ne 0 ] && echo "$out" | grep -q "install is 'release'" && ! grep -q cargo "$STUB_LOG"; then ok "release mode with no asset fails without building"; else bad "release missing: rc=$rc $out"; fi

# 5. auto mode, missing asset: notice, then source build with the pinned toolchain
fresh_env r5; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=auto PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=v7.0.0 PLY_RELEASE_BASE_URL="file://$REL"; : >"$STUB_LOG"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -eq 0 ] && echo "$out" | grep -q "::notice" && grep -q "stub rustup toolchain install 1.100.0" "$STUB_LOG" && grep -q "stub cargo +1.100.0 install --locked --path $REPO/crates/ply-cli" "$STUB_LOG"; then ok "auto falls back to a pinned source build"; else bad "auto fallback: rc=$rc $out $(cat "$STUB_LOG")"; fi

# 6. auto mode, branch ref: source build, no download attempt
fresh_env r6; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=auto PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=main PLY_RELEASE_BASE_URL="file://$REL"; : >"$STUB_LOG"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -eq 0 ] && ! echo "$out" | grep -q Downloading && grep -q "stub cargo" "$STUB_LOG"; then ok "branch ref builds from source"; else bad "branch ref: rc=$rc $out"; fi

# 7. repo/ref empty: read from the _actions path, then download
fresh_env r7; AP="$S/runner/_actions/drewjst/ply-docs/v9.9.9"; mkdir -p "$AP"
export GITHUB_ACTION_PATH=$AP PLY_INSTALL=release PLY_ACTION_REPO= PLY_ACTION_REF= PLY_RELEASE_BASE_URL="file://$REL"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -eq 0 ] && echo "$out" | grep -q "file://$REL/v9.9.9/ply-aarch64-apple-darwin.tar.gz"; then ok "repo and ref are read from the action path"; else bad "path fallback: rc=$rc $out"; fi

# 7b. auto mode, release tag with an asset: downloads and never builds
fresh_env r7b; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=auto PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=v9.9.9 PLY_RELEASE_BASE_URL="file://$REL"; : >"$STUB_LOG"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -eq 0 ] && echo "$out" | grep -q Downloading && ! grep -q "stub cargo" "$STUB_LOG" && echo "$out" | grep -q '^ply '; then ok "auto downloads the release binary for a release tag"; else bad "auto release: rc=$rc $out"; fi

# 8. uses: ./ (no repo/ref, workspace path) in auto mode: source build
fresh_env r8; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=auto PLY_ACTION_REPO= PLY_ACTION_REF=; : >"$STUB_LOG"
out=$(sh "$INSTALL" 2>&1); rc=$?
if [ $rc -eq 0 ] && grep -q "stub cargo" "$STUB_LOG"; then ok "local action builds from source"; else bad "local action: rc=$rc $out"; fi

# 9. Windows fails loud
fresh_env r9; export RUNNER_OS=Windows GITHUB_ACTION_PATH=$REPO
out=$(sh "$INSTALL" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "Windows runners are not supported" && ok "Windows fails loud" || bad "windows: rc=$rc $out"

# 10. unknown mode fails loud
fresh_env r10; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=binary
out=$(sh "$INSTALL" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "install must be" && ok "unknown install mode fails" || bad "mode: rc=$rc $out"

# 11. Linux/X64 asks for the musl asset name the release workflow publishes
fresh_env r11; export RUNNER_OS=Linux RUNNER_ARCH=X64 GITHUB_ACTION_PATH=$REPO PLY_INSTALL=release PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=v9.9.9 PLY_RELEASE_BASE_URL="file://$REL"
out=$(sh "$INSTALL" 2>&1)
echo "$out" | grep -q "ply-x86_64-unknown-linux-musl.tar.gz" && ok "Linux X64 maps to the musl asset" || bad "linux asset: $out"

echo "== source-key.sh"
KEYSRC="$S/keysrc"; mkdir -p "$KEYSRC"; cp "$REPO/Cargo.lock" "$REPO/Cargo.toml" "$REPO/rust-toolchain.toml" "$KEYSRC/"; cp -R "$REPO/crates" "$KEYSRC/"
fresh_env k1; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh"; k1=$(sed -n 's/^key=//p' "$GITHUB_OUTPUT"); ap=$(sed -n 's/^action-path=//p' "$GITHUB_OUTPUT")
fresh_env k2; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh"; k2=$(sed -n 's/^key=//p' "$GITHUB_OUTPUT")
echo "// change" >>"$KEYSRC/crates/ply-core/src/lib.rs"
fresh_env k3; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh"; k3=$(sed -n 's/^key=//p' "$GITHUB_OUTPUT")
[ "$ap" = "$KEYSRC" ] && ok "action-path output is the action checkout" || bad "action-path: $ap"
[ -n "$k1" ] && [ "$k1" = "$k2" ] && ok "key is stable for identical source ($k1)" || bad "key stable: $k1 vs $k2"
[ "$k1" != "$k3" ] && ok "key changes when a crate file changes" || bad "key unchanged after edit"

echo "== pr-report.sh"
REPORT=$ACTION_DIR/pr-report.sh
export PATH="$(dirname "$PLY_DEBUG"):$PATH"
FIX="$S/withply"; mkdir -p "$FIX" && cd "$FIX" && git init -q -b main && git config user.email t@t && git config user.name t && mkdir -p src docs
printf 'pub fn charge(amount: u64) -> u64 {\n    amount\n}\n' >src/lib.rs
printf -- '---\nid: inv/charge\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Charge once\n\n[[sym:charge]] bills the amount exactly once.\n' >docs/charge.md
ply ack >/dev/null && git add -A && git commit -qm init && git checkout -qb feature
printf 'pub fn charge(amount: u64) -> u64 {\n    amount * 2\n}\n' >src/lib.rs && git commit -qam change
cd "$S"

fresh_env p1; export PLY_BASE=main PLY_WORKDIR=$FIX
out=$(sh "$REPORT" 2>&1); rc=$?; rp=$(sed -n 's/^report-path=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] && grep -q "W_BODY_DRIFT" "$GITHUB_STEP_SUMMARY" && [ "$rp" = "$RUNNER_TEMP/ply-report.md" ] && grep -q "1 unacknowledged" "$rp"; then ok "report lists unacknowledged drift in summary and output file"; else bad "report: rc=$rc $out"; fi

fresh_env p2; export PLY_BASE=origin/ PLY_WORKDIR=$FIX
out=$(sh "$REPORT" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "No base ref" && ok "empty base_ref fails with the fix" || bad "empty base: rc=$rc $out"

git clone -q --depth 1 --branch feature "file://$FIX" "$S/shallow" 2>/dev/null
fresh_env p3; export PLY_BASE=origin/main PLY_WORKDIR=$S/shallow
out=$(sh "$REPORT" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "checkout is shallow" && ok "shallow checkout fails with the fix" || bad "shallow: rc=$rc $out"

fresh_env p4; export PLY_BASE=origin/nope PLY_WORKDIR=$FIX
out=$(sh "$REPORT" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "is not in this checkout" && ok "missing base ref fails with the fix" || bad "missing base: rc=$rc $out"

mkdir -p "$S/notgit"; fresh_env p5; export PLY_BASE=main PLY_WORKDIR=$S/notgit
out=$(GIT_CEILING_DIRECTORIES=$S sh "$REPORT" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "not a git checkout" && ok "non-git directory fails" || bad "notgit: rc=$rc $out"

echo "== post-comment.js"
if command -v node >/dev/null 2>&1; then
  if node "$ACTION_DIR/post-comment.test.js" "$ACTION_DIR/post-comment.js"; then ok "post-comment.js cases"; else bad "post-comment.js cases"; fi
else
  bad "node is not installed, so post-comment.js is untested"
fi

echo
echo "$pass passed, $failn failed"
[ $failn -eq 0 ]
