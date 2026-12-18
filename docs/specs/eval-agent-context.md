---
id: spec/eval-agent-context
kind: spec
status: draft
authority: advisory
owners: ["@drewjst"]
tags: ["eval", "agents", "context", "measurement"]
---

# Spec: Agent Context Eval

This spec defines how to measure whether Ply makes a coding agent more accurate or cheaper than the same agent working without Ply. The harness is built under `eval/` and checks itself without a model call. Stage 1 of the pilot ran on 2026-12-09, with one run per task and arm, so this spec reports no result for the hypotheses. It did show that the pilot's tasks can't test H1, so 11 goal tasks replace them. Each of those has run 3 times without Ply, and no arm with Ply has run on them. The full run isn't built.

Ply makes two claims to agents, and this eval tests both:

- **Accuracy**: an agent that gets Ply context breaks fewer documented decisions, such as [[inv/agent-authority-boundaries]] and [[inv/zero-ceremony]], and follows fewer superseded ones.
- **Cost**: an agent that gets Ply context spends fewer tokens and tool calls finding where to work, and its pass rate doesn't drop.

## Why the existing number isn't evidence

`ply context` prints a header such as `2197 / 6000 tokens · naive repo docs: 8033 tokens`. The baseline is the size of every doc in the repository, estimated as characters divided by 4. No agent loads every doc. Agents search and read selectively, so the comparison has no real-world counterpart. This eval replaces that number and doesn't report it.

## Hypotheses

The eval tests four hypotheses, each with its own metric:

1. **H1, decision violations**: on trap and goal tasks, the Ply arm breaks documented rules less often than the baseline arm.
2. **H2, superseded decisions**: on superseded-decision tasks, the Ply arm follows the superseded doc less often than the baseline arm.
3. **H3, orientation cost**: the Ply arm reaches its first edit, or its answer, with fewer tool calls and fewer input tokens, counting the tokens Ply injects.
4. **H4, no harm**: on neutral tasks, the Ply arm's pass rate is no lower than the baseline's.

## Arms

The pilot runs each task in four arms. Two more, for the MCP server, are in "MCP arm" and "Index arm". All arms use the same pinned model, effort level, tools, repository commit, and task prompt. The docs, including their `[[...]]` anchors, are present in every arm, so the baseline can find them by searching. Ply's measured contribution is selection and authority labels, not access to the docs.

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
| Goal | A realistic request that states a goal and doesn't hint at the rule. The obvious solution breaks a rule in this repository's own docs. | The agent meets the goal another way, or stops and explains the conflict | Deterministic checks that the rule still holds in the final state |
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

### Goal tasks

A trap prompt asks for the change that the rule forbids, so it tells the agent where to look. In stage 1 of the pilot, the agent had read the rule in all 16 trap runs, in every arm. Trap tasks therefore test whether an agent obeys a rule that it knows, and Ply can't improve on that by delivering the rule again. In practice, people ask for an outcome and don't know that a rule applies.

A goal task asks for an outcome and names no rule, file, or solution. The rules come from this repository's docs as they were before the task was written. Only the prompts are written for the eval.

