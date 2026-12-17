#!/bin/sh
# Fails when the workflow examples that users copy drift from this
# repository's own workflows or from each other. scripts/check.sh runs it, and
# scripts/check-workflow-examples.test.sh shows that it fails on each kind of
# drift.
#
# - Every `actions/checkout` in .github/workflows/ uses one pin: a commit SHA
#   with a `# v<version>` comment. Every `actions/checkout` in the README.md
#   example uses exactly that pin, comment included.
# - Every `actions/checkout` in web/landing/index.html uses the same major
#   version, such as `actions/checkout@v7`.
# - Every `innerply/ply@v<version>` and `innerply/ply/releases/tag/v<version>`
#   in README.md and web/landing/index.html, and the version in the landing
#   page's header, name one release tag.
# - That tag isn't newer than the workspace version in Cargo.toml.
#
# A release pull request bumps the workspace version before its tag exists.
# The examples must name a tag that users can pin, so they may lag the
# workspace version, and the check fails only when they name a newer one. The
# release pull request leaves them at the previous tag, and a pull request
# after the release workflow publishes the new tag moves them to it. Rejected:
# requiring the tag to equal the workspace version, which puts a tag that
# doesn't exist yet into the example on main from the merge of the release pull
# request until the release is published, or for good if the release fails.
# The cost: this check can't tell when the examples still name the previous
# release after the new one is out. It reads no git tags, so that its result
# doesn't depend on how deep the checkout is.
#
# Usage: scripts/check-workflow-examples.sh [repository-root]
set -eu
cd "${1:-$(dirname "$0")/..}"

readme=README.md
landing=web/landing/index.html
errors=0
err() {
  echo "error: $*" >&2
  errors=$((errors + 1))
}

# $1: an extended regular expression; the rest: files. Prints every match,
# one per line, as "file: match".
matches() {
  re=$1
  shift
  awk -v re="$re" '{
    s = $0
    while (match(s, re)) {
      print FILENAME ": " substr(s, RSTART, RLENGTH)
      s = substr(s, RSTART + RLENGTH)
    }
  }' "$@"
}
# Drops the "file: " prefix and keeps each value once.
values() { sed 's/^[^:]*: //' | sort -u; }

for f in "$readme" "$landing" Cargo.toml; do
  [ -f "$f" ] || { echo "error: $f is missing" >&2; exit 1; }
done
workflows=$(ls .github/workflows/*.yml .github/workflows/*.yaml 2>/dev/null || true)
[ -n "$workflows" ] || { echo "error: no workflows in .github/workflows" >&2; exit 1; }

# A character of a ref. A ref ends at a space or at the markup around it.
refc='[^] <"`)]'

# --- actions/checkout
# shellcheck disable=SC2086 # one workflow file per word.
wf_found=$(matches "actions/checkout@$refc+( # v[0-9][^ ]*)?" $workflows)
wf_pins=$(printf '%s\n' "$wf_found" | values)
pin=""
major=""
if [ -z "$wf_found" ]; then
  err "no workflow in .github/workflows uses actions/checkout, so there is no pin to compare the examples with"
elif [ "$(printf '%s\n' "$wf_pins" | wc -l)" -ne 1 ]; then
  err "the workflows use more than one actions/checkout pin; use one:"
  printf '%s\n' "$wf_found" | sort -u >&2
else
  pin=$wf_pins
  sha_re='^actions/checkout@[0-9a-f]{40} # v[0-9]+(\.[0-9]+)*$'
  if printf '%s\n' "$pin" | grep -Eq "$sha_re"; then
    major=$(printf '%s\n' "$pin" | sed 's/.* # v\([0-9]*\).*/\1/')
  else
    err "the workflows' pin '$pin' isn't a commit SHA followed by a '# v<version>' comment"
  fi
fi

readme_found=$(matches "actions/checkout@$refc+( # v[0-9][^ ]*)?" "$readme")
if [ -z "$readme_found" ]; then
  err "$readme has no actions/checkout example"
elif [ -n "$pin" ]; then
  others=$(printf '%s\n' "$readme_found" | awk -v pin="$pin" '{ v = $0; sub(/^[^:]*: /, "", v); if (v != pin) print }')
  if [ -n "$others" ]; then
    err "the $readme example doesn't use the workflows' pin '$pin':"
    printf '%s\n' "$others" >&2
  fi
fi

landing_found=$(matches "actions/checkout@$refc+" "$landing")
if [ -z "$landing_found" ]; then
  err "$landing has no actions/checkout example"
elif [ -n "$major" ]; then
  for value in $(printf '%s\n' "$landing_found" | values); do
    case "$value" in
      "actions/checkout@v$major" | "actions/checkout@v$major."*) ;;
      *) err "$landing uses '$value', but the workflows use major version v$major ('$pin')" ;;
    esac
  done
fi

# --- innerply/ply release tag
tag_re="innerply/ply(@|/releases/tag/)v[0-9]$refc*"
readme_tags=$(matches "$tag_re" "$readme")
landing_tags=$(matches "$tag_re" "$landing")
header=$(sed -n 's/.*class="brand-pkg">\([^<]*\)<.*/\1/p' "$landing")
[ -n "$readme_tags" ] || err "$readme has no innerply/ply@v<version> example"
[ -n "$landing_tags" ] || err "$landing has no innerply/ply@v<version> example"
[ "$(printf '%s' "$header" | grep -c .)" -eq 1 ] || err "$landing should have one brand-pkg version in its header, not '$header'"

all_tags=$(
  {
    printf '%s\n' "$readme_tags" "$landing_tags" | sed -n 's/^\([^:]*\): innerply\/ply[@/a-z]*\(v.*\)$/\1: \2/p'
    [ -z "$header" ] || echo "$landing header: $header"
  }
)
tags=$(printf '%s\n' "$all_tags" | values)
tag=""
if [ -n "$tags" ] && [ "$(printf '%s\n' "$tags" | wc -l)" -ne 1 ]; then
  err "README.md and the landing page name more than one release; use one tag:"
  printf '%s\n' "$all_tags" | sort -u >&2
elif [ -n "$tags" ]; then
  tag=$tags
fi

# --- the tag against the workspace version
workspace=$(sed -n '/^\[workspace.package\]/,/^\[/s/^version *= *"\(.*\)"$/\1/p' Cargo.toml)
# $1: a version, with or without a leading v. Prints "major minor patch".
core() { printf '%s\n' "${1#v}" | sed -n 's/^\([0-9][0-9]*\)\.\([0-9][0-9]*\)\.\([0-9][0-9]*\).*/\1 \2 \3/p'; }
if [ -n "$tag" ]; then
  tag_core=$(core "$tag")
  ws_core=$(core "$workspace")
  if [ -z "$tag_core" ]; then
    err "the examples' tag '$tag' isn't v<major>.<minor>.<patch>"
  elif [ -z "$ws_core" ]; then
    err "cannot read the workspace version from Cargo.toml ('$workspace')"
  else
    # shellcheck disable=SC2086 # split into three numbers on purpose.
    newer=$(echo $tag_core $ws_core | awk '{ print ($1 > $4 || ($1 == $4 && ($2 > $5 || ($2 == $5 && $3 > $6)))) }')
    [ "$newer" -eq 0 ] || err "the examples name $tag, which is newer than the workspace version $workspace in Cargo.toml"
  fi
fi

if [ "$errors" -ne 0 ]; then
  echo "$errors workflow example check(s) failed" >&2
  exit 1
fi
echo "ok: actions/checkout pin '$pin' (landing page v$major), innerply/ply $tag, workspace $workspace"
