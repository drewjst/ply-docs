# Security policy

## Report a vulnerability

Don't open a public issue for a vulnerability. On the [Security tab](https://github.com/innerply/ply/security) of this repository, click **Report a vulnerability**. GitHub shows the report only to you and the maintainers. If the button isn't there, write to the contact in [LICENSING.md](./LICENSING.md).

Include the version or commit, the steps that show the problem, and what an attacker gains from it.

## Supported versions

Fixes go to `main` and to the latest release. Earlier releases get no fixes.

## What counts as a vulnerability

Ply reads repositories that it doesn't trust, such as a pull request from a fork. The following results are vulnerabilities:

- Ply reads or writes a file outside the repository that it runs on, except its own cache.
- A file in the repository makes Ply run code, or makes it hang or use unbounded memory.
- The GitHub Action exposes its token, or text from a pull request runs as a command or as script in the report.
- `ply ui` answers a request from another machine or another site.

The following results are limits by design, and a public issue is the right place for them:

- **Acknowledged drift**: a person or an agent with write access can run `ply ack`. The lock's git diff shows it to a reviewer. For the reasoning, see [ADR-002](./docs/adrs/002-lock-as-ledger-and-evidence-tiers.md).
- **A drift report that misses a change or reports a false one**: this is a bug, not a vulnerability.
