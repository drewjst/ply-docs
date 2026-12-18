// @vitest-environment node
import { readFile } from "node:fs/promises"
import { createRequire } from "node:module"
import { dirname, resolve } from "node:path"
import { compile } from "tailwindcss"
import { describe, expect, it } from "vitest"

const require = createRequire(import.meta.url)
const themePath = resolve(import.meta.dirname, "theme.css")

/** Reads a stylesheet that theme.css imports, as Tailwind's compiler asks. */
async function loadStylesheet(id: string, base: string) {
  const path =
    id === "tailwindcss"
      ? require.resolve("tailwindcss/index.css")
      : resolve(base, id)
  return { path, base: dirname(path), content: await readFile(path, "utf8") }
}

/** The CSS that Tailwind writes for the given class names under the theme. */
async function cssFor(classNames: string[]) {
  const compiler = await compile(await readFile(themePath, "utf8"), {
    base: dirname(themePath),
    loadStylesheet,
  })
  return compiler.build(classNames)
}

describe("the design tokens", () => {
  // A registry component names its colors by token, for example bg-primary.
  // If the theme loses a token, the component loses that color and no type
  // check or lint rule notices.
  it("gives a rule to every color class that the registry button uses", async () => {
    const button = await readFile(
      resolve(import.meta.dirname, "../components/ui/button.tsx"),
      "utf8"
    )
    const used = [
      ...new Set(
        [
          ...button.matchAll(
            /\b(?:bg|text|border|ring)-([a-z]+(?:-[a-z]+)*)\b/g
          ),
        ]
          .map((match) => match[0])
          .filter((name) => !/-(?:sm|xs|clip|transparent)\b/.test(name))
      ),
    ]
    expect(used).toContain("bg-primary")
    const css = await cssFor(used)
    const missing = used.filter((name) => !css.includes(`.${name} {`))
    expect(missing).toEqual([])
  })

  it("writes no rule for a color that the theme doesn't define", async () => {
    const css = await cssFor(["bg-primary", "bg-not-a-token"])
    expect(css).toContain(".bg-primary {")
    expect(css).not.toContain("not-a-token")
  })

  it("takes each color from a variable, so one file sets the value", async () => {
    const css = await cssFor(["bg-primary", "text-muted-foreground"])
    expect(css).toContain("var(--primary)")
    expect(css).toContain("var(--muted-foreground)")
  })
})
