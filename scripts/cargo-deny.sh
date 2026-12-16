#!/bin/sh
# Both CI jobs run on x86_64 Ubuntu. Use the upstream release directly so
# Docker Hub rate limits can't block checks before checkout.
set -eu

# Update the version and the release asset's SHA-256 together.
version=0.22.2
sha256=9f831cfb5d03a5093c0810091a7bd3b5e4724a1288cbe5718d8ce8cef2590adf
asset="cargo-deny-$version-x86_64-unknown-linux-musl"
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

curl -fsSL --retry 3 -o "$work/$asset.tar.gz" \
  "https://github.com/EmbarkStudios/cargo-deny/releases/download/$version/$asset.tar.gz"
(cd "$work" && echo "$sha256  $asset.tar.gz" | sha256sum -c -)
tar -xzf "$work/$asset.tar.gz" -C "$work" "$asset/cargo-deny"
"$work/$asset/cargo-deny" --all-features check "$@"
