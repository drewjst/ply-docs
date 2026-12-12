---
id: inv/agent-authority-boundaries
kind: invariant
status: active
authority: binding
export: true
version: "0.1.0"
owners: ["@drewjst"]
tags: ["agents", "context", "safety"]
---

# Authority Boundaries in Agent Context Compilation

[[sym:KnowledgeGraph::compile_context]] must enforce strict epistemic boundaries when assembling context bundles for AI agents:

1. Superseded, deprecated, or archived documents (`status: superseded`, `status: deprecated`, `status: archived`, or non-null `superseded_by`) are **always pruned** so agents never follow dead decisions. [[sym:DocStatus::is_inactive]] and [[sym:Document::is_inactive]] decide which documents these are.
2. Ephemeral `scratch` documents are excluded by default.
3. `invariant` and `contract` slices must always emit `editable_by_agent: false`.

## Enforced by

- Rule 1: [[test:superseded_and_deprecated_docs_never_reach_the_agent]] and [[test:archived_docs_never_reach_the_agent]]
- Rule 2: [[test:scratch_docs_are_excluded_by_default]]
- Rule 3: [[test:invariant_and_contract_slices_are_never_agent_editable]]
