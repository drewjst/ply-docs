// Stub-driven tests for scripts/action/post-comment.js. Each case checks the
// GitHub API calls the script makes, not just its return value.
'use strict';
const fs = require('fs');
const os = require('os');
const path = require('path');
const assert = require('assert');

const modPath = process.argv[2];
const postComment = require(modPath);
const MARKER = '<!-- ply-pr-report -->';

const reportPath = path.join(fs.mkdtempSync(path.join(os.tmpdir(), 'ply-')), 'r.md');
fs.writeFileSync(reportPath, 'Ply (`origin/main`): **1 unacknowledged**\n');

function stub({ comments = [], failWith } = {}) {
  const calls = [];
  const github = {
    paginate: async (fn, args) => { calls.push(['list', args]); if (failWith) throw failWith; return comments; },
    rest: {
      issues: {
        listComments: () => {},
        updateComment: async (args) => { calls.push(['update', args]); },
        createComment: async (args) => { calls.push(['create', args]); },
      },
    },
  };
  const logs = [];
  const core = { info: (m) => logs.push(m) };
  return { github, core, calls, logs };
}

const sameRepo = { full_name: 'o/r' };
const prContext = (head = sameRepo) => ({
  repo: { owner: 'o', repo: 'r' },
  payload: { pull_request: { number: 7, head: { repo: head }, base: { repo: sameRepo } } },
});

let passed = 0;
async function test(name, fn) {
  try { await fn(); passed++; console.log(`PASS: ${name}`); }
  catch (e) { console.log(`FAIL: ${name}: ${e.message}`); process.exitCode = 1; }
}

