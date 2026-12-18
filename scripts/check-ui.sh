#!/bin/sh
# The checks of the UI stack (docs/adrs/007-one-ui-stack.md).
# scripts/check.sh runs this script; run it alone after a change under web/.
#
# The rules in scripts/ui/rules.js need no installed package, so they always
# run. The type check, the linter, the formatter, and the component tests need
# `npm ci`, which needs a network the first time. They run when a file that
# they read differs from origin/main, and on every CI run. To run them
# anyway, set UI_CHECKS=always.
#
# Usage: scripts/check-ui.sh            run the checks
#        scripts/check-ui.sh --skipped  print why the installed-package checks
#                                       are skipped, or nothing if they run
set -eu
cd "$(dirname "$0")/.."

if ! command -v node >/dev/null 2>&1; then
  echo "node is not installed, so the UI stack rules are unchecked" >&2
  exit 1
fi

decision=$(node scripts/ui/rules.js needs-toolchain)

if [ "${1:-}" = "--skipped" ]; then
  case "$decision" in
    skip:*) echo "${decision#skip: }" ;;
  esac
  exit 0
fi

node scripts/ui/rules.test.js
node scripts/ui/rules.js check

case "$decision" in
  skip:*)
    echo "skipped the type check, lint, format check, and component tests of web/: ${decision#skip: }"
    exit 0
    ;;
esac
echo "running the type check, lint, format check, and component tests of web/: ${decision#run: }"

want=$(cat .node-version)
have=$(node --version)
if [ "${have%%.*}" != "v${want%%.*}" ]; then
  echo "web/ needs Node.js ${want%%.*} (.node-version says $want), and this is $have" >&2
  exit 1
fi

npm --prefix web ci --no-audit --no-fund
npm --prefix web run format:check
npm --prefix web run typecheck
npm --prefix web run lint
npm --prefix web run test
