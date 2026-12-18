#!/usr/bin/env node
// The rules of ADR-007 (docs/adrs/007-one-ui-stack.md) that need no installed
// package, so they run on every machine and offline:
//
//   - web/package.json names only packages in web/allowed-packages.txt, each
//     with an exact version.
//   - Only a component file imports the primitive library.
//   - A custom component starts with the reason it exists.
//   - A color value appears only in the tokens file.
//   - Source under web/ is TypeScript.
//
// It also decides whether a change needs the checks that do need the installed
// packages (type check, lint, format, tests), which scripts/check-ui.sh runs.
//
// Usage: node scripts/ui/rules.js check
//        node scripts/ui/rules.js needs-toolchain
'use strict';
const { execFileSync } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const ALLOWED_LIST = 'web/allowed-packages.txt';
const TOKENS_FILE = 'web/src/app/theme.css';
const PRIMITIVE_LIBRARY = '@base-ui/react';
// Registry components and custom components wrap the primitives. Every other
// file uses those wrappers.
const COMPONENT_DIRS = ['web/src/components/ui/', 'web/src/components/custom/'];
const CUSTOM_DIR = 'web/src/components/custom/';
// The hand-written pages. docs/specs/v0.4.x-common-ui-stack.md replaces
// them, and until then no rule here reads them.
const LEGACY_DIRS = ['web/docs/', 'web/landing/', 'web/shared/'];
// Tools that read their config only from a JavaScript file. web/package.json
// sets no "type", because that would also change how Node.js loads the
// hand-written scripts in web/docs/, so an ES module config is an .mjs file.
const JS_CONFIG_FILES = ['web/eslint.config.mjs'];
// A change under one of these needs the installed packages.
const TOOLCHAIN_PATHS = ['web/', 'crates/ply-ui/assets/', 'scripts/ui/', 'scripts/check-ui.sh', '.node-version'];
const DEPENDENCY_FIELDS = ['dependencies', 'devDependencies', 'peerDependencies', 'optionalDependencies'];

const isLegacy = (file) => LEGACY_DIRS.some((dir) => file.startsWith(dir));
const isTest = (file) => /\.test\.tsx?$/.test(file);

// The allowed list: one `name: purpose` per line. A package with no stated
// purpose isn't allowed, because the purpose is what a reviewer reads.
function parseAllowed(text) {
  const allowed = new Map();
  const errors = [];
  text.split('\n').forEach((raw, i) => {
    const line = raw.trim();
    if (!line || line.startsWith('#')) return;
    const at = line.indexOf(': ');
    const name = at < 0 ? line.replace(/:$/, '') : line.slice(0, at);
    const purpose = at < 0 ? '' : line.slice(at + 2).trim();
    if (!purpose) {
      errors.push(`${ALLOWED_LIST}:${i + 1}: "${name}" has no purpose; write it as "name: what it is for"`);
    } else if (allowed.has(name)) {
      errors.push(`${ALLOWED_LIST}:${i + 1}: "${name}" is listed twice`);
    } else {
      allowed.set(name, purpose);
    }
  });
  return { allowed, errors };
}

// An exact version is three numbers and an optional prerelease tag. A range,
// a tag such as "latest", a URL, and a path can each install something that
// the lockfile's reviewer never saw.
const EXACT_VERSION = /^\d+\.\d+\.\d+(?:-[0-9A-Za-z.-]+)?$/;

function checkPackages(file, pkg, allowed) {
  const errors = [];
  for (const field of DEPENDENCY_FIELDS) {
    for (const [name, version] of Object.entries(pkg[field] || {})) {
      if (!allowed.has(name)) {
        errors.push(
          `${file}: "${name}" in ${field} isn't in ${ALLOWED_LIST}. ` +
            'Use what the stack has first; if it lacks what you need, add the package to the list with its purpose.',
        );
      }
      if (!EXACT_VERSION.test(String(version))) {
        errors.push(`${file}: "${name}" has the version "${version}"; pin one exact version, such as "1.2.3"`);
      }
    }
  }
  return errors;
}

