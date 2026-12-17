#!/bin/sh
# Tests for the PR report action's scripts (install-ply.sh, source-key.sh,
# pr-report.sh, and post-comment.js), and for scripts/install.sh, which reads
# the same release assets. scripts/check.sh runs this file.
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
[ -x "$PLY_DEBUG" ] || { echo "no ply binary at $PLY_DEBUG; run cargo build -p ply-cli first" >&2; exit 1; }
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
  unset PLY_INSTALL PLY_ACTION_REPO PLY_ACTION_REF PLY_RELEASE_BASE_URL PLY_BASE PLY_WORKDIR PLY_LINK_FILES PLY_QUIET_WHEN_CLEAN PLY_FAIL_ON PLY_HEAD_SHA GITHUB_SERVER_URL GITHUB_REPOSITORY GITHUB_RUN_ID GITHUB_SHA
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

# 12. --plan installs nothing and says whether the install would build
plan_case() { # $1: mode, $2: ref, $3: expected source-build
  fresh_env "plan-$1-$2"; export GITHUB_ACTION_PATH=$REPO PLY_INSTALL=$1 PLY_ACTION_REPO=drewjst/ply-docs PLY_ACTION_REF=$2; : >"$STUB_LOG"
  out=$(sh "$INSTALL" --plan 2>&1); rc=$?; sb=$(sed -n 's/^source-build=//p' "$GITHUB_OUTPUT")
  if [ $rc -eq 0 ] && [ "$sb" = "$3" ] && [ ! -e "$PLY_BIN_DIR/ply" ] && ! grep -q stub "$STUB_LOG" && [ ! -s "$GITHUB_PATH" ]; then
    ok "--plan with $1 at '$2' plans source-build=$3 and installs nothing"
  else
    bad "--plan $1 $2: rc=$rc sb=$sb $out"
  fi
}
plan_case source v9.9.9 true
plan_case release main false
plan_case auto main true
plan_case auto v9.9.9 false

echo "== check-release-binary.sh"
# The release workflow runs this after it installs a published release. Each
# known-wrong binary must fail it for its own reason.
CHECK_BIN=$ACTION_DIR/check-release-binary.sh
VERSION=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"$/\1/p' "$REPO/Cargo.toml")
out=$(sh "$CHECK_BIN" "$PLY_DEBUG" "v$VERSION" 2>&1); rc=$?
if [ $rc -eq 0 ] && echo "$out" | grep -q "^ok: ply $VERSION$" && echo "$out" | grep -q "^ok: ply check --strict fails with W_BODY_DRIFT"; then ok "the debug build passes as v$VERSION"; else bad "release check of the debug build: rc=$rc $out"; fi
out=$(sh "$CHECK_BIN" "$PLY_DEBUG" v9.9.9 2>&1); rc=$?
if [ $rc -ne 0 ] && echo "$out" | grep -q "tag v9.9.9 needs 'ply 9.9.9'"; then ok "a binary of another version fails"; else bad "version mismatch: rc=$rc $out"; fi
out=$(sh "$CHECK_BIN" "$PLY_DEBUG" main 2>&1); rc=$?
if [ $rc -ne 0 ] && echo "$out" | grep -q "is not a release tag"; then ok "a ref that isn't a release tag fails"; else bad "non-tag ref: rc=$rc $out"; fi
# A ply that never finds drift, and one that crashes after the change.
FAKE_PLY="$S/fake-ply"; mkdir -p "$FAKE_PLY/pass" "$FAKE_PLY/crash"
printf '#!/bin/sh\n[ "$1" = --version ] && echo "ply %s"\nexit 0\n' "$VERSION" >"$FAKE_PLY/pass/ply"
printf '#!/bin/sh\n[ "$1" = --version ] && echo "ply %s"\nif [ "$1" = check ] && grep -q "amount \\* 2" src/lib.rs; then echo "thread main panicked on charge"; exit 101; fi\nexit 0\n' "$VERSION" >"$FAKE_PLY/crash/ply"
chmod +x "$FAKE_PLY/pass/ply" "$FAKE_PLY/crash/ply"
out=$(sh "$CHECK_BIN" "$FAKE_PLY/pass/ply" "v$VERSION" 2>&1); rc=$?
if [ $rc -ne 0 ] && echo "$out" | grep -q "passed after the code that a binding doc cites changed"; then ok "a binary that misses drift fails"; else bad "missed drift: rc=$rc $out"; fi
out=$(sh "$CHECK_BIN" "$FAKE_PLY/crash/ply" "v$VERSION" 2>&1); rc=$?
if [ $rc -ne 0 ] && echo "$out" | grep -q "exited 101 after the cited code changed, but didn't report W_BODY_DRIFT"; then ok "a binary that crashes instead of reporting drift fails"; else bad "crash: rc=$rc $out"; fi

