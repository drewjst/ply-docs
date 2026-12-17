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

- **Teams that adopt Ply** need to know that the checks in their CI won't later need a Ply account or a payment.
- **Contributors** need to know which features this repository accepts.
- **Maintainers** need one test that gives the same answer each time, because some planned features, such as contracts between repositories, touch both sides.

## Decision

1. **The repository is the boundary.** A feature belongs here, under `Apache-2.0`, if it can do its work from one checkout and its git history. Local inputs can include snapshots from other repositories. For example, drawing a graph from several pinned manifests belongs here. Running a shared index that keeps those repositories' state up to date belongs outside. The size of the team, the number of users, and whether the code is private make no difference.

2. **The following features are on the free side.** Each planned one is free if it ships. This list isn't a promise to build it:

   | Area | Shipped | Planned |
   | :--- | :--- | :--- |
   | Checks and review | `ply check`, `ply ack`, `ply diff`, and the pull request report with its GitHub Action | Links stored outside the docs |
   | Agents | `ply context` | `ply search`, the local MCP server, and agent hooks |
   | Reading | `ply lsp`, `ply ui` on the local machine, `ply build`, `ply render`, and publishing the output to your own host | An editor extension, the docs site export, and plan progress (`ply status`) |

3. **Local features work offline.** No command requires a Ply account, a subscription, a license key, or a service that the maintainers run. Ply sends no usage data. Optional integrations may need credentials for the destination, such as a GitHub token to post a pull request comment. Generating the report locally works without those credentials.

4. **Cross-repository file formats and client commands are open.** Today, [[sym:build_manifest]] builds the manifest and `ply manifest` prints its JSON to standard output. Run `ply manifest > ply-manifest.json` to save a snapshot. Publishing contracts, pinning upstream versions, and checking against them are planned. When federation ships, its protocol will be public so anyone can implement and run a compatible service.

5. **What is released here stays here.** A feature that ships in a release isn't later moved out of this repository or put behind a payment. A feature can still be removed because it doesn't work or nobody uses it, and the changelog says so.

This record doesn't freeze any file format. [[docs/ROADMAP]] says when that happens. Until then, the formats can change between versions.

## Alternatives

- **Draw the line at team size or private code**: the same command would be free for one team and not for another, and Ply would need a way to check which is which. That conflicts with decision 3.
- **Keep some single-repository features out, such as the MCP server or the pull request report**: these are the features that show whether Ply is useful. A team that can't try them has no reason to adopt the rest.
- **Keep the cross-repository client commands out**: a team would then need closed software to read a file that its own repository commits.

## Consequences

- To place a feature, ask whether it can do its work from one checkout. If it can, it's proposed, built, and reviewed here.
- An organization can run Ply on every repository it owns at no cost. A local view can show all the services in a monorepo or combine snapshots from several repositories.
- Because the license permits it, someone else can offer a hosted service that is built on this code. This record accepts that, as [[adr/004-apache-2-license]] does.
- The live organization map planned as `ply ui --federated` falls outside under decision 1 because it depends on a service that tracks changes across repositories. See [docs/ARCHITECTURE.md](../ARCHITECTURE.md).
