// Reads the steps that a spec divides its work into, and each step's state.
//
// A step is a level-2 heading of the form
//   ## Step <label>: <title> (<state>)
// and the state is one of STATES. Progress can't be derived from anchors or
// from a spec's frontmatter `status`, so the state is written in the heading,
// and this module is the one reader of it:
//   - scripts/site/steps.test.js, which scripts/check.sh runs, fails when a
//     step has no state or when the table in docs/ROADMAP.md differs from the
//     headings,
//   - scripts/site/build-docs.js puts the steps in the docs site's Roadmap tab.
//
// The docs come from `ply graph --json`, so Ply decides what a doc's ID,
// kind, status, and body are. Headings follow Ply's own section rule
// (`scan_markdown_body` in crates/ply-core/src/parser.rs), not CommonMark:
// each line is trimmed, a fence opens on three or more backticks or tildes,
// and setext headings don't count.
'use strict';

const STATES = ['shipped', 'next', 'later', 'dropped'];
const ROADMAP_ID = 'docs/ROADMAP';
const TABLE_HEADING = '## Steps by spec';

// `fence_marker` in parser.rs: the fence character and the run's length.
function fenceMarker(trimmed) {
  const first = trimmed[0];
  if (first !== '`' && first !== '~') return null;
  let count = 0;
  while (trimmed[count] === first) count++;
  return count >= 3 ? { ch: first, len: count } : null;
}

// `step_fence` in parser.rs. Returns true when the line is inside a fence or
// delimits one. `fence` holds the open fence in `fence.open`.
function stepFence(fence, trimmed) {
  const marker = fenceMarker(trimmed);
  if (fence.open) {
    if (marker && marker.ch === fence.open.ch && marker.len >= fence.open.len && trimmed.slice(marker.len).trim() === '') {
      fence.open = null;
    }
    return true;
  }
  if (marker && !(marker.ch === '`' && trimmed.slice(marker.len).includes('`'))) {
    fence.open = marker;
    return true;
  }
  return false;
}

