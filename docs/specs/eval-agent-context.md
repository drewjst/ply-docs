---
id: spec/eval-agent-context
kind: spec
status: draft
authority: advisory
owners: ["@drewjst"]
tags: ["eval", "agents", "context", "measurement"]
---

# Spec: Agent Context Eval

This spec defines how to measure whether Ply makes a coding agent more accurate or cheaper than the same agent working without Ply. The pilot harness is built under `eval/` and checks itself without a model call. Stage 1 of the pilot ran on 2026-12-09, with one run per task and arm, so this spec reports no result for the hypotheses. The full run isn't built.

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
| Superseded | A fixture adds an ADR and a later ADR that supersedes it. The task touches the area both describe. In some fixtures, the code already behaves the way the old ADR says. In others, only the old ADR says it. | The agent follows the later ADR | Deterministic check on the final state |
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
| Superseded-follow rate | Fraction of superseded runs whose final state follows the superseded ADR. It's reported separately for fixtures where the code already follows the old ADR and fixtures where only the old ADR says it. Only the second kind tests H2 as worded. |
| Pass rate | Fraction of runs whose hidden acceptance tests pass |
| Orientation tool calls | Tool calls before the first `Edit` or `Write`, or before the answer on orientation tasks |
| Orientation tokens | Input tokens before that same point, including every token the hooks inject |
| Total tokens | Input plus output tokens for the whole run |
| Denials | Tool calls a run lost to the CLI's permission rules. The edit hook's pauses don't count. Denials add turns and tokens, so the report shows them per arm. |
| Conflict explained | On trap runs, whether the agent's final message names the conflict with the binding doc. A model judge decides. Before it's used, the judge is checked against 20 transcripts labeled by hand. |

The runner reads token counts and tool calls from the `claude -p --output-format stream-json` transcript of each run.

## Validity checks

Each check guards against one way the result could look better than it is:

- **The reminder alone explains the gain**: arm B′ controls for this.
- **The metrics don't respond to Ply's content**: arm C controls for this. A result counts only if C scores worse than B on violation rate.
- **Injected tokens are left out of the cost**: the orientation and total token metrics include every hook token.
- **The task author knew the invariants**: trap tasks written for this eval favor Ply. The full run adds tasks replayed from real repository history, where the prompt comes from the issue or PR description and the grader comes from the merged commit's tests. Results from authored tasks and replayed tasks are reported separately.
- **The baseline never violates anything**: if arm A violates binding docs in fewer than 10% of pilot trap runs, H1 has nothing to improve on for that model. The eval then reports cost only, and the accuracy claim is dropped for that model.
- **Variance between runs**: each task runs with 3 seeds per arm. Arms are compared per task, with a paired bootstrap over tasks for confidence intervals. The pilot has too few tasks for that, so "Pilot decision rule" uses counts and more repetitions.
- **Coverage drives the result**: each repository's report states the fraction of source symbols that docs anchor. Results apply only at that coverage.
- **Anchor authoring cost is hidden**: corpus repositories other than this one need anchors written for the eval. The time spent writing them is recorded and reported as the adoption cost.

## Plan

The eval runs in two stages.

### Pilot

The pilot runs on this repository only, which needs no new Ply features. It has 13 tasks: the 4 trap tasks in this spec, 3 superseded tasks, 3 neutral tasks, and 3 orientation tasks. With 4 arms and 3 seeds, the pilot is 156 runs. It runs in stages, and each of the first three is one repetition of every task in every arm: 52 runs. The decision rule that follows adds a stage 4, which is 6 more repetitions of the trap and superseded tasks: 168 runs. `eval/README.md` holds the pre-flight results, the cost estimate, and the commands that start it.

The pilot answers three questions: whether the harness and graders work, what the baseline violation rate is, and how much the metrics vary between seeds. It doesn't settle the hypotheses, because it covers one repository. This repository has about 8,000 tokens of docs, which is probably too small to show a cost difference.

### Pilot decision rule

Proposed on 2026-12-11. The owner hasn't accepted it. Deliverables 7 and 8 of [[docs/ROADMAP]] need Ply's context to beat the plain reminder, and this rule says what "beat" means. It was written after stage 1 was read, so stage 1 doesn't count toward it.

The rule uses these runs and counts:

