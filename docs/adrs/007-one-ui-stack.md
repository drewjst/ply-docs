---
id: adr/007-one-ui-stack
kind: adr
status: accepted
authority: historical
owners: ["@drewjst"]
tags: ["ui", "web", "dependencies"]
---

# ADR-007: Every Page Uses One UI Stack

## Context

This repository has three hand-written UIs and no `package.json`:

- **The embedded page**: `crates/ply-ui/assets/`, 28,824 bytes of JavaScript and CSS that the binary embeds. `ply ui` serves it, and `ply build` writes it as a static export.
- **The docs site**: `web/docs/`, 2,499 lines that a Node script assembles for GitHub Pages. [[spec/v0.4.x-docs-site-export]] replaces it with the embedded page.
- **The landing page**: `web/landing/index.html`, one file of 2,080 lines.

Each one has its own markup helpers, colors, and layout rules. PR #83 shared one header between two of them by hand, with a test that compares the copies. Every view that the roadmap adds, such as the Docs, Agent context, and Ledger tabs, is written from nothing, and a change to a color or a control is made three times.

The owner wants one stack, so that a component is written once, a dependency is upgraded in one place, and a new view starts from parts that already exist.

Two agents tested the proposed stack on 2026-12-17, one with a full install and build, and one against this repository's rules. [[spec/v0.4.x-common-ui-stack]] records the numbers. Three results shape this decision:

- React renders from a `file://` URL under the embedded page's exact Content Security Policy, but only as one classic script. A module script fails there with a cross-origin error.
- Some standard components inject a `<style>` element, which `style-src 'self'` blocks. With Radix, five of ten tested primitives do, and no option turns it off. With Base UI, two do, and one provider option turns it off.
- The A2UI renderer needs a zod version that has an open high-severity advisory, and the AG-UI client and the A2UI renderer together add 806 kB of JavaScript to a page.

## Decision

1. **One stack.** Every page in this repository is built with React, TypeScript, Vite, and Tailwind CSS. Components come from the shadcn registry in its Base UI variant, on `@base-ui/react`. ESLint lints, Prettier formats, and Vitest runs the tests.

2. **One package and one list of versions.** The UI source lives in one npm package under `web/`. `web/package.json` and its lockfile hold every version as an exact pin. Docs name packages and never versions, so a doc can't go stale when a version changes.

3. **One place for components and one for tokens.** `web/src/components/` holds every component: `ui/` for the ones from the registry and `custom/` for the ones written here. `web/src/app/theme.css` holds the design tokens, and no other file holds a color value. Only a file in `ui/` or `custom/` imports the primitive library, and every other file uses those components.

4. **Standard parts first, and custom parts with a reason.** Whoever adds a component, a person or a coding agent, takes the first of the following that works:

   1. Use a component that `web/src/components/` already has.
   2. Add the component from the shadcn registry to `web/src/components/ui/`.
   3. Compose it from the components in `ui/` and the design tokens.
   4. Write a custom component in `web/src/components/custom/`. Its first line says what the first three options lack.

   A custom component is a normal outcome, because some of Ply's views, such as the graph and the heatmap, have no standard equivalent. The rule is the order, not a ban.

5. **A new package is a reviewed change.** `web/allowed-packages.txt` lists every package that a `package.json` under `web/` may name, each with one line that says what it is for. This record anchors [[file:web/allowed-packages.txt]], so adding a package fails `ply check --strict` until a maintainer reads this record again and runs `ply ack`.

6. **The embedded page keeps its rules.** The page that the binary embeds still loads nothing from a network, works from a `file://` URL, and carries the same Content Security Policy. The policy isn't weakened to admit a component. The built bundle is committed, so `cargo build` and `cargo install` never need Node.js, and a check rebuilds it and compares.

7. **Agent protocols are named, and aren't installed.** A page that shows output from a running agent uses AG-UI (`@ag-ui/client`) for the event stream and A2UI (`@a2ui/react`) for UI that the agent describes. No page in this repository talks to an agent, because [[adr/006-open-core-scope]] keeps every command offline and [[spec/v0.4-editor-server-and-local-ui]] forbids a model call. Neither package is on the allowed list until a page needs it. That change reopens this record under decision 5.

8. **Versions stay current through one reviewed channel.** Dependabot proposes npm updates in one grouped pull request, after a release is 7 days old, as it does for the workflow pins. Nobody adopts a release on the day it is published.

## Alternatives

- **Keep the hand-written pages and share only a CSS file of tokens**: the embedded page stays at 28,824 bytes and needs no build. It doesn't give a shared component, so each new tab is still written from nothing. This costs the least today and the most as views are added.
- **Radix primitives**: Radix was the shadcn default until Base UI replaced it. Five of ten tested primitives, among them the modal dialog, the menu, and the select, violate the embedded page's policy, and a nonce can't fix a static page with a fixed policy.
- **Weaken the policy with `'unsafe-inline'` or a fixed nonce**: either one admits every component. A fixed nonce in a public binary is known to everyone, so it protects nothing, and [[spec/v0.4-editor-server-and-local-ui]] relies on the policy to keep a doc in a pull request from running code in a reader's browser.
- **Build the bundle in `build.rs`**: nothing generated is committed. `cargo install` then needs Node.js and a network, which the README's install command doesn't.
- **Biome and the TypeScript 7 compiler**: one tool in place of ESLint and Prettier, and the newest compiler. `typescript-eslint` reads types through a compiler API that TypeScript 7 doesn't have, and it accepts no version from 6.1 up. The rules that say which folder may import which need ESLint. The maintainers' other web app already uses ESLint, Prettier, and this folder layout, so with the same choice here, code and habits move between the two.
- **An npm workspace with a separate package for components**: a second page could depend on a versioned package. One package with a `src/components/` folder is the layout that the shadcn CLI writes to with no configuration, and the pages here are built together.
- **Preact or a smaller library**: the bundle is smaller. The shadcn registry and Base UI are written for React, so the components that this decision is for wouldn't be available.
- **Install AG-UI and A2UI today**: the standard is complete on the first day. It adds an advisory with no fix and 806 kB for a feature that no page has.

## Consequences

- The embedded page grows from 28,824 bytes to about 470,000 bytes before compression. A scratch build with six shadcn components measured 471,220 bytes, and the real page isn't written.
- Changing a page needs Node.js. Building, installing, and running Ply don't.
- Nobody edits `crates/ply-ui/assets/app.js` by hand. A pull request that changes it without the matching source fails the check.
- A component that injects a `<style>` element can't be used on the embedded page. Of the shadcn components tested, the toast (`sonner`) and the chart can't. The check that finds this is a browser run, not a list, because a list goes stale.
- The binary carries third-party JavaScript under the MIT license, so the build writes the license texts to a file that ships with the page.
- A Dependabot pull request for npm fails the bundle check until someone rebuilds the bundle on its branch, as a workflow pin bump fails `ply check --strict` until someone acknowledges it.
- [[spec/v0.4.x-common-ui-stack]] is the plan that applies this decision, one surface at a time.
