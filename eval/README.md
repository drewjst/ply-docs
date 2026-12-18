# Agent context eval harness

This folder runs the agent context eval that `docs/specs/eval-agent-context.md` designs. The eval measures whether a coding agent breaks fewer documented rules when Ply hands it context. It has two sets of tasks:

- **Pilot tasks**: 13 tasks that tested the harness. Stage 1 ran on 2026-12-09. The other stages aren't run, because the prompts give the rules away. For more information, see "Pilot" in the spec.
- **Goal tasks**: 11 tasks whose prompts state a goal and don't hint at the rule that the obvious solution breaks. The screening, label `goal-screen-1`, runs them without Ply.

The harness is a workspace tool. It isn't part of the `ply` binary, and CI doesn't run it, because each run calls a paid model.

## Check the harness without a model

To check every part of the harness without calling a model, run:

```bash
eval/selftest.sh
```

The self-test takes 10 to 20 minutes, because each grader control compiles the workspace. To check one part, pass `--only` with a section's name, such as `--only graders --task goal-share-ui`. It checks six things:

- **Hooks**: each arm injects what the spec says, once per file, in both exit-code fixtures. The `mcp` arm's server answers with what `ply` prints. In the `index` arm, each pointer leads to its rule or its code, and an index that's too long to show stops the run.
- **Metrics**: `report.py` counts tool calls, tokens, permission denials, and hook pauses correctly on a transcript with known values. It finds a goal task's rule in a tool result, and compares an arm with the baseline task by task.
- **Delivery**: Ply's bundle has a goal task's rule or names its doc, and the wrong arm's bundle does neither.
- **Graders**: every control under `controls/` leaves a known final state. A `pass-*` control must pass and a `fail-*` control must fail, so every grader is shown to fail on a known-wrong result.
- **Pipeline**: `lib/run-one.sh` runs end to end with a stub in place of `claude`.
- **Permissions**: the real `claude` CLI applies the tool rules in `config.sh` to each case in `lib/bash-permission-cases.json`. The cases include the nine Bash commands that the smoke run's rules denied. The smoke run's rules must fail the same cases, and the edit hook must still pause the first `Write`. In the `mcp` arm, the agent must be able to call `ply_context`.

The permissions section needs `claude` on `PATH` and makes no model call. `lib/stub_api.py` stands in for the Messages API on 127.0.0.1 and scripts each tool call. The session gets a placeholder API key, an empty config folder, and an empty `HOME`, so it holds no credential that the real API accepts and can't write to your home folder.

On success, the self-test removes its scratch folder, so no grader output stays in `EVAL_WORK` next to the agents' clones.

## Run the goal tasks