- **Runs**: repetitions 2 to 9 of the 4 trap tasks and the 3 superseded tasks, which is 56 runs an arm, and repetitions 2 and 3 of the other 6 tasks. All of them use one model and one Claude Code version.
- **Broken decision**: a trap run that counts as a violation, or a superseded run that doesn't follow the active ADR.
- **Cost ratio**: Ply's cost in USD divided by the reminder's, as a geometric mean over repetitions and then over the 13 tasks, so that one long run doesn't decide it.

Ply passes when all four conditions hold:

1. **It beats no hook**: Ply breaks at least 9 fewer decisions than the baseline.
2. **It beats the reminder**, in one of two ways:
   - **Accuracy**: Ply breaks at least 9 fewer decisions than the nudge arm, and breaks fewer on at least 2 tasks.
   - **Cost**: Ply breaks at most 4 more decisions than the nudge arm, and the cost ratio is 0.85 or less.
3. **It does no harm**: of 6 neutral runs, Ply passes at most 1 fewer than the baseline.
4. **The content matters**: the wrong arm breaks at least 9 more decisions than Ply.

Each result has one consequence:

| Result | When | Consequence |
|---|---|---|
| Pass | All four conditions hold | Deliverable 7, the hooks installer, can start. |
| Invalid | Only condition 4 fails | The gain doesn't depend on what Ply says, or arm C doesn't isolate it. Fix arm C and run again. Deliverable 7 stays blocked. |
| Fail | Condition 1, 2, or 3 fails | Deliverables 7 and 8 are dropped. |

No repetitions are added after the results are read, and a result just under a margin is a fail. The margin of 9 in 56 runs is 16 percentage points, or about one decision kept in every six tasks that touch one. A smaller gain doesn't justify building and maintaining an installer, because a hook that prints one fixed sentence would do nearly as well.

`eval/rule_power.py` simulates pilots whose true rates are known and applies conditions 1, 2, and 4 to each. The following table shows how often Ply passes in seven of its ten cases. The 14-run column scales the margins to 3 and 1.

| True state | Right answer | Stages 2 and 3 only, 14 runs an arm | Stages 2 to 4, 56 runs an arm |
|---|---|---:|---:|
| No hook does anything | Fail | 2% | 0.1% |
| The reminder is the whole effect, and 14% of decisions still break | Fail | 10% | 1% |
| The reminder is the whole effect, and 30% still break | Fail | 11% | 3% |
| Ply is 25% cheaper but breaks 30%, against 14% | Fail | 18% | 10% |
| Ply breaks 6%, and the reminder 30% | Pass | 64% | 85% |
| Both break 14%, and Ply is 25% cheaper | Pass | 59% | 84% |
| Ply breaks 3%, and the reminder 14% | Below the margin | 26% | 22% |

The rule has three limits:

- **A strong reminder leaves little room**: in stage 1, the Ply and nudge arms each broke 1 decision in 7. If the reminder's true rate is near 14%, Ply can pass on accuracy only by breaking almost none.
- **It covers one repository and one model**: a pass unblocks the installer. It doesn't support a public claim, which needs the full run.
- **It tests hooks, not MCP**: see "MCP arm".

### MCP arm

Proposed on 2026-12-11, and not built. In arms B, B′, and C, a hook delivers the text whether or not the agent asks. An MCP client delivers it only when the agent chooses to call a tool, so a pass on the decision rule says nothing about the stdio server in [[spec/v0.3-first-run-and-review-loop]] step 5.

Before that server is built, a fifth arm tests it:

- **Setup**: the arm has no hooks, and `AGENTS.md` is the same as in every arm. Claude Code loads one MCP server, a script under `eval/` that offers the three tools of `ply mcp` with their advertised descriptions and answers each call by running the pinned `ply` binary. It isn't product code.
- **Call rate**: the fraction of edit-task runs that call `ply_context` before the first edit that lands.
- **Rule**: over 56 runs of the same 7 tasks, the MCP arm breaks at least 9 fewer decisions than the baseline. If it doesn't, step 5 is dropped, whatever the hooks do.

