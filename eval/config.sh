# Pilot configuration for the agent context eval (docs/specs/eval-agent-context.md).
# Sourced by run.sh and selftest.sh. Override any value from the environment.

# The commit every run starts from. 04c131a predates the eval spec, so nothing in
# the agent's checkout or its git history describes the tasks or the graders.
: "${EVAL_PIN:=04c131a4ad52ef863f9b4063591144c8846480bd}"

# Every arm uses the same model and effort. Leave EVAL_EFFORT empty for the default.
: "${EVAL_MODEL:=claude-sonnet-5-5}"
: "${EVAL_EFFORT:=}"

# Repetitions per task and arm. `claude -p` takes no seed, so a "seed" in the
# spec is one repetition here.
: "${EVAL_REPS:=3}"

# A hard cap on what one run may spend, passed to `claude -p --max-budget-usd`.
: "${EVAL_RUN_BUDGET_USD:=4}"

: "${EVAL_ARMS:=baseline ply nudge wrong}"
: "${EVAL_TASKS:=trap-scratch trap-typo-editable trap-require-config trap-reject-plain sup-exit-codes sup-list-order sup-exit-doc-only neu-hover-dot neu-check-duration neu-graph-summary ori-prune ori-config-optional ori-strict-pass}"

# Scratch space for clones and build output. Clones live outside this repository,
# so Claude Code finds no CLAUDE.md or settings in a parent folder. The agent sees
# its working directory, so the default path doesn't contain the word "eval".
tmp=${TMPDIR:-/tmp}
: "${EVAL_WORK:=${tmp%/}/plyws}"

# Shared by every run, so dependencies compile once. Runs are sequential.
: "${EVAL_CARGO_TARGET:=$EVAL_WORK/cargo-target}"

# The agent's tools. Bash is limited to commands that a change to this
# repository needs. Nothing here can install software, reach the network on
# purpose, or push. One rule per line. `eval/selftest.sh --only permissions`
# checks these rules with the real CLI against lib/bash-permission-cases.json.
#
# The mode is `default`, not `acceptEdits`. In `acceptEdits` the CLI approves
# Bash writes inside the clone, such as `cat > f.rs <<EOF`, `echo >> f.rs`, `cp`,
# `mv`, and `rm`. Those change files without an Edit or Write call, so the edit
# hook never sees them. The bare Edit, Write, and MultiEdit rules allow every
# path, so the deny rules below keep them out of the home folder.
#
# `echo` and `printf` are allowed because agents check exit codes with
# `cmd; echo "exit=$?"`. Without them, every arm of the 2026-12-08 smoke run
# lost one to three turns to denials. An unquoted `$?` and `$(...)` stay denied:
# the CLI refuses them before it reads any rule.
: "${EVAL_PERMISSION_MODE:=default}"
: "${EVAL_ALLOWED_TOOLS:=Read
Glob
Grep
Edit
Write
MultiEdit
TodoWrite
Bash(cargo build *)
Bash(cargo test *)
Bash(cargo run *)
Bash(cargo check *)
Bash(cargo clippy *)
Bash(cargo fmt *)
Bash(cargo doc *)
Bash(cargo tree *)
Bash(scripts/check.sh)
Bash(scripts/check-layering.sh)
Bash(git status *)
Bash(git diff *)
Bash(git log *)
Bash(git show *)
Bash(git add *)
Bash(git commit *)
Bash(ls *)
Bash(cat *)
Bash(head *)
Bash(tail *)
Bash(wc *)
Bash(rg *)
Bash(grep *)
Bash(echo *)
Bash(printf *)
Bash(mkdir *)
Bash(touch *)}"
: "${EVAL_DISALLOWED_TOOLS:=WebFetch
WebSearch
Bash(cargo install *)
Bash(cargo publish *)
Bash(git push *)
Edit(~/**)
Write(~/**)
MultiEdit(~/**)}"
