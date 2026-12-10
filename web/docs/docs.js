// Docs view. Every doc in the repository, as people read it or as the Markdown
// an agent reads, with what Ply checked: the code it names, whether that code
// still matches, and which files' agents receive it.
'use strict';

(function () {
  const P = window.Ply;
  if (P.missing) return;
  const { D, $, el, fmt, plural, auth, KIND, blob, fileHref, docsById, anchorsByDoc, refsByDoc, reach, sortedDocs } = P;
  const view = $('#view-docs');
  const q = (sel) => view.querySelector(sel);

  const GROUPS = [
    { kind: 'invariant', title: 'Invariants', note: 'Rules the code must keep. They bind, and agents can’t edit them.' },
    { kind: 'contract', title: 'Contracts', note: 'Interfaces that other repositories rely on.' },
    { kind: 'doc', title: 'Architecture', note: 'How the pieces fit together.' },
    { kind: 'adr', title: 'Decision records', note: 'What was decided, and why.' },
    { kind: 'spec', title: 'Specs', note: 'Designs for each release, from draft to implemented.' },
  ];
  const groupOf = (kind) => GROUPS.find((g) => g.kind === kind) || { kind, title: KIND[kind] || kind, note: '' };
  const groups = () => {
    const out = [];
    for (const d of sortedDocs) {
      const g = groupOf(d.kind);
      let entry = out.find((x) => x.g.kind === g.kind);
      if (!entry) out.push((entry = { g, docs: [] }));
      entry.docs.push(d);
    }
    return out;
  };

  let mode = 'person';
  let currentId = null;
  const links = new Map();

  function renderNav() {
    const nav = q('#doc-nav');
    const home = el('a', { class: 'doc-link home', href: '#/docs' }, 'All docs');
    links.set('', home);
    nav.append(home);
    for (const { g, docs } of groups()) {
      const ul = el('ul');
      for (const d of docs) {
        const a = el('a', { class: 'doc-link', href: `#/docs/${d.id}`, 'data-auth': auth(d.authority), title: d.title }, [
          el('span', { class: 'doc-link-title', text: P.shortTitle(d.title) }),
          el('span', { class: 'doc-link-status', text: d.status }),
        ]);
        links.set(d.id, a);
        ul.append(el('li', null, a));
      }
      nav.append(el('div', { class: 'tree-group' }, [el('p', { class: 'tree-crate', text: g.title }), ul]));
    }
  }

  function reachLine(d) {
    const r = reach.get(d.id);
    if (r.repoWide) return `In every bundle, ${plural(D.files.length, 'file', 'files')}`;
    const parts = [];
    if (r.gets.length) parts.push(`In bundles for ${plural(r.gets.length, 'file', 'files')}`);
    if (r.tooLarge.length) parts.push(`too large for ${plural(r.tooLarge.length, 'file', 'files')}`);
    if (!parts.length) return 'In no bundle';
    const s = parts.join(', ');
    return s[0].toUpperCase() + s.slice(1);
  }

  function renderIndex() {
    const reader = q('#reader');
    const clean = !D.counts.drifted_anchors && !D.counts.errors;
    const kids = [
      el('h1', { class: 'index-title', text: 'Ply’s docs, checked against Ply’s code' }),
      el('p', { class: 'lede' }, [
        `Every page here is a Markdown file in the repository’s docs folder. When the site is built, Ply checks each link from a doc to the code it describes. At commit `,
        el('a', { href: `${D.repo_url}/commit/${D.commit}`, rel: 'noopener', text: D.commit.slice(0, 7) }),
        clean
          ? `, all ${fmt(D.counts.anchors_verified)} links match the code.`
          : `, ${fmt(D.counts.drifted_anchors)} of ${fmt(D.counts.anchors_verified)} links have drifted from the code.`,
      ]),
      el('p', { class: 'lede-2' }, [
        'Open a doc to read it as people do, or as the Markdown an agent reads. Each doc lists the code it names and the files whose agents receive it. ',
        el('a', { href: '#/context' }, 'Agent context'),
        ' shows the bundle an agent gets for each file, ',
        el('a', { href: '#/graph' }, 'Graph'),
        ' shows every link at once, and ',
        el('a', { href: '#/ledger' }, 'Ledger'),
        ' shows when each link was added or re-confirmed.',
      ]),
    ];
    for (const { g, docs } of groups()) {
      kids.push(el('section', { class: 'index-group' }, [
        el('h2', { text: g.title }),
        g.note ? el('p', { class: 'group-note', text: g.note }) : null,
        el('ul', { class: 'doc-rows' }, docs.map((d) => {
          const tests = (anchorsByDoc.get(d.id) || []).filter((a) => a.node.kind === 'test').length;
          return el('li', null, el('a', { class: 'doc-row', href: `#/docs/${d.id}`, 'data-auth': auth(d.authority) }, [
            el('span', { class: 'doc-row-title', text: d.title }),
            el('span', { class: 'doc-row-meta' }, [
              el('span', { text: d.status[0].toUpperCase() + d.status.slice(1) }),
              el('span', { text: d.anchors ? plural(d.anchors, 'link to code', 'links to code') : 'No links to code' }),
              tests ? el('span', { text: plural(tests, 'test', 'tests') }) : null,
              el('span', { text: reachLine(d) }),
            ]),
          ]));
        })),
      ]));
    }
    reader.replaceChildren(el('article', { class: 'doc-index' }, kids));
    document.title = 'Ply docs';
  }

  function stamp(d) {
    const anchors = anchorsByDoc.get(d.id) || [];
    const drifted = anchors.filter((a) => a.state !== 'clean').length;
    const tests = anchors.filter((a) => a.node.kind === 'test').length;
    if (!anchors.length) {
      return el('p', { class: 'stamp', 'data-state': 'none' }, 'This doc links to no code, so Ply has nothing to check it against.');
    }
    return el('p', { class: 'stamp', 'data-state': drifted ? 'drift' : 'clean' }, [
      el('i', { class: 'badge-dot', 'data-state': drifted ? 'drift' : 'clean', 'aria-hidden': 'true' }),
      `Ply checked ${anchors.length === 1 ? 'its one link' : `its ${fmt(anchors.length)} links`} to code at `,
      el('a', { href: `${D.repo_url}/commit/${D.commit}`, rel: 'noopener', text: D.commit.slice(0, 7) }),
      '. ',
      drifted
        ? `${drifted === 1 ? 'One points' : `${fmt(drifted)} point`} at code that changed after the doc was last confirmed.`
        : `None of that code has changed since the doc was last confirmed.`,
      tests ? ` ${tests === 1 ? 'One link names a test' : `${fmt(tests)} of the links name tests`}.` : '',
    ]);
  }

  function side(d) {
    const out = [];
    const anchors = anchorsByDoc.get(d.id) || [];
    if (anchors.length) {
      const byFile = new Map();
      for (const a of anchors) {
        if (!byFile.has(a.node.file)) byFile.set(a.node.file, []);
        byFile.get(a.node.file).push(a);
      }
      const files = [...byFile].sort((a, b) => a[0].localeCompare(b[0]));
      out.push(el('section', { class: 'side-block' }, [
        el('h2', { text: 'Code it names' }),
        el('ul', { class: 'side-files' }, files.map(([file, items]) => el('li', null, [
          el('a', { class: 'side-file', href: fileHref(file), text: file.replace(/^crates\//, '') }),
          items[0].node.kind === 'file' ? null : el('ul', { class: 'side-syms' }, items
            .sort((x, y) => (x.node.line || 0) - (y.node.line || 0))
            .map((a) => el('li', null, el('a', { href: blob(a.node.file, a.node.line), rel: 'noopener', 'data-state': a.state }, [
              el('i', { class: 'state-dot', 'aria-hidden': 'true' }),
              el('span', { class: 'side-sym', text: a.node.label }),
              el('span', { class: 'ln', text: a.node.line ? `L${a.node.line}` : '' }),
            ])))),
        ]))),
      ]));
    }

    const hist = P.ledgerByDoc.get(d.id) || [];
    if (hist.length) {
      const ref = (ev) => el('a', { href: `#/ledger/${ev.sha.slice(0, 7)}`, text: ev.pr ? `#${ev.pr}` : ev.sha.slice(0, 7) });
      const firstLink = hist.find((ev) => ev.added.some(([doc]) => doc === d.id));
      const lastConfirm = [...hist].reverse().find((ev) => ev.reconfirmed.some((x) => x.doc === d.id));
      const textRec = hist.find((ev) => ev.binding_added.includes(d.id));
      const textChanged = hist.filter((ev) => ev.intent_changed.includes(d.id));
      const kids = [el('h2', { text: 'History in the lock' })];
      if (firstLink) kids.push(el('p', null, ['First linked to code in ', ref(firstLink), ` on ${firstLink.date}.`]));
      if (lastConfirm) kids.push(el('p', null, ['Last re-confirmed in ', ref(lastConfirm), ` on ${lastConfirm.date}, after its code’s hash changed.`]));
      if (textRec) {
        kids.push(textChanged.length
          ? el('p', null, ['Its text last changed in ', ref(textChanged[textChanged.length - 1]), '.'])
          : el('p', null, ['The lock began recording its text in ', ref(textRec), ', and the text hasn’t changed since.']));
      }
      kids.push(el('p', { text: `${plural(hist.length, 'commit', 'commits')} changed its record in the lock.` }));
      out.push(el('section', { class: 'side-block' }, kids));
    }

    const r = reach.get(d.id);
    const fileLinks = (paths) => el('ul', { class: 'side-reach' }, paths.map((p) => el('li', null, el('a', { href: `#/context/${encodeURI(p)}`, text: p.replace(/^crates\//, '') }))));
    const blockKids = [el('h2', { text: 'Agents that receive it' })];
    if (r.repoWide) {
      blockKids.push(el('p', { text: `Every bundle carries it, because it is a repo-wide invariant. An agent gets it before it edits any of the ${fmt(D.files.length)} source files.` }));
    } else {
      blockKids.push(el('p', { text: r.gets.length
        ? `Ply gives this doc to an agent before it edits ${r.gets.length === 1 ? 'this file' : `one of these ${fmt(r.gets.length)} files`}:`
        : 'No bundle carries this doc.' }));
      if (r.gets.length) blockKids.push(fileLinks(r.gets));
      if (r.tooLarge.length) {
        blockKids.push(el('p', { class: 'side-warn', text: `It names code in ${plural(r.tooLarge.length, 'more file', 'more files')}, but it is too large for those bundles, so those agents get only its name:` }));
        blockKids.push(fileLinks(r.tooLarge));
      }
    }
    out.push(el('section', { class: 'side-block' }, blockKids));

    const refs = [...(refsByDoc.get(d.id) || [])].filter((id) => docsById.has(id));
    const backs = P.sortedDocs.filter((x) => (refsByDoc.get(x.id) || new Set()).has(d.id));
    if (refs.length || backs.length) {
      const docList = (ids) => el('ul', { class: 'side-reach docs' }, ids.map((id) => el('li', null, el('a', { href: `#/docs/${id}`, text: P.shortTitle(docsById.get(id).title) }))));
      out.push(el('section', { class: 'side-block' }, [
        el('h2', { text: 'Related docs' }),
        refs.length ? el('p', { text: 'It links to:' }) : null,
        refs.length ? docList(refs) : null,
        backs.length ? el('p', { text: 'Linked from:' }) : null,
        backs.length ? docList(backs.map((x) => x.id)) : null,
      ]));
    }
    return el('aside', { class: 'doc-side', 'aria-label': 'What Ply checked' }, out);
  }

  function body(d) {
    if (mode === 'agent') {
      const pre = el('pre', { class: 'md-source' });
      pre.innerHTML = P.highlight(d.markdown);
      return el('div', { class: 'doc-agent' }, [
        el('p', { class: 'agent-note' }, [
          'The Markdown file ',
          el('a', { href: blob(d.path), rel: 'noopener' }, el('code', { text: d.path })),
          ' as an agent reads it, frontmatter included.',
        ]),
        pre,
      ]);
    }
    return P.docProse(d, null);
  }

  function renderDoc(d) {
    const reader = q('#reader');
    const seg = el('div', { class: 'read-as', role: 'group', 'aria-label': 'Read as' }, ['person', 'agent'].map((m) =>
      el('button', {
        type: 'button',
        'aria-pressed': String(mode === m),
        text: m === 'person' ? 'As people read it' : 'As agents read it',
        onclick: () => {
          if (mode === m) return;
          mode = m;
          renderDoc(d);
        },
      })));
    const article = el('article', { class: 'doc-page', 'data-auth': auth(d.authority) }, [
      el('p', { class: 'ply-kind', text: KIND[d.kind] || d.kind }),
      el('h1', { class: 'doc-title', text: P.shortTitle(d.title) }),
      P.facts(d, null),
      stamp(d),
      seg,
      body(d),
    ]);
    reader.replaceChildren(el('div', { class: 'doc-layout' }, [article, side(d)]));
    document.title = `${P.shortTitle(d.title)} – Ply docs`;
  }

  function mount() {
    renderNav();
  }

  function show(id) {
    const d = id ? docsById.get(id) : null;
    const key = d ? d.id : '';
    if (key !== currentId) q('#reader').scrollTop = 0;
    currentId = key;
    for (const [k, a] of links) {
      if (k === key) a.setAttribute('aria-current', 'page');
      else a.removeAttribute('aria-current');
    }
    const rail = q('.rail');
    rail.classList.remove('open');
    q('.rail-toggle').setAttribute('aria-expanded', 'false');
    q('.rail-toggle').textContent = d ? P.shortTitle(d.title) : 'All docs';
    if (d) renderDoc(d);
    else renderIndex();
  }

  P.views.docs = { mount, show };
})();
