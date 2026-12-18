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
