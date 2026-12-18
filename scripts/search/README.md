# Section retrieval benchmark

The 20 queries in `queries.tsv` have one hand-picked answer each. The pins are
Ply at `a093507bbdeb1a819f1ea7aaf06da7ab0daec537` and
[Fission-AI/OpenSpec](https://github.com/Fission-AI/OpenSpec) at
`4c2da48f1e439ebb8666a2c13c96f7252a3b1cfb`. The questions cover phrases,
identifiers, flags, and words that occur apart. They were written after
reading the docs. This is a development set, with no independent relevance
judgments or usage data.

Count a hit if the exact path and heading line are among the first five
sections. A heading owns its own text up to the next heading of any level,
so a scenario and its parent requirement are different answers. Use the same
eligible Markdown bodies for every method, excluding inactive history and
YAML. Give ripgrep the section boundaries up front. Compare these methods:

- Literal `rg -iF` on the unmodified query, in path and line order.
- Intersect `rg -iF` hits for each whitespace-separated word within a section,
  in path and line order. Words may occur on different lines in any order.
- All Ply matches sorted by path and line alone as a negative control.
- The first five results of `ply search`.

Report both corpora separately. Keep misses in the denominator. This measures
retrieval for one query, excluding time, repeated searches, and human review.

## Run it

From a full Ply clone that contains the Ply pin, with Python 3.11+, git and
ripgrep on the path, run the following commands. The script creates fresh
local clones in a temporary directory and checks out the pinned commits.
Neither working tree is changed.

```sh
git clone https://github.com/Fission-AI/OpenSpec.git ../OpenSpec
cargo build --release --locked -p ply-cli
python3 scripts/search/measure.py ../OpenSpec
```

Use `--ply target/debug/ply` for a debug build or `--rg-only` for just the
baselines. The numbers beside a query are ranks starting at 1. A dash means
the answer was missing. The script checks answer lines, corpus sizes and
page counts, and fails if path order ties or beats Ply.

The script reads bodies from `ply graph --json` and maps ripgrep line hits
back to sections using the context measurement script's ATX outline. That
outline skips fenced code but approximates CommonMark. The pinned queries
name ordinary ATX headings. The original Markdown and code stay in the
upstream repositories.

## Initial results

The release build and the debug build produced identical ranks. The first
ten rows use Ply and the next ten use OpenSpec. The two ripgrep columns
use version 16.0.0. The path column uses all Ply matches, sorted by path
and line without term or lifecycle ranking.

| Query | Literal rg | All words with rg | Path | Ply |
| :--- | ---: | ---: | ---: | ---: |
| `symbolic links` | 2 | 2 | 11 | 1 |
| `index skipped directories` | - | 2 | 20 | 1 |
| `cache checksum` | - | 1 | 14 | 1 |
| `signature_drift note` | - | 7 | 87 | 7 |
| `client root URI` | - | 1 | 26 | 1 |
| `empty bundle` | 2 | 5 | 38 | 4 |
| `token budget headers` | - | 4 | 58 | 4 |
| `W_LINK_NO_SECTION` | 2 | 2 | 140 | 4 |
| `OpenSpec preset` | 1 | 5 | 123 | 1 |
| `generated region binding` | - | 8 | 99 | 2 |
| `DO_NOT_TRACK` | 7 | 7 | 909 | 8 |
| `archive skip-specs` | - | 4 | 457 | 1 |
| `task checkbox` | - | 10 | 42 | 2 |
| `CRLF line endings` | - | 1 | 42 | 2 |
| `schema precedence` | - | 10 | 321 | 3 |
| `context XML tags` | - | 2 | 453 | 1 |
| `shell detection` | 1 | 1 | 79 | 1 |
| `context size limit` | 2 | 3 | 451 | 1 |
| `non-interactive mode` | 11 | 17 | 260 | 3 |
| `change name kebab-case` | - | 4 | 545 | 2 |
| **Hits at five** | 6/20 | 14/20 | 0/20 | 18/20 |
