#!/bin/sh
# Installs the `ply` binary for the PR report action (action.yml) and puts it
# on PATH. The binary always matches the action's own source:
#
#   release: download the prebuilt binary attached to the GitHub release whose
#            tag is the action ref, and verify its SHA-256.
#   source:  build crates/ply-cli from the action's checkout with the toolchain
#            pinned in rust-toolchain.toml.
#   auto:    release when the action ref looks like a release tag (v*) and the
#            asset exists for this runner, otherwise source.
#
# With --plan, it installs nothing and sets the step output `source-build` to
# true when the mode would build from source, so action.yml restores the
# dependency cache only for a build. For auto on a release tag it plans a
# download; if the asset turns out to be missing, the fallback build runs
# without that cache.
#
# Environment (set by action.yml):
#   PLY_INSTALL        auto | release | source
#   PLY_BIN_DIR        directory that receives the binary (cached between runs)
#   PLY_ACTION_REPO    owner/name of the action repository (empty for `uses: ./`)
#   PLY_ACTION_REF     ref the caller pinned (empty for `uses: ./`)
#   PLY_RELEASE_BASE_URL  optional override of the release download base URL
#   GITHUB_ACTION_PATH, RUNNER_OS, RUNNER_ARCH, RUNNER_TEMP, GITHUB_PATH
set -eu

plan=false
[ "${1:-}" = --plan ] && plan=true

mode=${PLY_INSTALL:-auto}
bin_dir=${PLY_BIN_DIR:?PLY_BIN_DIR is required}
src=${GITHUB_ACTION_PATH:?GITHUB_ACTION_PATH is required}
repo=${PLY_ACTION_REPO:-}
ref=${PLY_ACTION_REF:-}

fail() {
  echo "::error title=Ply install::$*"
  exit 1
}

case "$mode" in
  auto | release | source) ;;
  *) fail "install must be auto, release, or source, not '$mode'" ;;
esac

if [ "${RUNNER_OS:-}" = Windows ]; then
  fail "Windows runners are not supported. Run this action on a Linux or macOS runner, for example ubuntu-latest."
fi

# Some runner versions leave github.action_repository and github.action_ref
# empty inside a composite action. A remote action is checked out at
# <runner>/_actions/<owner>/<repo>/<ref>, so read them from the path instead.
if [ -z "$repo" ] || [ -z "$ref" ]; then
  case "$src" in
    */_actions/*/*/*)
      rest=${src#*/_actions/}
      owner=${rest%%/*}
      rest=${rest#*/}
      name=${rest%%/*}
      repo=${repo:-$owner/$name}
      ref=${ref:-${rest#*/}}
      ;;
  esac
fi

if [ "$plan" = true ]; then
  case "$mode" in
    release) build=false ;;
    source) build=true ;;
    auto)
      case "$ref" in
        v[0-9]*) build=false ;;
        *) build=true ;;
      esac
      ;;
  esac
  echo "source-build=$build" >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
  exit 0
fi

sha256_check() {
  # $1: checksum file in `sha256sum` format, run from the file's directory.
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c "$1"
  else
    shasum -a 256 -c "$1"
  fi
}

release_target() {
  case "${RUNNER_OS:-}/${RUNNER_ARCH:-}" in
    Linux/X64) echo x86_64-unknown-linux-musl ;;
    Linux/ARM64) echo aarch64-unknown-linux-musl ;;
    macOS/X64) echo x86_64-apple-darwin ;;
    macOS/ARM64) echo aarch64-apple-darwin ;;
    *) echo "" ;;
  esac
}

# Prints nothing and returns 0 on success; returns 1 if the asset is missing.
install_release() {
  target=$(release_target)
  if [ -z "$target" ]; then
    echo "No prebuilt ply binary for ${RUNNER_OS:-unknown}/${RUNNER_ARCH:-unknown}."
    return 1
  fi
  if [ -z "$repo" ] || [ -z "$ref" ]; then
    echo "The action is not pinned to a release tag of a repository, so there is no release to download."
    return 1
  fi
  base_url=${PLY_RELEASE_BASE_URL:-https://github.com/$repo/releases/download}
  asset="ply-$target.tar.gz"
  work="${RUNNER_TEMP:?RUNNER_TEMP is required}/ply-release"
  rm -rf "$work"
  mkdir -p "$work"
  echo "Downloading $base_url/$ref/$asset"
  if ! curl -fsSL --retry 3 -o "$work/$asset" "$base_url/$ref/$asset"; then
    echo "Release asset $asset is not available for $ref."
    return 1
  fi
  if ! curl -fsSL --retry 3 -o "$work/$asset.sha256" "$base_url/$ref/$asset.sha256"; then
    fail "Release $ref has $asset but no $asset.sha256, so the download cannot be verified."
  fi
  (cd "$work" && sha256_check "$asset.sha256") || fail "Checksum mismatch for $asset from release $ref."
  tar -xzf "$work/$asset" -C "$work"
  [ -f "$work/ply" ] || fail "$asset from release $ref does not contain a ply binary."
  mkdir -p "$bin_dir"
  mv "$work/ply" "$bin_dir/ply"
  chmod +x "$bin_dir/ply"
  return 0
}

install_source() {
  [ -f "$src/crates/ply-cli/Cargo.toml" ] || fail "No crates/ply-cli in $src to build from."
  channel=$(sed -n 's/^channel *= *"\(.*\)"$/\1/p' "$src/rust-toolchain.toml")
  [ -n "$channel" ] || fail "Cannot read the toolchain channel from $src/rust-toolchain.toml."
  if command -v rustup >/dev/null 2>&1; then
    rustup toolchain install "$channel" --profile minimal --no-self-update
    cargo_cmd="cargo +$channel"
  elif command -v cargo >/dev/null 2>&1; then
    echo "::warning title=Ply install::rustup is not installed, so ply builds with $(cargo --version) instead of the pinned $channel."
    cargo_cmd="cargo"
  else
    fail "Building ply from source needs rustup or cargo on the runner. Pin the action to a release tag to download a prebuilt binary instead."
  fi
  root="${RUNNER_TEMP:?RUNNER_TEMP is required}/ply-install"
  # shellcheck disable=SC2086 # cargo_cmd is two words on purpose.
  $cargo_cmd install --locked --path "$src/crates/ply-cli" --root "$root" \
    --target-dir "${RUNNER_TEMP}/ply-target"
  mkdir -p "$bin_dir"
  mv "$root/bin/ply" "$bin_dir/ply"
}

if [ -x "$bin_dir/ply" ]; then
  echo "Using cached ply in $bin_dir."
else
  case "$mode" in
    release)
      install_release || fail "install is 'release', but no prebuilt binary could be downloaded. Pin the action to a release tag, or set install to 'auto'."
      ;;
    source)
      install_source
      ;;
    auto)
      case "$ref" in
        v[0-9]*)
          if ! install_release; then
            echo "::notice title=Ply install::No prebuilt binary for $ref on this runner; building ply from source."
            install_source
          fi
          ;;
        *) install_source ;;
      esac
      ;;
  esac
fi

echo "$bin_dir" >>"${GITHUB_PATH:?GITHUB_PATH is required}"
"$bin_dir/ply" --version
