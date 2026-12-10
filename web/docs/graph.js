// Graph view. Every anchor Ply checked, as lines between three columns: the
// code a doc names on the left, the docs in the middle, and the tests a doc
// cites on the right. Docs sit in the middle so no line crosses a column.
'use strict';

(function () {
  const P = window.Ply;
  if (P.missing) return;
  const { D, $, el, fmt, plural, auth, KIND, fileHref, docsById, anchorsByDoc, refsByDoc, sortedDocs } = P;
  const view = $('#view-graph');
  const q = (sel) => view.querySelector(sel);
  const SVG = 'http://www.w3.org/2000/svg';

  let filter = 'all';
  const nodeEls = new Map(); // "col\0key" -> element
  const edges = []; // { doc, col, file, count, binding, path }
  const refs = []; // { from, to, path }

  function build() {
    const docIndex = new Map(sortedDocs.map((d, i) => [d.id, i]));
    const agg = new Map();
    for (const [docId, list] of anchorsByDoc) {
      if (!docIndex.has(docId)) continue;
      for (const a of list) {
        const col = a.node.kind === 'test' ? 'tests' : 'code';
        const k = `${docId}\0${col}\0${a.node.file}`;
        agg.set(k, (agg.get(k) || 0) + 1);
      }
    }
    const files = { code: new Map(), tests: new Map() }; // file -> { count, weight, sum }
    for (const [k, count] of agg) {
      const [doc, col, file] = k.split('\0');
      const d = docsById.get(doc);
      edges.push({ doc, col, file, count, binding: d.authority === 'binding' });
      const f = files[col].get(file) || { count: 0, sum: 0 };
      f.count += count;
      f.sum += docIndex.get(doc) * count;
      files[col].set(file, f);
    }
    for (const [from, tos] of refsByDoc) {
      for (const to of tos) if (docIndex.has(from) && docIndex.has(to) && from !== to) refs.push({ from, to });
    }
    // Each file sits beside the docs that name it: ordered by the mean row of
    // those docs, weighted by how many anchors each has there.
    const order = (m) => [...m].sort((a, b) => a[1].sum / a[1].count - b[1].sum / b[1].count || a[0].localeCompare(b[0]));
    return { code: order(files.code), tests: order(files.tests) };
  }

  const short = (file) => file.replace(/^crates\//, '');

  function node(col, key, href, kids, extra) {
    const a = el('a', Object.assign({ class: 'g-node', href, 'data-col': col, 'data-key': key }, extra || {}), kids);
    if (!href.startsWith('#')) a.rel = 'noopener';
    nodeEls.set(`${col}\0${key}`, a);
    return el('li', null, a);
  }

  function render() {
    const { code, tests } = build();
    const col = (name, title, count, items) => el('div', { class: 'g-col', 'data-col': name }, [
      el('h2', { class: 'g-col-head' }, [title, el('span', { class: 'g-count', text: count })]),
      el('ul', null, items),
    ]);
    const graph = q('#graph');
    graph.replaceChildren(
      col('code', 'Code it names', plural(code.length, 'file', 'files'), code.map(([file, f]) =>
        node('code', file, fileHref(file), [
          el('span', { class: 'g-name', text: short(file) }),
          el('span', { class: 'g-sub', text: plural(f.count, 'anchor', 'anchors') }),
        ], { title: `${file}: ${plural(f.count, 'anchor', 'anchors')}` }))),
      col('docs', 'Docs', plural(sortedDocs.length, 'doc', 'docs'), sortedDocs.map((d) =>
        node('docs', d.id, `#/docs/${d.id}`, [
          el('span', { class: 'g-name', text: P.shortTitle(d.title) }),
          el('span', { class: 'g-sub', text: `${KIND[d.kind] || d.kind}, ${d.anchors ? plural(d.anchors, 'anchor', 'anchors') : 'no anchors'}` }),
        ], { 'data-auth': auth(d.authority), title: d.title }))),
      col('tests', 'Tests it cites', plural(tests.length, 'file', 'files'), tests.map(([file, f]) =>
        node('tests', file, fileHref(file), [
          el('span', { class: 'g-name', text: short(file) }),
          el('span', { class: 'g-sub', text: plural(f.count, 'test', 'tests') }),
        ], { title: `${file}: ${plural(f.count, 'test', 'tests')} cited by docs` }))),
      document.createElementNS(SVG, 'svg'),
    );
    const svg = graph.lastChild;
    svg.setAttribute('class', 'g-edges');
    svg.setAttribute('aria-hidden', 'true');

    for (const e of edges) {
      const p = document.createElementNS(SVG, 'path');
      p.setAttribute('class', `e e-${e.col}`);
      p.setAttribute('data-auth', auth(docsById.get(e.doc).authority));
      p.setAttribute('data-binding', String(e.binding));
      p.setAttribute('stroke-width', (1.2 + Math.log2(e.count) * 1.1).toFixed(2));
      e.path = p;
      svg.append(p);
    }
    for (const r of refs) {
      const p = document.createElementNS(SVG, 'path');
      p.setAttribute('class', 'e e-ref');
      p.setAttribute('data-auth', auth(docsById.get(r.from).authority));
      r.path = p;
      svg.append(p);
    }

    for (const a of graph.querySelectorAll('.g-node')) {
      a.addEventListener('mouseenter', () => focus(a));
      a.addEventListener('focus', () => focus(a));
      a.addEventListener('mouseleave', () => focus(null));
      a.addEventListener('blur', () => focus(null));
    }
  }

  // Where an edge meets a node: spread along the node's edge, in the order of
  // the nodes at the other end, so lines leave a node without crossing.
  function layout() {
    const graph = q('#graph');
    const svg = graph.querySelector('.g-edges');
    const box = graph.getBoundingClientRect();
    if (!box.width) return;
    svg.setAttribute('width', graph.scrollWidth);
    svg.setAttribute('height', graph.scrollHeight);
    svg.setAttribute('viewBox', `0 0 ${graph.scrollWidth} ${graph.scrollHeight}`);
    const rect = new Map();
    for (const [k, a] of nodeEls) {
      const r = a.getBoundingClientRect();
      rect.set(k, { l: r.left - box.left, r: r.right - box.left, t: r.top - box.top, b: r.bottom - box.top, m: (r.top + r.bottom) / 2 - box.top });
    }
    const ports = new Map(); // "nodeKey\0side" -> edges sorted by the other end
    const addPort = (k, side, e, other) => {
      const key = `${k}\0${side}`;
      if (!ports.has(key)) ports.set(key, []);
      ports.get(key).push({ e, other });
    };
    const visible = edges.filter((e) => edgeShown(e));
    for (const e of visible) {
      const dk = `docs\0${e.doc}`;
      const fk = `${e.col}\0${e.file}`;
      if (e.col === 'code') {
        addPort(fk, 'right', e, rect.get(dk).m);
        addPort(dk, 'left', e, rect.get(fk).m);
      } else {
        addPort(dk, 'right', e, rect.get(fk).m);
        addPort(fk, 'left', e, rect.get(dk).m);
      }
    }
    const at = new Map(); // edge -> { from: y, to: y }
    for (const [key, list] of ports) {
      const [col, k, side] = key.split('\0');
      const r = rect.get(`${col}\0${k}`);
      list.sort((a, b) => a.other - b.other);
      const pad = Math.min(8, (r.b - r.t) / 4);
      list.forEach(({ e }, i) => {
        const y = r.t + pad + ((r.b - r.t - 2 * pad) * (i + 1)) / (list.length + 1);
        if (!at.has(e)) at.set(e, {});
        at.get(e)[side] = y;
      });
    }
    for (const e of edges) {
      if (!at.has(e)) {
        e.path.setAttribute('d', '');
        continue;
      }
      const dk = rect.get(`docs\0${e.doc}`);
      const fk = rect.get(`${e.col}\0${e.file}`);
      const y = at.get(e);
      const [x1, y1, x2, y2] = e.col === 'code' ? [fk.r, y.right, dk.l, y.left] : [dk.r, y.right, fk.l, y.left];
      const dx = (x2 - x1) * 0.5;
      e.path.setAttribute('d', `M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`);
    }
    // Links between docs bow out into the gap right of the docs column.
    for (const r of refs) {
      const a = rect.get(`docs\0${r.from}`);
      const b = rect.get(`docs\0${r.to}`);
      const x = Math.max(a.r, b.r);
      const off = Math.min(110, 24 + Math.abs(b.m - a.m) * 0.28);
      r.path.setAttribute('d', `M ${a.r} ${a.m - 4} C ${x + off} ${a.m - 4}, ${x + off} ${b.m + 4}, ${b.r} ${b.m + 4}`);
    }
    applyFilter();
  }

  function edgeShown(e) {
    if (filter === 'refs') return false;
    if (filter === 'binding') return e.binding;
    if (filter === 'tests') return e.col === 'tests';
    return true;
  }

  function applyFilter() {
    const graph = q('#graph');
    graph.dataset.filter = filter;
    const live = new Set();
    for (const e of edges) {
      const on = edgeShown(e);
      e.path.classList.toggle('off', !on);
      if (on) {
        live.add(`docs\0${e.doc}`);
        live.add(`${e.col}\0${e.file}`);
      }
    }
    for (const r of refs) {
      const on = filter === 'refs';
      r.path.classList.toggle('off', !on);
      if (on) {
        live.add(`docs\0${r.from}`);
        live.add(`docs\0${r.to}`);
      }
    }
    for (const [k, a] of nodeEls) a.classList.toggle('quiet', !live.has(k));
  }

  function focus(a) {
    const graph = q('#graph');
    for (const x of graph.querySelectorAll('.hot')) x.classList.remove('hot');
    if (!a) {
      graph.classList.remove('focusing');
      return;
    }
    const col = a.dataset.col;
    const key = a.dataset.key;
    const hit = (e) => (col === 'docs' ? e.doc === key : e.col === col && e.file === key);
    a.classList.add('hot');
    for (const e of edges) {
      if (e.path.classList.contains('off') || !hit(e)) continue;
      e.path.classList.add('hot');
      nodeEls.get(`docs\0${e.doc}`).classList.add('hot');
      nodeEls.get(`${e.col}\0${e.file}`).classList.add('hot');
    }
    if (filter === 'refs' && col === 'docs') {
      for (const r of refs) {
        if (r.from !== key && r.to !== key) continue;
        r.path.classList.add('hot');
        nodeEls.get(`docs\0${r.from}`).classList.add('hot');
        nodeEls.get(`docs\0${r.to}`).classList.add('hot');
      }
    }
    graph.classList.add('focusing');
  }

  function mount() {
    q('#graph-lede').replaceChildren(
      `Each line is a link from a doc to code that Ply checked at `,
      el('a', { href: `${D.repo_url}/commit/${D.commit}`, rel: 'noopener', text: D.commit.slice(0, 7) }),
      '. The code a doc names is on the left, and the tests it cites are on the right. Thicker lines carry more links. Point at a doc or a file to see only its links, and select it to open it.',
    );
    render();
    for (const btn of view.querySelectorAll('.filters button')) {
      btn.addEventListener('click', () => {
        filter = btn.dataset.filter;
        for (const b of view.querySelectorAll('.filters button')) b.setAttribute('aria-pressed', String(b === btn));
        layout();
      });
    }
    window.addEventListener('resize', () => {
      if (!view.hidden) requestAnimationFrame(layout);
    });
    if (document.fonts && document.fonts.ready) document.fonts.ready.then(() => !view.hidden && layout());
  }

  function show() {
    document.title = 'Graph – Ply docs';
    requestAnimationFrame(layout);
  }

  P.views.graph = { mount, show };
})();
