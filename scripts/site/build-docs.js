#!/usr/bin/env node
// Builds Ply's public docs site, which GitHub Pages serves at /docs/. It has
// four views of this repository's own docs:
//   - Docs: each doc as people read it, or as the Markdown agents read, with
//     the code it names and the files whose agents receive it,
//   - Agent context: for each source file, the docs that cover it beside the
//     exact bundle that `ply context` gives an agent that edits it,
//   - Graph: every anchor between docs, code, and tests,
//   - Ledger: every commit that changed .ply/anchors.lock, and what it added,
//     re-confirmed, or removed.
//
// Everything the site shows comes from the repository:
//   - `ply build` for the docs, their rendered HTML, and the anchor graph,
//   - `ply context --for <file>` (Markdown and JSON) for every source file,
//   - the git history of .ply/anchors.lock for the ledger. It needs the full
//     history, so the build stops on a shallow clone.
//
// The output directory also holds the agent-facing files: one bundle per
// source file under context/, ledger.json, and an llms.txt index of them.
//
// Usage: node scripts/site/build-docs.js [--ply PATH] [--out DIR]
//   --ply  the ply binary (default: target/debug/ply)
//   --out  where to write the site (default: target/site/docs)
'use strict';

const { execFileSync } = require('child_process');
const fs = require('fs');
const os = require('os');
const path = require('path');

const REPO_URL = 'https://github.com/drewjst/ply-docs';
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

// The ledger. `ply ack` writes .ply/anchors.lock, and git keeps every
// version, so the lock's history says when each link between a doc and code
// was added, re-confirmed after the code's hash changed, or removed. Each
// commit's changes use the categories of ply_core::lock::diff_locks.
const LOCK = '.ply/anchors.lock';

function git(args) {
  return execFileSync('git', args, { cwd: root, encoding: 'utf8', maxBuffer: 256 * 1024 * 1024 });
}

// Lock format 1 was one JSON object keyed by `doc::anchor`. Formats 2 and 3
// are one JSON record per line after a `{"ply_lock":N}` header.
function parseLock(raw) {
  const lock = { version: null, docs: new Map(), binds: new Map(), files: new Map() };
  const trimmed = raw.trimStart();
  if (trimmed.startsWith('{') && trimmed.includes('"entries"')) {
    let v = null;
    try {
      v = JSON.parse(raw);
    } catch (_) {
      // Not one JSON object, so it is a line-per-record lock.
    }
    if (v && v.entries) {
      lock.version = v.version;
      for (const [key, e] of Object.entries(v.entries)) {
        const at = key.indexOf('::');
        lock.binds.set(`${e.doc_id}\0${key.slice(at + 2)}`, { symbol: e.target, sig: e.sig_hash, body: e.body_hash });
      }
      return lock;
    }
  }
  for (const line of raw.split('\n')) {
    if (!line.trim()) continue;
    const r = JSON.parse(line);
    if ('ply_lock' in r) lock.version = r.ply_lock;
    else if ('doc' in r) lock.docs.set(r.doc, r.text);
    else if ('symbol' in r) lock.binds.set(`${r.bind}\0${r.anchor}`, r);
    else lock.files.set(`${r.bind}\0${r.anchor}`, r);
  }
  return lock;
}

function diffLocks(o, n, comparable) {
  const pair = (k) => k.split('\0');
  const d = { binding_added: [], binding_removed: [], intent_changed: [], added: [], removed: [], reconfirmed: [], rehashed: 0 };
  for (const [doc, text] of n.docs) {
    if (!o.docs.has(doc)) d.binding_added.push(doc);
    else if (o.docs.get(doc) !== text) d.intent_changed.push(doc);
  }
  for (const doc of o.docs.keys()) if (!n.docs.has(doc)) d.binding_removed.push(doc);
  for (const kind of ['binds', 'files']) {
    for (const [k, r] of n[kind]) {
      const p = o[kind].get(k);
      if (!p) {
        d.added.push(pair(k));
      } else if (!comparable) {
        d.rehashed++;
      } else if (kind === 'files' ? p.content !== r.content : p.sig !== r.sig || p.body !== r.body || p.symbol !== r.symbol) {
        const [doc, anchor] = pair(k);
        d.reconfirmed.push(kind === 'files'
          ? { doc, anchor, file: true }
          : { doc, anchor, signature: p.sig !== r.sig, body: p.body !== r.body, retargeted_from: p.symbol !== r.symbol ? p.symbol : null });
      }
    }
    for (const k of o[kind].keys()) if (!n[kind].has(k)) d.removed.push(pair(k));
  }
  return d;
}

