// Ply docs site: shared data, helpers, and the router. Each view (docs.js,
// context.js, graph.js, ledger.js) registers itself in Ply.views and renders from
// window.PLY_SITE, which scripts/site/build-docs.js writes from `ply` output.
'use strict';

window.Ply = (function () {
  const D = window.PLY_SITE;

  const $ = (sel, root) => (root || document).querySelector(sel);
  const fmt = (n) => Number(n).toLocaleString('en-US');

  function el(tag, attrs, kids) {
    const node = document.createElement(tag);
    for (const [k, v] of Object.entries(attrs || {})) {
      if (v == null || v === false) continue;
      if (k === 'text') node.textContent = v;
      else if (k === 'class') node.className = v;
      else if (k.startsWith('on')) node.addEventListener(k.slice(2), v);
      else node.setAttribute(k, v === true ? '' : v);
    }
    for (const kid of [].concat(kids || [])) {
      if (kid == null || kid === false) continue;
      node.append(kid.nodeType ? kid : document.createTextNode(String(kid)));
    }
    return node;
  }

  function list(items) {
    if (items.length < 2) return items.join('');
    return items.slice(0, -1).join(', ') + (items.length > 2 ? ',' : '') + ' and ' + items[items.length - 1];
  }

  const plural = (n, one, many) => `${n === 1 ? 'one' : fmt(n)} ${n === 1 ? one : many}`;
  const auth = (a) => ({ binding: 'binding', advisory: 'advisory', historical: 'historical' })[a] || 'other';
  const KIND = { invariant: 'Invariant', contract: 'Contract', spec: 'Spec', adr: 'Decision record', runbook: 'Runbook', doc: 'Doc', scratch: 'Scratch' };
  const KIND_ORDER = { invariant: 0, contract: 1, doc: 2, adr: 3, spec: 4, runbook: 5, scratch: 6 };
  const shortTitle = (t) => t.replace(/^Spec:\s*/, '');

  if (!D) {
    return { missing: true };
  }

  const blob = (file, line) => `${D.repo_url}/blob/${D.commit}/${file}` + (line ? `#L${line}` : '');

  // Indexes over the anchor graph.
  const docsById = new Map(D.docs.map((d) => [d.id, d]));
  const nodesById = new Map(D.graph.nodes.map((n) => [n.id, n]));
  const anchorNode = new Map(); // "docId\0anchor" -> code node
  const docsByNode = new Map(); // node id -> Set of doc ids
  const nodesByFile = new Map(); // file -> code nodes, by line
  const anchorsByDoc = new Map(); // doc id -> code nodes it anchors
  const refsByDoc = new Map(); // doc id -> doc ids it links to
  for (const e of D.graph.edges) {
    const docId = e.from.replace(/^doc:/, '');
    if (e.kind === 'reference') {
      const to = e.to.replace(/^doc:/, '');
      if (!refsByDoc.has(docId)) refsByDoc.set(docId, new Set());
      refsByDoc.get(docId).add(to);
      continue;
    }
    if (e.kind !== 'anchor') continue;
    const node = nodesById.get(e.to);
    if (!node) continue;
    anchorNode.set(docId + '\0' + e.anchor, node);
    if (!docsByNode.has(node.id)) docsByNode.set(node.id, new Set());
    docsByNode.get(node.id).add(docId);
    if (!anchorsByDoc.has(docId)) anchorsByDoc.set(docId, []);
    anchorsByDoc.get(docId).push({ node, anchor: e.anchor, state: e.state });
  }
  for (const n of D.graph.nodes) {
    if (n.kind === 'doc' || !n.file || !docsByNode.has(n.id)) continue;
    if (!nodesByFile.has(n.file)) nodesByFile.set(n.file, []);
    nodesByFile.get(n.file).push(n);
  }
  for (const nodes of nodesByFile.values()) nodes.sort((a, b) => (a.line || 0) - (b.line || 0));

  const filesByPath = new Map(D.files.map((f) => [f.path, f]));

  // Which files' bundles carry each doc, and which leave it out for the budget.
  const reach = new Map();
  const reachOf = (id) => {
    if (!reach.has(id)) reach.set(id, { gets: [], tooLarge: [], repoWide: false });
    return reach.get(id);
  };
  for (const f of D.files) {
    for (const s of f.slices) {
      const r = reachOf(s.doc_id);
      r.gets.push(f.path);
      if (s.reason === 'repo-wide invariant') r.repoWide = true;
    }
    for (const o of f.omitted) reachOf(o.doc_id).tooLarge.push(f.path);
  }
  for (const d of D.docs) reachOf(d.id);

  // Each doc's history in the lock: the ledger events that touched its links
  // or its text, oldest first.
  const ledgerByDoc = new Map();
  for (const ev of D.ledger || []) {
    const docs = new Set([
      ...ev.added.map(([doc]) => doc), ...ev.removed.map(([doc]) => doc), ...ev.reconfirmed.map((r) => r.doc),
      ...ev.binding_added, ...ev.intent_changed, ...ev.binding_removed,
    ]);
    for (const doc of docs) {
      if (!ledgerByDoc.has(doc)) ledgerByDoc.set(doc, []);
      ledgerByDoc.get(doc).push(ev);
    }
  }

  const sortedDocs = [...D.docs].sort((a, b) =>
    (KIND_ORDER[a.kind] ?? 9) - (KIND_ORDER[b.kind] ?? 9) || a.id.localeCompare(b.id));

  // Where a link to a file goes: its Agent context view when Ply indexes it,
  // otherwise the file on GitHub at the build commit.
  const fileHref = (file) => (filesByPath.has(file) ? `#/context/${encodeURI(file)}` : blob(file));

  // Rendered doc HTML with anchors turned into links to the code.
  function docProse(doc, file) {
    const wrap = el('div', { class: 'prose' });
    wrap.innerHTML = doc.html; // Rendered by Ply, which escapes raw HTML in docs.
    const first = wrap.firstElementChild;
    if (first && first.tagName === 'H1') first.remove();
    for (const span of wrap.querySelectorAll('span.anchor[data-anchor]')) {
      const anchor = span.dataset.anchor;
      const colon = anchor.indexOf(':');
      if (colon < 0) continue;
      const node = anchorNode.get(doc.id + '\0' + anchor);
      const ref = el(node ? 'a' : 'span', {
        class: span.className + ' ref' + (node && file && node.file === file ? ' here' : ''),
        href: node ? blob(node.file, node.line) : null,
        rel: node ? 'noopener' : null,
        'data-node': node ? node.id : null,
        title: node ? `${node.file}${node.line ? `, line ${node.line}` : ''}` : null,
      }, [el('span', { class: 'ref-kind', text: anchor.slice(0, colon) }), anchor.slice(colon + 1)]);
      span.replaceWith(ref);
    }
    for (const a of wrap.querySelectorAll('a[href^="#doc="]')) {
      const target = docsById.get(decodeURIComponent(a.getAttribute('href').slice(5)));
      if (target) a.href = `#/docs/${target.id}`;
    }
    return wrap;
  }

  function facts(doc, slice) {
    const items = [];
    const src = slice || doc;
    const authority = src.authority;
    items.push(['', authority === 'binding' ? 'Binding' : authority === 'advisory' ? 'Advisory' : authority === 'historical' ? 'Historical' : 'No authority']);
    const locked = slice ? slice.editable_by_agent === false : doc && (doc.kind === 'invariant' || doc.kind === 'contract');
    if (locked) items.push(['lock', 'Agents can’t edit it']);
    const ev = src.evidence;
    if (ev === 'tested') items.push(['ok', 'Backed by a test']);
    else if (ev === 'anchored') items.push(['', 'Anchored to code']);
    else if (ev === 'prose') items.push(['', 'Prose only']);
    if (doc && doc.status) items.push(['', doc.status[0].toUpperCase() + doc.status.slice(1)]);
    return el('ul', { class: 'facts' }, items.map(([cls, text]) => el('li', { class: cls }, [el('i', { class: 'dot', 'aria-hidden': 'true' }), text])));
  }

  function esc(s) {
    return s.replace(/&/g, '&amp;').replace(/</g, '&lt;').replace(/>/g, '&gt;');
  }

  // Wraps spans around parts of a line. Never changes a character.
  function inline(s) {
    return esc(s)
      .replace(/\[\[[^\]\n]+\]\]/g, (m) => `<span class="k-anchor">${m}</span>`)
      .replace(/`[^`\n]+`/g, (m) => `<span class="k-code">${m}</span>`);
  }

  // Highlights a context bundle or a doc's Markdown source. The text stays
  // byte for byte the same; only spans are added.
  function highlight(text) {
    let front = text.startsWith('---\n');
    return text.split('\n').map((line, i) => {
      if (front) {
        if (i > 0 && line === '---') front = false;
        return `<span class="k-meta">${esc(line)}</span>`;
      }
      if (/^# Ply Context Bundle/.test(line)) return `<span class="k-title">${esc(line)}</span>`;
      if (line === '---') return `<span class="k-rule">${line}</span>`;
      const m = line.match(/^## (\[[A-Z]+\])( .*)$/);
      if (m) return `<span class="k-slice">## <span class="k-kind">${esc(m[1])}</span>${inline(m[2])}</span>`;
      if (/^## Omitted/.test(line)) return `<span class="k-slice k-omit">${esc(line)}</span>`;
      if (/^- \*\*Authority:\*\*/.test(line)) return `<span class="k-meta">${inline(line)}</span>`;
      if (/^#{1,6} /.test(line)) return `<span class="k-h">${inline(line)}</span>`;
      return inline(line);
    }).join('\n');
  }

  // Router: #/docs[/id], #/context[/path], #/graph, #/ledger[/sha]. The old #file=path still
  // opens the Agent context view.
  const views = {};
  function parse() {
    const h = location.hash;
    let m = h.match(/^#file=(.+)$/);
    if (m) return { view: 'context', arg: decodeURIComponent(m[1]) };
    m = h.match(/^#\/(docs|context|graph|ledger)(?:\/(.+))?$/);
    if (m) return { view: m[1], arg: m[2] ? decodeURIComponent(m[2]) : null };
    return { view: 'docs', arg: null };
  }
  let currentView = null;
  function route() {
    const { view, arg } = parse();
    const v = views[view];
    if (!v) return;
    for (const sec of document.querySelectorAll('.view')) sec.hidden = sec.dataset.view !== view;
    for (const tab of document.querySelectorAll('.tabs a')) {
      if (tab.dataset.tab === view) tab.setAttribute('aria-current', 'page');
      else tab.removeAttribute('aria-current');
    }
    if (!v.mounted) {
      v.mount();
      v.mounted = true;
    }
    const changed = currentView !== view;
    currentView = view;
    v.show(arg, changed);
  }

  function start() {
    $('#meta').replaceChildren(
      el('span', { class: 'badge', title: `${fmt(D.counts.anchors_verified)} anchors checked, ${fmt(D.counts.drifted_anchors)} drifted, ${fmt(D.counts.errors)} errors` }, [
        el('i', { class: 'badge-dot', 'data-state': D.counts.drifted_anchors || D.counts.errors ? 'drift' : 'clean', 'aria-hidden': 'true' }),
        D.counts.drifted_anchors || D.counts.errors
          ? `${fmt(D.counts.drifted_anchors)} of ${fmt(D.counts.anchors_verified)} anchors drifted`
          : `${fmt(D.counts.anchors_verified)} anchors match the code`,
      ]),
      ' at ',
      el('a', { href: `${D.repo_url}/commit/${D.commit}`, rel: 'noopener', text: D.commit.slice(0, 7) }),
    );
    // Rails fold into a button on narrow screens.
    for (const btn of document.querySelectorAll('.rail-toggle')) {
      btn.addEventListener('click', () => {
        const rail = btn.closest('.rail');
        const open = rail.classList.toggle('open');
        btn.setAttribute('aria-expanded', String(open));
      });
    }
    window.addEventListener('hashchange', route);
    route();
  }

  return {
    D, $, el, fmt, list, plural, auth, KIND, KIND_ORDER, shortTitle, blob, fileHref,
    docsById, nodesById, anchorNode, docsByNode, nodesByFile, anchorsByDoc, refsByDoc, filesByPath, reach, sortedDocs, ledgerByDoc,
    docProse, facts, esc, highlight, views, start, route,
    reduceMotion: window.matchMedia('(prefers-reduced-motion: reduce)'),
    narrow: window.matchMedia('(max-width: 900px)'),
  };
})();

window.addEventListener('DOMContentLoaded', () => {
  if (window.Ply.missing) {
    document.getElementById('views').innerHTML =
      '<p class="empty">The page has no data. Run <code>node scripts/site/build-docs.js</code> and open the page from its output directory.</p>';
    return;
  }
  window.Ply.start();
});
