---
id: adr/006-open-core-scope
kind: adr
status: accepted
authority: historical
owners: ["@drewjst"]
tags: ["scope", "licensing", "open-core"]
---

# ADR-006: Everything That Works on One Repository Is Free and Open Source

## Context

[[adr/004-apache-2-license]] licenses every crate in this repository under `Apache-2.0` and says that multi-repository hosted services live elsewhere. It doesn't say how to decide where a feature belongs, or what a user can rely on. Three groups need that answer before the first release:

- **Teams that adopt Ply** need to know that the checks in their CI won't later need an account or a payment.
- **Contributors** need to know which features this repository accepts.
- **Maintainers** need one test that gives the same answer each time, because some planned features, such as contracts between repositories, touch both sides.

## Decision

1. **The repository is the boundary.** A feature belongs here, under `Apache-2.0`, if it can do its work from one checkout, with the files and the git history in it. A feature that has to collect or store the state of many repositories belongs outside. The size of the team, the number of users, and whether the code is private make no difference.

2. **The following features are on the free side.** Each planned one is free if it ships. This list isn't a promise to build it:

   | Area | Shipped | Planned |
   | :--- | :--- | :--- |
   | Checks and review | `ply check`, `ply ack`, `ply diff`, and the pull request report with its GitHub Action | Links stored outside the docs |
   | Agents | `ply context` | `ply search`, the local MCP server, and agent hooks |
   | Reading | `ply lsp`, `ply ui` on the local machine, `ply build`, `ply render`, and publishing the output to your own host | An editor extension, the docs site export, and plan progress (`ply status`) |

3. **Nothing here needs a service.** No command in this repository needs an account, a license key, or a server that the maintainers run, and none sends usage data. A feature that calls a service is optional, and every other feature works without it.

4. **The repository's side of cross-repository work is open.** The file formats and the client commands are here, because each one runs in one checkout. This covers `ply-manifest.json`, which [[sym:build_manifest]] writes today, and the planned commands that publish a repository's contracts, pin another repository's, and check against them. The protocol is public, so anyone can run a service that implements it. A service that stores many repositories' contracts, or shows them together, is outside.

5. **What is released here stays here.** A feature that ships in a release isn't later moved out of this repository or put behind a payment. A feature can still be removed because it doesn't work or nobody uses it, and the changelog says so.

This record doesn't freeze any file format. [[docs/ROADMAP]] says when that happens. Until then, the formats can change between versions.

## Alternatives

- **Draw the line at team size or private code**: the same command would be free for one team and not for another, and Ply would need a way to check which is which. That conflicts with decision 3.
- **Keep some single-repository features out, such as the MCP server or the pull request report**: these are the features that show whether Ply is useful. A team that can't try them has no reason to adopt the rest.
- **Keep the cross-repository client commands out**: a team would then need closed software to read a file that its own repository commits.

## Consequences

- To place a feature, ask whether it can do its work from one checkout. If it can, it's proposed, built, and reviewed here.
- An organization can run Ply on every repository that it owns, at no cost. What it doesn't get from this repository is one view across them.
- Because the license permits it, someone else can offer a hosted service that is built on this code. This record accepts that, as [[adr/004-apache-2-license]] does.
- `ply ui --federated`, which was planned as a map of a whole organization, falls outside under decision 1. [docs/ARCHITECTURE.md](../ARCHITECTURE.md) says so.
