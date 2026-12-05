---
id: adr/002-lock-as-ledger-and-evidence-tiers
kind: adr
status: accepted
authority: historical
owners: ["@drewjst"]
tags: ["drift", "lock", "trust-model"]
---

# ADR-002: The Lock Is a Ledger of Agreement, and Tests Are the Evidence

## Context

The v0.1 engine compared two hashes per anchored symbol against `.ply/anchors.lock`. Probing it with inputs that were known to be wrong showed that a clean `ply check` proved very little:

- The line-based extractor missed body changes after line 200 of a function, inside string literals that contain `//`, in every Python function, and in single-line `impl` blocks.
- An anchor that was added without `ply ack` had no baseline, so it never reported drift.
- Removing an anchor from a doc made its drift disappear.
- Anchor kinds without a resolver (`route`, `proto`, `table`, `ext`) were skipped, and the check still printed a clean result.
- A second doc that reused an ID replaced the first one, which could remove a binding invariant from every check and every context bundle.
- Editing a binding doc to match changed code was invisible.
- A hash change says that code changed. It does not say that a doc is now false, and `ply ack` clears it either way.

## Decision

1. **Symbols come from a parser.** [[sym:SymbolIndex::build_from_repo]] indexes Rust with tree-sitter and hashes the token stream without comments. A language without a grammar is reported as unindexed. It is never approximated.
2. **Anchors resolve by suffix, and ambiguity is an error.** [[sym:SymbolIndex::resolve]] matches a target against the trailing `::` segments of each fully qualified name. More than one match is `E_AMBIGUOUS_ANCHOR`.
3. **The lock records both sides of every binding.** [[sym:build_lock]] writes a `doc` record with the text hash from [[sym:doc_text_hash]] for each binding doc, and a `bind` record with the symbol hashes for each `sym` and `test` anchor. The lock's git diff is therefore the complete list of what a change acknowledged, and [[sym:diff_locks]] turns that diff into a report.
4. **`check` reports everything that it cannot vouch for.** [[sym:verify]] reports unlocked anchors, stale lock records, edits to binding docs, removed binding docs, and anchor kinds that it cannot resolve. Only anchors that resolve to exactly one target count as verified.
5. **Evidence has tiers.** A binding doc is `tested` when it cites a `[[test:...]]` anchor, `anchored` when it cites only code, and `prose` when it cites nothing. Drift on an anchor prompts a review. Only a test shows that a claim still holds.
6. **Binding authority is declared.** [[sym:parse_document]] never infers `authority: binding` from a file path.

## Consequences

- Ply does not prevent an agent from editing a binding doc or from running `ply ack`. It makes both visible in one reviewable file, so that branch protection or code owners on `.ply/anchors.lock` and `docs/invariants/` can gate them.
- The lock format changed to version 2. A version 1 lock is reported as `W_LEGACY_LOCK` and is replaced by the next `ply ack`.
- TypeScript, Python, and Go files are not indexed until each has a tree-sitter grammar and tests that show drift is detected.
- A change in a function that an anchored symbol calls is still invisible to hash comparison. A test anchor is the only mechanism that catches it.
