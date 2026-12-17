// Run with node scripts/site/header.test.js.
//
// The landing page and the docs site show one header, so a visitor who moves
// from one to the other keeps every link. Each page carries its own copy of
// the header's markup, and this test fails when the copies differ: in a
// label, in where a link goes, or in the release the brand names. The styles
// and the theme button are in web/shared/, which both pages load.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..', '..');
const SITE = 'https://example.test/';
const pages = [
  { file: 'web/landing/index.html', url: SITE },
  { file: 'web/docs/index.html', url: SITE + 'docs/' },
];

// The header as a page renders it: each link resolved against the page's own
// URL, so "#setup" on the landing page and "../#setup" on the docs page are
// the same link. aria-current marks the page the visitor is on, so it differs
// by design and is left out.
function normalize(html, url) {
  const m = html.match(/<header class="site-header">[\s\S]*?<\/header>/);
  if (!m) return null;
  return m[0]
    .replace(/\shref="([^"]*)"/g, (_, href) => ` href="${new URL(href, url).href}"`)
    .replace(/\saria-current="page"/g, '')
    .replace(/\s+/g, ' ');
}

const [landingHtml, docsHtml] = pages.map(({ file }) => fs.readFileSync(path.join(root, file), 'utf8'));
const [landing, docs] = [landingHtml, docsHtml].map((html, i) => {
  const header = normalize(html, pages[i].url);
  assert.ok(header, `${pages[i].file} has no <header class="site-header">`);
  return header;
});

// The test must be able to fail: normalizing must keep a changed label or a
// link that goes somewhere else.
const mutants = [
  landingHtml.replace('>Live Demo<', '>Live demo<'),
  landingHtml.replace('href="#setup" class="sh-cta"', 'href="#impact" class="sh-cta"'),
];
for (const mutant of mutants) {
  assert.notEqual(mutant, landingHtml, 'a mutant no longer applies; update it to match the header');
  assert.notEqual(normalize(mutant, SITE), landing);
}

if (docs !== landing) {
  let i = 0;
  while (docs[i] === landing[i]) i++;
  assert.fail('the docs site and the landing page should have the same header; edit both. ' +
    `They first differ here:\n  landing: …${landing.slice(Math.max(0, i - 40), i + 60)}\n  docs:    …${docs.slice(Math.max(0, i - 40), i + 60)}`);
}

// Every page link in the header goes to a page or a section that exists.
for (const [, hash] of landing.matchAll(/href="https:\/\/example\.test\/#([^"]+)"/g)) {
  assert.match(landingHtml, new RegExp(`id="${hash}"`), `the header links to #${hash}, which the landing page lacks`);
}

// The docs page marks its own link, so the visitor can see where they are.
assert.match(docsHtml, /<a href="\.\/" aria-current="page">Docs<\/a>/);

// Both pages link to the legal notices, which live on the landing page.
assert.match(landingHtml, /id="legal"/);
assert.match(docsHtml, /href="\.\.\/#legal"/);

console.log('PASS: the landing page and the docs site share one header');
