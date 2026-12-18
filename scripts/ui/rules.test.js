// Tests for scripts/ui/rules.js. Each rule gets an input that breaks it, so a
// rule can't pass because it stopped reading, and an input that keeps it, so
// it can't fail everything.
//
// Run with node scripts/ui/rules.test.js.
'use strict';
const assert = require('node:assert/strict');
const rules = require('./rules.js');

let passed = 0;
function test(name, fn) {
  try { fn(); passed++; console.log(`PASS: ${name}`); }
  catch (e) { console.log(`FAIL: ${name}: ${e.message}`); process.exitCode = 1; }
}
// The one error that `errors` must hold, matched against `pattern`.
function oneError(errors, pattern) {
  assert.equal(errors.length, 1, `expected one error, got ${JSON.stringify(errors)}`);
  assert.match(errors[0], pattern);
}
const none = (errors) => assert.deepEqual(errors, []);

const LIST = '# a comment\n\nreact: the UI library\nvitest: runs the tests\n';
const { allowed } = rules.parseAllowed(LIST);

// A repository as a map from path to text, for checkFiles.
function repo(files) {
  const all = { [rules.ALLOWED_LIST]: LIST, ...files };
  return rules.checkFiles(Object.keys(all), (file) => {
    if (!(file in all)) throw new Error(`no file ${file}`);
    return all[file];
  });
}
const pkg = (deps) => JSON.stringify({ dependencies: deps });

// --- the allowed list -------------------------------------------------------

