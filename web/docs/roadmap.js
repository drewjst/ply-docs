// Roadmap view. Top: how many spec steps are in each state, and each spec's
// steps in order. Below: the roadmap doc, docs/ROADMAP.md, from its "Shipped"
// section on.
//
// A step's state is written in its heading in the spec. The site build reads
// the headings with scripts/site/steps.js and fails on one without a state,
// so this view never guesses. It shows counts and no percentage, because
// steps differ in size.
'use strict';

(function () {
  const P = window.Ply;
  if (P.missing) return;
  const { D, $, el, fmt, plural, blob, docsById, docProse, shortTitle } = P;
  const view = $('#view-roadmap');
  const R = D.roadmap || { doc: null, states: [], counts: {}, specs: [] };

  const MEANS = {
    shipped: 'Finished on main',
    next: 'Not built; a next deliverable or close-out work',
    later: 'Not built; listed under Later',
    dropped: 'Decided against',
  };
  const cap = (s) => s[0].toUpperCase() + s.slice(1);

  // A step title is one line of Markdown. Only code spans occur in titles.
  function inline(text) {
    return text.split('`').map((part, i) => (i % 2 ? el('code', { text: part }) : part));
  }

  function counts() {
    return el('ul', { class: 'step-counts', 'aria-label': 'Spec steps by state' }, R.states.map((state) =>
      el('li', { class: 'step-count', 'data-step': state }, [
        el('b', { text: fmt(R.counts[state] || 0) }),
        el('span', { class: 'step-count-state', text: cap(state) }),
        el('span', { class: 'step-count-note', text: MEANS[state] || '' }),
      ])));
  }

  function specBlock(spec) {
    const doc = docsById.get(spec.id);
    const title = doc ? shortTitle(doc.title) : spec.id;
    const tally = R.states
      .map((state) => [state, spec.steps.filter((s) => s.state === state).length])
      .filter(([, n]) => n)
      .map(([state, n]) => `${fmt(n)} ${state}`)
      .join(', ');
    return el('section', { class: 'road-spec' }, [
      el('div', { class: 'road-spec-head' }, [
        el('h3', null, el('a', { href: `#/docs/${spec.id}`, text: title })),
        el('p', { class: 'road-spec-meta', text: `Spec status: ${spec.status}. ${cap(tally)}.` }),
      ]),
      el('ol', { class: 'steps' }, spec.steps.map((step) =>
        el('li', { class: 'step', 'data-step': step.state }, [
          el('span', { class: 'step-state', text: step.state }),
          el('span', { class: 'step-text' }, [
            el('span', { class: 'step-label', text: `Step ${step.label}` }),
            ' ',
            doc
              ? el('a', { class: 'step-title', href: blob(doc.path, step.line), rel: 'noopener', title: `${doc.path}, line ${step.line}` }, inline(step.title))
              : el('span', { class: 'step-title' }, inline(step.title)),
          ]),
        ]))),
    ]);
  }

  // The roadmap doc from the section after "Steps by spec" on: the blocks
  // above this one show that section's table with each step's title.
  function roadmapDoc() {
    const doc = R.doc && docsById.get(R.doc);
    if (!doc) return null;
    const prose = docProse(doc, null);
    const kids = [...prose.children];
    const table = kids.findIndex((k) => k.tagName === 'H2' && k.textContent.trim() === 'Steps by spec');
    if (table >= 0) {
      const after = kids.findIndex((k, i) => i > table && k.tagName === 'H2');
      for (const k of kids.slice(0, after < 0 ? kids.length : after)) k.remove();
    }
    return el('section', { class: 'road-doc' }, [
      el('p', { class: 'road-doc-source' }, [
        'From ',
        el('a', { href: `#/docs/${doc.id}`, text: doc.path }),
        ', the roadmap as it is written in the repository.',
      ]),
      prose,
    ]);
  }

  function mount() {
    const withSteps = R.specs.filter((s) => s.steps.length);
    const without = R.specs.filter((s) => !s.steps.length);
    const total = withSteps.reduce((n, s) => n + s.steps.length, 0);
    $('#roadmap').replaceChildren(
      el('h1', { class: 'index-title', text: 'What is shipped, and what comes next' }),
      el('p', { class: 'lede' }, [
        `${cap(plural(withSteps.length, 'spec divides', 'specs divide'))} the work into ${plural(total, 'step', 'steps')}. Each step’s state is written in its heading in the spec, and this page reads the headings at commit `,
        el('a', { href: `${D.repo_url}/commit/${D.commit}`, rel: 'noopener', text: D.commit.slice(0, 7) }),
        '.',
      ]),
      counts(),
      el('p', { class: 'lede-2', text: 'These are counts of spec steps. Steps differ in size, so the page shows no percentage. A deliverable with no spec has no step here; the next deliverables and their gates are listed after the specs.' }),
      el('section', { class: 'index-group' }, [
        el('h2', { text: 'Steps by spec' }),
        ...withSteps.map(specBlock),
        without.length
          ? el('p', { class: 'road-nosteps' }, [
            'Specs with no step headings: ',
            ...without.flatMap((spec, i) => {
              const doc = docsById.get(spec.id);
              return [i ? ', ' : '', el('a', { href: `#/docs/${spec.id}`, text: doc ? shortTitle(doc.title) : spec.id }), ` (${spec.status})`];
            }),
            '.',
          ])
          : null,
      ]),
      roadmapDoc(),
    );
  }

  function show() {
    document.title = 'Roadmap – Ply docs';
  }

  P.views.roadmap = { mount, show };
})();
