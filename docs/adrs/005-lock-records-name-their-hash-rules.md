---
id: adr/005-lock-records-name-their-hash-rules
kind: adr
status: accepted
authority: historical
owners: ["@drewjst"]
tags: ["drift", "lock", "upgrades"]
---

# ADR-005: Every Lock Record Names the Hash Rules That Wrote It

## Context

A hash in `.ply/anchors.lock` depends on the code and on the rules that turn the code into a hash: the language adapter, its normalization, the shared hashing, and the Tree-sitter grammar. Lock version 3 recorded the hash and not the rules, so when a Ply upgrade changed the rules, `ply check` reported drift in code that nobody touched.

PR #35 changed the rules for five languages. Commit `771b617`, from before that change, passes `ply check --strict` with the build from the same commit. A build from after the change reports 186 `E_SIGNATURE_DRIFT` errors and 44 `W_BODY_DRIFT` notes on it. A team that sees this on its first upgrade learns to run `ply ack` without reading, which is the habit that the lock exists to prevent.

## Decision

1. **Rules have a name and a version.** Each adapter declares a version in `Language::hash_rules`, and [[sym:HashRules]] writes it as `rust-1`. The text of a binding doc and the content of an anchored file have rules of their own, `doc-1` and `file-1`. A change to one adapter leaves the records of every other language comparable.
2. **The rules are stored on each record.** [[sym:build_lock]] writes a `rules` field, which makes the lock version 4. Rejected: one version in the lock's header, because a scoped `ply ack` keeps records that an earlier build wrote, and git can merge records from two builds into one lock.
3. **Equal hashes pass under any rules. Different hashes prove a change only when the same rules wrote both.** When they don't, [[sym:verify]] reports `W_HASH_RULES_CHANGED` instead of drift: [[test:a_hash_from_other_rules_is_uncertain_not_drift]], [[test:equal_hashes_are_clean_under_any_rules]]. It's at most a warning, like `W_LEGACY_LOCK`, and a warning fails `ply check --strict`: the code might have changed, and Ply doesn't claim that it didn't. It's never more severe than the drift that it might be, so each `[drift]` setting still applies: [[test:uncertain_drift_is_never_more_severe_than_the_drift_it_stands_for]], [[test:drift_that_is_off_stays_off_under_other_rules]]. A body change behind an advisory doc is a note ([[adr/003-drift-severity-by-authority]]), so the question whether that body changed is a note too. Rejected: a warning whatever the setting, which fails `--strict` over something that passes when it's certain, and a note whatever the setting, which could hide a real change.
4. **One cause is one finding.** `ply check` and the pull request report show one item for all such records: [[test:collapsed_diagnostics_hold_one_item_for_every_uncertain_record]]. It's as severe as the worst of them: [[test:the_hash_rules_summary_is_as_severe_as_its_worst_record]]. `ply check --json` lists each record. The `binding` gate of `ply diff --fail-on` fails when any of the warnings belongs to a binding doc: [[test:uncomparable_records_are_one_item_that_the_binding_gate_sees]].
5. **An upgrade isn't an acknowledgment.** [[sym:diff_locks]] lists a record whose hash and rules changed together as rehashed, not as drift that the author reviewed: [[test:records_from_other_rules_are_rehashed_not_acknowledged]]. When that record holds the text of a binding doc, the pull request report opens with a caution, as it does for an edited rule, because the edit might be hidden there: [[test:an_edited_rule_is_a_caution_whatever_rules_its_records_name]].
6. **An older build never overwrites a newer one's records.** `ply ack` stops when the lock names rules that the build doesn't have: [[test:ack_refuses_a_lock_that_a_newer_build_wrote]].
7. **A test holds each adapter to its version.** `crates/ply-ast/tests/hash_rules/` holds a source file for each language and the hashes that the declared version gives it: [[test:hash_rules_version_rises_when_a_hash_changes]]. The doc and file rules have the same kind of test: [[test:doc_and_file_hash_versions_rise_when_a_hash_changes]].

## Consequences

- A build that reads only lock versions up to 3 rejects a version 4 lock with an `unsupported lock version` error. Everyone who works on a repository, and its CI, upgrades Ply together.
- A version 2 or 3 lock doesn't say which rules wrote it. If its hashes match, it stays clean. If they don't, the difference is uncertain, even when the code did change, until the next `ply ack`.
- To upgrade without losing drift, change Ply in its own pull request: run `ply check --strict` with the build that wrote the lock, and if it passes, run `ply ack` with the new one.
- Lock version 5, added on 2026-12-11, narrows decisions 3 and 5. A record of a symbol then also holds a hash of its source text, so when the rules differ, Ply verifies unchanged text and reports other text as `W_UNCLASSIFIED_DRIFT` on its anchor. A lock diff counts the first kind as carried over and lists the second as acknowledged. `W_HASH_RULES_CHANGED` and "rehashed" remain for records without that hash, for binding docs, and for files. To upgrade from a version 5 lock, the new build is enough: [[spec/v0.2.x-lock-engine-versions]].
- The fixtures catch a rule change only in the syntax that they contain. Run against the build from before PR #35, they show changed hashes for Rust, TypeScript, JavaScript, Python, and Ruby, and none for Go, Proto, and SQL, which matches what that change did. A grammar upgrade that changes other syntax can still pass, so a change to an adapter adds the syntax that it affects to the fixture.
