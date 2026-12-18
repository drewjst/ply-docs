# Agent instructions for `web/`

Every page in this repository uses one UI stack: React, TypeScript, Vite, Tailwind CSS, and components from the shadcn registry on Base UI. [ADR-007](../docs/adrs/007-one-ui-stack.md) gives the reasons. These rules apply to people and to coding agents.

## Before you write a component

Take the first of the following that works. A custom component is a normal outcome, because some of Ply's views have no standard equivalent. The rule is the order.

1. **Use a component that exists.** List `src/components/` and `src/components/ui/` first.
2. **Add it from the shadcn registry.** From `web/`, run `npx shadcn add <name>`. It writes to `src/components/ui/`. Then pin any package that it added to an exact version, and check what it changed in `src/app/theme.css`.
3. **Compose it** from the components in `src/components/ui/` and the tokens in `src/app/theme.css`. Put it in `src/components/`.
4. **Write a custom component** in `src/components/custom/`. Its first line is `// Custom because: <what the first three options lack>`. A reviewer reads that line, so name the component you looked at and what it can't do.

## Rules that a check enforces

`scripts/check-ui.sh` fails when one of these is broken, and `scripts/check.sh` runs it:

- **Packages**: `package.json` names only packages in `allowed-packages.txt`, each with one exact version. Adding a package to that list also fails `ply check --strict` until a maintainer runs `ply ack`, so say in the pull request why the stack doesn't cover the need.
- **Primitives**: only a file in `src/components/ui/` or `src/components/custom/` imports `@base-ui/react`.
- **Colors**: a color value appears only in `src/app/theme.css`. Everywhere else, use a token, such as `bg-primary`.
- **TypeScript**: source is `.ts` or `.tsx`.
- **Layers**: `eslint.config.mjs` says which folder may import which. If a rule fails, change the code and not the rule. An inline `eslint-disable` comment has no effect.

## Rules that no check enforces yet

- **No injected styles**: the page that the binary embeds allows no `<style>` element and no inline style. Don't add the registry's toast (`sonner`) or chart, which inject one. Wrap a page that uses a Base UI select or scroll area in `<CSPProvider disableStyleElements>`.
- **No font package and no remote font**: the embedded page loads nothing from a network, and its stylesheet has no `url(`.
- **No theme class**: the theme follows the reader's system setting through `light-dark()`. Don't add a `.dark` class or a theme provider.
- **No agent packages**: `@ag-ui/client` and `@a2ui/react` are the standard for a page that shows a running agent's output. No page here does, so neither is installed.

## Run the checks

```bash
UI_CHECKS=always scripts/check-ui.sh
```

Without `UI_CHECKS=always`, the script runs the type check, the linter, the formatter, and the tests only when a file under `web/` differs from `origin/main`. To format, run `npm --prefix web run format`.

The folders `docs/`, `landing/`, and `shared/` hold the hand-written pages that the [common UI stack spec](../docs/specs/v0.4.x-common-ui-stack.md) replaces. No rule here reads them. Don't add a new file to them.
