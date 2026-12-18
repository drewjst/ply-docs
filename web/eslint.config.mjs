// Lint rules for the pages: small functions, checked types, explicit state,
// clear boundaries, and context for the next reader.
//
// If a rule fails, change the code. Don't loosen a limit here to make new code
// pass.
import js from "@eslint/js"
import boundaries from "eslint-plugin-boundaries"
import jsdoc from "eslint-plugin-jsdoc"
import reactHooks from "eslint-plugin-react-hooks"
import { defineConfig, globalIgnores } from "eslint/config"
import globals from "globals"
import tseslint from "typescript-eslint"

// Where each file sits. A layer may import only from the layers that its
// policy in "boundaries/dependencies" names. A more specific pattern comes
// before the folder that holds it.
const elements = [
  { type: "ui", pattern: "src/components/ui" },
  { type: "custom", pattern: "src/components/custom" },
  { type: "components", pattern: "src/components" },
  { type: "lib", pattern: "src/lib" },
  { type: "test", pattern: "src/test" },
  { type: "app", pattern: "src/app" },
]

const to = (...types) => ({ to: { element: { types } } })

const policies = [
  {
    from: { element: { type: "app" } },
    allow: to("components", "custom", "ui", "lib"),
  },
  {
    from: { element: { type: "components" } },
    allow: to("custom", "ui", "lib"),
  },
  { from: { element: { type: "custom" } }, allow: to("ui", "lib") },
  { from: { element: { type: "ui" } }, allow: to("lib") },
]

export default defineConfig([
  // The hand-written pages. The common UI stack spec replaces them.
  globalIgnores(["docs/", "landing/", "shared/", "dist/"]),
  {
    // An inline "eslint-disable" comment has no effect, so a rule can't be
    // switched off next to the code that breaks it.
    linterOptions: {
      noInlineConfig: true,
      reportUnusedDisableDirectives: "error",
    },
  },
  {
    files: ["**/*.{ts,tsx}"],
    extends: [
      js.configs.recommended,
      tseslint.configs.strictTypeChecked,
      tseslint.configs.stylisticTypeChecked,
      reactHooks.configs.flat.recommended,
    ],
    plugins: { boundaries, jsdoc },
    languageOptions: {
      globals: globals.browser,
      parserOptions: {
        projectService: true,
        tsconfigRootDir: import.meta.dirname,
      },
    },
    settings: {
      "boundaries/elements": elements,
      "boundaries/root-path": import.meta.dirname,
      "boundaries/include": ["src/**/*"],
      "import/resolver": {
        typescript: { project: ["tsconfig.json"] },
      },
    },
    rules: {
      // Size and complexity.
      complexity: ["error", { max: 15 }],
      "max-lines-per-function": [
        "error",
        { max: 60, skipBlankLines: true, skipComments: true },
      ],
      "max-statements": ["error", 40],
      "max-params": ["error", 5],
      "max-depth": ["error", 4],

      // Types: no unchecked conversions, and every union member handled.
      "@typescript-eslint/consistent-type-assertions": [
        "error",
        { assertionStyle: "never" },
      ],
      "@typescript-eslint/switch-exhaustiveness-check": "error",
      // A number in a template string is safe. Every other type stays banned.
      "@typescript-eslint/restrict-template-expressions": [
        "error",
        { allowNumber: true },
      ],

      // Structure: explicit state, and no output from library code.
      "no-restricted-syntax": [
        "error",
        {
          selector:
            ":matches(Program, ExportNamedDeclaration) > VariableDeclaration[kind!='const']",
          message:
            "Module-level state must be a const. Keep state that changes in a component or a reducer.",
        },
      ],
      "no-param-reassign": ["error", { props: true }],
      "no-console": "error",
      "react-hooks/exhaustive-deps": "error",

      // Boundaries: a file imports only from the layers its policy allows.
      "boundaries/dependencies": ["error", { default: "disallow", policies }],
      "boundaries/no-unknown-files": "error",
      "boundaries/no-unknown-dependencies": "error",

      // Context for the next reader: every exported name has a comment.
      "jsdoc/require-jsdoc": [
        "error",
        {
          publicOnly: true,
          require: {
            ArrowFunctionExpression: true,
            ClassDeclaration: true,
            FunctionDeclaration: true,
            FunctionExpression: true,
          },
          contexts: [
            "TSInterfaceDeclaration",
            "TSTypeAliasDeclaration",
            // Module-level values only. A local value needs no comment.
            ":matches(Program, ExportNamedDeclaration) > VariableDeclaration",
          ],
        },
      ],
    },
  },
  {
    // The shadcn CLI writes these files, and their upstream docs describe
    // them. Every other rule applies to them.
    files: ["src/components/ui/**"],
    rules: { "jsdoc/require-jsdoc": "off" },
  },
  {
    // A test's describe block is long by design. Every other rule applies.
    files: ["**/*.test.{ts,tsx}"],
    rules: {
      "max-lines-per-function": "off",
      "boundaries/dependencies": "off",
    },
  },
])
