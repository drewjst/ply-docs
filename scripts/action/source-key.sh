#!/bin/sh
# Sets two step outputs for the PR report action: `action-path`, the
# action's own checkout, which a nested `uses:` step can't read reliably from
# github.action_path, and `key`, the cache key for the ply binary. The key
# hashes the action's own Rust source, toolchain pin, and lockfile, so a
# cached binary is reused only for identical source.
set -eu

cd "${GITHUB_ACTION_PATH:?GITHUB_ACTION_PATH is required}"

if command -v sha256sum >/dev/null 2>&1; then
  hash_cmd="sha256sum"
else
  hash_cmd="shasum -a 256"
fi

digest=$(
  {
    for f in Cargo.lock Cargo.toml rust-toolchain.toml; do
      printf '%s\n' "$f"
      cat "$f"
    done
    find crates -type f | LC_ALL=C sort | while IFS= read -r f; do
      printf '%s\n' "$f"
      cat "$f"
    done
  } | $hash_cmd | cut -c1-16
)

echo "action-path=$GITHUB_ACTION_PATH" >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
echo "key=ply-${RUNNER_OS:-unknown}-${RUNNER_ARCH:-unknown}-$digest" >>"${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}"
