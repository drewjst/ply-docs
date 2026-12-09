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

module.exports = async function postComment({ github, context, core }, options) {
  const { reportPath, author = DEFAULT_AUTHOR } = options;
  const report = fs.readFileSync(reportPath, 'utf8').trim();
  const body = `${MARKER}\n${report}`;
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