test('ui_check_rejects_an_unlisted_package', () => {
  oneError(rules.checkPackages('web/package.json', { dependencies: { 'left-pad': '1.3.0' } }, allowed), /"left-pad" in dependencies isn't in web\/allowed-packages\.txt/);
  oneError(rules.checkPackages('web/package.json', { devDependencies: { sonner: '2.0.8' } }, allowed), /"sonner" in devDependencies/);
  none(rules.checkPackages('web/package.json', { dependencies: { react: '19.3.1' }, devDependencies: { vitest: '5.1.2' } }, allowed));
});

test('ui_check_rejects_a_version_range', () => {
  for (const version of ['^19.3.1', '~19.3.1', '>=19', '19.x', '19', 'latest', '*', '', 'github:facebook/react', 'file:../react']) {
    oneError(rules.checkPackages('web/package.json', { dependencies: { react: version } }, allowed), /pin one exact version/);
  }
  none(rules.checkPackages('web/package.json', { dependencies: { react: '19.3.1' } }, allowed));
  none(rules.checkPackages('web/package.json', { dependencies: { react: '20.0.0-rc.1' } }, allowed));
});

test('a package on the list needs a purpose, and is listed once', () => {
  oneError(rules.parseAllowed('react\n').errors, /"react" has no purpose/);
  oneError(rules.parseAllowed('react:\n').errors, /"react" has no purpose/);
  oneError(rules.parseAllowed('react: a\nreact: b\n').errors, /listed twice/);
  assert.equal(rules.parseAllowed('react\n').allowed.has('react'), false, 'a package with no purpose is not allowed');
  none(rules.parseAllowed(LIST).errors);
  assert.deepEqual([...allowed.keys()], ['react', 'vitest']);
});

// --- imports ----------------------------------------------------------------

test('ui_check_rejects_a_primitive_import_outside_ui', () => {
  const forms = [
    'import { Dialog } from "@base-ui/react/dialog"\n',
    "import { Dialog } from '@base-ui/react'\n",
    'import "@base-ui/react/dialog"\n',
    'const d = await import("@base-ui/react/dialog")\n',
    'const d = require("@base-ui/react/dialog")\n',
    'import {\n  Dialog,\n} from "@base-ui/react/dialog"\n',
  ];
  for (const text of forms) {
    oneError(rules.checkPrimitiveImport('web/src/app/page.tsx', text), /imports "@base-ui\/react/);
  }
  none(rules.checkPrimitiveImport('web/src/components/ui/dialog.tsx', forms[0]));
  none(rules.checkPrimitiveImport('web/src/components/custom/graph.tsx', forms[0]));
  // A component outside ui/ and custom/ is composed from them.
  oneError(rules.checkPrimitiveImport('web/src/components/toolbar.tsx', forms[0]), /imports/);
  none(rules.checkPrimitiveImport('web/src/app/page.tsx', 'import { Dialog } from "@/components/ui/dialog"\n'));
  none(rules.checkPrimitiveImport('web/src/app/page.tsx', 'import x from "@base-ui/react-extra"\n'));
});

// --- custom components ------------------------------------------------------

test('ui_check_rejects_a_custom_component_without_a_reason', () => {
  const file = 'web/src/components/custom/graph.tsx';
  const missing = /starts with the line "\/\/ Custom because:/;
  oneError(rules.checkCustomReason(file, 'export function Graph() {}\n'), missing);
  oneError(rules.checkCustomReason(file, '// Custom because:\nexport function Graph() {}\n'), missing);
  oneError(rules.checkCustomReason(file, '// Custom because:   \nexport function Graph() {}\n'), missing);
  oneError(rules.checkCustomReason(file, '\n// Custom because: it is second\n'), missing);
  oneError(rules.checkCustomReason(file, '// A graph.\n// Custom because: it is second\n'), missing);
  none(rules.checkCustomReason(file, '// Custom because: the registry has no node-and-edge graph.\nexport function Graph() {}\n'));
  none(rules.checkCustomReason('web/src/components/custom/graph.test.tsx', 'import { it } from "vitest"\n'));
  none(rules.checkCustomReason('web/src/components/ui/button.tsx', 'export function Button() {}\n'));
});

// --- colors -----------------------------------------------------------------

test('ui_check_rejects_a_color_outside_tokens', () => {
  const file = 'web/src/components/custom/graph.tsx';
  for (const line of [
    'const stroke = "#2856c4"',
    'const stroke = "#fff"',
    'const stroke = "#2856c480"',
    '<div className="bg-[#0f172a]" />',
    'const fill = "rgb(15 23 42)"',
    'const fill = "rgba(15, 23, 42, 0.04)"',
    'const fill = "oklch(0.2 0 0)"',
    'const fill = "hsl(220 50% 50%)"',
  ]) {
    oneError(rules.checkColors(file, `const a = 1\n${line}\n`), /graph\.tsx:2: the color .* belongs in web\/src\/app\/theme\.css/);
  }
  oneError(rules.checkColors('web/src/app/page.css', '.a { color: #be123c; }\n'), /page\.css:1/);
  none(rules.checkColors(rules.TOKENS_FILE, ':root { --primary: #0f172a; }\n'));
  none(rules.checkColors(file, '<div className="bg-primary text-muted-foreground" />\n'));
  none(rules.checkColors(file, 'const c = "bg-[color-mix(in_oklch,var(--secondary),var(--foreground)_5%)]"\n'));
  none(rules.checkColors(file, '<a href="#add">Add</a>\n<a href="#graph">Graph</a>\n'));
  none(rules.checkColors(file, '// See issue #123 for the layout.\n'));
  none(rules.checkColors(file, 'const id = "#heading-1"\n'));
});

// --- source type ------------------------------------------------------------

test('ui_check_rejects_untyped_source', () => {
  for (const file of ['web/src/app/main.js', 'web/src/components/chart.jsx', 'web/tools/build.mjs', 'web/new-page/app.cjs', 'web/eslint.config.js']) {
    oneError(rules.checkSourceType(file), /source under web\/ is TypeScript/);
  }
  none(rules.checkSourceType('web/src/app/main.ts'));
  none(rules.checkSourceType('web/src/app/page.tsx'));
  none(rules.checkSourceType('web/eslint.config.mjs'));
  oneError(rules.checkSourceType('web/other.config.mjs'), /TypeScript/);
});

// --- the rules together -----------------------------------------------------

test('the rules read every file under web/ except the hand-written pages', () => {
  none(repo({
    'web/package.json': pkg({ react: '19.3.1' }),
    'web/src/app/page.tsx': 'import { Button } from "@/components/ui/button"\n',
    'web/docs/site.js': 'var color = "#2856c4"\n',
    'web/landing/index.html': '<style>a { color: #2856c4 }</style>\n',
    'web/shared/site-header.js': 'var x = 1\n',
    'crates/ply-ui/assets/app.js': 'var color = "#2856c4"\n',
  }));
  const errors = repo({
    'web/package.json': pkg({ react: '^19.3.1', sonner: '2.0.8' }),
    'web/src/app/page.tsx': 'import { Dialog } from "@base-ui/react/dialog"\nconst c = "#fff"\n',
    'web/src/components/custom/graph.tsx': 'export function Graph() {}\n',
    'web/src/app/old.js': 'var x = 1\n',
    // A folder that nobody listed is covered, so a new page can't be exempt
    // by accident.
    'web/new-page/src/thing.jsx': 'var x = 1\n',
  });
  assert.equal(errors.length, 7, JSON.stringify(errors, null, 2));
});

test('a missing or broken allowed list is an error, not a pass', () => {
  oneError(rules.checkFiles(['web/package.json'], (file) => {
    if (file === rules.ALLOWED_LIST) throw new Error('ENOENT');
    return pkg({ react: '19.3.1' });
  }), /allowed-packages\.txt is missing/);
  const errors = rules.checkFiles(['web/package.json'], (file) => (file === rules.ALLOWED_LIST ? 'react\n' : pkg({ react: '19.3.1' })));
  assert.equal(errors.length, 2, 'the list line and the package that it no longer allows');
});

// --- when the installed-package checks run -----------------------------------

test('the type check, lint, and tests are skipped only when nothing they read changed', () => {
  const decide = (changed, env = {}) => rules.decideToolchain({ env, changed }).run;
  assert.equal(decide(['crates/ply-core/src/lib.rs', 'docs/ROADMAP.md']), false);
  assert.equal(decide([]), false);
  // The hand-written pages aren't read by any of those checks.
  assert.equal(decide(['web/landing/index.html', 'web/docs/site.js', 'web/shared/site-header.css']), false);
  for (const file of [
    'web/src/app/page.tsx',
    'web/package.json',
    'web/package-lock.json',
    'web/allowed-packages.txt',
    'web/eslint.config.mjs',
    'web/new-page/index.ts',
    'crates/ply-ui/assets/app.js',
    'scripts/ui/rules.js',
    'scripts/check-ui.sh',
    '.node-version',
  ]) {
    assert.equal(decide(['docs/ROADMAP.md', file]), true, file);
  }
  // A file whose name only starts like a watched path doesn't count.
  assert.equal(decide(['website/readme.md', '.node-version-notes']), false);
});

test('every doubt runs the checks: CI, an unknown base, and a request', () => {
  const run = (input) => rules.decideToolchain(input).run;
  assert.equal(run({ env: { CI: 'true' }, changed: [] }), true);
  assert.equal(run({ env: {}, changed: null }), true);
  assert.equal(run({ env: { UI_CHECKS: 'always' }, changed: [] }), true);
  assert.match(rules.decideToolchain({ env: {}, changed: [] }).reason, /no file that they read differs/);
});

console.log(`${passed} passed`);