(async () => {
  await test('no pull request: no API call', async () => {
    const s = stub();
    const r = await postComment({ ...s, context: { repo: {}, payload: {} } }, { reportPath });
    assert.strictEqual(r, 'skipped'); assert.strictEqual(s.calls.length, 0);
  });
  await test('fork pull request: no API call', async () => {
    const s = stub();
    const r = await postComment({ ...s, context: prContext({ full_name: 'fork/r' }) }, { reportPath });
    assert.strictEqual(r, 'skipped'); assert.strictEqual(s.calls.length, 0);
  });
  await test('first report: creates one comment that starts with the marker', async () => {
    const s = stub();
    const r = await postComment({ ...s, context: prContext() }, { reportPath });
    assert.strictEqual(r, 'created');
    const create = s.calls.find((c) => c[0] === 'create');
    assert.ok(create.body === undefined && create[1].body.startsWith(`${MARKER}\nPly`));
    assert.strictEqual(create[1].issue_number, 7);
  });
  await test('previous report by the bot: updates it, creates nothing', async () => {
    const s = stub({ comments: [{ id: 42, user: { login: 'github-actions[bot]' }, body: `${MARKER}\nold` }] });
    const r = await postComment({ ...s, context: prContext() }, { reportPath });
    assert.strictEqual(r, 'updated');
    assert.deepStrictEqual(s.calls.map((c) => c[0]), ['list', 'update']);
    assert.strictEqual(s.calls[1][1].comment_id, 42);
  });
  await test('marker comment by someone else: not edited, new comment created', async () => {
    const s = stub({ comments: [{ id: 9, user: { login: 'mallory' }, body: `${MARKER}\nfake` }] });
    const r = await postComment({ ...s, context: prContext() }, { reportPath });
    assert.strictEqual(r, 'created');
    assert.ok(!s.calls.some((c) => c[0] === 'update'));
  });
  await test('custom comment-author: finds that author\'s comment', async () => {
    const s = stub({ comments: [{ id: 5, user: { login: 'ply-bot[bot]' }, body: `${MARKER}\nold` }] });
    const r = await postComment({ ...s, context: prContext() }, { reportPath, author: 'ply-bot[bot]' });
    assert.strictEqual(r, 'updated'); assert.strictEqual(s.calls[1][1].comment_id, 5);
  });
  await test('403 Forbidden: skipped without failing', async () => {
    const s = stub({ failWith: Object.assign(new Error('forbidden'), { status: 403 }) });
    const r = await postComment({ ...s, context: prContext() }, { reportPath });
    assert.strictEqual(r, 'skipped');
  });
  await test('other API errors fail the step', async () => {
    const s = stub({ failWith: Object.assign(new Error('boom'), { status: 500 }) });
    await assert.rejects(postComment({ ...s, context: prContext() }, { reportPath }), /boom/);
  });
  await test('quiet-when-clean with clean report and no existing comment: skips create', async () => {
    const s = stub();
    const r = await postComment(
      { ...s, context: prContext() },
      { reportPath, quietWhenClean: true, isClean: true },
    );
    assert.strictEqual(r, 'skipped');
    assert.deepStrictEqual(s.calls.map((c) => c[0]), ['list']);
  });
  await test('quiet-when-clean with clean report and existing bot comment: updates it to all clear', async () => {
    const s = stub({ comments: [{ id: 17, user: { login: 'github-actions[bot]' }, body: `${MARKER}\nold warning` }] });
    const r = await postComment(
      { ...s, context: prContext() },
      { reportPath, quietWhenClean: true, isClean: true },
    );
    assert.strictEqual(r, 'updated');
    assert.deepStrictEqual(s.calls.map((c) => c[0]), ['list', 'update']);
    assert.strictEqual(s.calls[1][1].comment_id, 17);
  });
  await test('quiet-when-clean with non-clean report: creates comment normally', async () => {
    const s = stub();
    const r = await postComment(
      { ...s, context: prContext() },
      { reportPath, quietWhenClean: true, isClean: false },
    );
    assert.strictEqual(r, 'created');
    assert.deepStrictEqual(s.calls.map((c) => c[0]), ['list', 'create']);
  });
  await test('report over the comment limit: cut at a line, under the limit, with a pointer to the summary', async () => {
    // GitHub answers 422 to a body over 65,536 characters, which would fail
    // the step and leave the pull request with no report at all.
    const longPath = path.join(path.dirname(reportPath), 'long.md');
    const line = '- **error** `E_BROKEN_ANCHOR`: `spec/x` <-> `sym:y` — anchor does not resolve\n';
    fs.writeFileSync(longPath, 'Ply (`origin/main`): **2000 unacknowledged**\n' + line.repeat(2000));
    const s = stub();
    const r = await postComment({ ...s, context: prContext() }, { reportPath: longPath });
    assert.strictEqual(r, 'created');
    const body = s.calls.find((c) => c[0] === 'create')[1].body;
    assert.ok(body.length <= 65536, `body is ${body.length} characters`);
    assert.ok(body.startsWith(`${MARKER}\nPly`));
    assert.ok(body.endsWith('The full report is in the job summary of this run._'));
    const lines = body.split('\n');
    const lastItem = lines[lines.length - 3];
    assert.strictEqual(`${lastItem}\n`, line, 'the last item is whole');
  });
  await test('report truncated inside <details> and code fence closes both cleanly before pointer', async () => {
    const detailsPath = path.join(path.dirname(reportPath), 'details-long.md');
    const row = '| [Spec](https://example.com) | `sym_name` | Body changed |\n';
    const bodyText =
      '> [!NOTE]\n> **Ply**\n\n<details>\n<summary>Reference docs</summary>\n\n' +
      '| Document | Changed code | Change |\n| :--- | :--- | :--- |\n' +
      row.repeat(1200) +
      '\n</details>\n';
    fs.writeFileSync(detailsPath, bodyText);
    const s = stub();
    const r = await postComment({ ...s, context: prContext() }, { reportPath: detailsPath });
    assert.strictEqual(r, 'created');
    const body = s.calls.find((c) => c[0] === 'create')[1].body;
    assert.ok(body.length <= 65536, `body is ${body.length} characters`);
    assert.ok(
      body.endsWith('\n</details>\n\n_The report is longer than a comment can hold. The full report is in the job summary of this run._'),
      `expected closed </details> before truncation pointer, got tail: ${JSON.stringify(body.slice(-180))}`,
    );

    // Also verify truncation inside an open fenced code block inside <details>.
    const fencePath = path.join(path.dirname(reportPath), 'fence-long.md');
    const cmdLine = 'echo "long command line payload for truncation testing 1234567890"\n';
    fs.writeFileSync(
      fencePath,
      '> [!WARNING]\n> **Ply**\n\n<details>\n<summary>Command</summary>\n\n```bash\n' +
        cmdLine.repeat(1100) +
        '```\n\n</details>\n',
    );
    const s2 = stub();
    await postComment({ ...s2, context: prContext() }, { reportPath: fencePath });
    const body2 = s2.calls.find((c) => c[0] === 'create')[1].body;
    assert.ok(body2.length <= 65536, `body2 is ${body2.length} characters`);
    assert.ok(
      body2.endsWith('\n```\n</details>\n\n_The report is longer than a comment can hold. The full report is in the job summary of this run._'),
      `expected closed fence and </details>, got tail: ${JSON.stringify(body2.slice(-200))}`,
    );
  });
  console.log(`${passed} passed`);
})();