// Every way that a module names another: `from "x"`, `import "x"`,
// `import("x")`, and `require("x")`.
function importsOf(text) {
  const found = [];
  const pattern = /(?:\bfrom\s*|\bimport\s*\(\s*|\brequire\s*\(\s*|\bimport\s+)(["'])([^"']+)\1/g;
  for (const match of text.matchAll(pattern)) found.push(match[2]);
  return found;
}

function checkPrimitiveImport(file, text) {
  if (!/\.tsx?$/.test(file) || COMPONENT_DIRS.some((dir) => file.startsWith(dir))) return [];
  return importsOf(text)
    .filter((name) => name === PRIMITIVE_LIBRARY || name.startsWith(`${PRIMITIVE_LIBRARY}/`))
    .map(
      (name) =>
        `${file}: imports "${name}". Only a file in ${COMPONENT_DIRS.join(' or ')} imports the primitive library; ` +
        'use the component that wraps it, or add one.',
    );
}

// The first line of a custom component says what the standard options lack.
// The check can tell that a reason is there. Whether it is a good reason is
// for the reviewer.
function checkCustomReason(file, text) {
  if (!file.startsWith(CUSTOM_DIR) || !/\.tsx?$/.test(file) || isTest(file)) return [];
  const first = text.split('\n')[0];
  if (/^\/\/ Custom because: \S/.test(first)) return [];
  return [
    `${file}: a custom component starts with the line "// Custom because: <what the existing components, ` +
      'the shadcn registry, and Base UI lack>"',
  ];
}

// A color written as a hex value or a color function. A named color such as
// "red" isn't found: a word can't be told from prose.
const COLOR_FUNCTION = /\b(?:rgba?|hsla?|hwb|lab|lch|oklab|oklch)\(/;
const HEX_COLOR = /#(?:[0-9a-fA-F]{8}|[0-9a-fA-F]{6}|[0-9a-fA-F]{3,4})(?![0-9A-Za-z_-])/g;

function checkColors(file, text) {
  if (file === TOKENS_FILE || !/\.(?:tsx?|css)$/.test(file)) return [];
  const errors = [];
  text.split('\n').forEach((line, i) => {
    // A comment can name an issue, such as #123, which reads as a color.
    if (/^\s*(?:\/\/|\/\*|\*)/.test(line)) return;
    const fn = COLOR_FUNCTION.exec(line);
    // `href="#add"` is a link to a part of the page, not a color.
    const hex = [...line.matchAll(HEX_COLOR)].find((m) => !/href=["'{`]+$/.test(line.slice(0, m.index)));
    const found = fn ? fn[0] + '…)' : hex ? hex[0] : null;
    if (found) {
      errors.push(`${file}:${i + 1}: the color ${found} belongs in ${TOKENS_FILE}; use its token here`);
    }
  });
  return errors;
}

function checkSourceType(file) {
  if (!/\.(?:js|jsx|mjs|cjs)$/.test(file) || JS_CONFIG_FILES.includes(file)) return [];
  return [`${file}: source under web/ is TypeScript; rename it to .ts or .tsx and give it types`];
}

// All rules over a set of files. `read` returns a file's text.
function checkFiles(files, read) {
  const errors = [];
  let list;
  try {
    list = read(ALLOWED_LIST);
  } catch {
    return [`${ALLOWED_LIST} is missing; it lists every package that a package.json under web/ may name`];
  }
  const { allowed, errors: listErrors } = parseAllowed(list);
  errors.push(...listErrors);
  for (const file of files) {
    if (!file.startsWith('web/') || isLegacy(file)) continue;
    if (path.basename(file) === 'package.json') {
      errors.push(...checkPackages(file, JSON.parse(read(file)), allowed));
      continue;
    }
    errors.push(...checkSourceType(file));
    if (!/\.(?:tsx?|css)$/.test(file)) continue;
    const text = read(file);
    errors.push(...checkPrimitiveImport(file, text), ...checkCustomReason(file, text), ...checkColors(file, text));
  }
  return errors;
}

// Whether the checks that need the installed packages run. They are skipped
// only when it is certain that nothing they read has changed. Every doubt,
// and every CI run, runs them.
function decideToolchain({ env, changed }) {
  if (env.UI_CHECKS === 'always') return { run: true, reason: 'UI_CHECKS=always' };
  if (env.CI) return { run: true, reason: 'this is a CI run' };
  if (changed === null) return { run: true, reason: 'the change against origin/main is unknown' };
  // A path that ends in a slash is a folder. Every other one is one file.
  const watched = (file) => TOOLCHAIN_PATHS.some((p) => (p.endsWith('/') ? file.startsWith(p) : file === p));
  const hit = changed.find((file) => !isLegacy(file) && watched(file));
  if (hit) return { run: true, reason: `${hit} differs from origin/main` };
  return { run: false, reason: 'no file that they read differs from origin/main' };
}

function git(args) {
  return execFileSync('git', args, { encoding: 'utf8', stdio: ['ignore', 'pipe', 'ignore'] });
}
const lines = (text) => text.split('\n').filter(Boolean);

// Tracked files that are still on disk, and new files that git doesn't ignore.
function repoFiles(dir) {
  return lines(git(['ls-files', '--cached', '--others', '--exclude-standard', '--', dir])).filter((f) => fs.existsSync(f));
}

// Every path that differs from where this branch left origin/main: committed,
// staged, unstaged, and new. null when that commit can't be found.
function changedFiles() {
  try {
    const base = git(['merge-base', 'HEAD', 'origin/main']).trim();
    return [
      ...lines(git(['diff', '--name-only', base])),
      ...lines(git(['ls-files', '--others', '--exclude-standard'])),
    ];
  } catch {
    return null;
  }
}

function main(command) {
  process.chdir(path.resolve(__dirname, '..', '..'));
  if (command === 'check') {
    const files = repoFiles('web');
    const errors = checkFiles(files, (file) => fs.readFileSync(file, 'utf8'));
    for (const error of errors) console.error(error);
    if (errors.length) {
      console.error(`\n${errors.length} UI stack rule(s) broken. docs/adrs/007-one-ui-stack.md gives the reasons.`);
      process.exit(1);
    }
    console.log(`ok: ${files.filter((f) => !isLegacy(f)).length} files under web/ follow the UI stack rules`);
  } else if (command === 'needs-toolchain') {
    const { run, reason } = decideToolchain({ env: process.env, changed: changedFiles() });
    console.log(`${run ? 'run' : 'skip'}: ${reason}`);
  } else {
    console.error('usage: node scripts/ui/rules.js check | needs-toolchain');
    process.exit(2);
  }
}

if (require.main === module) main(process.argv[2]);

module.exports = {
  ALLOWED_LIST,
  TOKENS_FILE,
  parseAllowed,
  checkPackages,
  checkPrimitiveImport,
  checkCustomReason,
  checkColors,
  checkSourceType,
  checkFiles,
  decideToolchain,
};
