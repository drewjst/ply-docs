// Tests for scripts/site/steps.js, then the check of this repository: every
// spec step has a state, and the table in docs/ROADMAP.md matches the specs.
// The unit cases feed known-wrong input, so the repository check can't pass
// because the reader stopped reading.
//
// Usage: node scripts/site/steps.test.js <path to the ply binary>
'use strict';
const { execFileSync } = require('child_process');
const assert = require('assert');
const fs = require('fs');
const path = require('path');
const { STATES, ROADMAP_ID, parseSteps, collect, countByState, parseRoadmapTable, compareRoadmap } = require('./steps.js');

const root = path.resolve(__dirname, '..', '..');
if (!process.argv[2]) {
  console.log('usage: node scripts/site/steps.test.js <path to the ply binary>');
  process.exit(2);
}
const ply = path.resolve(process.argv[2]);

let passed = 0;
function test(name, fn) {
  try { fn(); passed++; console.log(`PASS: ${name}`); }
  catch (e) { console.log(`FAIL: ${name}: ${e.message}`); process.exitCode = 1; }
}
// The one error that `body` must produce, matched against `pattern`.
function oneError(body, pattern) {
  const { steps, errors } = parseSteps(body);
  assert.strictEqual(errors.length, 1, `expected one error, got ${JSON.stringify(errors)}`);
  assert.match(errors[0].message, pattern);
  assert.strictEqual(steps.length, 0, 'a heading with an error must not count as a step');
}

// Fails with one line per item, so a failing check says what to fix.
function none(list, what) {
  assert.ok(list.length === 0, `${what}:\n    ${list.join('\n    ')}`);
}

// --- parseSteps -----------------------------------------------------------

test('reads label, title, state, and line', () => {
  const { steps, errors } = parseSteps('# Spec\n\n## Step 1: `ply scan` (dropped)\n\ntext\n\n## Step B: rules, flag, and preset (shipped)\n', 8);
  assert.deepStrictEqual(errors, []);
  assert.deepStrictEqual(steps, [
    { label: '1', title: '`ply scan`', state: 'dropped', line: 11, heading: '## Step 1: `ply scan` (dropped)' },
    { label: 'B', title: 'rules, flag, and preset', state: 'shipped', line: 15, heading: '## Step B: rules, flag, and preset (shipped)' },
  ]);
});
test('a title can hold parentheses; the last pair is the state', () => {
  const { steps } = parseSteps('## Step 2: views (schema and drift) (next)\n');
  assert.strictEqual(steps[0].title, 'views (schema and drift)');
  assert.strictEqual(steps[0].state, 'next');
});
test('every state in STATES is accepted', () => {
  const body = STATES.map((s, i) => `## Step ${i}: t (${s})`).join('\n');
  const { steps, errors } = parseSteps(body);
  assert.deepStrictEqual(errors, []);
  assert.deepStrictEqual(steps.map((s) => s.state), STATES);
});
test('a step with no state is an error', () => oneError('## Step 3: editor check\n', /step 3 has no state/));
test('a state outside the set is an error', () => oneError('## Step 3: editor check (done)\n', /"done", which is not one of/));
test('the old state "blocked" is an error', () => oneError('## Step 7: HTTP transport (blocked)\n', /"blocked"/));
test('an empty state is an error', () => oneError('## Step 3: editor check ()\n', /not one of/));
test('trailing hashes hide the state, so they are an error', () => oneError('## Step 3: editor check (next) ##\n', /has no state/));
test('a step heading with no colon is an error', () => oneError('## Step 3 editor check (next)\n', /must read/));
test('a step heading with no space after the hashes is an error', () => oneError('##Step 3: editor check (next)\n', /must read/));
test('a step heading with a tab after the hashes is an error', () => oneError('##\tStep 3: editor check (next)\n', /must read/));
test('an indented step heading is an error', () => oneError('  ## Step 3: editor check (next)\n', /indented/));
test('a repeated label is an error', () => {
  const { steps, errors } = parseSteps('## Step 1: a (shipped)\n\n## Step 1: b (next)\n');
  assert.strictEqual(steps.length, 1);
  assert.strictEqual(errors.length, 1);
  assert.match(errors[0].message, /step 1 appears twice/);
  assert.strictEqual(errors[0].line, 3);
});
test('an unclosed fence is an error that names the opening line', () => {
  const { errors } = parseSteps('## Step 1: a (shipped)\n\n```sh\n## Step 2: b\n', 10);
  assert.strictEqual(errors.length, 1);
  assert.match(errors[0].message, /never closed/);
  assert.strictEqual(errors[0].line, 13);
});
test('headings inside backtick and tilde fences are not steps', () => {
  const body = '```md\n## Step 9: in a fence\n```\n\n~~~~\n## Step 8: in a tilde fence\n~~~\nstill inside\n~~~~\n\n## Step 1: real (later)\n';
  const { steps, errors } = parseSteps(body);
  assert.deepStrictEqual(errors, []);
  assert.deepStrictEqual(steps.map((s) => s.label), ['1']);
});
test('a backtick run with a backtick after it does not open a fence', () => {
  const { steps, errors } = parseSteps('```a`b\n## Step 1: real (shipped)\n');
  assert.deepStrictEqual(errors, []);
  assert.strictEqual(steps.length, 1);
});
test('other headings are ignored: level 3, level 1, "Steps", and setext', () => {
  const body = '# Step 0: title\n\n### Step 0 results (2026-12-07)\n\n## Steps by spec\n\nStep 4: setext\n-----\n\n## Scope\n';
  assert.deepStrictEqual(parseSteps(body), { steps: [], errors: [] });
});

