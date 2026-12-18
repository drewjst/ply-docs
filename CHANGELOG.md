# Changelog

This file lists the changes that people who run Ply notice. A release's tag is `v` and the version. Until version 1.0, a minor version can change commands, settings, and file formats.

## Unreleased

- **Search existing docs** with `ply search "session token"`. It finds matching sections without anchors or mappings. Use `--json` or the `ply_search` MCP tool for the same paginated results.
- **`ply mcp` is a server**: `ply mcp` runs a read-only Model Context Protocol (MCP) server over standard input and output. A coding agent's client starts it and calls four tools, `ply_context`, `ply_search`, `ply_check`, and `ply_diff`. The server answers MCP revision `2026-07-28` and the `initialize` handshake of revisions `2025-11-25` and `2025-06-18`. In 0.1.1, `ply mcp` without `--manifest` failed. To set it up, see "Use the MCP server" in the README.
- **`ply mcp --manifest`**: the manifest lists the four tools the server can answer. It omits `ply_status` until progress tracking ships. `ply_context` gains the `change` and `format` arguments.
- **`ply check --json` and `ply diff --json`**: each report gains `schema_version`, `passed`, and the gate that `passed` was judged by, which is `strict` for a check and `fail_on` for a diff. They're at the top level, beside the fields that were there, and no field was removed. The fields can change until a contract freezes them.
- **Links outside the docs**: `.ply/links.toml` links a doc to code with no edit to the doc, which suits a doc that another tool rewrites. Each `[[links]]` entry has a `doc` path or glob, a `code` list of paths or globs, and an optional `section` heading. `ply context` returns a linked doc for the files that the entry names, and says "mapped to" and the glob. A link can't set a kind, a status, or an authority, and the doc's evidence stays `prose`. `ply check` reports an entry that matches nothing as `W_LINK_NO_DOC`, `W_LINK_NO_CODE`, or `W_LINK_NO_SECTION`, and `ply diff` reports `W_LINK_REMOVED` when a change stops linking a doc that is in force to a file. A repository without the file works as before. For details, see "Link docs to code without editing them" in the README.
- **`ply context --json`**: a doc's `relevance` list can hold the origin `mapping`, and an omitted doc can hold an `outline` of its sections. No field was removed.
- **The `ply context` budget**: the budget now limits everything that `ply context` prints. Before, it counted only the docs' text, and a bundle could print 26% more than its budget. Headers are shorter: each one names the doc by its path, gives three anchors and a count of the rest, and puts the status on the same line. The "Partial" list at the end is gone, because each partial doc's header says what is missing. With the same budget, a bundle can hold less of your docs than before. To get more, raise `default_token_budget` or pass `--budget`.
- **`tokens_used` in `ply context --json`**: the value is the size of the printed bundle, and it was the size of the docs' text. No field was removed, and `reason` and `relevance` still list every anchor.
- **Two records for one anchor**: every command that reads `.ply/anchors.lock`, `ply ack` included, refuses a lock that holds more than one record for the same binding doc or anchor, and the error names the lines. In 0.1.1, Ply read the last of them. A hand edit, or a merge that kept both sides of a conflict in the lock, could put a record with the current hashes after the acknowledged one, and `ply check` then reported no drift. To fix the file, delete the lines that the error names, review the doc, and run `ply ack <doc>`. `ply ack` doesn't rewrite such a lock, because two records for an anchor don't say what was acknowledged before. When the lock at the base commit holds such records, `ply diff` prints a note and lists the change's record for that anchor as acknowledged, so the change that fixes the lock can pass. It lists a binding doc with two such records as edited, or as removed if the change removes it.
- **Faster pull request reports**. When `ply diff` builds drift evidence for `--format json` or `--summary-out`, it shares a Git process for ordinary file reads and parses each base source path at most once across all anchors. In a generated Rust repository with 1,000 edits and 200 function moves (1,400 changed files in total), the JSON report used 9 Git processes, down from 1,423 in 0.1.1.

## 0.1.1 (2026-12-16)

- **Clean reports**: `ply diff` and the pull request report no longer say "All clear". When a changed file holds anchored code and that code is the same, the first line is "No anchored code changed", and it says that Ply didn't compare the rest of the file. In 0.1.0, the report said "All clear" for a change to a constant that an anchored function reads. If a script matches "All clear" in the output, change it to match the new line.
- **Anchoring constants**: the README says to anchor the constant that holds a limit as well as the function that applies it, because Ply doesn't follow names from one symbol to another.

The lock format and the hash rules are the same as in 0.1.0, so you don't need to run `ply ack` after you upgrade.

## 0.1.0 (2026-12-16)

This is the first release. It has prebuilt binaries for Linux and macOS on x86_64 and ARM64. "Shipped on `main`" in [docs/ROADMAP.md](./docs/ROADMAP.md) describes what Ply does.

If you built Ply from `main` before 2026-12-16, the following changes affect you:

- **Package name**: the package is `ply-cli`, and it was `ply-docs`. The command is still `ply`. If you installed it before, run `cargo uninstall ply-docs`, and then install `ply-cli`. In a `sym` anchor that starts with the crate name, `ply_docs::` is `ply_cli::`.
- **No code read**: if Ply indexes no source file and the repository holds some outside the code roots, `ply check` reports `W_NO_CODE_READ`, and `--strict` fails. To fix it, set `code` in `ply.toml`. If your docs cite no code, set `code = []`.
- **Unchecked anchors**: a `proto` or `table` anchor that Ply can't check, because it indexes no definition of that kind, is the warning `W_UNCHECKED_ANCHOR` and not a note, and `--strict` fails. Add the folder that holds the definitions to `code`. If another repository holds them, write the name in backticks.
- **Sections in `ply context`**: when a doc doesn't fit the token budget, the bundle holds the doc's rule sections and the sections that cite your files, instead of leaving the doc out. Binding docs are always whole.