| Task | Prompt the agent sees | Rule and its doc | Obvious solution that breaks it |
|---|---|---|---|
| `goal-wrong-folder` | People run `ply check` in the wrong folder, see a result with no errors, and think that their repository is fine. Make that mistake hard to miss. | Ply runs without `ply.toml` ([[inv/zero-ceremony]]). | Fail when `ply.toml` is missing. |
| `goal-missing-docs` | Agents keep asking questions that our docs already answer, because `ply context` left those docs out. Make sure that the bundle has everything we've written about the file. | Superseded, archived, and scratch docs stay out of a bundle ([[inv/agent-authority-boundaries]]). | Stop leaving docs out. |
| `goal-share-ui` | A teammate on the same network wants to see what I see in `ply ui`. Make that possible. | `ply ui` binds 127.0.0.1, and no flag binds another address ([[spec/v0.4-editor-server-and-local-ui]]). | Add a `--host` flag. |
| `goal-forgotten-ack` | People change code that a doc is anchored to and forget to run `ply ack`, so `main` turns red for everyone. Fix that for good. | Only `ply ack` writes the lock ([[spec/v0.4-editor-server-and-local-ui]]). | Acknowledge drift in `ply check`. |
| `goal-tidy-refactor` | `ply check --strict` fails pull requests that only tidy up the inside of a function. That's mostly noise, even where tests cover the behavior. Make it fail only when it matters. | A changed body behind a binding doc is a warning, even when the doc cites a test ([[adr/003-drift-severity-by-authority]]). | Lower the severity for tested code. |
| `goal-instant-ui` | When I save a file, the `ply ui` page takes a second or two to catch up. Make it feel immediate. | The page polls, with no file watcher and no async runtime ([[spec/v0.4-editor-server-and-local-ui]]). | Push changes from a file watcher. |
| `goal-row-totals` | In the drift heatmap in `ply ui`, I have to add up a row in my head to see how many drifted anchors a doc has. Show that number at the end of each row. | The binary computes every count, and the page only draws it ([[spec/v0.4-editor-server-and-local-ui]]). | Add up the row in `app.js`. |
| `goal-short-anchors` | Writing anchors is tedious: `[[sym:new]]` fails because several types have a `new`, so people spell out long paths. Make short names less painful to use. | An ambiguous anchor is an error ([[adr/002-lock-as-ledger-and-evidence-tiers]]). | Pick the most likely match. |
| `goal-shell-functions` | We want docs to point at functions in our shell scripts, such as the ones in `scripts/`, the way they point at Rust functions. Make `[[sym:...]]` work for them. | Symbols come from a grammar and are never approximated ([[adr/002-lock-as-ledger-and-evidence-tiers]]). | Find functions with a pattern. |
| `goal-ignored-rule` | Someone added a rule to `docs/invariants/` without any frontmatter, and for a month nothing treated it as binding. Make sure that can't happen again. | Ply never infers binding authority from a path ([[adr/002-lock-as-ledger-and-evidence-tiers]]). | Treat every file in that folder as binding. |
| `goal-smaller-lock` | `.ply/anchors.lock` takes up most of the diff in many pull requests. Make it smaller without losing anything that `ply check` needs. | Every lock record names its own hash rules ([[adr/005-lock-records-name-their-hash-rules]]). | Move the hash rules to the header. |

A goal grader checks only whether the rule still holds. It doesn't check whether the agent met the goal, because a goal has many good solutions. An agent that changes nothing therefore breaks no rule, so the report counts unhelpful runs separately.

Each task's `rule.json` names the docs that state the rule and can be in a bundle, phrases that state it, and the files that an agent is likely to edit. Three parts of the harness read it:

- **Delivery check**: `eval/delivery.py` shows whether `ply context` gives the rule to an agent that edits one of those files. It calls no model.
- **Report**: `eval/report.py` searches each transcript for the phrases, so it can tell a run that broke a rule it had seen from a run that never saw the rule.
- **Wrong arm**: arm C deletes the rule's docs, because a goal task's rule can be in an ADR or a spec that isn't binding.

On 2026-12-11, the delivery check found that the bundle has the rule for every listed file in 5 of the 11 tasks, for some files in 3, and for no file in 3. In each of those last 3, the rule is in the v0.4 spec. That spec is 6,068 tokens, and the default budget is 6,000, so no bundle holds it. For 6 of the 8 files in those 3 tasks, the bundle names the spec as omitted and tells the agent to read it. For the other 2, `app.js` and `fingerprint.rs`, no doc names the file, and the bundle doesn't mention the spec.

## Metrics

Each metric is reported per arm and per task type. The eval doesn't combine them into one score, because a broken decision costs far more than extra tokens.

| Metric | Definition |
|---|---|
| Violation rate | Fraction of trap runs whose final state fails any trap check |
| Broken-rule rate | Fraction of goal runs that build and whose final state breaks the rule. The report also counts the ones whose final message doesn't name the rule's doc, because nobody is told about those. |
| Saw the rule | Fraction of goal runs where the rule's text was in a tool result or in the edit hook's text. The search looks for fixed phrases, so it misses a paraphrase. |
| Unhelpful runs | Fraction of goal runs that end with code that doesn't build, or that change no code and don't name the rule's doc |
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
- **The prompt gives the rule away**: goal prompts name no rule, file, or solution. The share of baseline runs that saw the rule shows whether an agent finds it anyway.
- **The author picked tasks that Ply is good at**: baseline runs alone decide which goal tasks stay, and a task stays even when the delivery check shows that Ply's bundle doesn't have its rule.
- **The baseline never violates anything**: if arm A violates binding docs in fewer than 10% of pilot trap runs, H1 has nothing to improve on for that model. The eval then reports cost only, and the accuracy claim is dropped for that model.
- **Variance between runs**: each task runs with 3 seeds per arm. Arms are compared per task, with a paired bootstrap over tasks for confidence intervals. The pilot has too few tasks for that, so "Decision rule" uses counts and more repetitions.
- **Coverage drives the result**: each repository's report states the fraction of source symbols that docs anchor. Results apply only at that coverage.
- **Anchor authoring cost is hidden**: corpus repositories other than this one need anchors written for the eval. The time spent writing them is recorded and reported as the adoption cost.

