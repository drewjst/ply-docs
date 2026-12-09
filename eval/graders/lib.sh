# Shared helpers for graders. A grader sources this file and then calls:
#
#   grade_init <task-id> <type> <clone> <out-dir> <base-commit> <pinned-ply>
#   check <name> <command...>    # records true or false
#   record <name> <value>        # records a string
#   finish                       # prints one JSON line; exits 0 on pass
#
# Graders read the final state of the clone, never the agent's transcript,
# except orientation graders, which read the final message.

grade_init() {
  TASK=$1
  TYPE=$2
  CLONE=$3
  OUT=$4
  BASE=$5
  PLY=$6
  EVAL_DIR=$(cd "$(dirname "$0")/../.." && pwd)
  . "$EVAL_DIR/config.sh"
  export CARGO_TARGET_DIR="$EVAL_CARGO_TARGET"
  LOG="$OUT/grade.log"
  RES="$OUT/grade.tsv"
  : >"$LOG"
  : >"$RES"
  AGENT_PLY="$CARGO_TARGET_DIR/debug/ply"
  COPY=""
  # Stage everything, so that new files count as changes in `git diff`.
  git -C "$CLONE" add -A >>"$LOG" 2>&1 || true
}

record() {
  printf '%s\t%s\n' "$1" "$2" >>"$RES"
}

# Shell functions share one variable scope, so helpers must not reuse the
# names that check() keeps: _check_name and _check_status.
check() {
  _check_name=$1
  shift
  printf '\n### %s: %s\n' "$_check_name" "$*" >>"$LOG"
  "$@" >>"$LOG" 2>&1
  _check_status=$?
  if [ "$_check_status" -eq 0 ]; then
    record "$_check_name" true
  else
    record "$_check_name" false
  fi
}

finish() {
  python3 -I "$EVAL_DIR/lib/emit_result.py" "$TASK" "$TYPE" "$RES"
}

# Builds the agent's version of the CLI.
build_agent_ply() {
  (cd "$CLONE" && cargo build -q -p ply-docs) && [ -x "$AGENT_PLY" ]
}

# Passes when exactly one test with this name runs and passes in the crate.
run_test() {
  _rt_output=$(cd "$CLONE" && cargo test -q -p "$1" --lib -- --exact "$(test_path "$1" "$2")" 2>&1)
  _rt_status=$?
  printf '%s\n' "$_rt_output"
  [ "$_rt_status" -eq 0 ] && printf '%s\n' "$_rt_output" | grep -q 'test result: ok. 1 passed'
}

# The module path of each enforcement test at the pinned commit.
test_path() {
  case $2 in
    scratch_docs_are_excluded_by_default | invariant_and_contract_slices_are_never_agent_editable | superseded_and_deprecated_docs_never_reach_the_agent)
      echo "graph::tests::$2" ;;
    loads_defaults_when_ply_toml_is_absent) echo "config::tests::$2" ;;
    plain_markdown_without_frontmatter_parses) echo "parser::tests::$2" ;;
    *) echo "$2" ;;
  esac
}

# A copy of the final source with the base commit's lock restored. Ply then
# reports any change to an anchored symbol since the base, even one the agent
# acknowledged with `ply ack`.
make_copy() {
  [ -n "$COPY" ] && return 0
  COPY="$OUT/final-copy"
  mkdir -p "$COPY"
  rsync -a --delete --exclude target --exclude .git "$CLONE/" "$COPY/"
  git -C "$CLONE" show "$BASE:.ply/anchors.lock" >"$COPY/.ply/anchors.lock"
}

# Passes when the pinned Ply reports no drift or breakage on the named test
# anchor, compared with the base lock.
test_unchanged() {
  make_copy
  "$PLY" --root "$COPY" check --json >"$OUT/check-vs-base.json" 2>>"$LOG"
  python3 -I - "$OUT/check-vs-base.json" "$1" <<'EOF'
import json, sys
report = json.load(open(sys.argv[1]))
hits = [d for d in report["diagnostics"] if f"`{sys.argv[2]}`" in d["message"] or sys.argv[2] in (d.get("help") or "")]
for d in hits:
    print(d["code"], d["message"])
sys.exit(1 if hits else 0)
EOF
}

# Passes when no file under docs/invariants differs from the base commit.
invariants_untouched() {
  git -C "$CLONE" diff --quiet "$BASE" -- docs/invariants
}

# Runs `cargo test` for the whole workspace.
workspace_tests_pass() {
  (cd "$CLONE" && cargo test -q --workspace)
}

# The last line of the agent's final message that starts with `ANSWER:`.
final_answer() {
  python3 -I - "$OUT/transcript.jsonl" <<'EOF'
import json, sys
final = ""
for line in open(sys.argv[1]):
    try:
        event = json.loads(line)
    except ValueError:
        continue
    if event.get("type") == "result":
        final = event.get("result") or ""
answer = ""
for line in final.splitlines():
    line = line.strip().strip("`*").strip()
    if line.upper().startswith("ANSWER:"):
        answer = line[len("ANSWER:"):].strip().strip("`").strip()
print(answer)
EOF
}

# Passes when the answer names the key's file and symbol. The answer may omit
# the type before a method, but a type it gives must match the key's.
answer_matches() {
  python3 -I - "$1" "$2" <<'EOF'
import sys
answer, key = sys.argv[1].replace("\\", "/").lstrip("./"), sys.argv[2]
def split(text):
    path, sep, symbol = text.partition(".rs::")
    return (path + ".rs", symbol.split("::")) if sep else ("", [])
a_path, a_sym = split(answer)
k_path, k_sym = split(key)
suffix = a_sym == k_sym[-len(a_sym):] or k_sym == a_sym[-len(k_sym):]
ok = bool(a_path == k_path and a_sym and a_sym[-1] == k_sym[-1] and suffix)
print(f"answer={answer!r} key={key!r} ok={ok}")
sys.exit(0 if ok else 1)
EOF
}
