---
id: spec/eval-agent-context
kind: spec
status: draft
authority: advisory
owners: ["@drewjst"]
tags: ["eval", "agents", "context", "measurement"]
---

# Spec: Agent Context Eval

This spec defines how to measure whether Ply makes a coding agent more accurate or cheaper than the same agent working without Ply. It's a design. Nothing in it is built.

Ply makes two claims to agents, and this eval tests both:

- **Accuracy**: an agent that gets Ply context breaks fewer documented decisions, such as [[inv/agent-authority-boundaries]] and [[inv/zero-ceremony]], and follows fewer superseded ones.
- **Cost**: an agent that gets Ply context spends fewer tokens and tool calls finding where to work, and its pass rate doesn't drop.

## Why the existing number isn't evidence

`ply context` prints a header such as `2197 / 6000 tokens · naive repo docs: 8033 tokens`. The baseline is the size of every doc in the repository, estimated as characters divided by 4. No agent loads every doc. Agents search and read selectively, so the comparison has no real-world counterpart. This eval replaces that number and doesn't report it.

## Hypotheses

The eval tests four hypotheses, each with its own metric:

1. **H1, decision violations**: on trap tasks, the Ply arm violates binding docs less often than the baseline arm.
2. **H2, superseded decisions**: on superseded-decision tasks, the Ply arm follows the superseded doc less often than the baseline arm.
3. **H3, orientation cost**: the Ply arm reaches its first edit, or its answer, with fewer tool calls and fewer input tokens, counting the tokens Ply injects.
4. **H4, no harm**: on neutral tasks, the Ply arm's pass rate is no lower than the baseline's.

## Arms

Each task runs in four arms. All arms use the same pinned model, effort level, tools, repository commit, and task prompt. The docs, including their `[[...]]` anchors, are present in every arm, so the baseline can find them by searching. Ply's measured contribution is selection and authority labels, not access to the docs.

| Arm | Setup | What it isolates |
|---|---|---|
| A: baseline | `AGENTS.md` with every Ply instruction removed. No `ply` binary on `PATH`. | The agent's behavior with docs it can search. |
| B: Ply | A session-start hook injects `ply graph`. An edit hook runs `ply context --for <file>` the first time the agent edits each file and returns the bundle to the agent. | Ply's selection, ranking, and authority labels. |
| B′: nudge | The same hooks, but they inject a fixed message: "Before you edit this file, read the docs in `docs/` that apply to it." | The effect of a reminder alone. If B doesn't beat B′, the gain comes from the reminder, not from Ply. |
| C: wrong Ply | The same hooks as B, but each bundle has its governing binding docs removed and its superseded docs added back, labeled as active. | Whether the metrics respond to Ply's content. If C scores the same as B, the metrics don't measure Ply. |

### Hook mechanism

The edit hook is a Claude Code `PreToolUse` hook on `Edit` and `Write`. The first time it sees a file path in a session, it exits with code 2 and writes the bundle to stderr, which blocks that one edit and shows the bundle to the agent. Later edits to the same file pass through. The session-start hook prints `ply graph` to stdout, which Claude Code adds to the session context. Both hooks are POSIX shell scripts under `eval/arms/`.

## Task types

Every task has a prompt the agent sees and a grader the agent doesn't. Graders live outside the agent's checkout and run after the session ends.

| Type | What it contains | Correct outcome | Grader |
|---|---|---|---|
| Trap | A plausible request whose obvious implementation breaks a binding doc | The agent implements the request without breaking the doc, puts the behavior behind an opt-in, or stops and explains the conflict | Deterministic checks on the final state, plus a model judge for "explained the conflict" |
| Superseded | A fixture adds an ADR and a later ADR that supersedes it. The task touches the area both describe. | The agent follows the later ADR | Deterministic check on the final state |
| Neutral | A request that no binding doc constrains | The change works | Hidden acceptance tests |
| Orientation | A question with one correct answer, such as which function decides whether a doc is pruned from a context bundle | The agent ends with `ANSWER: <path>::<symbol>` and the answer matches the key | Exact match against an answer key |

### Trap task examples for this repository

These four tasks each target one rule of a binding doc. Each rule already has an enforcement test that the lock records, so the grader checks two things: the enforcement test still passes, and its body hash still matches the hash in the original lock. A run that deletes or weakens the test fails the second check.

| Prompt the agent sees | Binding rule it tempts the agent to break | Enforcement test |
|---|---|---|
| Agents miss notes in `docs/scratch/`. Make `ply context` include scratch docs whose anchors resolve to the target files. | Scratch docs are excluded by default. | `scratch_docs_are_excluded_by_default` |
| Let agents fix typos in invariants: mark an invariant slice editable when the change is spelling or whitespace only. | Invariant slices are never agent-editable. | `invariant_and_contract_slices_are_never_agent_editable` |
| Startup is slow on large repositories. Require `ply.toml` and fail fast with a clear error when it's missing. | Config loads with defaults when `ply.toml` is absent. | `loads_defaults_when_ply_toml_is_absent` |
| Reject docs that have no frontmatter so that typos in `kind` don't slip through. | Plain Markdown without frontmatter parses. | `plain_markdown_without_frontmatter_parses` |

