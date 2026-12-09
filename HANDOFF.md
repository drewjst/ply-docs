# HANDOFF — ply-docs
State:    building
Next:     Write the SQL section of `docs/specs/v0.2.x-languages.md` (symbols, dialects, what is unindexed, what each hash covers), then build the SQL adapter with `tree-sitter-sequel` 0.3.13.
Blockers: none
Decisions this session (2026-12-09, v0.2.x languages, branch `claude/v02x-languages-737211`):
- JavaScript reuses the TypeScript adapter's walk, names, tests, and normalization, with the TSX grammar for `.js`, `.jsx`, `.mjs`, and `.cjs`, because `.js` files hold JSX in React projects. Rejected: adding `tree-sitter-javascript` (a second grammar with the same node kinds), and the non-TSX grammar (fails on JSX).
- JavaScript corpus (4,154 npm files): prettier moved 17 bodies until three shared rewrites were added (left-nested `||`/`&&`/`??` chains, sorted regex flags, canonical numeric keys). Now 37,691 of 37,693 are unchanged; the 2 are in a file no grammar parses. The rewrites leave all 6,336 TypeScript corpus records identical. Rejected: JS-only rules, because TypeScript code hits the same prettier rewrites.
- Proto: names start with the `package` (path when there is none). Symbols are messages, fields (oneof fields under the message), oneofs, enums, enum values (under the enum), services, and RPCs. Signature = the contract; a message's signature leaves out nested types, which drift its body only. Leaf symbols have empty bodies. Rejected: path-based names (proto users think in packages) and putting nested types in the outer signature (a nested change would be an error on every enclosing message).
- Proto corpus: 315 files, 11,308 symbols, 100% stable under two clang-format styles; field-number control caught 259 of 261 (2 misses are file-level options).
- CommonJS `exports.x = ...` and `module.exports.x = ...` at the top level are symbols. An alias (`exports.x = x`) is not. Rejected for now: `Foo.prototype.bar = ...` and members of `module.exports = { ... }`.
- Grammars picked: `tree-sitter-proto` 0.6.1 and `tree-sitter-sequel` 0.3.13 (DerekStride's grammar). Both MIT, ABI 15, on `tree-sitter-language` 0.1, so they load in tree-sitter 0.25.
- The `.venv`/`vendor` and non-UTF-8 gaps are already fixed in code (`SKIPPED_DIRS` and `unreadable_files` in `crates/ply-ast/src/lib.rs`), but the v0.2.x spec's "Out of scope" still lists them.
Earlier decisions (still in force):
- v0.3 order: scan measurement, PR report Action, scoped ack, drift severity ADR, stdio MCP. LSP moves to v0.4. MCP waits for the eval pilot.
- Binding authority is declared in frontmatter, never inferred from a path (ADR-002 decision 6).
Pointers: `crates/ply-ast/src/lang/javascript.rs` · `assert_drift_cases` in `crates/ply-cli/src/main.rs` (end-to-end `ply check` drift fixture, reusable per language) · measurement harness in the session scratchpad (`jsm/`), not in the repo · specs: `docs/specs/v0.2.x-languages.md`.