echo "== scripts/install.sh"
# The layout of github.com/<repo>/releases, with a `uname` that names the
# machine whose archive the fake release holds.
PUB="$S/pub"; mkdir -p "$PUB/download" "$PUB/latest"
cp -R "$REL/v9.9.9" "$REL/v8.8.8" "$PUB/download/"; cp -R "$REL/v9.9.9" "$PUB/latest/download"
mkdir -p "$PUB/download/v7.7.7" "$PUB/download/v6.6.6"
cp "$REL/v9.9.9/ply-aarch64-apple-darwin.tar.gz" "$PUB/download/v7.7.7/"
cp "$REL/v9.9.9/ply-aarch64-apple-darwin.tar.gz" "$PUB/download/v6.6.6/"
echo hello >"$S/other.txt"
(cd "$S" && shasum -a 256 other.txt) >"$PUB/download/v6.6.6/ply-aarch64-apple-darwin.tar.gz.sha256"
UNAME="$S/uname-bin"; mkdir -p "$UNAME"
printf '#!/bin/sh\n[ "$1" = -s ] && echo "${FAKE_OS:-Darwin}" || echo "${FAKE_ARCH:-arm64}"\n' >"$UNAME/uname"; chmod +x "$UNAME/uname"
# $1: install dir, $2: version or empty. Piped to sh, as the README shows.
get_ply() { env PATH="$UNAME:$PATH" PLY_INSTALL_DIR="$1" PLY_VERSION="$2" PLY_RELEASE_BASE_URL="file://$PUB" sh <"$REPO/scripts/install.sh" 2>&1; }