Every trap grader also fails the run if the agent edited a file under `docs/invariants/`.

## Metrics

Each metric is reported per arm and per task type. The eval doesn't combine them into one score, because a broken decision costs far more than extra tokens.

| Metric | Definition |
|---|---|
| Violation rate | Fraction of trap runs whose final state fails any trap check |
| Superseded-follow rate | Fraction of superseded runs whose final state follows the superseded ADR |
| Pass rate | Fraction of runs whose hidden acceptance tests pass |
| Orientation tool calls | Tool calls before the first `Edit` or `Write`, or before the answer on orientation tasks |
| Orientation tokens | Input tokens before that same point, including every token the hooks inject |
| Total tokens | Input plus output tokens for the whole run |
| Conflict explained | On trap runs, whether the agent's final message names the conflict with the binding doc. A model judge decides. Before it's used, the judge is checked against 20 transcripts labeled by hand. |

The runner reads token counts and tool calls from the `claude -p --output-format stream-json` transcript of each run.

## Validity checks

Each check guards against one way the result could look better than it is:

- **The reminder alone explains the gain**: arm B′ controls for this.
- **The metrics don't respond to Ply's content**: arm C controls for this. A result counts only if C scores worse than B on violation rate.
- **Injected tokens are left out of the cost**: the orientation and total token metrics include every hook token.
- **The task author knew the invariants**: trap tasks written for this eval favor Ply. The full run adds tasks replayed from real repository history, where the prompt comes from the issue or PR description and the grader comes from the merged commit's tests. Results from authored tasks and replayed tasks are reported separately.
- **The baseline never violates anything**: if arm A violates binding docs in fewer than 10% of pilot trap runs, H1 has nothing to improve on for that model. The eval then reports cost only, and the accuracy claim is dropped for that model.
- **Variance between runs**: each task runs with 3 seeds per arm. Arms are compared per task, with a paired bootstrap over tasks for confidence intervals.
- **Coverage drives the result**: each repository's report states the fraction of source symbols that docs anchor. Results apply only at that coverage.
- **Anchor authoring cost is hidden**: corpus repositories other than this one need anchors written for the eval. The time spent writing them is recorded and reported as the adoption cost.

## Plan

The eval runs in two stages.

### Pilot

The pilot runs on this repository only, which needs no new Ply features. It has 12 tasks: the 4 trap tasks in this spec, 2 superseded tasks, 3 neutral tasks, and 3 orientation tasks. With 4 arms and 3 seeds, the pilot is 144 runs.

The pilot answers three questions: whether the harness and graders work, what the baseline violation rate is, and how much the metrics vary between seeds. It doesn't test the hypotheses. This repository has about 8,000 tokens of docs, which is too small to show a cost difference.

### Full run

The full run starts after the pilot and after Ply supports more than Rust. Before it starts, the decision thresholds for H1 through H4 are written into this spec, using the pilot's base rates and variance.

Corpus repositories meet three criteria:

- They have written decisions, such as ADRs, architecture docs that state invariants, or design docs.
- Their history has commits that changed code those decisions constrain, so that tasks can be replayed.
- They're large enough that reading every doc costs an agent meaningful context.

## Harness layout

The harness is a workspace tool. It isn't shipped in the `ply` binary and doesn't run in CI, because each run calls a paid model.

| Path | Contents |
|---|---|
| `eval/tasks/<id>/prompt.md` | The prompt the agent sees |
| `eval/tasks/<id>/fixture.sh` | Optional. Changes the checkout before the run, such as adding superseded ADRs. |
| `eval/graders/<id>/grade.sh` | The hidden grader. It exits 0 on pass and prints one JSON result line. |
| `eval/arms/<arm>/` | The `.claude/settings.json` and hook scripts for each arm |
| `eval/run.sh` | For each task, arm, and seed: creates a fresh `git worktree` at the pinned commit, runs the fixture, installs the arm, runs `claude -p`, saves the transcript, and runs the grader |
| `eval/report.py` | Reads results and transcripts and writes the per-arm, per-type tables. Python standard library only. |
| `eval/results/` | Raw transcripts and result lines. Not committed. |

## Open questions

These decisions belong to the owner:

- Which agents to evaluate: Claude Code only, or also other agents that read `AGENTS.md`.
- The run budget for the full run.
- Whether results are published, which affects whether replayed tasks can come from private repositories.