function readLedger() {
  if (git(['rev-parse', '--is-shallow-repository']).trim() !== 'false') {
    throw new Error(`the ledger needs the full git history of ${LOCK}, and this clone is shallow; fetch it with \`git fetch --unshallow\``);
  }
  // --follow keeps the history from before the lock moved to .ply/.
  const raw = git(['log', '--follow', '--first-parent', '--name-only',
    '--format=%x1e%H%x09%cI%x09%s%x09%(trailers:key=Co-Authored-By,valueonly,separator=%x1f)', '--', LOCK]);
  const commits = raw.split('\x1e').filter((c) => c.trim()).map((c) => {
    const [head, ...names] = c.split('\n').filter(Boolean);
    const [sha, date, subject, trailers] = head.split('\t');
    return { sha, date, subject, trailers, file: names[0] };
  }).reverse();

  const events = [];
  let prev = null;
  for (const c of commits) {
    let lock = null;
    try {
      lock = parseLock(git(['show', `${c.sha}:${c.file}`]));
    } catch (_) {
      // The lock was deleted in this commit.
    }
    const pr = (c.subject.match(/\(#(\d+)\)\s*$/) || [])[1];
    const ev = {
      sha: c.sha,
      date: c.date.slice(0, 10),
      subject: c.subject.replace(/\s*\(#\d+\)\s*$/, ''),
      pr: pr ? Number(pr) : null,
      // Agent co-authors by name, from the commit's Co-Authored-By trailers.
      agents: (c.trailers || '').split('\x1f').map((t) => t.replace(/\s*<[^>]*>\s*$/, '').trim()).filter(Boolean),
      path: c.file,
      version: lock ? lock.version : null,
      records: lock ? lock.docs.size + lock.binds.size + lock.files.size : 0,
    };
    const empty = { version: null, docs: new Map(), binds: new Map(), files: new Map() };
    const before = prev || empty;
    const after = lock || empty;
    // Format 1 and format 2 hash code differently, so their hashes can't be compared.
    const comparable = !prev || !lock || (prev.version === 1) === (lock.version === 1);
    ev.kind = !prev ? 'created' : !lock ? 'deleted' : prev.version !== lock.version ? 'format' : 'change';
    if (ev.kind === 'format') ev.from = prev.version;
    if (prev && lock && prev.version !== null && c.file !== events[events.length - 1].path) ev.moved_from = events[events.length - 1].path;
    Object.assign(ev, diffLocks(before, after, comparable));

    // Cross-check against git. Formats 2 and 3 keep one record per line,
    // sorted, so git's added and removed line counts are exactly the records
    // that are new or gone, and a changed record is one of each.
    if (prev && lock && prev.version !== 1 && lock.version !== 1 && !ev.moved_from) {
      const changed = ev.intent_changed.length + ev.reconfirmed.length;
      const header = prev.version !== lock.version ? 1 : 0;
      const want = [ev.binding_added.length + ev.added.length + changed + header, ev.binding_removed.length + ev.removed.length + changed + header];
      const got = git(['diff', '--numstat', `${c.sha}^1`, c.sha, '--', c.file]).trim().split(/\s+/).slice(0, 2).map(Number);
      if (got[0] !== want[0] || got[1] !== want[1]) {
        throw new Error(`ledger: ${c.sha.slice(0, 7)} changes ${LOCK} by +${got[0]} -${got[1]} lines, but the ledger counts +${want[0]} -${want[1]}`);
      }
      ev.checked = true;
    }
    events.push(ev);
    prev = lock;
  }
  return events;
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

function main() {
  fs.rmSync(out, { recursive: true, force: true });
  fs.mkdirSync(out, { recursive: true });

  const snap = readSnapshot();
  const ledger = readLedger();
  writeFile('ledger.json', `${JSON.stringify({ lock: LOCK, commit: snap.commit, events: ledger }, null, 1)}\n`);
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
    ledger,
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
    ...snap.docs.map((d) => `- [${d.title}](https://raw.githubusercontent.com/drewjst/ply-docs/${snap.commit}/${d.path}): ` +
      `${d.kind}, ${d.authority}, ${d.status}`),
    '',
    '## Context bundles',
    '',
    ...files.map((f) => `- [${f.path}](context/${f.path}.md): ${f.slices.length} docs, ${f.tokens_used} tokens` +
      (f.omitted.length ? `, ${f.omitted.length} left out for the budget` : '')),
    '',
    '## Ledger',
    '',
    `- [ledger.json](ledger.json): every commit that changed ${LOCK} (${ledger.length} commits), with the links between docs and code that each one added, re-confirmed, or removed`,
    '',
  ];
  writeFile('llms.txt', lines.join('\n'));

  const src = path.join(root, 'web', 'docs');
  for (const name of fs.readdirSync(src)) {
    fs.copyFileSync(path.join(src, name), path.join(out, name));
  }

  const short = files.filter((f) => f.omitted.length).length;
  process.stdout.write(
    `docs site: ${files.length} files, ${snap.docs.length} docs, commit ${snap.commit.slice(0, 7)}; ` +
      `${short} files leave out an anchoring doc for the budget; ` +
      `ledger: ${ledger.length} commits, ${ledger.filter((e) => e.checked).length} checked against git. Wrote ${path.relative(root, out) || out}\n`,
  );
}

main();
