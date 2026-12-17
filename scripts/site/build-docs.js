#!/usr/bin/env node
// Builds Ply's public docs site, which GitHub Pages serves at /docs/. It has
// four views of this repository's own docs:
//   - Docs: each doc as people read it, or as the Markdown agents read, with
//     the code it names and the files whose agents receive it,
//   - Agent context: for each source file, the docs that cover it beside the
//     exact bundle that `ply context` gives an agent that edits it,
//   - Graph: every anchor between docs, code, and tests,
//   - Roadmap: the state of every spec step, above the roadmap doc.
//
// Everything the site shows comes from running `ply` against the repository:
//   - `ply build` for the docs, their rendered HTML, and the anchor graph,
//   - `ply context --for <file>` (Markdown and JSON) for every source file,
//   - `ply graph --json` for each spec's body, which steps.js reads the
//     step headings from. A step heading without a state fails the build.
//
// The output directory also holds the agent-facing files: one bundle per
// source file under context/, and an llms.txt index of the bundles and docs.
//
// Usage: node scripts/site/build-docs.js [--ply PATH] [--out DIR]
//   --ply  the ply binary (default: target/debug/ply)
//   --out  where to write the site (default: target/site/docs)
'use strict';

const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');
const { STATES, ROADMAP_ID, collect, countByState } = require('./steps.js');

const REPO_URL = 'https://github.com/innerply/ply';
// Extensions that Ply's symbol index reads. A file with another extension
// gets no symbols, so the site leaves it out.
const INDEXED = new Set(['.rs', '.ts', '.tsx', '.mts', '.cts', '.js', '.jsx', '.mjs', '.cjs', '.py', '.go', '.proto', '.sql']);

function arg(name, fallback) {
  const i = process.argv.indexOf(name);
  return i > 0 && process.argv[i + 1] ? process.argv[i + 1] : fallback;
}

const root = execFileSync('git', ['rev-parse', '--show-toplevel'], { encoding: 'utf8' }).trim();
const ply = path.resolve(root, arg('--ply', 'target/debug/ply'));
const out = path.resolve(root, arg('--out', 'target/site/docs'));

function run(args) {
  return execFileSync(ply, args, { cwd: root, encoding: 'utf8', maxBuffer: 64 * 1024 * 1024 });
}

// The code roots from ply.toml's `code = [...]` line, or the repository root.
function codeRoots() {
  let toml = '';
  try {
    toml = fs.readFileSync(path.join(root, 'ply.toml'), 'utf8');
  } catch (_) {
    return ['.'];
  }
  const m = toml.match(/^\s*code\s*=\s*\[([^\]]*)\]/m);
  if (!m) return ['.'];
  const roots = [...m[1].matchAll(/"([^"]+)"/g)].map((x) => x[1]);
  return roots.length ? roots : ['.'];
}

// `ply build` writes snapshot.js as `window.PLY_DATA = {...};`.
function readSnapshot() {
  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'ply-docs-site-'));
  try {
    const dir = path.join(tmp, 'site');
    run(['build', '--out', dir]);
    const js = fs.readFileSync(path.join(dir, 'snapshot.js'), 'utf8');
    const start = js.indexOf('{');
    const end = js.lastIndexOf('}');
    return JSON.parse(js.slice(start, end + 1)).snapshot;
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
}

function sourceFiles() {
  const listed = execFileSync('git', ['ls-files', '-z', '--', ...codeRoots()], { cwd: root, encoding: 'utf8' });
  return listed
    .split('\0')
    .filter((f) => f && INDEXED.has(path.extname(f)))
    .sort();
}

function writeFile(rel, text) {
  const dest = path.join(out, rel);
  fs.mkdirSync(path.dirname(dest), { recursive: true });
  fs.writeFileSync(dest, text);
}

