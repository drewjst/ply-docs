// Ledger view. One row per commit that changed .ply/anchors.lock: the links
// between docs and code that it added, re-confirmed, or removed, and the
// number of records the lock held after it, like the balance of a ledger.
'use strict';

(function () {
  const P = window.Ply;
  if (P.missing) return;
  const { D, $, el, fmt, plural, list, docsById, anchorNode, blob } = P;
  const view = $('#view-ledger');
  const q = (sel) => view.querySelector(sel);
  const events = D.ledger || [];
  const rows = new Map(); // short sha -> { row, detail, toggle }

  const short = (sha) => sha.slice(0, 7);
  const commitUrl = (ev) => `${D.repo_url}/commit/${ev.sha}`;
  const prUrl = (ev) => `${D.repo_url}/pull/${ev.pr}`;
  const touched = (ev) => ev.added.length + ev.removed.length + ev.reconfirmed.length + ev.intent_changed.length + ev.binding_added.length + ev.binding_removed.length + ev.rehashed;

  function docName(id) {
    const d = docsById.get(id);
    return d
      ? el('a', { href: `#/docs/${id}`, text: P.shortTitle(d.title) })
      : el('span', { class: 'l-gone', title: 'This doc ID is no longer in the repository.', text: id });
  }

  function anchorRef(doc, anchor, note) {
    const colon = anchor.indexOf(':');
    const node = anchorNode.get(doc + '\0' + anchor);
    const kids = [el('span', { class: 'ref-kind', text: anchor.slice(0, colon) }), anchor.slice(colon + 1)];
    return el('li', null, [
      el(node ? 'a' : 'span', {
        class: 'ref l-ref',
        href: node ? blob(node.file, node.line) : null,
        rel: node ? 'noopener' : null,
        title: node ? `${node.file}${node.line ? `, line ${node.line}` : ''}` : 'Not in the code at this build',
      }, kids),
      note ? el('span', { class: 'l-note', text: note }) : null,
    ]);
  }

  function reconfirmNote(r) {
    if (r.file) return 'file changed';
    const parts = [];
    if (r.signature) parts.push('signature changed');
    if (r.body) parts.push('body changed');
    if (r.retargeted_from) parts.push(`now resolves to a different symbol than ${r.retargeted_from}`);
    return parts.join(', ');
  }

  function detail(ev) {
    const byDoc = new Map();
    const at = (doc) => {
      if (!byDoc.has(doc)) byDoc.set(doc, { added: [], reconfirmed: [], removed: [] });
      return byDoc.get(doc);
    };
    for (const [doc, anchor] of ev.added) at(doc).added.push(anchor);
    for (const [doc, anchor] of ev.removed) at(doc).removed.push(anchor);
    for (const r of ev.reconfirmed) at(r.doc).reconfirmed.push(r);

    const notes = [];
    if (ev.kind === 'created') notes.push(`This commit created the lock at ${ev.path} with ${plural(ev.records, 'record', 'records')}.`);
    if (ev.moved_from) notes.push(`This commit moved the lock from ${ev.moved_from} to ${ev.path}.`);
    if (ev.kind === 'format') notes.push(`This commit moved the lock from format ${ev.from} to format ${ev.version}.`);
    if (ev.rehashed) notes.push(`Format ${ev.from} and format ${ev.version} hash code differently, so Ply rehashed the ${plural(ev.rehashed, 'link', 'links')} it already had. They aren't counted as re-confirmed.`);
    if (ev.binding_added.length) notes.push(`The lock began recording the text of ${plural(ev.binding_added.length, 'binding doc', 'binding docs')}, so editing ${ev.binding_added.length === 1 ? 'it' : 'one'} shows up in review.`);
    if (ev.intent_changed.length) notes.push(`The text of ${plural(ev.intent_changed.length, 'binding doc', 'binding docs')} changed, and the commit accepted the new text.`);
    if (ev.binding_removed.length) notes.push(`The lock stopped recording the text of ${plural(ev.binding_removed.length, 'binding doc', 'binding docs')}.`);
    notes.push(ev.checked
      ? 'The build checked these counts against git’s diff of the lock for this commit.'
      : `The build couldn’t check these counts against git’s diff, because format 1 isn’t one record per line.`);

    const docs = [...byDoc].sort((a, b) => a[0].localeCompare(b[0]));
    const textDocs = [...ev.binding_added, ...ev.intent_changed, ...ev.binding_removed];
    return el('div', { class: 'l-detail' }, [
      el('div', { class: 'l-notes' }, notes.map((n) => el('p', { text: n }))),
      textDocs.length ? el('p', { class: 'l-text-docs' }, ['Binding docs: ', ...textDocs.flatMap((id, i) => [i ? ', ' : '', docName(id)])]) : null,
      docs.length ? el('div', { class: 'l-docs' }, docs.map(([doc, g]) => el('section', { class: 'l-doc', 'data-auth': P.auth((docsById.get(doc) || {}).authority) }, [
        el('h3', null, docName(doc)),
        g.added.length ? el('h4', { text: `Added ${plural(g.added.length, 'link', 'links')}` }) : null,
        g.added.length ? el('ul', { class: 'l-refs' }, g.added.sort().map((a) => anchorRef(doc, a))) : null,
        g.reconfirmed.length ? el('h4', { text: `Re-confirmed ${plural(g.reconfirmed.length, 'link', 'links')}` }) : null,
        g.reconfirmed.length ? el('ul', { class: 'l-refs' }, g.reconfirmed.sort((a, b) => a.anchor.localeCompare(b.anchor)).map((r) => anchorRef(doc, r.anchor, reconfirmNote(r)))) : null,
        g.removed.length ? el('h4', { text: `Removed ${plural(g.removed.length, 'link', 'links')}` }) : null,
        g.removed.length ? el('ul', { class: 'l-refs' }, g.removed.sort().map((a) => anchorRef(doc, a))) : null,
      ]))) : null,
    ]);
  }

  function num(n, label, extra) {
    return el('td', { class: 'l-num' + (n ? '' : ' zero'), 'data-label': label }, [n ? fmt(n) : '0', extra || null]);
  }

  function render() {
    const max = Math.max(...events.map((e) => e.records), 1);
    const tbody = el('tbody');
    for (const ev of [...events].reverse()) {
      const id = short(ev.sha);
      const detailId = `l-detail-${id}`;
      const toggle = el('button', {
        type: 'button',
        class: 'l-toggle',
        'aria-expanded': 'false',
        'aria-controls': detailId,
        text: ev.subject,
        onclick: () => setOpen(id, toggle.getAttribute('aria-expanded') !== 'true', true),
      });
      const tags = [];
      if (ev.kind === 'created') tags.push(['', 'Lock created']);
      if (ev.kind === 'format') tags.push(['', `Format ${ev.version}`]);
      if (ev.moved_from) tags.push(['', 'Lock moved']);
      if (ev.intent_changed.length) tags.push(['warn', 'Binding doc text changed']);
      if (ev.binding_added.length) tags.push(['', 'Binding doc text recorded']);
      const meta = el('p', { class: 'l-meta' }, [
        ev.pr
          ? el('a', { href: prUrl(ev), rel: 'noopener', title: `Pull request ${ev.pr}`, text: `#${ev.pr}` })
          : el('a', { href: commitUrl(ev), rel: 'noopener', text: id }),
        ev.agents.length ? el('span', { class: 'l-agent', text: `Co-authored by ${list(ev.agents)}` }) : null,
        ...tags.map(([cls, text]) => el('span', { class: `l-tag ${cls}`, text })),
      ]);
      const row = el('tr', { class: 'l-row', id: `l-${id}` }, [
        el('td', { class: 'l-date' }, el('time', { datetime: ev.date, text: ev.date })),
        el('td', { class: 'l-change' }, [toggle, meta]),
        num(ev.added.length, 'Added'),
        ev.rehashed && !ev.reconfirmed.length
          ? el('td', { class: 'l-num zero', 'data-label': 'Re-confirmed', title: `${ev.rehashed} rehashed for the new format` }, 'Rehashed')
          : num(ev.reconfirmed.length, 'Re-confirmed'),
        num(ev.removed.length, 'Removed'),
        el('td', { class: 'l-balance', 'data-label': 'Records' }, [
          el('span', { class: 'l-bar', style: `--w:${(ev.records / max).toFixed(3)}`, 'aria-hidden': 'true' }),
          el('span', { class: 'l-count', text: fmt(ev.records) }),
        ]),
      ]);
      const cell = el('td', { colspan: '6' });
      const det = el('tr', { class: 'l-detail-row', id: detailId, hidden: true }, cell);
      rows.set(id, { row, det, cell, toggle, ev });
      tbody.append(row, det);
    }
    q('#ledger-table').replaceChildren(
      el('caption', { class: 'visually-hidden', text: `Commits that changed ${events.length ? events[events.length - 1].path : 'the lock'}, newest first` }),
      el('thead', null, el('tr', null, [
        el('th', { scope: 'col', text: 'Date' }),
        el('th', { scope: 'col', text: 'Change' }),
        el('th', { scope: 'col', class: 'l-num', text: 'Added' }),
        el('th', { scope: 'col', class: 'l-num', text: 'Re-confirmed' }),
        el('th', { scope: 'col', class: 'l-num', text: 'Removed' }),
        el('th', { scope: 'col', class: 'l-balance', text: 'Records' }),
      ])),
      tbody,
    );
  }

  function setOpen(id, open, user) {
    const r = rows.get(id);
    if (!r) return;
    if (open && !r.cell.firstChild) r.cell.append(detail(r.ev));
    r.det.hidden = !open;
    r.toggle.setAttribute('aria-expanded', String(open));
    r.row.classList.toggle('open', open);
    if (user) history.replaceState(null, '', open ? `#/ledger/${id}` : '#/ledger');
  }

  function summary() {
    const sum = (f) => events.reduce((n, e) => n + f(e), 0);
    const added = sum((e) => e.added.length);
    const removed = sum((e) => e.removed.length);
    const reconfirmed = sum((e) => e.reconfirmed.length);
    const textEv = events.find((e) => e.binding_added.length);
    const textChanges = events.filter((e) => e.intent_changed.length);
    const withAgents = events.filter((e) => e.agents.length).length;
    const first = events[0];
    const last = events[events.length - 1];
    const ref = (ev) => el('a', { href: `#/ledger/${short(ev.sha)}`, text: ev.pr ? `#${ev.pr}` : short(ev.sha) });
    const parts = [
      `From ${first.date} to ${last.date}, ${plural(events.length, 'commit', 'commits')} changed the lock. `,
      `They added ${plural(added, 'link', 'links')} between docs and code, removed ${removed ? fmt(removed) : 'none'}, and re-confirmed ${fmt(reconfirmed)} after their code’s hash changed. `,
    ];
    if (textEv) {
      if (textChanges.length) {
        parts.push(`The text of a binding doc changed in ${plural(textChanges.length, 'commit', 'commits')}. `);
      } else {
        parts.push('The lock began recording the text of the binding docs in ', ref(textEv), ', and that text hasn’t changed since. ');
      }
    }
    parts.push(`${fmt(withAgents)} of the ${fmt(events.length)} commits name an AI agent as a co-author.`);
    return parts;
  }

  function mount() {
    if (!events.length) {
      q('#ledger-summary').textContent = 'The build found no history for the lock.';
      return;
    }
    q('#ledger-lede').replaceChildren(
      'Ply records a hash of the code that each doc names in ',
      el('a', { href: blob(events[events.length - 1].path), rel: 'noopener' }, el('code', { text: events[events.length - 1].path })),
      '. ',
      el('code', { text: 'ply ack' }),
      ' rewrites the file to accept the docs and code as they are, and git keeps every version. Each row is a commit that changed the lock. A re-confirmed link is one whose code’s hash changed, because the code changed or because Ply changed how it hashes, and that the commit accepted. A new hash doesn’t prove a doc still holds. Only a test does.',
    );
    q('#ledger-summary').replaceChildren(...summary());
    render();
  }

  function show(arg) {
    document.title = 'Ledger – Ply docs';
    if (!arg) return;
    const id = arg.slice(0, 7);
    if (!rows.has(id)) return;
    setOpen(id, true, false);
    requestAnimationFrame(() => rows.get(id).row.scrollIntoView({ block: 'start', behavior: P.reduceMotion.matches ? 'auto' : 'smooth' }));
  }

  P.views.ledger = { mount, show };
})();