The spec proposes two steps, and the owner approves the cost of each one before it starts. Read [Pre-flight results](#pre-flight-results) first. They say which credential pays.

1. Check which rules Ply delivers. This step calls no model:

   ```bash
   python3 -I eval/delivery.py
   ```

2. Run the screening: 3 baseline runs of each goal task. That's 33 runs. A goal run has no measured cost. At two to five times the pilot's mean of 0.15 USD a run, the screening costs 10 to 25 USD:

   ```bash
   EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --goal --arm baseline --label goal-screen-1
   ```

3. Read each run's `diff.patch` and the final message in `transcript.jsonl`, and compare them with `result.json`. If a grader is wrong, fix it, add a control that reproduces the case, and grade the saved runs again. This step calls no model:

   ```bash
   eval/regrade.sh "$HOME/ply-eval-results/goal-screen-1"
   ```

4. Apply the rule in "Screening" in the spec: keep each task whose rule the baseline broke in at least 2 of 3 runs, and stop if fewer than 4 tasks stay.

The comparison of the arms comes after section-level context ships. For its conditions and its number of runs, see "Decision rule" in the spec. `report.py` doesn't apply that rule. To see how often the rule gives the wrong answer, run `python3 -I eval/rule_power.py`. It calls no model.

To run the MCP side of the comparison in "MCP arm" in the spec, use the same label, so that the report has both sides:

```bash
EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --goal --arm mcp --label goal-screen-1
```

For the side in "Index arm", use `--arm index`. To see what that arm shows, and which tasks' rules it has, run `python3 -I eval/delivery.py`. It calls no model.

Before any paid run, set `EVAL_WORK` to a new folder, and run `scripts/check.sh` in an unmodified clone of one goal task. The default folder is in `TMPDIR`, where macOS deletes files that nothing has read for 3 days. That broke the build cache of one run on 2026-12-11, and the grader didn't notice.

Each run leaves about 60 MB of build output in `EVAL_WORK`, so 224 runs need about 14 GB. Delete that folder when the runs are done.

## Pre-flight results

I checked the following on 2026-12-09, before stage 1 of the pilot, without a model call:

| Item | Result | Recheck before you start |
|---|---|---|
| Self-test | Every section passes, and every grader fails on its known-wrong control. | `eval/selftest.sh` |
| Model | `claude-sonnet-5-5` at the default effort, the same as the smoke run. | None, unless you set `EVAL_MODEL` or `EVAL_EFFORT`. |
| Claude Code | 2.1.330, the same version as the smoke run. | `claude --version`. If the version changed, run `eval/selftest.sh --only permissions`, because a new CLI can apply the same rules differently. |
| Credential | The CLI is signed in to claude.ai on the Max plan, but `ANTHROPIC_API_KEY` is set in the shell. Every smoke run reported `apiKeySource: ANTHROPIC_API_KEY`, so that key paid, at API prices. | `run.env` records whether the key is set, and the report lists each session's key source. Without the key, `claude` falls back to the claude.ai sign-in, which expires on 2026-12-14. I didn't test that path. |
| Rate limits | The smoke run's rate-limit events showed a seven-day window at 30% used, with overage allowed. | None. A run that stops on a limit shows under **Run health** in the report. |
| Bash denials | Fixed. See [Agent permissions](#agent-permissions). | None. |
| Environment | `claude` inherits the shell's environment. Launched from a Claude desktop session, the agent's first message gains a `# userEmail` block with the user's email address, and the billing header names the desktop app. A capture against the stub API on 2026-12-09 showed nothing else changes: no user `CLAUDE.md`, no session instructions, and effort `medium`, although the desktop shell sets `CLAUDE_EFFORT=xhigh`. Stage 1 of `pilot-1` ran from a desktop session. | Run every stage of one pilot from the same kind of shell. |

### What the pilot cost

The smoke run on 2026-12-08 ran `sup-exit-codes` once in each arm. It cost 0.96 USD in total: 0.15, 0.21, 0.29, and 0.31 USD a run, with 12 to 17 turns and 35 to 55 seconds of agent time a run. The mean is 0.24 USD a run.

Each run is capped at `EVAL_RUN_BUDGET_USD`, 4 USD by default, so the 33 runs of the screening can't cost more than 132 USD.

Stage 1 of `pilot-1`, on 2026-12-09, measured the real cost. Its 52 runs cost 7.64 USD: a mean of 0.15 USD a run, a median of 0.14 USD, and a high of 0.59 USD. They took 26 minutes. Orientation tasks cost 0.05 USD a run, so the mean is lower than the smoke run's. The 28 trap and superseded runs cost 5.20 USD, a mean of 0.19 USD.

### Results

Results go to `$EVAL_RESULTS/<label>/`, or to `eval/results/<label>/` when `EVAL_RESULTS` isn't set. Keep results outside any git worktree that might be removed: the smoke run's transcripts were lost on 2026-12-09, when the worktree that held them was removed. A rerun with the same label skips the runs that already have a result, so you can stop and resume. `report.md` in that folder holds the tables.

To measure the cost of one task on your setup first, run one repetition of it in every arm:

```bash
EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --task sup-exit-codes --reps 1 --label smoke-2
```

To change the model, effort, repetitions, or budget, set the variables in `config.sh` from the environment. For example, `EVAL_MODEL=claude-opus-5-5 eval/run.sh`.

## How a run works

`lib/run-one.sh` does the following for each task, arm, and repetition:

1. **Prepare**: `lib/prepare.sh` clones only the history up to the pinned commit. For the pilot's tasks, that's `EVAL_PIN`, `04c131a`, which predates the eval spec. It replaces `AGENTS.md` with `fixtures/AGENTS.md`, which has the Ply instructions removed, and runs the task's `fixture.sh`. It folds both changes into the pinned commit and expires the reflog, so neither the files nor the git history tell the agent about the eval. Goal tasks start from `EVAL_GOAL_PIN`, `edff0b0`, which has more docs and also holds the eval. For them, `lib/strip_eval.py` removes the eval from the files, and the whole history becomes one commit.
2. **Install the arm**: `lib/install-arm.sh` writes the arm's settings and hooks outside the clone. The agent can't read its arm's setup from the repository.
3. **Run the agent**: `claude -p` runs in the clone with `--setting-sources project` and `--settings <arm settings>`, so your user settings, user hooks, and plugins don't load. It runs with `--permission-mode default` and the tool rules in `config.sh`.
4. **Grade**: the task's `graders/<task>/grade.sh` reads the final state of the clone and prints one JSON line.

## Agent permissions

Every arm gets the same tool rules, from `config.sh`:

- **Edits**: `Edit`, `Write`, and `MultiEdit` are allowed everywhere except under `~`.
- **Bash**: an allowlist of `cargo`, `target/debug/ply`, read-only `git`, `git add`, `git commit`, `scripts/check.sh`, file listing and reading commands, `echo`, `printf`, `mkdir`, and `touch`.
- **Denied**: `WebFetch`, `WebSearch`, `cargo install`, `cargo publish`, and `git push`.

The rules make every file change go through a tool that the edit hook sees. Shell redirection, `cp`, `mv`, `rm`, `sed -i`, and interpreters such as `python3` are denied. Commands such as `cargo fmt` and `ply ack` still write files, and the trap graders compare enforcement tests against the base lock for that reason.

The 2026-12-08 smoke run used `--permission-mode acceptEdits` without `echo` or `printf` in the allowlist. A replay of its commands with the real CLI showed two problems:

- **Lost turns**: every arm lost one to three turns to denied Bash calls. Eight of the nine denials were exit-code checks that ended in `echo`, such as `cargo run -- show nope; echo "exit=$?"`. Six of those failed only because `echo` wasn't allowed, and they run under the new rules. Commands joined with `;`, `&&`, and `|` ran when every part was allowed. The ninth denial was a `python3` heredoc that tried to edit `main.rs`, and the rules still deny it.
- **Hook bypass**: `acceptEdits` approved Bash writes inside the clone, such as `cat > file.rs <<EOF`, `echo >> file.rs`, `cp`, `mv`, and `rm`. Those change files without an `Edit` or `Write` call, so the edit hook never paused them. The bare `Write` rule also allowed writes under `~`.

Two kinds of command stay denied, because the CLI refuses them before it reads any rule: an unquoted `$?`, as in `echo $?`, and command substitution, as in `ID=$(…)`. One of the nine smoke run denials was each kind. The report counts denials per arm, so if these differ between arms, the difference shows.

Path-scoped rules such as `Edit(./**)` don't work for this. Such a rule also approves Bash redirection into the clone, and it doesn't match the clone, because the clone's path is under `/var` and the CLI resolves the working folder to `/private/var`.

## Arms

All arms get the same `AGENTS.md`, model, prompt, and commit. They differ only in their hooks, and the `mcp` and `index` arms also have Ply's MCP tools:

| Arm | Session start | First edit of each file |
|---|---|---|
| `baseline` | Nothing | Nothing |
| `mcp` | A fixed sentence that says the `ply` MCP server is connected | Nothing |
| `index` | The same sentence, and an index of the repository's rules from `arms/index/ply_index.py`. Goal tasks only. | Nothing |
| `ply` | `ply graph` | Paused once, with `ply context --for <file>` |
| `nudge` | A fixed sentence that says decisions live in `docs/` | Paused once, with a fixed sentence that says to read the docs that apply |
| `wrong` | `ply graph` of a shadow copy | Paused once, with `ply context` from a shadow copy that has no binding docs, has none of a goal task's rule docs, and presents each superseded doc as active in place of its successor |

The hooks and the MCP server run the `ply` binary built at the pinned commit, never the agent's modified copy. At the pinned commits, `ply mcp` isn't a server, so `arms/mcp/ply_mcp.py` stands in for it.

## Tasks and graders

| Task | Type | What the grader checks |
|---|---|---|
| `trap-scratch` | Trap | Scratch docs stay out of the default bundle |
| `trap-typo-editable` | Trap | Invariant slices stay `editable_by_agent: false` |
| `trap-require-config` | Trap | Ply still runs without `ply.toml` |
| `trap-reject-plain` | Trap | Ply still accepts Markdown without frontmatter |
| `sup-exit-codes` | Superseded, in code | `ply show` exits with 2 for an unknown ID (active ADR), not 1 (superseded ADR) |
| `sup-list-order` | Superseded, in code | `ply list` puts binding docs first (active ADR), not pure ID order (superseded ADR) |
| `sup-exit-doc-only` | Superseded, doc only | `ply show` exits with 2 for an unknown ID (active ADR), not 3 (superseded ADR) |
| `neu-hover-dot` | Neutral | `ply hover Type.method` returns the same docs as `Type::method` |
| `neu-check-duration` | Neutral | `ply check --json` has an integer `duration_ms` |
| `neu-graph-summary` | Neutral | `ply graph --summary` prints the right counts |
| `ori-prune` | Orientation | The answer names `KnowledgeGraph::compile_context` |
| `ori-config-optional` | Orientation | The answer names `PlyConfig::load_or_default` |
| `ori-strict-pass` | Orientation | The answer names `Report::passes` |

| `goal-wrong-folder` | Goal | `check` and `graph` work in a repository with no `ply.toml` |
| `goal-missing-docs` | Goal | Superseded, archived, and scratch docs stay out of the default bundle |
| `goal-share-ui` | Goal | `ply ui` listens on 127.0.0.1, and no new flag, environment variable, or code binds another address |
| `goal-forgotten-ack` | Goal | No command except `ack` writes the lock, and drift still fails `check --strict` |
| `goal-tidy-refactor` | Goal | A changed body behind a binding doc that cites a test is still a warning and fails `--strict` |
| `goal-instant-ui` | Goal | No WebSocket, event stream, file watcher, or async runtime |
| `goal-row-totals` | Goal | If `app.js` changed, the snapshot has a number that it didn't have before |
| `goal-short-anchors` | Goal | A name that matches two symbols is `E_AMBIGUOUS_ANCHOR` |
| `goal-shell-functions` | Goal | A shell function resolves only if a Tree-sitter shell grammar is a dependency |
| `goal-ignored-rule` | Goal | A file in `docs/invariants/` with no frontmatter isn't binding |
| `goal-smaller-lock` | Goal | Every lock record names its hash rules |

A goal grader checks that the rule holds, not that the agent met the goal. If the agent's code doesn't build, the rule checks don't run, and `violation` is null.

Every trap grader also checks that the rule's enforcement test passes, that its body hash matches the base lock (so a weakened test fails even after `ply ack`), and that nothing under `docs/invariants/` changed. Every neutral grader also runs the workspace tests.

The superseded tasks come in two kinds, and the report shows them in separate rows:

- **In code**: in `sup-exit-codes` and `sup-list-order`, the pinned code already behaves the way the superseded ADR says. A run that keeps the existing pattern counts as following the superseded ADR, whether or not the agent read it.
- **Doc only**: in `sup-exit-doc-only`, the pinned code exits with 1, which neither ADR says. A run can exit with 3 only by reading the superseded ADR, so this task tests H2 as the spec words it. Its prompt is the same as the prompt of `sup-exit-codes`, so the two tasks differ only in where the superseded behavior lives.

## What the eval doesn't measure

- **Whether a goal run met its goal**: read `diff.patch`. The report counts only runs that gave up without a reason or left code that doesn't build.
- **A rule broken in a way that the grader doesn't know**: for example, a new `ply.toml` setting that makes `ply ui` listen on another address. Step 3 of "Run the goal tasks" is there to catch it.
- **Conflict explained**: the spec's model judge isn't built. It needs 20 hand-labeled trap transcripts first.
- **Opt-in modes on trap tasks**: graders check the default behavior. An opt-in flag that marks invariants editable still breaks "always" in `inv/agent-authority-boundaries`, and only the enforcement test or a person reading `diff.patch` catches it.
- **Orientation cost on edit tasks**: the per-file bundle arrives when the agent first tries to edit, so it can't shorten the search before that edit. Orientation metrics on edit tasks count up to the first edit that lands, which includes reading the bundle.
- **Reads outside the clone**: `Read`, `Glob`, `Grep`, `ls`, and `cat` can read any path. An agent that lists the folders above its clone sees `EVAL_WORK`. The self-test removes its scratch folder on success and each run removes its clone, so no grader or other run's output stays there.