// Each spec's steps and their states, for the Roadmap view. scripts/check.sh
// runs the same reader, so an error here means a check was skipped.
function roadmap() {
  const { specs, errors } = collect(JSON.parse(run(['graph', '--json'])));
  if (errors.length) {
    process.stderr.write(`docs site: step headings that need a fix:\n  ${errors.join('\n  ')}\n`);
    process.exit(1);
  }
  return {
    doc: ROADMAP_ID,
    states: STATES,
    counts: countByState(specs),
    specs: specs.map(({ id, status, steps }) => ({
      id,
      status,
      steps: steps.map(({ label, title, state, line }) => ({ label, title, state, line })),
    })),
  };
}

function main() {
  // Read the steps first, so a heading error leaves the last build in place.
  const road = roadmap();
  fs.rmSync(out, { recursive: true, force: true });
  fs.mkdirSync(out, { recursive: true });

  const snap = readSnapshot();
  const files = sourceFiles().map((file) => {
    const md = run(['context', '--for', file]);
    const json = run(['context', '--for', file, '--json']);
    writeFile(`context/${file}.md`, md);
    writeFile(`context/${file}.json`, json);
    const ctx = JSON.parse(json);
    return {
      path: file,
      md,
      tokens_used: ctx.tokens_used,
      token_budget: ctx.token_budget,
      over_budget: ctx.over_budget,
      naive_repo_doc_tokens: ctx.naive_repo_doc_tokens,
      pruned_inactive_docs: ctx.pruned_inactive_docs,
      // The page renders each slice from the snapshot's HTML, so it needs
      // only the slice's metadata here; the full text is in `md`.
      slices: ctx.slices.map(({ body, ...rest }) => rest),
      omitted: ctx.omitted || [],
    };
  });

  const data = {
    project: snap.project,
    commit: snap.commit,
    repo_url: REPO_URL,
    counts: snap.counts,
    // Each doc's Markdown source, frontmatter included: what an agent reads
    // when it opens the file.
    docs: snap.docs.map((d) => ({ ...d, markdown: fs.readFileSync(path.join(root, d.path), 'utf8') })),
    graph: snap.graph,
    files,
    roadmap: road,
  };
  writeFile('site-data.js', `window.PLY_SITE = ${JSON.stringify(data)};\n`);

  const lines = [
    `# ${snap.project}`,
    '',
    `> Context bundles from \`ply context\` for every source file in ${REPO_URL} at commit ${snap.commit}.`,
    '> Each bundle holds the docs that govern the file, ranked by authority, within a token budget.',
    '> Read the bundle for a file before you change it.',
    '',
    '## Docs',
    '',
    ...snap.docs
      .filter((d) => !d.inactive && d.kind !== 'scratch')
      .map((d) => `- [${d.title}](https://raw.githubusercontent.com/innerply/ply/${snap.commit}/${d.path}): ` +
        `${d.kind}, ${d.authority}, ${d.status}`),
    '',
    '## Context bundles',
    '',
    ...files.map((f) => `- [${f.path}](context/${f.path}.md): ${f.slices.length} docs, ${f.tokens_used} tokens` +
      (f.omitted.length ? `, ${f.omitted.length} left out for the budget` : '')),
    '',
  ];
  writeFile('llms.txt', lines.join('\n'));

  // The page, its scripts, and the header that it shares with the landing
  // page, which the Pages workflow copies to the site root as well.
  for (const dir of ['docs', 'shared']) {
    const src = path.join(root, 'web', dir);
    for (const name of fs.readdirSync(src)) {
      fs.copyFileSync(path.join(src, name), path.join(out, name));
    }
  }

  const short = files.filter((f) => f.omitted.length).length;
  process.stdout.write(
    `docs site: ${files.length} files, ${snap.docs.length} docs, commit ${snap.commit.slice(0, 7)}; ` +
      `${short} files leave out an anchoring doc for the budget; ` +
      `${road.specs.reduce((n, s) => n + s.steps.length, 0)} spec steps. Wrote ${path.relative(root, out) || out}\n`,
  );
}

main();
