#!/bin/sh
# Shows that scripts/check-workflow-examples.sh fails on each kind of drift it
# names, and passes on this repository and on a release pull request that
# moves the examples with the workspace version.
# scripts/check.sh runs this file.
#
# Each case copies the files the check reads into a temporary repository,
# makes one edit, and runs the check there. An edit that changes nothing fails
# the case, so a pattern that stops matching can't make a case pass.
set -u
REPO=$(cd "$(dirname "$0")/.." && pwd)
CHECK=$REPO/scripts/check-workflow-examples.sh
S=$(mktemp -d "${TMPDIR:-/tmp}/ply-examples-test.XXXXXX")
trap 'rm -rf "$S"' EXIT
pass=0
failn=0
ok() { pass=$((pass + 1)); echo "PASS: $*"; }
bad() { failn=$((failn + 1)); echo "FAIL: $*"; }

# $1: case name. Copies the inputs into $S/$1 and prints that path.
fresh() {
  d=$S/$1
  mkdir -p "$d/.github/workflows" "$d/web/landing"
  cp "$REPO/README.md" "$REPO/Cargo.toml" "$d/"
  cp "$REPO/web/landing/index.html" "$d/web/landing/"
  cp "$REPO"/.github/workflows/*.yml "$d/.github/workflows/"
  echo "$d"
}
# $1: file, $2: sed script. Fails the run if the edit changed nothing.
edit() {
  sed "$2" "$1" >"$1.new"
  if cmp -s "$1" "$1.new"; then
    echo "test setup: '$2' changed nothing in $1" >&2
    exit 1
  fi
  mv "$1.new" "$1"
}
# $1: case directory, $2: what the error must say. The check must fail.
expect_fail() {
  out=$(sh "$CHECK" "$1" 2>&1)
  rc=$?
  if [ $rc -ne 0 ] && printf '%s\n' "$out" | grep -qF -- "$2"; then ok "$(basename "$1"): $2"; else bad "$(basename "$1"): rc=$rc, want '$2': $out"; fi
}
expect_pass() {
  out=$(sh "$CHECK" "$1" 2>&1)
  rc=$?
  if [ $rc -eq 0 ]; then ok "$(basename "$1") passes"; else bad "$(basename "$1"): rc=$rc $out"; fi
}

expect_pass "$REPO"
expect_pass "$(fresh unchanged)"

d=$(fresh readme-sha)
edit "$d/README.md" 's/actions\/checkout@[0-9a-f]\{40\}/actions\/checkout@0000000000000000000000000000000000000000/'
expect_fail "$d" "the README.md example doesn't use the workflows' pin"

d=$(fresh readme-comment)
edit "$d/README.md" 's/\(actions\/checkout@[0-9a-f]\{40\} # v\)[0-9.]*/\1999.0.0/'
expect_fail "$d" "the README.md example doesn't use the workflows' pin"

d=$(fresh readme-no-example)
edit "$d/README.md" '/actions\/checkout@/d'
expect_fail "$d" "README.md has no actions/checkout example"

d=$(fresh workflows-disagree)
edit "$d/.github/workflows/audit.yml" 's/actions\/checkout@[0-9a-f]\{40\}/actions\/checkout@1111111111111111111111111111111111111111/'
expect_fail "$d" "the workflows use more than one actions/checkout pin"

d=$(fresh workflow-tag-pin)
for f in "$d"/.github/workflows/*.yml; do
  edit "$f" 's/actions\/checkout@[0-9a-f]\{40\} # \(v[0-9]*\).*/actions\/checkout@\1/'
done
expect_fail "$d" "isn't a commit SHA followed by a '# v<version>' comment"

d=$(fresh landing-major)
edit "$d/web/landing/index.html" 's/actions\/checkout@v[0-9]*/actions\/checkout@v1/'
expect_fail "$d" "web/landing/index.html uses 'actions/checkout@v1', but the workflows use major version"

d=$(fresh landing-no-checkout)
edit "$d/web/landing/index.html" '/actions\/checkout@/d'
expect_fail "$d" "web/landing/index.html has no actions/checkout example"

d=$(fresh readme-tag)
edit "$d/README.md" 's/innerply\/ply@v[0-9][0-9.]*/innerply\/ply@v0.0.1/g'
expect_fail "$d" "name more than one release"

d=$(fresh readme-release-link)
edit "$d/README.md" 's/innerply\/ply\/releases\/tag\/v[0-9][0-9.]*/innerply\/ply\/releases\/tag\/v0.0.1/'
expect_fail "$d" "name more than one release"

d=$(fresh landing-tag)
edit "$d/web/landing/index.html" 's/innerply\/ply@v[0-9][0-9.]*/innerply\/ply@v0.0.1/'
expect_fail "$d" "name more than one release"

d=$(fresh landing-header)
edit "$d/web/landing/index.html" 's/\(class="brand-pkg">\)[^<]*/\1v0.0.1/'
expect_fail "$d" "name more than one release"

d=$(fresh landing-no-header)
edit "$d/web/landing/index.html" '/class="brand-pkg">/d'
expect_fail "$d" "should have one brand-pkg version in its header"

d=$(fresh landing-no-tag)
edit "$d/web/landing/index.html" '/innerply\/ply@v/d'
expect_fail "$d" "web/landing/index.html has no innerply/ply@v<version> example"

# Every example names v99.0.0, which the workspace version isn't.
d=$(fresh tag-ahead)
edit "$d/README.md" 's/innerply\/ply@v[0-9][0-9.]*/innerply\/ply@v99.0.0/g'
edit "$d/README.md" 's/innerply\/ply\/releases\/tag\/v[0-9][0-9.]*/innerply\/ply\/releases\/tag\/v99.0.0/g'
edit "$d/web/landing/index.html" 's/innerply\/ply@v[0-9][0-9.]*/innerply\/ply@v99.0.0/g'
edit "$d/web/landing/index.html" 's/\(class="brand-pkg">\)[^<]*/\1v99.0.0/'
expect_fail "$d" "the examples name v99.0.0, but the workspace version in Cargo.toml is"

# A release pull request that bumps the workspace version and leaves every
# example at the previous tag fails: the examples would stay behind.
d=$(fresh release-pr-examples-behind)
edit "$d/Cargo.toml" '/^\[workspace.package\]/,/^\[/s/^version *= *".*"$/version = "99.0.0"/'
expect_fail "$d" "but the workspace version in Cargo.toml is 99.0.0"

# A release pull request that moves every example with the workspace version
# passes; see the check's comment.
d=$(fresh release-pr)
edit "$d/Cargo.toml" '/^\[workspace.package\]/,/^\[/s/^version *= *".*"$/version = "99.0.0"/'
edit "$d/README.md" 's/innerply\/ply@v[0-9][0-9.]*/innerply\/ply@v99.0.0/g'
edit "$d/README.md" 's/innerply\/ply\/releases\/tag\/v[0-9][0-9.]*/innerply\/ply\/releases\/tag\/v99.0.0/g'
edit "$d/web/landing/index.html" 's/innerply\/ply@v[0-9][0-9.]*/innerply\/ply@v99.0.0/g'
edit "$d/web/landing/index.html" 's/\(class="brand-pkg">\)[^<]*/\1v99.0.0/'
expect_pass "$d"

echo
echo "$pass passed, $failn failed"
[ "$failn" -eq 0 ]