// The steps in one spec body, and every reason a step heading can't be read.
// `lineOffset` is the number of lines before the body, so that an error names
// the line in the file.
function parseSteps(body, lineOffset = 0) {
  const steps = [];
  const errors = [];
  const fence = { open: null };
  let fenceLine = 0;
  const lines = body.split('\n');
  for (let i = 0; i < lines.length; i++) {
    const raw = lines[i].replace(/\r$/, '');
    const trimmed = raw.trim();
    const line = lineOffset + i + 1;
    const wasOpen = fence.open !== null;
    if (stepFence(fence, trimmed)) {
      if (!wasOpen) fenceLine = line;
      continue;
    }
    // Any spelling of a level-2 heading that starts with "Step": the valid
    // form is checked next, so a near miss is an error and not a silent skip.
    if (!/^##(?!#)[ \t]*Step\b/.test(trimmed)) continue;
    if (raw !== raw.trimStart()) {
      errors.push({ line, message: `step heading is indented: ${JSON.stringify(trimmed)}` });
      continue;
    }
    const m = trimmed.match(/^## Step ([^:\s]+): (.+)$/);
    if (!m) {
      errors.push({ line, message: `step heading must read "## Step <label>: <title> (<state>)": ${JSON.stringify(trimmed)}` });
      continue;
    }
    const label = m[1];
    const tail = m[2].match(/^(.*\S) \(([^()]*)\)$/);
    if (!tail) {
      errors.push({ line, message: `step ${label} has no state; end the heading with one of (${STATES.join(', ')})` });
      continue;
    }
    const state = tail[2];
    if (!STATES.includes(state)) {
      errors.push({ line, message: `step ${label} has the state "${state}", which is not one of ${STATES.join(', ')}` });
      continue;
    }
    if (steps.some((s) => s.label === label)) {
      errors.push({ line, message: `step ${label} appears twice` });
      continue;
    }
    steps.push({ label, title: tail[1], state, line, heading: trimmed });
  }
  if (fence.open) {
    errors.push({ line: fenceLine, message: 'code fence is never closed, so the headings after it are not read' });
  }
  return { steps, errors };
}

// Every spec among `docs` (the array that `ply graph --json` prints), with
// its steps. Errors name the file and line.
function collect(docs) {
  const specs = [];
  const errors = [];
  for (const doc of docs) {
    if (doc.kind !== 'spec') continue;
    const parsed = parseSteps(doc.body, doc.body_line_offset || 0);
    for (const e of parsed.errors) errors.push(`${doc.path}:${e.line}: ${e.message}`);
    specs.push({ id: doc.id, path: doc.path, title: doc.title, status: doc.status, steps: parsed.steps });
  }
  specs.sort((a, b) => a.id.localeCompare(b.id));
  return { specs, errors };
}

// How many steps are in each state, in STATES order.
function countByState(specs) {
  const counts = Object.fromEntries(STATES.map((s) => [s, 0]));
  for (const spec of specs) for (const step of spec.steps) counts[step.state]++;
  return counts;
}

function cells(row) {
  return row.trim().replace(/^\|/, '').replace(/\|$/, '').split('|').map((c) => c.trim());
}

// The "Steps by spec" table in the roadmap doc's body: one row per spec, with
// the spec's status and its step labels under each state.
function parseRoadmapTable(body, lineOffset = 0) {
  const rows = [];
  const errors = [];
  const lines = body.split('\n').map((l) => l.replace(/\r$/, ''));
  const start = lines.findIndex((l) => l.trim() === TABLE_HEADING);
  if (start < 0) return { rows, errors: [`the roadmap has no "${TABLE_HEADING}" section`] };
  const table = [];
  for (let i = start + 1; i < lines.length; i++) {
    if (/^## /.test(lines[i].trim())) break;
    if (lines[i].trim().startsWith('|')) table.push({ line: lineOffset + i + 1, text: lines[i] });
  }
  if (table.length < 2) return { rows, errors: [`the "${TABLE_HEADING}" section has no table`] };
  const header = cells(table[0].text).map((c) => c.toLowerCase());
  const want = ['spec', 'status', ...STATES];
  if (header.join('|') !== want.join('|')) {
    errors.push(`line ${table[0].line}: the table's columns must be ${want.join(', ')}; found ${header.join(', ')}`);
    return { rows, errors };
  }
  for (const { line, text } of table.slice(2)) {
    const c = cells(text);
    const link = c[0].match(/^\[\[([^\[\]]+)\]\]$/);
    if (c.length !== want.length || !link) {
      errors.push(`line ${line}: a row must be a doc link, a status, and ${STATES.length} lists of step labels`);
      continue;
    }
    const labels = {};
    STATES.forEach((state, k) => {
      labels[state] = c[2 + k] === '' ? [] : c[2 + k].split(',').map((x) => x.trim());
    });
    rows.push({ id: link[1], status: c[1], labels, line });
  }
  return { rows, errors };
}

// Every difference between the roadmap table and the specs.
function compareRoadmap(rows, specs) {
  const errors = [];
  const byId = new Map();
  for (const row of rows) {
    if (byId.has(row.id)) errors.push(`line ${row.line}: ${row.id} has two rows`);
    byId.set(row.id, row);
  }
  for (const spec of specs) {
    const row = byId.get(spec.id);
    if (!row) {
      errors.push(`${spec.id} has no row in the roadmap table`);
      continue;
    }
    byId.delete(spec.id);
    if (row.status !== spec.status) {
      errors.push(`line ${row.line}: ${spec.id} has the status "${spec.status}", and its row says "${row.status}"`);
    }
    for (const state of STATES) {
      const inSpec = spec.steps.filter((s) => s.state === state).map((s) => s.label).join(', ');
      const inRow = row.labels[state].join(', ');
      if (inSpec !== inRow) {
        errors.push(`line ${row.line}: ${spec.id} has the ${state} steps [${inSpec}], and its row says [${inRow}]`);
      }
    }
  }
  for (const row of byId.values()) errors.push(`line ${row.line}: ${row.id} is not a spec`);
  return errors;
}

module.exports = { STATES, ROADMAP_ID, TABLE_HEADING, parseSteps, collect, countByState, parseRoadmapTable, compareRoadmap };