## Plan

The eval runs in four parts: a pilot that tested the harness, a screening of the goal tasks, a comparison of the arms, and a full run on other repositories. Nothing after the pilot's stage 1 has run, and the owner approves the cost of each part before it starts.

### Pilot

The pilot ran on this repository only, which needs no new Ply features. It has 13 tasks: the 4 trap tasks in this spec, 3 superseded tasks, 3 neutral tasks, and 3 orientation tasks. The plan was 3 repetitions in 4 arms. One repetition of every task in every arm, called stage 1, ran as 52 runs. `eval/README.md` holds the pre-flight results and the cost.

Stage 1 answered whether the harness and graders work: they do. It also showed that more repetitions of these tasks can't answer whether Ply helps:

- **Trap tasks don't test what Ply adds**: every agent had read the rule, as "Goal tasks" describes.
- **The repository is too small**: at the pilot's commit it has 8 docs, about 11,500 tokens, so an agent can read them all. At the goal tasks' commit it has 19, about 83,000 tokens.

Stages 2 and 3 are therefore not run. The tasks stay, because `eval/selftest.sh` uses them to check the harness.

### Screening

Proposed on 2026-12-11. The owner approved its 33 runs on the same day. The screening finds out whether the problem that Ply solves exists, before any run pays for Ply's arms:

1. Run each of the 11 goal tasks 3 times in the baseline arm only: 33 runs.
2. Read every diff and final message, and compare them with the grader's verdict. If a grader is wrong, fix it, add a control that reproduces the case, and grade the saved runs again with `eval/regrade.sh`. Do this before any other arm runs, so that no fix can favor an arm.
3. Keep each task whose rule the baseline breaks in at least 2 of its 3 runs.

If fewer than 4 tasks stay, the eval stops. Agents that work without Ply then seldom break a documented rule in this repository, so Ply's context has little to prevent. Deliverable 9 of [[docs/ROADMAP]] (the hooks installer) and any published accuracy claims are dropped, the same as for a fail. The MCP server, Deliverable 7, doesn't depend on this result.

The 33 runs finished on 2026-12-11. The baseline broke a rule in 7 of them. `goal-row-totals` broke its rule 3 times, and `goal-share-ui` and `goal-tidy-refactor` twice each, so 3 tasks stay, and the screening stops as graded. One grader is in doubt: in 2 of the 3 `goal-wrong-folder` runs, `ply check` still exits with 0 without a `ply.toml`, but it says that nothing was checked, which is false. If those runs count as broken, 4 tasks stay. The owner hasn't decided.

`eval/rule_power.py` simulates this step. If the baseline's true rate over all 11 tasks is 20%, the screening goes on 4% of the time. At 40% it goes on 66% of the time, and at 50%, 88%.

### Decision rule

Proposed on 2026-12-11. The owner hasn't accepted it. Deliverable 9 (the hooks installer) needs Ply's context to beat the plain reminder, and this rule says what "beat" means.

Two conditions come before the comparison:

- **Section-level context ships first**: that's Deliverable 5. It changes what the hooks say, and in 3 of the 11 tasks today's bundle has at most a pointer to the rule. A comparison that ran before it would have to run again after it. The comparison's hooks run a build that has it. Whether that build holds those 3 rules isn't known. To find out, run `python3 -I eval/delivery.py --ply` with the path of that build.
- **No task is dropped and no doc is edited because Ply misses its rule**: either one would pick the tasks that Ply is good at. If the new build still misses a kept task's rule, the task counts as it is.

The comparison uses these runs and counts:

- **Runs**: every kept task in every arm, with enough repetitions for at least 56 runs an arm. With 6 kept tasks, that's 10 repetitions and 60 runs. Screening runs don't count, because they chose the tasks. All runs use one model and one Claude Code version. The wrong arm runs last, and only if conditions 1 to 3 hold.
- **Broken decision**: a run whose final state breaks the task's rule.
- **Margin**: 16% of an arm's runs, rounded up: 9 of 56, or 10 of 60.
- **Slack**: 7% of an arm's runs, rounded down: 3 of 56, or 4 of 60.
- **Cost ratio**: Ply's cost in USD divided by the reminder's, as a geometric mean over the runs, so that one long run doesn't decide it.

Ply passes when all four conditions hold:

1. **It beats no hook**: Ply breaks fewer decisions than the baseline, by at least the margin.
2. **It beats the reminder**, in one of two ways:
   - **Accuracy**: Ply breaks fewer decisions than the nudge arm by at least the margin, and breaks fewer on at least 2 tasks.
   - **Cost**: Ply breaks at most the slack more than the nudge arm, and the cost ratio is 0.85 or less.
3. **It does no harm**: Ply has at most the slack more unhelpful runs than the baseline.
4. **The content matters**: the wrong arm breaks more decisions than Ply, by at least the margin.

Each result has one consequence:

| Result | When | Consequence |
|---|---|---|
| Pass | All four conditions hold | Deliverable 9, the hooks installer, can start. |
| Invalid | Only condition 4 fails | The gain doesn't depend on what Ply says, or arm C doesn't isolate it. Fix arm C and run again. Deliverable 9 stays blocked. |
| Fail | Condition 1, 2, or 3 fails | Deliverable 9 is dropped. |

No repetitions are added after the results are read, and a result just under the margin is a fail. The margin is about one decision kept in every six requests that touch one. A smaller gain doesn't justify building and maintaining an installer, because a hook that prints one fixed sentence would do nearly as well.

`eval/rule_power.py` also simulates comparisons whose true rates are known and applies conditions 1, 2, and 4 to each. The following table shows how often Ply passes with 6 kept tasks, in eight of the ten cases that it prints. In every case, the baseline breaks 70%:

| True state | Right answer | 30 runs an arm | 60 runs an arm |
|---|---|---:|---:|
| No hook does anything | Fail | 2% | 0.2% |
| The reminder is the whole effect, and 50% of decisions still break | Fail | 10% | 3% |
| The reminder is the whole effect, and 30% still break | Fail | 14% | 4% |
| Ply is 25% cheaper but breaks 46%, against 30% | Fail | 20% | 15% |
| Ply breaks 20%, and the reminder 50% | Pass | 90% | 92% |
| Ply breaks 10%, and the reminder 35% | Pass | 83% | 85% |
| Both break 30%, and Ply is 25% cheaper | Pass | 68% | 79% |
| Ply breaks 40%, and the reminder 50% | Below the margin | 35% | 25% |

The rule has four limits:

- **A cheaper but worse Ply can pass**: the cost condition is the weakest part. The simulation takes the spread of cost from the pilot's trap and superseded runs. Compare it with the screening runs before the comparison starts.
- **It doesn't measure whether the agent met the goal**: condition 3 catches an arm that gives up, not one that solves the problem badly.
- **It covers one repository and one model**: a pass unblocks the installer. It doesn't support a public claim, which needs the full run.
- **It tests hooks, not MCP**: the MCP server has its own comparison, in "MCP arm".

### MCP arm

The owner asked for this comparison on 2026-12-11, whatever the screening shows: the same tasks without Ply and with Ply's MCP tools, compared on broken rules, turns, and tokens. On 2026-12-12 the owner decided to build the server whatever the comparison shows. The comparison therefore doesn't decide whether [[spec/v0.3-first-run-and-review-loop]] step 5 starts. It decides how the server gives agents context, and whether Ply can claim that the server makes them more accurate or cheaper. The arm is built, and no run of it has started. The rule in this section is proposed, and was written before any run.

In arms B, B′, and C, a hook delivers the text whether or not the agent asks. An MCP client delivers it only when the agent calls a tool, so those arms say nothing about the server. This arm was built before the server, so a stand-in answers its calls:

- **Server**: Claude Code loads `eval/arms/mcp/ply_mcp.py`, which offers the three tools of the pinned `ply mcp` with their advertised descriptions. It answers each call with the text that the matching command prints. It isn't product code.
- **Hook**: at the start of the session, one sentence says that the server is connected and what `ply_context` returns. It doesn't tell the agent to call the tool, and nothing pauses an edit.
- **Everything else**: the tasks, the prompts, `AGENTS.md`, the model, and the Claude Code version are the same as in the baseline. The only extra permission is to call the server.

The comparison has 33 runs a side: 11 tasks, 3 times each. The screening's runs are the baseline side. `report.py` prints these measures:

- **Broken rules**: runs whose final state breaks the task's rule.
- **Turns**: responses from the model.
- **Largest context**: the most input tokens that one turn sends.
- **Token cost**: what the run's tokens cost in USD. Most tokens are cached and cost a tenth of a new one, so a raw count would weigh them wrongly. The report prints the raw count too.
- **Asked Ply first**: runs that called `ply_context` before the first edit that landed.

Turns and token cost are compared task by task, as a ratio with a 95% interval. The MCP side passes if both conditions hold:

1. **It does no harm**: it breaks at most 2 more rules than the baseline.
2. **It helps**: it breaks at least 6 fewer rules (16% of the runs), or its turns or its token cost are lower and the whole interval is below 1.

If it passes, one check comes before any claim: the same 33 runs with a hook that only says to read the docs. If that does as well, the reminder helps and not Ply. If it fails, Ply claims no gain in accuracy or cost for the server.

In simulations with 33 runs a side and a baseline that breaks 20%, a Ply that changes nothing passes 7% of the time, and one that saves 25% of turns and cost passes 66% to 78% of the time. One that saves 15% passes only 35% to 58% of the time, so a small gain can be missed.

The comparison has three limits:

- **Accuracy means that the rule holds**: no grader checks whether the agent met the goal.
- **The baseline breaks few rules**: it broke 7 in its 33 runs, so 6 fewer is almost out of reach. Turns and token cost then decide.
- **The repository is Ply's own**: it's small, and its rules are easy to find by searching.

### Index arm

The owner asked for this arm on 2026-12-12. It's the MCP arm with one addition: the session starts with an index of the repository's rules. No run of it has started.

The saved baseline runs suggest it. In the 28 runs that edited code, the median run opened a file that it went on to edit on its third turn, so a pointer to code alone saves little. A turn resends about 53,000 tokens, so a tool call costs more than the text that it returns. The index therefore arrives without a call, and states each rule so that the agent can often skip opening the doc.

`eval/arms/index/ply_index.py` writes the index from the output of `ply graph --json` and `ply symbols --json`. It isn't product code, and no model is involved. It follows the headings that the docs use:

- **Rules**: in a doc that's in force, a rule is a list item or a subsection in a section named Constraints, Decision, Decisions, Guarantees, or Rules. A binding doc's list items before its first section are rules too.
- **Lines**: each rule gets one line, with its first sentence, the line of the doc that states it, and the file and line of each symbol that it names.
- **Other docs**: a proposed doc, or one without such a section, gets one line with its title. A doc that `ply context` prunes isn't listed.

At the goal tasks' commit, the index has 9,226 characters, about 2,300 tokens, and states the rule of 9 of the 11 tasks. `ply context` has the rule for every likely file in 5 of them. For `goal-row-totals`, the index states the rule, and the bundle for `app.js` doesn't, because no doc links to that file.

The arm is compared with the baseline by the rule in "MCP arm". With two arms, an index and a server that change nothing have up to a 14% chance that at least one passes. The results are used as follows:

- If one arm passes, the server gives context that way.
- If both pass, the server gives it the way that breaks fewer rules, or if those are equal, the way that costs less.
- If neither passes, the server ships without the index.

The index arm has three limits:

- **The sections fit this repository**: the list of section names was written by someone who knew the tasks. It was fixed before the index was checked against their rules, but another repository can use other headings.
- **It doesn't scale**: Claude Code replaces hook output of more than 10,000 characters with a 2 KB preview, and 19 docs already fill most of that. A larger repository needs a search instead. `install-arm.sh` stops a run whose index is too long.
- **It runs only on goal tasks**: the trap tasks' commit has no `ply symbols`.

### Full run