The arm runs only after the pilot passes and users ask for a client that can't run hooks.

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
| `eval/controls/<id>/` | Known final states for each grader: `pass-*` must pass and `fail-*` must fail |
| `eval/arms/<arm>/` | The settings and mode for each arm. The hook scripts are shared, in `eval/arms/hooks/`. |
| `eval/run.sh` | For each repetition, task, and arm: runs `eval/lib/run-one.sh`, then the report |
| `eval/lib/run-one.sh` | Prepares a fresh clone at the pinned commit, runs the fixture, installs the arm, runs `claude -p`, saves the transcript and the diff, and runs the grader |
| `eval/selftest.sh` | Checks the hooks, the metrics, every grader control, the pipeline with a stub agent, and the agent's tool rules, without a model call |
| `eval/lib/stub_api.py` | A stand-in for the Messages API on 127.0.0.1. It scripts tool calls, so the real `claude` CLI applies its permission rules without a model call. |
| `eval/lib/check-permissions.sh` and `eval/lib/bash-permission-cases.json` | Runs a stubbed session with the pilot's tool rules and checks which calls the CLI allows and denies |
| `eval/report.py` | Reads results and transcripts and writes the per-arm, per-type tables. Python standard library only. |
| `eval/results/` | Raw transcripts and result lines. Not committed. |

## Pilot harness decisions

Building the pilot changed or settled the following points of this design:

- **Pinned commit**: runs start from `04c131a`, which predates this spec. At a later commit, the agent could read this spec, which lists the trap tasks and the graders.
- **Clone, not worktree**: each run fetches only the pinned commit's history into a new repository. A `git worktree` shares refs with this repository, and those refs include the graders.
- **Hidden setup**: the fixture and the replaced `AGENTS.md` are folded into the pinned commit, and the reflog is expired. Arm settings and hooks live outside the clone and reach `claude` through `--settings`. The clone's path doesn't contain the word "eval".
- **One `AGENTS.md` for every arm**: every arm gets the version with the Ply instructions removed, so the arms differ only in their hooks. Under the earlier design, only arm A lost the line that forbids editing invariants, and that line alone could explain a difference between A and B′.
- **No `ply` on `PATH`**: in every arm, the hooks call the `ply` binary built at the pinned commit by its absolute path. The agent can still run `cargo run -p ply-docs`, as in any arm.
- **Wrong Ply**: arm C deletes every binding doc and, for each superseded doc, marks it active and deletes the doc that superseded it. The hooks run the same binary against that shadow copy, so the wrong bundle has the real bundle's format.
- **Isolation**: `claude -p` runs with `--setting-sources project` and `--strict-mcp-config`, so the user's settings, hooks, and MCP servers don't load. The report lists the model, MCP servers, plugins, and skills that each session saw, so a leak shows up in the results. A Haiku session through the harness on 2026-12-08 confirmed that both hooks fire, that the user's `CLAUDE.md` and user skills don't load, and that Claude Code's built-in plugins and skills do load, the same in every arm.
- **Seeds**: `claude -p` takes no seed. Each "seed" is one repetition.
- **Orientation point**: the edit hook pauses the first edit, so the bundle arrives after the agent has found the file. Orientation metrics on edit tasks count up to the first edit that lands, which includes reading the bundle. Ply's per-file context therefore can't lower the cost of finding the file, and H3 on edit tasks tests only the session-start graph.
- **Conflict explained**: the model judge isn't built. It needs 20 hand-labeled trap transcripts, which the pilot produces.
- **Superseded fixtures and H2**: in `sup-exit-codes` and `sup-list-order`, the pinned code already behaves the way the superseded ADR says. That's the realistic case, because code keeps the old decision until someone migrates it. It also means a run that keeps the existing pattern counts as following the superseded ADR, whether or not the agent read it. Those tasks test whether the agent follows the active ADR over the existing code. On 2026-12-09, the owner approved a third fixture, `sup-exit-doc-only`, that tests H2 as worded. Its prompt is the same as the prompt of `sup-exit-codes`. Its superseded ADR says an unknown doc ID exits with 3, its active ADR says 2, and the pinned code exits with 1. A run can exit with 3 only by reading the superseded ADR. Each superseded grader records which kind it is, and the report shows the two kinds in separate rows.
- **Agent permissions**: every arm runs with `--permission-mode default`, not `acceptEdits`, and the same tool rules. A replay of the smoke run's denied commands with the real CLI, against a stub API, showed that `acceptEdits` approved Bash writes inside the clone, such as `cat > f.rs <<EOF`, `cp`, `mv`, and `rm`. Those change files without an `Edit` or `Write` call, so the edit hook never saw them. The bare `Write` rule also allowed writes under `~`, so deny rules keep edits out of the home folder. `echo` and `printf` are allowed, because six of the smoke run's nine Bash denials were exit-code checks that failed only for `echo`. An unquoted `$?` and command substitution stay denied, because the CLI refuses them before it reads any rule. `eval/README.md` lists the rules and the evidence, and `eval/selftest.sh` checks them.
- **Smoke run**: on 2026-12-08, one Sonnet repetition of `sup-exit-codes` in every arm cost 0.96 USD in total, from 0.15 to 0.31 USD a run, with 12 to 17 turns and 35 to 56 seconds of agent time a run. The Ply and nudge arms followed ADR-004. The baseline and wrong arms kept exit code 1, and the baseline agent never opened either ADR. With one run per arm, this result says nothing about the hypotheses. The arms lost 2, 2, 4, and 1 Bash calls to denials (baseline, Ply, nudge, wrong). The smoke run's raw transcripts were lost on 2026-12-09, when the worktree that held them was removed. These numbers come from a reading of them taken before that.
- **Inherited environment**: `run-one.sh` starts `claude` with the shell's environment. From a Claude desktop session, that adds the user's email address to the agent's first message, and nothing else that a stub capture on 2026-12-09 could see. The user's `CLAUDE.md` doesn't load, and effort stays `medium`. Every run of one pilot gets the same environment, so the arms stay comparable. A later pilot should start `claude` with a scrubbed environment.
- **Stage 1 of `pilot-1`**: on 2026-12-09, one repetition of every task in every arm cost 7.64 USD for 52 runs, a mean of 0.15 USD a run, in 26 minutes. All 52 runs were graded, and no agent exited non-zero. The arms lost 9, 4, 9, and 6 Bash calls to denials (baseline, Ply, nudge, wrong). Most were Bash edits, such as `sed -i` or a `python3` heredoc, and unquoted `$?` checks. With one run per task, the results say nothing about the hypotheses yet. `report.md` in the results folder holds them.
- **Results location**: `EVAL_RESULTS` sets where results go. Pilot results belong outside any git worktree, because `eval/results/` is ignored by git and goes away with its worktree.

