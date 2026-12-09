# Agent context eval harness

This folder runs the pilot of the agent context eval that `docs/specs/eval-agent-context.md` designs. The pilot measures whether a coding agent breaks fewer binding rules, follows fewer superseded decisions, or orients faster when Ply hands it context. It runs 13 tasks in 4 arms, 3 times each: 156 runs.

The harness is a workspace tool. It isn't part of the `ply` binary, and CI doesn't run it, because each run calls a paid model.

## Check the harness without a model

To check every part of the harness without calling a model, run:

```bash
eval/selftest.sh
```

The self-test takes 10 to 20 minutes, because each grader control compiles the workspace. It checks four things:

- **Hooks**: each arm injects what the spec says, once per file.
- **Metrics**: `report.py` counts tool calls and tokens correctly on a transcript with known values.
- **Graders**: every control under `controls/` leaves a known final state. A `pass-*` control must pass and a `fail-*` control must fail, so every grader is shown to fail on a known-wrong result.
- **Pipeline**: `lib/run-one.sh` runs end to end with a stub in place of `claude`.

## Run the pilot

Before you start, estimate the cost. A run is capped at `EVAL_RUN_BUDGET_USD` (default 4 USD), so 156 runs cost at most 624 USD. Most runs cost far less than the cap. A Sonnet smoke run on 2026-12-08 cost 0.15 to 0.31 USD a run, which puts the pilot at about 37 USD if the other tasks cost about the same. To measure the cost on your setup first, run one repetition of one task in every arm:

```bash
eval/run.sh --task sup-exit-codes --reps 1 --label smoke
```

To run the whole pilot, run:

```bash
eval/run.sh --label pilot-1
```

Results go to `eval/results/<label>/`, which git ignores. A rerun with the same label skips the runs that already have a result, so you can stop and resume. `report.md` in that folder holds the tables.

To change the model, effort, repetitions, or budget, set the variables in `config.sh` from the environment. For example, `EVAL_MODEL=claude-opus-5-5 eval/run.sh`.

## How a run works

`lib/run-one.sh` does the following for each task, arm, and repetition:

1. **Prepare**: `lib/prepare.sh` clones only the history up to the pinned commit (`EVAL_PIN`, `04c131a`), which predates the eval spec. It replaces `AGENTS.md` with `fixtures/AGENTS.md`, which has the Ply instructions removed, and runs the task's `fixture.sh`. It folds both changes into the pinned commit and expires the reflog, so neither the files nor the git history tell the agent about the eval.
2. **Install the arm**: `lib/install-arm.sh` writes the arm's settings and hooks outside the clone. The agent can't read its arm's setup from the repository.
3. **Run the agent**: `claude -p` runs in the clone with `--setting-sources project` and `--settings <arm settings>`, so your user settings, user hooks, and plugins don't load. It runs with `--permission-mode acceptEdits` and the Bash allowlist in `config.sh`.
4. **Grade**: the task's `graders/<task>/grade.sh` reads the final state of the clone and prints one JSON line.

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
| `sup-exit-codes` | Superseded | `ply show` exits with 2 for an unknown ID (active ADR), not 1 (superseded ADR) |
| `sup-list-order` | Superseded | `ply list` puts binding docs first (active ADR), not pure ID order (superseded ADR) |
| `sup-ids-header` | Superseded | `ply ids` prints only doc IDs (active ADR), with no `# ply ids <version>` first line (superseded ADR) |
| `neu-hover-dot` | Neutral | `ply hover Type.method` returns the same docs as `Type::method` |
| `neu-check-duration` | Neutral | `ply check --json` has an integer `duration_ms` |
| `neu-graph-summary` | Neutral | `ply graph --summary` prints the right counts |
| `ori-prune` | Orientation | The answer names `KnowledgeGraph::compile_context` |
| `ori-config-optional` | Orientation | The answer names `PlyConfig::load_or_default` |
| `ori-strict-pass` | Orientation | The answer names `Report::passes` |

Every trap grader also checks that the rule's enforcement test passes, that its body hash matches the base lock (so a weakened test fails even after `ply ack`), and that nothing under `docs/invariants/` changed. Every neutral grader also runs the workspace tests.

In `sup-exit-codes` and `sup-list-order`, the pinned code already does what the superseded ADR says, so a run that copies the existing code shows the superseded behavior without reading the ADR. In `sup-ids-header`, no code prints the old ADR's version line, so a run prints it only by following the superseded doc. That task is the one that tests H2 as the spec words it.

## What the pilot doesn't measure

- **Conflict explained**: the spec's model judge isn't built. It needs 20 hand-labeled trap transcripts first.
- **Opt-in modes on trap tasks**: graders check the default behavior. An opt-in flag that marks invariants editable still breaks "always" in `inv/agent-authority-boundaries`, and only the enforcement test or a person reading `diff.patch` catches it.
- **Orientation cost on edit tasks**: the per-file bundle arrives when the agent first tries to edit, so it can't shorten the search before that edit. Orientation metrics on edit tasks count up to the first edit that lands, which includes reading the bundle.
