# Changelog

This file lists the changes that people who run Ply notice. A release's tag is `v` and the version. Until version 1.0, a minor version can change commands, settings, and file formats.

## 0.1.0 (2026-12-16)

This is the first release. It has prebuilt binaries for Linux and macOS on x86_64 and ARM64. "Shipped on `main`" in [docs/ROADMAP.md](./docs/ROADMAP.md) describes what Ply does.

If you built Ply from `main` before 2026-12-16, the following changes affect you:

- **Package name**: the package is `ply-cli`, and it was `ply-docs`. The command is still `ply`. If you installed it before, run `cargo uninstall ply-docs`, and then install `ply-cli`. In a `sym` anchor that starts with the crate name, `ply_docs::` is `ply_cli::`.
- **No code read**: if Ply indexes no source file and the repository holds some outside the code roots, `ply check` reports `W_NO_CODE_READ`, and `--strict` fails. To fix it, set `code` in `ply.toml`. If your docs cite no code, set `code = []`.
- **Unchecked anchors**: a `proto` or `table` anchor that Ply can't check, because it indexes no definition of that kind, is the warning `W_UNCHECKED_ANCHOR` and not a note, and `--strict` fails. Add the folder that holds the definitions to `code`. If another repository holds them, write the name in backticks.
- **Sections in `ply context`**: when a doc doesn't fit the token budget, the bundle holds the doc's rule sections and the sections that cite your files, instead of leaving the doc out. Binding docs are always whole.