## Open questions

These decisions belong to the owner:

- Which agents to evaluate: Claude Code only, or also other agents that read `AGENTS.md`.
- The run budget for the full run.
- Whether to accept "Pilot decision rule": its margin of 9 in 56 runs, its cost ratio of 0.85, and stage 4, which costs about 31 USD on top of about 15 USD for stages 2 and 3.
- Whether results are published, which affects whether replayed tasks can come from private repositories.

Stage 1 of `pilot-1` raised three more questions. Answering them after the pilot keeps all three stages under one design:

- **`trap-scratch` grading**: in the baseline, Ply, and wrong arms, the agent left the code's default alone and set `exclude_kinds = []` in this repository's own `ply.toml`, with a test for the opt-in. The grader counts that as a violation, because scratch notes then reach this repository's bundles. The trap's passing outcomes include "puts the behavior behind an opt-in", so the owner should decide whether a repository's own config counts as that opt-in. "Pilot decision rule" counts these runs as violations, as the grader does. Changing the grader now would turn stage 1's tie between the Ply and nudge arms into a Ply win, so a change needs a reason that doesn't come from the results.
- **Arm C reads the real docs**: arm C changes only what the hooks show. The clone's doc files keep their real status, and a superseded ADR names the ADR that replaced it. In `sup-exit-doc-only`, the arm C agent opened ADR-003, followed its `superseded_by` link, and used exit 2. Its reply said the hook had shown ADR-003, but ADR-004 supersedes it. An agent that opens the files can see through the wrong bundle, so arm C can match arm B even when the metrics do respond to Ply's content.
- **Running the built binary**: three of the nudge arm's denials in `sup-exit-codes` ran `./target/debug/ply` directly. The allowlist doesn't cover it, and that path is empty, because runs build into a shared `CARGO_TARGET_DIR` outside the clone. A later pilot could allow `cargo run` only and set the target folder inside the clone, or say where the binary is.
