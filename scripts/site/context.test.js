// Run with node scripts/site/context.test.js.
'use strict';
const assert = require('node:assert/strict');
const { splitBundle } = require('../../web/docs/context.js');

// The section-level context spec quotes the CLI's own output. Those
// examples must stay inside the spec's block, paired with the human doc.
const head = '# Ply Context Bundle\n';
const example = '---\n## [SPEC] `docs/example.md`\n---\n## Omitted: example\n---\nRead the rest of a partial doc';
const spec = '---\n## [SPEC] `docs/context.md`\n\n```markdown\n' + example + '\n```\n';
const other = '---\n## [ADR] `docs/budget.md`\n\n# Budget\n';
const slices = [
  { kind: 'spec', title: 'Context', path: 'docs/context.md' },
  { kind: 'adr', title: 'Budget', path: 'docs/budget.md' },
];
for (const partial of [false, true]) {
  for (const omitted of [false, true]) {
    const closing = omitted ? '---\n## Omitted: missing docs' : partial ? '---\nRead the rest of a partial doc' : null;
    const md = [head, spec, other, closing].filter(Boolean).join('\n');
    const f = { md, slices: [{ ...slices[0], partial }, slices[1]], omitted: omitted ? [{}] : [] };
    assert.deepEqual(splitBundle(f), { head, slices: [spec, other], omitted: closing });
    assert.equal(splitBundle({ ...f, md: md.replace(other, '') }), null);
  }
}
console.log('PASS: quoted bundles stay paired with their docs');
