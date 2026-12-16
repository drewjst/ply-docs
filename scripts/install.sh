#!/bin/sh
# Installs a prebuilt `ply` binary from a GitHub release, for people who don't
# have Rust. It downloads the archive for this machine, checks its SHA-256, and
# writes one file.
#
#   curl -fsSL https://raw.githubusercontent.com/innerply/ply/main/scripts/install.sh | sh
#
# The checksum comes from the same release as the archive, so it shows that the
# download is intact, not who built it. To check who built it, run
# `gh attestation verify` on the archive, as README.md describes.
#
# Environment:
#   PLY_VERSION           release tag to install, such as v0.1.0 (default: latest)
#   PLY_INSTALL_DIR       directory that receives `ply` (default: ~/.local/bin)
#   PLY_RELEASE_BASE_URL  override of https://github.com/innerply/ply/releases
set -eu

fail() {
  echo "ply install: $*" >&2
  exit 1
}

target() {
  os=$(uname -s)
  arch=$(uname -m)
  # A shell that runs under Rosetta reports x86_64 on an ARM Mac.
  if [ "$os/$arch" = Darwin/x86_64 ] && [ "$(sysctl -n hw.optional.arm64 2>/dev/null || echo 0)" = 1 ]; then
    arch=arm64
  fi
  case "$os/$arch" in
    Linux/x86_64 | Linux/amd64) echo x86_64-unknown-linux-musl ;;
    Linux/aarch64 | Linux/arm64) echo aarch64-unknown-linux-musl ;;
    Darwin/x86_64) echo x86_64-apple-darwin ;;
    Darwin/arm64) echo aarch64-apple-darwin ;;
    *) fail "no prebuilt binary for $os on $arch. Build from source: cargo install --locked --git https://github.com/innerply/ply ply-docs" ;;
  esac
}

sha256_check() {
  if command -v sha256sum >/dev/null 2>&1; then
    sha256sum -c "$1" >/dev/null 2>&1
  else
    shasum -a 256 -c "$1" >/dev/null 2>&1
  fi
}

# The whole script is read before anything runs, so a download that stops
# halfway runs nothing.
main() {
  command -v curl >/dev/null 2>&1 || fail "curl is required"
  command -v tar >/dev/null 2>&1 || fail "tar is required"
  asset="ply-$(target).tar.gz"
  base=${PLY_RELEASE_BASE_URL:-https://github.com/innerply/ply/releases}
  version=${PLY_VERSION:-}
  if [ -n "$version" ]; then
    url="$base/download/$version/$asset"
  else
    url="$base/latest/download/$asset"
  fi
  dir=${PLY_INSTALL_DIR:-${HOME:?HOME is not set, so set PLY_INSTALL_DIR}/.local/bin}

  work=$(mktemp -d "${TMPDIR:-/tmp}/ply-install.XXXXXX")
  trap 'rm -rf "$work"' EXIT
  echo "Downloading $url"
  curl -fsSL --retry 3 -o "$work/$asset" "$url" ||
    fail "can't download $url. Check that the release exists: https://github.com/innerply/ply/releases"
  curl -fsSL --retry 3 -o "$work/$asset.sha256" "$url.sha256" ||
    fail "can't download $asset.sha256, so the archive can't be verified"
  # A checksum file that names another file would leave the archive unchecked.
  grep -q "^[0-9a-f]\{64\}  $asset\$" "$work/$asset.sha256" ||
    fail "$asset.sha256 doesn't hold a checksum of $asset"
  (cd "$work" && sha256_check "$asset.sha256") || fail "checksum mismatch for $asset; nothing was installed"
  tar -xzf "$work/$asset" -C "$work" ply || fail "$asset doesn't contain ply"
  chmod +x "$work/ply"
  installed=$("$work/ply" --version) || fail "the downloaded ply doesn't run on this machine; nothing was installed"

  mkdir -p "$dir"
  # Staged next to the target and renamed, so a `ply` that is running keeps
  # its file and a failed copy never leaves half a binary behind.
  staged="$dir/.ply-install.$$"
  trap 'rm -rf "$work"; rm -f "$staged"' EXIT
  cp "$work/ply" "$staged"
  mv -f "$staged" "$dir/ply"
  echo "Installed $installed to $dir/ply"
  case ":${PATH:-}:" in
    *":$dir:"*) ;;
    *) echo "$dir isn't on your PATH. Add it: export PATH=\"$dir:\$PATH\"" ;;
  esac
}

main "$@"