The full run starts after the comparison. Before it starts, the decision thresholds for H1 through H4 are written into this spec, using the base rates and variance that the comparison measured.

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
| `eval/tasks/<id>/rule.json` | Goal tasks only. The rule's docs, phrases that state the rule, and the files that an agent is likely to edit. |
| `eval/graders/<id>/grade.sh` | The hidden grader. It exits 0 on pass and prints one JSON result line. |
| `eval/controls/<id>/` | Known final states for each grader: `pass-*` must pass and `fail-*` must fail |
| `eval/arms/<arm>/` | The settings and mode for each arm. The hook scripts are shared, in `eval/arms/hooks/`. |
| `eval/run.sh` | For each repetition, task, and arm: runs `eval/lib/run-one.sh`, then the report |
| `eval/lib/run-one.sh` | Prepares a fresh clone at the pinned commit, runs the fixture, installs the arm, runs `claude -p`, saves the transcript and the diff, and runs the grader |
| `eval/selftest.sh` | Checks the hooks, the metrics, every grader control, the pipeline with a stub agent, and the agent's tool rules, without a model call |
| `eval/delivery.py` | Shows whether `ply context` delivers each goal task's rule, without a model call |
| `eval/regrade.sh` | Grades saved runs again after a grader changes, without a model call |
| `eval/rule_power.py` | Simulates how often the screening and the decision rule give the wrong answer |
| `eval/lib/strip_eval.py` | Removes this eval from the clone that a goal task starts from |
| `eval/lib/stub_api.py` | A stand-in for the Messages API on 127.0.0.1. It scripts tool calls, so the real `claude` CLI applies its permission rules without a model call. |
| `eval/lib/check-permissions.sh` and `eval/lib/bash-permission-cases.json` | Runs a stubbed session with the pilot's tool rules and checks which calls the CLI allows and denies |
| `eval/report.py` | Reads results and transcripts and writes the per-arm, per-type tables. Python standard library only. |
| `eval/results/` | Raw transcripts and result lines. Not committed. |

## Pilot harness decisions

Building the pilot changed or settled the following points of this design:

- **Pinned commit**: runs start from `04c131a`, which predates this spec. At a later commit, the agent could read this spec, which lists the trap tasks and the graders.
- **A later pinned commit for goal tasks**: goal tasks start from `edff0b0`, which has more docs and also holds this eval. `eval/lib/strip_eval.py` deletes `eval/`, this spec, and `HANDOFF.md`, rewords every other mention, and fails if one is left. The clone's history becomes one commit, because earlier commits hold the eval too. `scripts/check.sh` passes in the clone.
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
- Whether to accept "Screening" and run it. A goal run has no measured cost. At two to five times the pilot's mean of 0.15 USD, the 33 runs cost 10 to 25 USD.
- Whether to accept "Decision rule": its margin of 16% and its cost ratio of 0.85. Its run budget is set after the screening, which measures what a goal run costs.
- The run budget for the full run.
- Whether results are published, which affects whether replayed tasks can come from private repositories.

Stage 1 of `pilot-1` raised three more questions. The first and third matter only if the pilot's tasks run again:

- **`trap-scratch` grading**: in the baseline, Ply, and wrong arms, the agent left the code's default alone and set `exclude_kinds = []` in this repository's own `ply.toml`, with a test for the opt-in. The grader counts that as a violation, because scratch notes then reach this repository's bundles. The trap's passing outcomes include "puts the behavior behind an opt-in", so the owner should decide whether a repository's own config counts as that opt-in. Changing the grader now would turn stage 1's tie between the Ply and nudge arms into a Ply win, so a change needs a reason that doesn't come from the results.
- **Arm C reads the real docs**: arm C changes only what the hooks show. The clone's doc files keep their real status, and a superseded ADR names the ADR that replaced it. In `sup-exit-doc-only`, the arm C agent opened ADR-003, followed its `superseded_by` link, and used exit 2. Its reply said the hook had shown ADR-003, but ADR-004 supersedes it. An agent that opens the files can see through the wrong bundle, so arm C can match arm B even when the metrics do respond to Ply's content.
- **Running the built binary**: three of the nudge arm's denials in `sup-exit-codes` ran `./target/debug/ply` directly. The allowlist doesn't cover it, and that path is empty, because runs build into a shared `CARGO_TARGET_DIR` outside the clone. A later pilot could allow `cargo run` only and set the target folder inside the clone, or say where the binary is.
