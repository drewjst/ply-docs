---
id: adr/003-drift-severity-by-authority
kind: adr
status: accepted
authority: historical
owners: ["@drewjst"]
tags: ["drift", "severity", "authority", "v0.3"]
---

# ADR-003: Drift Severity by Authority, Not Evidence Tier

## Context

In v0.2, `W_BODY_DRIFT` always defaulted to `warn` and failed `ply check --strict` regardless of which document owned the anchor. When a team adopts anchors across specs, architecture docs, and ADRs, routine refactors inside anchored functions trigger strict-mode CI failures on advisory docs even when no binding invariant is at risk.

Lowering body drift severity for `tested` binding invariants was considered and rejected: [[sym:verify]] compares AST token hashes and does not execute tests, so a passing `[[test:...]]` anchor in the lock does not prove that a modified implementation still satisfies the invariant.

## Decision

1. **Non-binding body drift defaults to `note`.** Body drift on `advisory`, `historical`, and `ephemeral` documents is governed by `drift.advisory_body_drift` in [[sym:DriftConfig]], which defaults to `note` and can be set to `off`, `note`, `warn`, or `error` (unrecognized values fail closed to `error`), as verified by [[test:non_binding_body_drift_defaults_to_note_while_binding_stays_warning]].
2. **Binding body drift stays `warn` across all evidence tiers.** Documents with `authority: binding` keep using `drift.body_drift` (default `warn`) whether their evidence tier is `tested`, `anchored`, or `prose`, because [[sym:verify]] does not run tests, as verified by [[test:binding_body_drift_stays_warning_even_when_tested]].
3. **Hard drift keeps its severity across all authorities.** Signature drift (`E_SIGNATURE_DRIFT`), broken or ambiguous anchors (`E_BROKEN_ANCHOR`, `E_AMBIGUOUS_ANCHOR`, `E_BROKEN_DOC_LINK`), and file drift (`W_FILE_DRIFT`) retain their existing severities for both binding and non-binding documents.
4. **Intent hashing remains exclusive to binding docs.** Accepted ADRs and other non-binding documents do not receive `doc` text hashes in the lock, so `W_INTENT_CHANGED` applies only to binding documents.

## Consequences

- Teams can anchor symbols in specs, architecture overviews, and ADRs without routine implementation edits breaking `ply check --strict`, while `W_BODY_DRIFT` notes still surface in `ply check` diagnostics.
- Repositories that want strict body-drift enforcement on non-binding docs can set `advisory_body_drift = "warn"` (or `"error"`) in `[drift]` of `ply.toml`.
- Binding invariants and contracts continue to require human review and `ply ack` whenever an anchored implementation changes, even if the invariant also cites a `[[test:...]]` anchor.
