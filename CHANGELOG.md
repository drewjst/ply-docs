# Changelog

This file lists the changes that people who run Ply notice. A release's tag is `v` and the version. Until version 1.0, a minor version can change commands, settings, and file formats.

## Unreleased

No release is published. The first one is `0.1.0`, and [docs/ROADMAP.md](./docs/ROADMAP.md) lists what it holds. If you build Ply from `main`, the following changes since 2026-12-15 affect you:

- **Package name**: the package is `ply-cli`, and it was `ply-docs`. The command is still `ply`. If you installed it before, run `cargo uninstall ply-docs`, and then install `ply-cli`. In a `sym` anchor that starts with the crate name, `ply_docs::` is `ply_cli::`.
- **No code read**: if Ply indexes no source file and the repository holds some outside the code roots, `ply check` reports `W_NO_CODE_READ`, and `--strict` fails. To fix it, set `code` in `ply.toml`. If your docs cite no code, set `code = []`.
- **Unchecked anchors**: a `proto` or `table` anchor that Ply can't check, because it indexes no definition of that kind, is the warning `W_UNCHECKED_ANCHOR` and not a note, and `--strict` fails. Add the folder that holds the definitions to `code`. If another repository holds them, write the name in backticks.
