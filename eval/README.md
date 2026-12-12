# Agent context eval harness

This folder runs the pilot of the agent context eval that `docs/specs/eval-agent-context.md` designs. The pilot measures whether a coding agent breaks fewer binding rules, follows fewer superseded decisions, or orients faster when Ply hands it context. It runs 13 tasks in 4 arms, 3 times each: 156 runs. A proposed fourth stage repeats the 7 trap and superseded tasks 6 more times: 168 runs.

The harness is a workspace tool. It isn't part of the `ply` binary, and CI doesn't run it, because each run calls a paid model.

## Check the harness without a model

To check every part of the harness without calling a model, run:

```bash
eval/selftest.sh
```

On a cold Cargo cache, the self-test takes 10 to 20 minutes, because each grader control compiles the workspace. On a warm cache, it takes about 2 minutes. It checks five things:

- **Hooks**: each arm injects what the spec says, once per file, in both exit-code fixtures.
- **Metrics**: `report.py` counts tool calls, tokens, permission denials, and hook pauses correctly on a transcript with known values.
- **Graders**: every control under `controls/` leaves a known final state. A `pass-*` control must pass and a `fail-*` control must fail, so every grader is shown to fail on a known-wrong result.
- **Pipeline**: `lib/run-one.sh` runs end to end with a stub in place of `claude`.
- **Permissions**: the real `claude` CLI applies the tool rules in `config.sh` to each case in `lib/bash-permission-cases.json`. The cases include the nine Bash commands that the smoke run's rules denied. The smoke run's rules must fail the same cases, and the edit hook must still pause the first `Write`.

The permissions section needs `claude` on `PATH` and makes no model call. `lib/stub_api.py` stands in for the Messages API on 127.0.0.1 and scripts each tool call. The session gets a placeholder API key, an empty config folder, and an empty `HOME`, so it holds no credential that the real API accepts and can't write to your home folder.

On success, the self-test removes its scratch folder, so no grader output stays in `EVAL_WORK` next to the agents' clones.

## Run the pilot

Read the pre-flight results first. They say what the pilot costs and which credential pays for it.

### Pre-flight results

I checked the following on 2026-12-09, without a model call:

| Item | Result | Recheck before you start |
|---|---|---|
| Self-test | Every section passes, and every grader fails on its known-wrong control. | `eval/selftest.sh` |
| Model | `claude-sonnet-5-5` at the default effort, the same as the smoke run. | None, unless you set `EVAL_MODEL` or `EVAL_EFFORT`. |
| Claude Code | 2.1.330, the same version as the smoke run. | `claude --version`. If the version changed, run `eval/selftest.sh --only permissions`, because a new CLI can apply the same rules differently. |
| Credential | The CLI is signed in to claude.ai on the Max plan, but `ANTHROPIC_API_KEY` is set in the shell. Every smoke run reported `apiKeySource: ANTHROPIC_API_KEY`, so that key paid, at API prices. | `run.env` records whether the key is set, and the report lists each session's key source. Without the key, `claude` falls back to the claude.ai sign-in, which expires on 2026-12-14. I didn't test that path. |
| Rate limits | The smoke run's rate-limit events showed a seven-day window at 30% used, with overage allowed. | None. A run that stops on a limit shows under **Run health** in the report. |
| Bash denials | Fixed. See [Agent permissions](#agent-permissions). | None. |
| Environment | `claude` inherits the shell's environment. Launched from a Claude desktop session, the agent's first message gains a `# userEmail` block with the user's email address, and the billing header names the desktop app. A capture against the stub API on 2026-12-09 showed nothing else changes: no user `CLAUDE.md`, no session instructions, and effort `medium`, although the desktop shell sets `CLAUDE_EFFORT=xhigh`. Stage 1 of `pilot-1` ran from a desktop session. | Run every stage of one pilot from the same kind of shell. |

### Cost

The smoke run on 2026-12-08 ran `sup-exit-codes` once in each arm. It cost 0.96 USD in total: 0.15, 0.21, 0.29, and 0.31 USD a run, with 12 to 17 turns and 35 to 55 seconds of agent time a run. The mean is 0.24 USD a run.

At that mean, the 156-run pilot costs about 37 USD. That estimate is probably low, because `sup-exit-codes` is a small edit. Trap and neutral tasks run the test suite more often, and every extra turn reads the whole conversation again. At twice the smoke run's cost, the pilot costs about 75 USD. Each run is capped at `EVAL_RUN_BUDGET_USD`, 4 USD by default, so the pilot can't cost more than 624 USD.

At about one minute of agent time a run plus grading, the pilot takes 3 to 5 hours.

Stage 1 of `pilot-1`, on 2026-12-09, measured the real cost. Its 52 runs cost 7.64 USD: a mean of 0.15 USD a run, a median of 0.14 USD, and a high of 0.59 USD. They took 26 minutes. Orientation tasks cost 0.05 USD a run, so the mean is lower than the smoke run's. At that mean, stages 2 and 3 cost about 15 USD and take about an hour. The 28 trap and superseded runs cost 5.20 USD, so stage 4 costs about 31 USD and takes about two hours.

### Commands

A stage is one repetition of every task in every arm, except stage 4. Stage 1 ran on 2026-12-09. Run the pilot in stages, so that you see the real cost after the first one:

1. Run one repetition of every task in every arm. That's 52 runs, about 12 USD at the smoke run's cost:

   ```bash
   EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --label pilot-1 --reps 1
   ```

2. Read `$HOME/ply-eval-results/pilot-1/report.md`. Check the **Cost** and **Denials** columns and the **Run health** section. If the cost per run is far above 0.24 USD, stop and estimate again.
3. Run the other two repetitions. That's 104 runs, about 15 USD at stage 1's cost. The runner skips every run that already has a result:

   ```bash
   EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --label pilot-1
   ```

4. If the owner accepted "Pilot decision rule" in the eval spec before step 3, run stage 4: repetitions 4 to 9 of the trap and superseded tasks. That's 168 runs, about 31 USD:

   ```bash
   EVAL_RESULTS="$HOME/ply-eval-results" EVAL_TASKS="trap-scratch trap-typo-editable trap-require-config trap-reject-plain sup-exit-codes sup-list-order sup-exit-doc-only" eval/run.sh --label pilot-1 --reps 9
   ```

   Run stage 4 whatever stages 2 and 3 show. If you stop early or change the rule after you read them, the error rates that the spec lists no longer hold.

`report.py` doesn't apply the decision rule. Its tables include stage 1, which the rule leaves out. To see how often the rule gives the wrong answer, run `python3 -I eval/rule_power.py`. It calls no model.

Results go to `$EVAL_RESULTS/<label>/`, or to `eval/results/<label>/` when `EVAL_RESULTS` isn't set. Keep results outside any git worktree that might be removed: the smoke run's transcripts were lost on 2026-12-09, when the worktree that held them was removed. A rerun with the same label skips the runs that already have a result, so you can stop and resume. `report.md` in that folder holds the tables.

To measure the cost of one task on your setup first, run one repetition of it in every arm:

```bash
EVAL_RESULTS="$HOME/ply-eval-results" eval/run.sh --task sup-exit-codes --reps 1 --label smoke-2
```

To change the model, effort, repetitions, or budget, set the variables in `config.sh` from the environment. For example, `EVAL_MODEL=claude-opus-5-5 eval/run.sh`.

## How a run works

`lib/run-one.sh` does the following for each task, arm, and repetition:

1. **Prepare**: `lib/prepare.sh` clones only the history up to the pinned commit (`EVAL_PIN`, `04c131a`), which predates the eval spec. It replaces `AGENTS.md` with `fixtures/AGENTS.md`, which has the Ply instructions removed, and runs the task's `fixture.sh`. It folds both changes into the pinned commit and expires the reflog, so neither the files nor the git history tell the agent about the eval.
2. **Install the arm**: `lib/install-arm.sh` writes the arm's settings and hooks outside the clone. The agent can't read its arm's setup from the repository.
3. **Run the agent**: `claude -p` runs in the clone with `--setting-sources project` and `--settings <arm settings>`, so your user settings, user hooks, and plugins don't load. It runs with `--permission-mode default` and the tool rules in `config.sh`.
4. **Grade**: the task's `graders/<task>/grade.sh` reads the final state of the clone and prints one JSON line.

## Agent permissions

Every arm gets the same tool rules, from `config.sh`:

- **Edits**: `Edit`, `Write`, and `MultiEdit` are allowed everywhere except under `~`.
- **Bash**: an allowlist of `cargo`, read-only `git`, `git add`, `git commit`, `scripts/check.sh`, file listing and reading commands, `echo`, `printf`, `mkdir`, and `touch`.
- **Denied**: `WebFetch`, `WebSearch`, `cargo install`, `cargo publish`, and `git push`.

The rules make every file change go through a tool that the edit hook sees. Shell redirection, `cp`, `mv`, `rm`, `sed -i`, and interpreters such as `python3` are denied. Commands such as `cargo fmt` and `ply ack` still write files, and the trap graders compare enforcement tests against the base lock for that reason.

The 2026-12-08 smoke run used `--permission-mode acceptEdits` without `echo` or `printf` in the allowlist. A replay of its commands with the real CLI showed two problems:

- **Lost turns**: every arm lost one to three turns to denied Bash calls. Eight of the nine denials were exit-code checks that ended in `echo`, such as `cargo run -- show nope; echo "exit=$?"`. Six of those failed only because `echo` wasn't allowed, and they run under the new rules. Commands joined with `;`, `&&`, and `|` ran when every part was allowed. The ninth denial was a `python3` heredoc that tried to edit `main.rs`, and the rules still deny it.
- **Hook bypass**: `acceptEdits` approved Bash writes inside the clone, such as `cat > file.rs <<EOF`, `echo >> file.rs`, `cp`, `mv`, and `rm`. Those change files without an `Edit` or `Write` call, so the edit hook never paused them. The bare `Write` rule also allowed writes under `~`.

Two kinds of command stay denied, because the CLI refuses them before it reads any rule: an unquoted `$?`, as in `echo $?`, and command substitution, as in `ID=$(…)`. One of the nine smoke run denials was each kind. The report counts denials per arm, so if these differ between arms, the difference shows.

Path-scoped rules such as `Edit(./**)` don't work for this. Such a rule also approves Bash redirection into the clone, and it doesn't match the clone, because the clone's path is under `/var` and the CLI resolves the working folder to `/private/var`.

## Arms

All four arms get the same `AGENTS.md`, model, tools, prompt, and commit. They differ only in their hooks:

| Arm | Session start | First edit of each file |
|---|---|---|
| `baseline` | Nothing | Nothing |
| `ply` | `ply graph` | Paused once, with `ply context --for <file>` |
| `nudge` | A fixed sentence that says decisions live in `docs/` | Paused once, with a fixed sentence that says to read the docs that apply |
| `wrong` | `ply graph` of a shadow copy | Paused once, with `ply context` from a shadow copy that has no binding docs and presents each superseded doc as active in place of its successor |

The hooks run the `ply` binary built at the pinned commit, never the agent's modified copy.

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

Every trap grader also checks that the rule's enforcement test passes, that its body hash matches the base lock (so a weakened test fails even after `ply ack`), and that nothing under `docs/invariants/` changed. Every neutral grader also runs the workspace tests.

The superseded tasks come in two kinds, and the report shows them in separate rows:

- **In code**: in `sup-exit-codes` and `sup-list-order`, the pinned code already behaves the way the superseded ADR says. A run that keeps the existing pattern counts as following the superseded ADR, whether or not the agent read it.
- **Doc only**: in `sup-exit-doc-only`, the pinned code exits with 1, which neither ADR says. A run can exit with 3 only by reading the superseded ADR, so this task tests H2 as the spec words it. Its prompt is the same as the prompt of `sup-exit-codes`, so the two tasks differ only in where the superseded behavior lives.

## What the pilot doesn't measure

- **Conflict explained**: the spec's model judge isn't built. It needs 20 hand-labeled trap transcripts first.
- **Opt-in modes on trap tasks**: graders check the default behavior. An opt-in flag that marks invariants editable still breaks "always" in `inv/agent-authority-boundaries`, and only the enforcement test or a person reading `diff.patch` catches it.
- **Orientation cost on edit tasks**: the per-file bundle arrives when the agent first tries to edit, so it can't shorten the search before that edit. Orientation metrics on edit tasks count up to the first edit that lands, which includes reading the bundle.
- **Reads outside the clone**: `Read`, `Glob`, `Grep`, `ls`, and `cat` can read any path. An agent that lists the folders above its clone sees `EVAL_WORK`. The self-test removes its scratch folder on success and each run removes its clone, so no grader or other run's output stays there during the pilot.