// --- collect, countByState -------------------------------------------------

const fixtureDocs = [
  { id: 'spec/b', path: 'docs/specs/b.md', title: 'B', kind: 'spec', status: 'proposed', body: '\n## Step 1: x (later)\n', body_line_offset: 5 },
  { id: 'adr/1', path: 'docs/adrs/1.md', title: 'ADR', kind: 'adr', status: 'accepted', body: '## Step 1: not a spec\n', body_line_offset: 5 },
  { id: 'spec/a', path: 'docs/specs/a.md', title: 'A', kind: 'spec', status: 'accepted', body: '## Step 1: x (shipped)\n\n## Step 2: y\n', body_line_offset: 6 },
];
test('collect keeps specs only, sorts by ID, and names file and line in errors', () => {
  const { specs, errors } = collect(fixtureDocs);
  assert.deepStrictEqual(specs.map((s) => s.id), ['spec/a', 'spec/b']);
  assert.deepStrictEqual(errors, ['docs/specs/a.md:9: step 2 has no state; end the heading with one of (shipped, next, later, dropped)']);
  assert.deepStrictEqual(countByState(specs), { shipped: 1, next: 0, later: 1, dropped: 0 });
});

// --- parseRoadmapTable, compareRoadmap ---------------------------------------

const specsFixture = [
  { id: 'spec/a', status: 'accepted', steps: [{ label: '0', state: 'shipped' }, { label: '1', state: 'dropped' }, { label: '2', state: 'shipped' }, { label: '5', state: 'next' }] },
  { id: 'spec/b', status: 'implemented', steps: [] },
];
const roadmap = (rows) => ['# Roadmap', '', '## Steps by spec', '', 'Text.', '',
  '| Spec | Status | Shipped | Next | Later | Dropped |', '| :--- | :--- | :--- | :--- | :--- | :--- |', ...rows, '', '## Shipped', '', '| a | b |'].join('\n');
const goodRows = ['| [[spec/a]] | accepted | 0, 2 | 5 | | 1 |', '| [[spec/b]] | implemented | | | | |'];
const compare = (rows) => {
  const table = parseRoadmapTable(roadmap(rows), 8);
  return [...table.errors, ...compareRoadmap(table.rows, specsFixture)];
};

