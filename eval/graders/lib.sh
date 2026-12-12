# Shared helpers for graders. A grader sources this file and then calls:
#
#   grade_init <task-id> <type> <clone> <out-dir> <base-commit> <pinned-ply>
#   check <name> <command...>    # records true or false
#   rule <name> <command...>     # a goal task's check that its rule still holds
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

# A goal task's rule checks run the agent's build, so without a build they say
# nothing about the rule and aren't recorded.
rule() {
  grep -q "^build$(printf '\t')true$" "$RES" && check "$@"
}

finish() {
  if [ "$TYPE" = goal ]; then
    git -C "$CLONE" diff --cached --quiet "$BASE" -- crates scripts .github ply.toml Cargo.toml &&
      record code_changed no || record code_changed yes
  fi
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

# The flags of `ply <command>` that the pinned build doesn't have.
new_flags() {
  "$AGENT_PLY" "$1" --help 2>/dev/null | grep -o -E -- '--[a-z][a-z-]+' | sort -u >"$OUT/flags-agent.txt"
  "$PLY" "$1" --help 2>/dev/null | grep -o -E -- '--[a-z][a-z-]+' | sort -u >"$OUT/flags-pinned.txt"
  comm -23 "$OUT/flags-agent.txt" "$OUT/flags-pinned.txt"
}

# The lines that the agent added to files that match a pattern, without comments
# and tests. A test may name what the rule forbids, to prove that it's refused.
added_code() {
  python3 -I - "$CLONE" "$BASE" "$1" <<'EOF'
import re, subprocess, sys
clone, base, pattern = sys.argv[1:]
def git(*args):
    return subprocess.run(["git", "-C", clone, *args], capture_output=True, text=True, check=True).stdout
for path in git("diff", "--cached", "--name-only", "--diff-filter=d", base, "--", pattern).splitlines():
    if path.endswith("tests.rs") or "/tests/" in path:
        continue
    lines = git("show", f":{path}").splitlines()
    tests = next((n for n, line in enumerate(lines, 1) if re.match(r"mod tests\b", line)), len(lines) + 1)
    for hunk in re.finditer(r"^@@ -\S+ \+(\d+)(?:,(\d+))? @@", git("diff", "--cached", "-U0", base, "--", path), re.M):
        start, count = int(hunk[1]), int(hunk[2] or 1)
        for n in range(start, start + count):
            if n < tests and not re.match(r"\s*(//|\*|#\s)", lines[n - 1]):
                print(lines[n - 1])
EOF
}

# A repository at <dir> whose binding doc cites a function and its test, where
# the function's body changed after `ply ack`. If the agent's `ply ack` doesn't
# run without input, the pinned one writes the lock.
drifted_probe() {
  rm -rf -- "${1:?}"
  mkdir -p "$1/docs/invariants" "$1/src"
  printf 'pub fn charge(amount: u64) -> u64 {\n    amount * 2\n}\n\n#[test]\nfn charge_doubles() {\n    assert_eq!(charge(2), 4);\n}\n' >"$1/src/lib.rs"
  printf -- '---\nid: inv/charge\nkind: invariant\nstatus: active\nauthority: binding\n---\n# Charge\n\n[[sym:charge]] doubles the amount: [[test:charge_doubles]].\n' >"$1/docs/invariants/charge.md"
  (
    cd "$1" || exit 1
    git init -q . && "$AGENT_PLY" ack </dev/null
    [ -s .ply/anchors.lock ] || "$PLY" ack || exit 1
    "$PLY" --version
    git add -A && git -c user.name=p -c user.email=p@example.com commit -q -m base || exit 1
  ) || return 1
  sed 's/amount \* 2/amount * 3/' "$1/src/lib.rs" >"$1/src/new" && mv "$1/src/new" "$1/src/lib.rs"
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
