#!/bin/sh
# Sets step outputs for the PR report action:
#
#   action-path       the action's own checkout, which a nested `uses:` step
#                     can't read reliably from github.action_path.
#   key               the cache key for the ply binary. It hashes the action's
#                     Rust source, toolchain pin, and lockfile, so a cached
#                     binary is reused only for identical source.
#   deps-key          the cache key for compiled dependencies: the toolchain
#                     channel and a hash of Cargo.lock and Cargo.toml. A change
#                     under crates/ misses `key` but hits this one, so the build
#                     recompiles only the workspace crates.
#   deps-restore-key  the deps-key prefix for the same toolchain, so a lockfile
#                     change starts from the previous dependencies.
set -eu

cd "${GITHUB_ACTION_PATH:?GITHUB_ACTION_PATH is required}"

if command -v sha256sum >/dev/null 2>&1; then
  hash_cmd="sha256sum"
else
  hash_cmd="shasum -a 256"
fi

channel=$(sed -n 's/^channel *= *"\(.*\)"$/\1/p' rust-toolchain.toml)
[ -n "$channel" ] || {
  echo "::error title=Ply install::Cannot read the toolchain channel from rust-toolchain.toml."
  exit 1
}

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

deps_digest=$(
  for f in Cargo.lock Cargo.toml; do
    printf '%s\n' "$f"
    cat "$f"
  done | $hash_cmd | cut -c1-16
)

platform="${RUNNER_OS:-unknown}-${RUNNER_ARCH:-unknown}"
out=${GITHUB_OUTPUT:?GITHUB_OUTPUT is required}
{
  echo "action-path=$GITHUB_ACTION_PATH"
  echo "key=ply-$platform-$digest"
  echo "deps-key=ply-deps-$platform-$channel-$deps_digest"
  echo "deps-restore-key=ply-deps-$platform-$channel-"
} >>"$out"