test('a table that matches the specs has no error, and stops at the next section', () => {
  const table = parseRoadmapTable(roadmap(goodRows), 8);
  assert.deepStrictEqual(table.errors, []);
  assert.strictEqual(table.rows.length, 2);
  assert.strictEqual(table.rows[0].line, 17);
  assert.deepStrictEqual(compareRoadmap(table.rows, specsFixture), []);
});
test('a step under the wrong state is an error', () => {
  const errors = compare(['| [[spec/a]] | accepted | 0, 2, 5 | | | 1 |', goodRows[1]]);
  assert.strictEqual(errors.length, 2, JSON.stringify(errors));
  assert.match(errors[0], /shipped steps \[0, 2\], and its row says \[0, 2, 5\]/);
  assert.match(errors[1], /next steps \[5\], and its row says \[\]/);
});
test('a missing step label is an error', () => {
  assert.match(compare(['| [[spec/a]] | accepted | 0 | 5 | | 1 |', goodRows[1]])[0], /shipped steps \[0, 2\]/);
});
test('a wrong status is an error', () => {
  const errors = compare([goodRows[0], '| [[spec/b]] | active | | | | |']);
  assert.deepStrictEqual(errors.length, 1);
  assert.match(errors[0], /has the status "implemented", and its row says "active"/);
});
test('a spec with no row is an error', () => {
  assert.deepStrictEqual(compare([goodRows[0]]), ['spec/b has no row in the roadmap table']);
});
test('a row for a doc that is not a spec is an error', () => {
  assert.match(compare([...goodRows, '| [[spec/gone]] | draft | | | | |'])[0], /spec\/gone is not a spec/);
});
test('a second row for one spec is an error', () => {
  assert.match(compare([...goodRows, goodRows[1]])[0], /spec\/b has two rows/);
});
test('a row without a doc link is an error', () => {
  assert.match(compare(['| spec/a | accepted | 0, 2 | 5 | | 1 |', goodRows[1]])[0], /a row must be a doc link/);
});
test('renamed or reordered columns are an error', () => {
  const body = roadmap(goodRows).replace('| Shipped | Next |', '| Next | Shipped |');
  assert.match(parseRoadmapTable(body).errors[0], /columns must be spec, status, shipped, next, later, dropped/);
});
test('a roadmap with no table section is an error', () => {
  assert.match(parseRoadmapTable('# Roadmap\n\n## Shipped\n').errors[0], /has no "## Steps by spec" section/);
  assert.match(parseRoadmapTable('# Roadmap\n\n## Steps by spec\n\nNo table.\n').errors[0], /has no table/);
});

// --- this repository -------------------------------------------------------

const docs = JSON.parse(execFileSync(ply, ['graph', '--json'], { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 }));
const { specs, errors } = collect(docs);
const total = specs.reduce((n, s) => n + s.steps.length, 0);

test('this repository has specs with steps (so the checks below read something)', () => {
  assert.ok(specs.length > 0, 'ply graph --json returned no spec');
  assert.ok(total > 0, 'no spec has a step heading');
});
test('every step heading in docs/specs has a state', () => {
  none(errors, 'step headings that need a fix');
});
test("every step heading that Ply reports as an anchor's section is one this reader found", () => {
  // Ply and this reader must agree on which lines are headings. Ply's view
  // is visible only for headings with an anchor under them.
  const missing = [];
  let seen = 0;
  for (const doc of docs.filter((d) => d.kind === 'spec')) {
    const spec = specs.find((s) => s.id === doc.id);
    const found = new Set(spec.steps.map((s) => s.heading));
    for (const section of new Set(doc.anchors.map((a) => a.section).filter((s) => s && /^##(?!#)[ \t]*Step\b/.test(s)))) {
      seen++;
      if (!found.has(section)) missing.push(`${doc.path}: ${section}`);
    }
  }
  assert.ok(seen > 0, 'Ply reported no step heading as a section, so this check compared nothing');
  none(missing, 'headings that Ply reads as a section and this reader does not');
});

const roadmapDoc = docs.find((d) => d.id === ROADMAP_ID);
test(`the roadmap doc ${ROADMAP_ID} exists`, () => {
  assert.ok(roadmapDoc, `ply graph --json has no doc with the ID ${ROADMAP_ID}`);
});
if (roadmapDoc) {
  test('the "Steps by spec" table in the roadmap matches the specs', () => {
    const table = parseRoadmapTable(roadmapDoc.body, roadmapDoc.body_line_offset || 0);
    const all = [...table.errors, ...compareRoadmap(table.rows, specs)].map((e) => `${roadmapDoc.path}: ${e}`);
    none(all, 'differences between the table and the specs');
  });
  test('every relative link in the roadmap names a file that exists', () => {
    const dir = path.dirname(path.join(root, roadmapDoc.path));
    const targets = [...roadmapDoc.body.matchAll(/\]\((\.{1,2}\/[^)#\s]+)(?:#[^)\s]*)?\)/g)].map((m) => m[1]);
    assert.ok(targets.length > 0, 'the roadmap has no relative link, so this check compared nothing');
    none(targets.filter((t) => !fs.existsSync(path.join(dir, t))), 'links to files that do not exist');
  });
}

const counts = countByState(specs);
console.log(`${passed} passed; ${specs.length} specs, ${total} steps: ${STATES.map((s) => `${counts[s]} ${s}`).join(', ')}`);
