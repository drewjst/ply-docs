// Creates or updates the single Ply report comment on a pull request.
// action.yml loads this file with actions/github-script and passes its
// `github`, `context`, and `core` objects.
//
// The report is always in the job summary (pr-report.sh writes it), so every
// case that cannot comment returns without failing the job:
//   - the event has no pull request,
//   - the pull request comes from a fork, whose GITHUB_TOKEN is read-only,
//   - the token gets 403 Forbidden.
'use strict';

const fs = require('fs');

const MARKER = '<!-- ply-pr-report -->';
const DEFAULT_AUTHOR = 'github-actions[bot]';
// GitHub rejects a comment body over 65,536 characters with 422, which would
// fail the step. Stay well below it: the limit's unit isn't documented.
const MAX_BODY = 60000;
const TRUNCATED = '\n\n_The report is longer than a comment can hold. The full report is in the job summary of this run._';

// Cuts `report` at a line boundary that keeps the body under MAX_BODY, closing
// any open fenced code block or `<details>` tags before appending `TRUNCATED`
// so the Job Summary pointer is never swallowed inside a collapsed block.
function fit(report) {
  const limit = MAX_BODY - MARKER.length - 1;
  if (report.length <= limit) return report;

  const lines = report.split('\n');
  const kept = [];
  let keptLen = 0;
  let openFenceLen = null;
  let openDetails = 0;

  const closingSuffix = (fenceLen, detailsDepth) => {
    let suffix = '';
    if (fenceLen !== null) suffix += `\n${'`'.repeat(fenceLen)}`;
    if (detailsDepth > 0) suffix += '\n</details>'.repeat(detailsDepth);
    return suffix + TRUNCATED;
  };

  for (const line of lines) {
    let nextFence = openFenceLen;
    let nextDetails = openDetails;
    const trimmed = line.trim();
    const fenceMatch = trimmed.match(/^(`{3,})/);
    if (fenceMatch) {
      const len = fenceMatch[1].length;
      if (nextFence === null) {
        nextFence = len;
      } else if (len >= nextFence && trimmed.slice(len).trim() === '') {
        nextFence = null;
      }
    } else if (nextFence === null) {
      if (trimmed === '<details>' || trimmed === '<details open>') {
        nextDetails += 1;
      } else if (trimmed === '</details>' && nextDetails > 0) {
        nextDetails -= 1;
      }
    }

    const addLen = (kept.length > 0 ? 1 : 0) + line.length;
    const needed = keptLen + addLen + closingSuffix(nextFence, nextDetails).length;
    if (needed > limit) break;

    kept.push(line);
    keptLen += addLen;
    openFenceLen = nextFence;
    openDetails = nextDetails;
  }

  if (kept.length === 0) {
    const room = Math.max(0, limit - TRUNCATED.length);
    return report.slice(0, room) + TRUNCATED;
  }
  return kept.join('\n') + closingSuffix(openFenceLen, openDetails);
}

module.exports = async function postComment({ github, context, core }, options) {
  const {
    reportPath,
    author = DEFAULT_AUTHOR,
    quietWhenClean = false,
    isClean = false,
  } = options;
  const report = fs.readFileSync(reportPath, 'utf8').trim();
  const body = `${MARKER}\n${fit(report)}`;
  const pr = context.payload.pull_request;

  if (!pr) {
    core.info('No pull request in this event: the report is in the job summary only.');
    return 'skipped';
  }

  const headRepo = pr.head?.repo?.full_name;
  const baseRepo = pr.base?.repo?.full_name;
  if (!headRepo || headRepo !== baseRepo) {
    core.info('Pull request from a fork: the report is in the job summary only.');
    return 'skipped';
  }

  try {
    const comments = await github.paginate(github.rest.issues.listComments, {
      owner: context.repo.owner,
      repo: context.repo.repo,
      issue_number: pr.number,
      per_page: 100,
    });
    const existing = comments.find(
      (c) => c.user?.login === author && c.body?.startsWith(MARKER),
    );
    if (existing) {
      await github.rest.issues.updateComment({
        owner: context.repo.owner,
        repo: context.repo.repo,
        comment_id: existing.id,
        body,
      });
      return 'updated';
    }
    if (quietWhenClean && isClean) {
      core.info('Report is clean and quiet-when-clean is enabled: skipping new comment.');
      return 'skipped';
    }
    await github.rest.issues.createComment({
      owner: context.repo.owner,
      repo: context.repo.repo,
      issue_number: pr.number,
      body,
    });
    return 'created';
  } catch (err) {
    if (err.status === 403) {
      core.info('The token cannot write pull request comments: the report is in the job summary only.');
      return 'skipped';
    }
    throw err;
  }
};