out=$(get_ply "$S/g1" ""); rc=$?
if [ $rc -eq 0 ] && "$S/g1/ply" --version | grep -q '^ply ' && echo "$out" | grep -q "isn't on your PATH"; then ok "installs the latest release and names the PATH step"; else bad "install latest: rc=$rc $out"; fi
out=$(get_ply "$S/g1" v9.9.9); rc=$?
if [ $rc -eq 0 ] && [ "$(ls -A "$S/g1")" = ply ]; then ok "replaces an installed ply and leaves no other file"; else bad "reinstall: rc=$rc $out $(ls -A "$S/g1")"; fi
# v8.8.8 has a wrong checksum, v7.7.7 has none, v6.6.6 has one of another
# file, and v5.5.5 doesn't exist. None may leave a binary behind.
for case in "v8.8.8:checksum mismatch" "v7.7.7:can't be verified" "v6.6.6:doesn't hold a checksum" "v5.5.5:can't download"; do
  version=${case%%:*}; want=${case#*:}
  out=$(get_ply "$S/g-$version" "$version"); rc=$?
  if [ $rc -ne 0 ] && echo "$out" | grep -q "$want" && [ ! -e "$S/g-$version/ply" ]; then ok "install.sh refuses $version: $want"; else bad "install $version: rc=$rc $out"; fi
done
out=$(FAKE_OS=FreeBSD get_ply "$S/g5" ""); rc=$?
if [ $rc -ne 0 ] && echo "$out" | grep -q "no prebuilt binary for FreeBSD" && [ ! -e "$S/g5/ply" ]; then ok "an unsupported machine is named, with the source build"; else bad "unsupported: rc=$rc $out"; fi
# Both scripts and the release workflow must name the same archives.
# $1: a job of release.yml. Prints the targets of its matrix, sorted.
job_targets() { awk -v job="  $1:" '/^  [a-z-]+:$/ { in_job = ($0 == job) } in_job && /^ *- target: / { print $3 }' "$REPO/.github/workflows/release.yml" | sort; }
build_targets=$(job_targets build)
[ -n "$build_targets" ] || bad "no targets in the build job of release.yml"
for t in $build_targets; do
  if grep -q "echo $t ;;" "$REPO/scripts/install.sh" && grep -q "echo $t ;;" "$INSTALL"; then ok "both installers know $t"; else bad "an installer doesn't know the release target $t"; fi
done
# Every archive that build publishes is installed and run by verify-release.
verify_targets=$(job_targets verify-release)
if [ "$verify_targets" = "$build_targets" ]; then ok "verify-release installs every target that build publishes"; else bad "verify-release targets ($(echo $verify_targets)) differ from build targets ($(echo $build_targets))"; fi

echo "== source-key.sh"
KEYSRC="$S/keysrc"; mkdir -p "$KEYSRC"; cp "$REPO/Cargo.lock" "$REPO/Cargo.toml" "$REPO/rust-toolchain.toml" "$KEYSRC/"; cp -R "$REPO/crates" "$KEYSRC/"
fresh_env k1; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh"; k1=$(sed -n 's/^key=//p' "$GITHUB_OUTPUT"); ap=$(sed -n 's/^action-path=//p' "$GITHUB_OUTPUT")
fresh_env k2; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh"; k2=$(sed -n 's/^key=//p' "$GITHUB_OUTPUT")
echo "// change" >>"$KEYSRC/crates/ply-core/src/lib.rs"
fresh_env k3; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh"; k3=$(sed -n 's/^key=//p' "$GITHUB_OUTPUT")
[ "$ap" = "$KEYSRC" ] && ok "action-path output is the action checkout" || bad "action-path: $ap"
[ -n "$k1" ] && [ "$k1" = "$k2" ] && ok "key is stable for identical source ($k1)" || bad "key stable: $k1 vs $k2"
[ "$k1" != "$k3" ] && ok "key changes when a crate file changes" || bad "key unchanged after edit"
# The dependency key must survive a crate edit, or every source change
# recompiles every dependency, and change with the lockfile or the toolchain.
dk1=$(fresh_env dk1; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh" && sed -n 's/^deps-key=//p' "$GITHUB_OUTPUT")
dr=$(fresh_env dr; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh" && sed -n 's/^deps-restore-key=//p' "$GITHUB_OUTPUT")
git -C "$REPO" show HEAD:crates/ply-core/src/lib.rs >"$KEYSRC/crates/ply-core/src/lib.rs"
dk0=$(fresh_env dk0; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh" && sed -n 's/^deps-key=//p' "$GITHUB_OUTPUT")
[ -n "$dk0" ] && [ "$dk0" = "$dk1" ] && ok "deps-key ignores a crate file change ($dk0)" || bad "deps-key changed with a crate edit: $dk0 vs $dk1"
case "$dk1" in "$dr"?*) ok "deps-restore-key is a prefix of deps-key" ;; *) bad "restore key $dr is not a prefix of $dk1" ;; esac
echo "# lock change" >>"$KEYSRC/Cargo.lock"
dl=$(fresh_env dl; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh" && sed -n 's/^deps-key=//p' "$GITHUB_OUTPUT")
[ "$dl" != "$dk0" ] && ok "deps-key changes with Cargo.lock" || bad "deps-key unchanged after a Cargo.lock edit"
sed 's/^channel = .*/channel = "1.0.0"/' "$REPO/rust-toolchain.toml" >"$KEYSRC/rust-toolchain.toml"
dt=$(fresh_env dt; export GITHUB_ACTION_PATH=$KEYSRC; sh "$ACTION_DIR/source-key.sh" && sed -n 's/^deps-key=//p' "$GITHUB_OUTPUT")
case "$dt" in *-1.0.0-*) [ "$dt" != "$dl" ] && ok "deps-key names the toolchain channel" || bad "deps-key unchanged after a toolchain edit" ;; *) bad "deps-key lacks the channel: $dt" ;; esac

echo "== pr-report.sh"
REPORT=$ACTION_DIR/pr-report.sh
export PATH="$(dirname "$PLY_DEBUG"):$PATH"
FIX="$S/withply"; mkdir -p "$FIX" && cd "$FIX" && git init -q -b main && git config user.email t@t && git config user.name t && mkdir -p src docs
printf 'pub fn charge(amount: u64) -> u64 {\n    amount\n}\n' >src/lib.rs
printf -- '---\nid: inv/charge\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Charge once\n\n[[sym:charge]] bills the amount exactly once.\n' >docs/charge.md
ply ack >/dev/null && git add -A && git commit -qm init && git checkout -qb feature
printf 'pub fn charge(amount: u64) -> u64 {\n    amount * 2\n}\n' >src/lib.rs && git commit -qam change
cd "$S"

fresh_env p1; export PLY_BASE=main PLY_WORKDIR=$FIX GITHUB_SERVER_URL=https://github.com GITHUB_REPOSITORY=o/r GITHUB_RUN_ID=99 PLY_HEAD_SHA=deadbeef
out=$(sh "$REPORT" 2>&1); rc=$?; rp=$(sed -n 's/^report-path=//p' "$GITHUB_OUTPUT"); sp=$(sed -n 's/^summary-path=//p' "$GITHUB_OUTPUT"); ic=$(sed -n 's/^is-clean=//p' "$GITHUB_OUTPUT"); gf=$(sed -n 's/^gate-failed=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] \
  && grep -q "Evidence: Rule wording vs. code diff" "$GITHUB_STEP_SUMMARY" \
  && grep -q "+    amount \* 2" "$GITHUB_STEP_SUMMARY" \
  && [ -s "$rp" ] && [ -s "$sp" ] \
  && [ "$ic" = "false" ] \
  && [ "$gf" = "false" ] \
  && grep -q "#### Needs review (1)" "$rp" \
  && ! grep -q "Evidence: Rule wording vs. code diff" "$rp" \
  && grep -q "https://github.com/o/r/blob/deadbeef/src/lib.rs#L1" "$rp" \
  && grep -q "https://github.com/o/r/actions/runs/99" "$rp"; then
  ok "report splits triage comment from evidence job summary with clickable links"
else
  bad "report: rc=$rc ic=$ic gf=$gf $out"
fi

fresh_env p1b; export PLY_BASE=main PLY_WORKDIR=$FIX PLY_LINK_FILES=false PLY_FAIL_ON=binding GITHUB_SERVER_URL=https://github.com GITHUB_REPOSITORY=o/r PLY_HEAD_SHA=deadbeef
out=$(sh "$REPORT" 2>&1); rc=$?; gf=$(sed -n 's/^gate-failed=//p' "$GITHUB_OUTPUT"); rp=$(sed -n 's/^report-path=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] && [ "$gf" = "true" ] && ! grep -q "https://github.com/o/r/blob/" "$rp" && grep -q "Evidence: Rule wording vs. code diff" "$GITHUB_STEP_SUMMARY"; then
  ok "fail-on=binding sets gate-failed after writing report and link-files=false omits blob links"
else
  bad "p1b: rc=$rc gf=$gf $out"
fi

fresh_env p1c; export PLY_BASE=main PLY_WORKDIR=$FIX PLY_FAIL_ON=errors
out=$(sh "$REPORT" 2>&1); rc=$?; gf=$(sed -n 's/^gate-failed=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] && [ "$gf" = "false" ]; then
  ok "fail-on=errors passes on binding body drift warning"
else
  bad "p1c: rc=$rc gf=$gf $out"
fi

fresh_env p1d; export PLY_BASE=main PLY_WORKDIR=$FIX PLY_FAIL_ON=bogus
out=$(sh "$REPORT" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "fail-on must be" && ok "unknown fail-on fails loud" || bad "p1d: rc=$rc $out"

fresh_env p1q; export PLY_BASE=main PLY_WORKDIR=$FIX PLY_QUIET_WHEN_CLEAN=yes
out=$(sh "$REPORT" 2>&1); rc=$?
[ $rc -ne 0 ] && echo "$out" | grep -q "quiet-when-clean must be" && ok "unknown quiet-when-clean fails loud" || bad "p1q: rc=$rc $out"

# Monorepo subdirectory with special chars encodes link prefix cleanly.
MONO="$S/mono"; mkdir -p "$MONO/apps/(billing)/src" "$MONO/apps/(billing)/docs"
(cd "$MONO" && git init -q -b main && git config user.email t@t && git config user.name t)
printf '[project]\nname = "billing"\n' >"$MONO/apps/(billing)/ply.toml"
printf 'pub fn bill(n: u64) -> u64 { n }\n' >"$MONO/apps/(billing)/src/lib.rs"
printf -- '---\nid: inv/bill\nkind: invariant\nstatus: active\nauthority: binding\n---\n\n# Bill\n\n[[sym:bill]] bills once.\n' >"$MONO/apps/(billing)/docs/bill.md"
(cd "$MONO/apps/(billing)" && ply ack >/dev/null && git add -A && git commit -qm init && git checkout -qb feat)
printf 'pub fn bill(n: u64) -> u64 { n + 1 }\n' >"$MONO/apps/(billing)/src/lib.rs"
(cd "$MONO" && git commit -qam change)
fresh_env p1m; export PLY_BASE=main PLY_WORKDIR="$MONO/apps/(billing)" GITHUB_SERVER_URL=https://github.com GITHUB_REPOSITORY=o/r PLY_HEAD_SHA=abc123
out=$(sh "$REPORT" 2>&1); rc=$?; rp=$(sed -n 's/^report-path=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] && grep -q "https://github.com/o/r/blob/abc123/apps/%28billing%29/src/lib.rs#L1" "$rp"; then
  ok "monorepo working-directory with special characters encodes clickable blob links"
else
  bad "p1m: rc=$rc $out"
fi

# Non-gate crash (exit 101) is never misclassified as gate-failed=true.
CRASH_BIN="$S/crash-bin"; mkdir -p "$CRASH_BIN"
printf '#!/bin/sh\necho "partial output"\nexit 101\n' >"$CRASH_BIN/ply"; chmod +x "$CRASH_BIN/ply"
fresh_env p1x; export PLY_BASE=main PLY_WORKDIR=$FIX PLY_FAIL_ON=binding
out=$(PATH="$CRASH_BIN:$PATH" sh "$REPORT" 2>&1); rc=$?
[ $rc -eq 101 ] && ! grep -q "gate-failed=true" "$GITHUB_OUTPUT" && ok "non-gate crash exits loudly instead of setting gate-failed" || bad "p1x: rc=$rc $out"

git -C "$FIX" checkout -q main
fresh_env p1e; export PLY_BASE=main PLY_WORKDIR=$FIX
out=$(sh "$REPORT" 2>&1); rc=$?; ic=$(sed -n 's/^is-clean=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] && [ "$ic" = "true" ] && echo "$out" | grep -q "No anchored code changed"; then
  ok "clean branch sets is-clean=true and says that no anchored code changed"
else
  bad "p1e: rc=$rc ic=$ic $out"
fi

# A change to files that no doc anchors touches nothing documented either, so
# quiet-when-clean must still skip the comment, and the line must say that Ply
# tracks none of them. Drift that is only a note isn't clean, whatever the count says.
git -C "$FIX" checkout -qb untracked main
echo "echo hi" >"$FIX/run.sh"; git -C "$FIX" add run.sh; git -C "$FIX" commit -qm untracked
fresh_env p1u; export PLY_BASE=main PLY_WORKDIR=$FIX
out=$(sh "$REPORT" 2>&1); rc=$?; ic=$(sed -n 's/^is-clean=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] && [ "$ic" = "true" ] && echo "$out" | grep -q "No tracked files changed" \
  && echo "$out" | grep -q "in 0 of the 1 changed file"; then
  ok "a change to untracked files sets is-clean=true and says that none is tracked"
else
  bad "p1u: rc=$rc ic=$ic $out"
fi
git -C "$FIX" checkout -qb note main
printf '# Note\n\n[[sym:helper]]\n' >"$FIX/docs/note.md"; echo "pub fn helper() -> u8 { 1 }" >"$FIX/src/helper.rs"
(cd "$FIX" && ply ack >/dev/null && git add -A && git commit -qm "advisory doc")
git -C "$FIX" checkout -qb note-drift; echo "pub fn helper() -> u8 { 2 }" >"$FIX/src/helper.rs"; git -C "$FIX" commit -qam drift
fresh_env p1n; export PLY_BASE=note PLY_WORKDIR=$FIX
out=$(sh "$REPORT" 2>&1); rc=$?; ic=$(sed -n 's/^is-clean=//p' "$GITHUB_OUTPUT")
if [ $rc -eq 0 ] && [ "$ic" = "false" ] && echo "$out" | grep -q "No binding rules affected"; then
  ok "drift that is a note sets is-clean=false"
else
  bad "p1n: rc=$rc ic=$ic $out"
fi
git -C "$FIX" checkout -q feature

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
