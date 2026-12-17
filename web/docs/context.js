// Agent context view. For one source file at a time: the docs that cover it as
// people read them, beside the exact bundle `ply context` gives an agent that
// edits it. The two columns are paired slice by slice.
'use strict';

(function () {
  if (typeof module !== 'undefined' && module.exports) {
    module.exports = { splitBundle };
    return;
  }
  const P = window.Ply;
  if (P.missing) return;
  const { D, $, el, fmt, list, auth, KIND, blob, docsById, docsByNode, nodesByFile, filesByPath } = P;
  const view = $('#view-context');
  const q = (sel) => view.querySelector(sel);
  const anchoring = (f) => f.slices.filter((s) => !s.reason.startsWith('repo-wide '));
  const DEFAULT = 'crates/ply-core/src/graph.rs';

  let current = null;
  const fileButtons = new Map();

  // Rail

  function renderTree() {
    const tree = q('#tree');
    const groups = new Map();
    for (const f of D.files) {
      const parts = f.path.split('/');
      const inCrate = parts[0] === 'crates' && parts.length > 2;
      const crate = inCrate ? parts[1] : parts.slice(0, -1).join('/') || '.';
      const rest = inCrate ? parts.slice(2).join('/') : parts[parts.length - 1];
      if (!groups.has(crate)) groups.set(crate, []);
      groups.get(crate).push({ f, rest });
    }
    for (const [crate, items] of groups) {
      const ul = el('ul');
      for (const { f, rest } of items) {
        const got = anchoring(f);
        const ticks = el('span', { class: 'ticks', 'aria-hidden': 'true' }, [
          ...got.map((s) => el('i', { class: 'tick', 'data-auth': auth(s.authority) })),
          ...f.omitted.map((o) => el('i', { class: 'tick ghost', 'data-auth': auth(o.authority) })),
        ]);
        const label = `${f.path}: ${got.length} anchoring ${got.length === 1 ? 'doc' : 'docs'} in the bundle` +
          (f.omitted.length ? `, ${f.omitted.length} omitted for lack of room` : '');
        const btn = el('button', {
          type: 'button',
          class: 'file' + (got.length || f.omitted.length ? '' : ' quiet'),
          'data-path': f.path,
          'aria-label': label,
          title: label,
          onclick: () => select(f.path),
        }, [el('span', { class: 'fname', text: rest }), ticks]);
        fileButtons.set(f.path, btn);
        ul.append(el('li', { 'data-path': f.path }, btn));
      }
      tree.append(el('div', { class: 'tree-group' }, [el('p', { class: 'tree-crate', text: crate }), ul]));
    }

    q('#filter').addEventListener('input', (ev) => {
      const needle = ev.target.value.trim().toLowerCase();
      for (const group of tree.querySelectorAll('.tree-group')) {
        let shown = 0;
        for (const li of group.querySelectorAll('li')) {
          const hit = !needle || li.dataset.path.toLowerCase().includes(needle);
          li.hidden = !hit;
          shown += hit ? 1 : 0;
        }
        group.hidden = shown === 0;
      }
    });
  }

  // Head: path, summary, budget plot

  function renderHead(f) {
    const cut = f.path.lastIndexOf('/');
    q('#path').replaceChildren(el('span', { class: 'dir', text: f.path.slice(0, cut + 1) }), f.path.slice(cut + 1));

    const got = anchoring(f);
    const part = got.filter((s) => s.partial).length;
    const whole = got.length - part;
    const n = got.length + f.omitted.length;
    const inv = f.slices.length - got.length;
    const invText = `${inv === 1 ? 'the repo-wide rule' : `the ${inv} repo-wide rules`} that every bundle carries`;
    let head;
    if (!n) head = 'No doc anchors code in this file.';
    else if (!f.omitted.length && !part) head = `An agent that edits this file gets ${n === 1 ? 'the one doc' : `all ${n} docs`} that ${n === 1 ? 'anchors' : 'anchor'} it.`;
    else if (!part) head = `An agent that edits this file gets ${got.length === 0 ? 'none' : got.length} of the ${n} docs that anchor it.`;
    else if (part === n) head = `An agent that edits this file gets part of ${n === 1 ? 'the one doc that anchors' : `each of the ${n} docs that anchor`} it.`;
    else head = `An agent that edits this file gets ${whole === 0 ? 'none' : whole} of the ${n} docs that anchor it whole, and ${part} in part.`;
    const s = [];
    if (inv) s.push(`${n && got.length ? 'It also gets' : 'It gets only'} ${invText}: ${fmt(f.tokens_used)} tokens in all.`);
    else s.push(`The bundle is ${fmt(f.tokens_used)} tokens.`);
    if (part) {
      s.push('When a doc does not fit in the remaining budget, the agent can still get its rules and sections that anchor this file.');
    }
    if (f.omitted.length) {
      s.push('The bundle lists omitted docs and points to relevant lines when available.');
    }
    q('#summary').replaceChildren(el('span', { class: 'summary-head', text: head }), ' ', el('span', { class: 'summary-detail', text: s.join(' ') }));
    renderBudget(f);
  }

  function renderBudget(f) {
    const plot = q('#budget-plot');
    // The track is the budget and spans 80% of the plot. Segments are sized
    // against the track; the docs left out are sized against the plot.
    const scale = 80 / f.token_budget;
    const segs = f.slices.map((sl, i) =>
      el('span', {
        class: 'b-seg',
        'data-auth': auth(sl.authority),
        'data-w': ((sl.approx_tokens / f.token_budget) * 100).toFixed(3),
        'data-pair': String(i),
        title: `${sl.title}: about ${fmt(sl.approx_tokens)} tokens`,
      }),
    );
    const track = el('div', { class: 'b-track' }, el('div', { class: 'b-used' }, segs));
    const usedPct = f.slices.reduce((a, sl) => a + sl.approx_tokens, 0) * scale;
    const ghosts = f.omitted.slice(0, 3).map((o) => {
      const doc = docsById.get(o.doc_id);
      const name = doc ? P.shortTitle(doc.title) : o.doc_id;
      return el('div', { class: 'b-ghost', 'data-auth': auth(o.authority) }, [
        el('span', {
          class: 'b-ghost-label',
          style: `left:${usedPct.toFixed(3)}%;max-width:${(92 - usedPct).toFixed(3)}%`,
          title: `${name} needs about ${fmt(o.approx_tokens)} tokens`,
          text: `${name}: ${fmt(o.approx_tokens)} tokens`,
        }),
        el('span', { class: 'b-ghost-bar', style: `left:${usedPct.toFixed(3)}%`, 'data-w': (o.approx_tokens * scale).toFixed(3) }),
      ]);
    });
    if (f.omitted.length > 3) {
      ghosts.push(el('div', { class: 'b-ghost' }, el('span', { class: 'b-ghost-label', style: `left:${usedPct.toFixed(3)}%`, text: `and ${f.omitted.length - 3} more` })));
    }
    const line = el('div', { class: 'b-line' }, el('span', { text: `${fmt(f.token_budget)}-token budget` }));
    plot.replaceChildren(track, ...ghosts, line);

    q('#budget-caption').replaceChildren(
      `${fmt(f.tokens_used)} of ${fmt(f.token_budget)} tokens used. Pasting all ${fmt(D.docs.length)} docs instead would take ${fmt(f.naive_repo_doc_tokens)} tokens.`,
      el('span', { class: 'key' }, [
        el('span', null, [el('i', { class: 'sw', 'data-auth': 'binding' }), 'Binding']),
        el('span', null, [el('i', { class: 'sw', 'data-auth': 'advisory' }), 'Advisory']),
        el('span', null, [el('i', { class: 'sw', 'data-auth': 'historical' }), 'Historical']),
      ]),
    );

    // The one orchestrated motion: the bundle fills the budget, then the docs
    // that did not fit reach past the line.
    const grow = () => {
      segs.forEach((seg, i) => {
        seg.style.transitionDelay = P.reduceMotion.matches ? '0ms' : `${i * 70}ms`;
        seg.style.width = seg.dataset.w + '%';
      });
      plot.querySelectorAll('.b-ghost-bar').forEach((g, i) => {
        g.style.transitionDelay = P.reduceMotion.matches ? '0ms' : `${segs.length * 70 + 120 + i * 90}ms`;
        g.style.width = g.dataset.w + '%';
      });
    };
    requestAnimationFrame(() => requestAnimationFrame(grow));
  }

  function renderSymbols(f) {
    const nodes = nodesByFile.get(f.path) || [];
    if (!nodes.length) return null;
    const chip = (n) => {
      const ids = [...docsByNode.get(n.id)];
      return el('a', {
        class: 'sym',
        href: blob(n.file, n.line),
        rel: 'noopener',
        'data-node': n.id,
        title: `${n.kind === 'test' ? 'Test' : 'Symbol'} at line ${n.line}, anchored by ${list(ids)}. Opens the line on GitHub.`,
        onmouseenter: () => pulse(n.id),
        onfocus: () => pulse(n.id),
      }, [
        el('span', { class: 'dots', 'aria-hidden': 'true' }, ids.map((id) => el('i', { 'data-auth': auth((docsById.get(id) || {}).authority) }))),
        n.label,
        el('span', { class: 'ln', text: n.line ? `L${n.line}` : '' }),
      ]);
    };
    const LIMIT = 8;
    const kids = [el('span', { class: 'symbols-label', text: 'Anchored here:' }), ...nodes.slice(0, LIMIT).map(chip)];
    if (nodes.length > LIMIT) {
      const more = el('button', {
        type: 'button',
        class: 'more',
        text: `Show ${nodes.length - LIMIT} more`,
        onclick: () => more.replaceWith(...nodes.slice(LIMIT).map(chip)),
      });
      kids.push(more);
    }
    return el('div', { class: 'symbols' }, kids);
  }

  function pulse(nodeId) {
    for (const ref of view.querySelectorAll(`#human-body .ref[data-node="${CSS.escape(nodeId)}"]`)) {
      ref.classList.remove('pulse');
      void ref.offsetWidth;
      ref.classList.add('pulse');
    }
  }

  // People column

  function why(reason) {
    if (reason.startsWith('repo-wide ')) return el('p', { class: 'why', text: `Every bundle carries it, because it is a ${reason}.` });
    const names = [...reason.matchAll(/anchors `([^`]+)`/g)].map((m) => m[1]);
    if (!names.length) return el('p', { class: 'why', text: reason });
    const shown = names.slice(0, 4);
    const kids = ['It anchors '];
    shown.forEach((n, i) => {
      if (i) kids.push(i === shown.length - 1 && names.length === shown.length ? (shown.length > 2 ? ', and ' : ' and ') : ', ');
      kids.push(el('code', { text: n }));
    });
    if (names.length > shown.length) kids.push(`, and ${names.length - shown.length} more`);
    kids.push(' in this file.');
    return el('p', { class: 'why' }, kids);
  }

  function clipIfLong(prose, label) {
    const btn = el('button', { type: 'button', class: 'expand', text: label, 'aria-expanded': 'false' });
    btn.addEventListener('click', () => {
      const open = prose.classList.toggle('clipped') === false;
      btn.textContent = open ? 'Show less' : label;
      btn.setAttribute('aria-expanded', String(open));
      requestAnimationFrame(drawSeam);
    });
    return btn;
  }

  function plyCard(doc, slice, pair, leftOut, file) {
    const d = doc || { id: slice.doc_id, title: slice.title, kind: slice.kind, path: slice.path, html: '' };
    const card = el('article', {
      class: 'ply' + (leftOut ? ' left-out' : ''),
      'data-auth': auth((slice || d).authority),
      'data-pair': pair,
    }, [
      el('p', { class: 'ply-kind', text: KIND[d.kind] || d.kind }),
      el('h3', { class: 'ply-title' }, el('a', { href: `#/docs/${d.id}`, text: d.title })),
      P.facts(doc, slice),
      why(slice.reason.replace(/; over the token budget$/, '')),
    ]);
    if (leftOut) {
      card.append(el('p', { class: 'why', text: `It needs about ${fmt(slice.approx_tokens)} tokens. The bundle had ${fmt(file.token_budget - file.tokens_used)} left.` }));
    } else if (slice.partial) {
      card.append(el('p', { class: 'why', text: `The agent gets lines ${lineRanges(slice.sections)} of it, about ${fmt(slice.approx_tokens)} of ${fmt(slice.doc_tokens)} tokens.` }));
    }
    if (doc && doc.html) {
      const prose = P.docProse(doc, file.path);
      card.append(prose);
      if (leftOut) {
        prose.classList.add('clipped');
        card.append(clipIfLong(prose, 'Read it here'));
      } else {
        requestAnimationFrame(() => {
          if (prose.scrollHeight > 420) {
            prose.classList.add('clipped');
            card.append(clipIfLong(prose, 'Read the whole doc'));
          }
        });
      }
    }
    return card;
  }

  // Agent column

  // The file lines of `sections`, with adjacent ranges merged, as the bundle
  // writes them: "14-66, 74-86".
  function lineRanges(sections) {
    const ranges = [];
    for (const s of sections) {
      const last = ranges[ranges.length - 1];
      if (last && last[1] + 1 >= s.start_line) last[1] = Math.max(last[1], s.end_line);
      else ranges.push([s.start_line, s.end_line]);
    }
    return ranges.map(([a, b]) => `${a}-${b}`).join(', ');
  }

  // Splits the bundle into its header, one block per slice, and the closing
  // list of partial and omitted docs. Returns null if the blocks don't line
  // up with the JSON slices.
  function splitBundle(f) {
    // A section can quote an entire bundle. Match the expected doc
    // headings in order and take the final closing list, if there is one.
    const parts = [];
    let start = 0;
    for (const s of f.slices) {
      const heading = `\n---\n## [${s.kind.toUpperCase()}] ${s.title} (\`${s.path}\`)\n`;
      const at = f.md.indexOf(heading, start);
      if (at < 0) return null;
      parts.push(f.md.slice(start, at));
      start = at + 1;
    }
    const closing = f.slices.some((s) => s.partial) ? 'Partial' : f.omitted.length ? 'Omitted' : null;
    const end = closing ? f.md.lastIndexOf(`\n---\n## ${closing}:`) : f.md.length;
    if (end < start) return null;
    parts.push(f.md.slice(start, end));
    return { head: parts.shift(), slices: parts, omitted: closing ? f.md.slice(end + 1) : null };
  }

  // Render a file

  function select(path) {
    const f = filesByPath.get(path);
    if (!f) return;
    current = f;
    for (const [p, btn] of fileButtons) btn.setAttribute('aria-current', String(p === path));
    history.replaceState(null, '', '#/context/' + encodeURI(path));
    document.title = `${path.split('/').pop()} – Agent context – Ply docs`;
    const rail = q('.rail');
    rail.classList.remove('open');
    const toggle = q('.rail-toggle');
    toggle.setAttribute('aria-expanded', 'false');
    toggle.textContent = path;

    renderHead(f);

    const kids = [el('div', { class: 'pane-intro', 'data-pair': 'head' }, [
      renderSymbols(f),
      el('p', { class: 'order-note', text: 'Docs appear in the order the agent gets them, binding rules first. The colored line between the columns joins the doc under your pointer to its part of the bundle.' }),
    ])];
    f.slices.forEach((sl, i) => kids.push(plyCard(docsById.get(sl.doc_id), sl, String(i), false, f)));
    if (f.omitted.length) {
      kids.push(el('section', { 'data-pair': 'omitted' }, [
        el('h3', { class: 'left-out-head', text: 'Left out for the budget' }),
        el('p', { class: 'left-out-note', text: 'These docs anchor code in this file, but each one is larger than the room left in the bundle. People can read them here. The agent gets their names, sizes, and a note to read them before it changes the code.' }),
        ...f.omitted.map((o) => plyCard(docsById.get(o.doc_id), o, 'omitted', true, f)),
      ]));
    }
    q('#human-body').replaceChildren(...kids);

    const bundle = q('#bundle');
    const parts = splitBundle(f);
    if (parts) {
      const blocks = [el('span', { class: 'block', 'data-pair': 'head' })];
      blocks[0].innerHTML = P.highlight(parts.head);
      parts.slices.forEach((text, i) => {
        const b = el('span', { class: 'block', 'data-pair': String(i), 'data-auth': auth(f.slices[i].authority) });
        b.innerHTML = '\n' + P.highlight(text);
        blocks.push(b);
      });
      if (parts.omitted) {
        // The marker is CSS generated content, so the bundle's text stays exact.
        const b = el('span', {
          class: 'block',
          'data-pair': 'omitted',
          'data-auth': 'other',
          'data-cut': f.slices.some((s) => s.partial)
            ? `The bundle ends here, at ${fmt(f.tokens_used)} of ${fmt(f.token_budget)} tokens. The list below names each doc that the agent got only in part${f.omitted.length ? ' or not at all' : ''}.`
            : `The bundle ends here, at ${fmt(f.tokens_used)} of ${fmt(f.token_budget)} tokens. The list below shows which docs didn’t fit and where to read more.`,
        });
        b.innerHTML = '\n' + P.highlight(parts.omitted);
        blocks.push(b);
      }
      bundle.replaceChildren(...blocks);
    } else {
      bundle.innerHTML = P.highlight(f.md);
    }

    q('#cmd').textContent = `ply context --for ${path}`;
    q('#dl-md').href = `context/${path}.md`;
    q('#dl-json').href = `context/${path}.json`;
    q('#copy').textContent = 'Copy the bundle';

    humanPane.scrollTop = 0;
    agentPane.scrollTop = 0;
    hovered = null;
    requestAnimationFrame(drawSeam);
  }

  // Pairing, alignment, and the seam

  const humanPane = q('#human');
  const agentPane = q('#agent');
  const panes = q('#panes');
  const seam = q('#seam');
  let hovered = null;

  const find = (pane, key) => pane.querySelector(`[data-pair="${CSS.escape(key)}"]`);

  // The pair under the reading line, 25% down the pane, and how far into it.
  function atReadingLine(pane) {
    const box = pane.getBoundingClientRect();
    const y = box.top + box.height * 0.25;
    let best = null;
    for (const node of pane.querySelectorAll('[data-pair]')) {
      if (node.tagName === 'ARTICLE' && node.dataset.pair === 'omitted') continue;
      const r = node.getBoundingClientRect();
      if (r.top <= y) best = { key: node.dataset.pair, f: r.height ? Math.min(1, (y - r.top) / r.height) : 0 };
    }
    return best;
  }

  const lockUntil = new WeakMap();
  function align(src, dst) {
    if (!q('#align').checked || P.narrow.matches) return;
    if ((lockUntil.get(src) || 0) > performance.now()) return;
    const at = atReadingLine(src);
    if (!at) return;
    const target = find(dst, at.key);
    if (!target) return;
    const db = dst.getBoundingClientRect();
    const tr = target.getBoundingClientRect();
    const top = dst.scrollTop + (tr.top - db.top) + at.f * tr.height - db.height * 0.25;
    lockUntil.set(dst, performance.now() + 140);
    dst.scrollTop = Math.max(0, top);
  }

  function activeKey() {
    if (hovered) return hovered;
    const at = atReadingLine(humanPane);
    return at ? at.key : null;
  }

  function visibleSpan(r, box) {
    const top = Math.max(r.top, box.top + 44);
    const bottom = Math.min(r.bottom, box.bottom);
    return bottom - top > 8 ? [top, bottom] : null;
  }

  function drawSeam() {
    const key = activeKey();
    for (const x of view.querySelectorAll('.ply.on, .block.on')) x.classList.remove('on');
    seam.replaceChildren();
    if (key == null || key === 'head') return;
    const h = find(humanPane, key);
    const a = find(agentPane, key);
    if (!h || !a) return;
    h.classList.add('on');
    a.classList.add('on');
    if (P.narrow.matches) return;

    const box = panes.getBoundingClientRect();
    const hs = visibleSpan(h.getBoundingClientRect(), humanPane.getBoundingClientRect());
    const as = visibleSpan(a.getBoundingClientRect(), agentPane.getBoundingClientRect());
    if (!hs || !as) return;
    const color = getComputedStyle(a).getPropertyValue('--auth').trim() || getComputedStyle(h).getPropertyValue('--auth').trim() || '#888';
    const x1 = h.getBoundingClientRect().right - box.left + 6;
    const x2 = agentPane.getBoundingClientRect().left - box.left + 8;
    const y1 = (hs[0] + hs[1]) / 2 - box.top;
    const y2 = (as[0] + as[1]) / 2 - box.top;
    const ns = 'http://www.w3.org/2000/svg';
    const mk = (d, cls) => {
      const p = document.createElementNS(ns, 'path');
      p.setAttribute('d', d);
      p.setAttribute('stroke', color);
      if (cls) p.setAttribute('class', cls);
      return p;
    };
    const dx = Math.max(24, (x2 - x1) / 2);
    seam.append(
      mk(`M ${x1} ${hs[0] - box.top + 4} L ${x1} ${hs[1] - box.top - 4}`, 'bracket'),
      mk(`M ${x2} ${as[0] - box.top + 4} L ${x2} ${as[1] - box.top - 4}`, 'bracket'),
      mk(`M ${x1} ${y1} C ${x1 + dx} ${y1}, ${x2 - dx} ${y2}, ${x2} ${y2}`),
    );
  }

  function mount() {
    renderTree();

    q('#copy').addEventListener('click', async () => {
      if (!current) return;
      try {
        await navigator.clipboard.writeText(current.md);
        q('#copy').textContent = 'Copied';
      } catch (_) {
        q('#copy').textContent = 'Copy failed';
      }
    });

    let frame = 0;
    const onScroll = (src, dst) => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        align(src, dst);
        drawSeam();
      });
    };
    humanPane.addEventListener('scroll', () => onScroll(humanPane, agentPane), { passive: true });
    agentPane.addEventListener('scroll', () => onScroll(agentPane, humanPane), { passive: true });
    window.addEventListener('resize', () => requestAnimationFrame(drawSeam));

    const hoverIn = (ev) => {
      const node = ev.target.closest('[data-pair]');
      if (!node) return;
      const key = node.closest('section[data-pair="omitted"]') ? 'omitted' : node.dataset.pair;
      if (key !== hovered) {
        hovered = key;
        drawSeam();
      }
    };
    humanPane.addEventListener('mouseover', hoverIn);
    agentPane.addEventListener('mouseover', hoverIn);
    humanPane.addEventListener('focusin', hoverIn);
    panes.addEventListener('mouseleave', () => {
      hovered = null;
      drawSeam();
    });

    // Budget segments point at their slice.
    q('#budget-plot').addEventListener('click', (ev) => {
      const seg = ev.target.closest('.b-seg');
      if (!seg) return;
      const target = find(humanPane, seg.dataset.pair);
      if (target) target.scrollIntoView({ behavior: P.reduceMotion.matches ? 'auto' : 'smooth', block: 'start' });
    });

    // Narrow screens: one column at a time.
    for (const btn of view.querySelectorAll('.switch button')) {
      btn.addEventListener('click', () => {
        panes.dataset.show = btn.dataset.show;
        for (const b of view.querySelectorAll('.switch button')) b.setAttribute('aria-pressed', String(b === btn));
      });
    }
  }

  function show(path) {
    const target = path && filesByPath.has(path) ? path : current ? current.path : filesByPath.has(DEFAULT) ? DEFAULT : D.files[0].path;
    if (!current || current.path !== target) select(target);
    else {
      history.replaceState(null, '', '#/context/' + encodeURI(target));
      requestAnimationFrame(drawSeam);
    }
  }

  P.views.context = { mount, show };
})();
