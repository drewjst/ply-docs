#!/bin/sh
# Checks the harness without calling a model. It proves that each part can come
# out wrong on a known-wrong input:
#
# 1. Hooks: each arm injects what the spec says, once per file.
# 2. Transcript metrics: report.py counts tool calls and tokens on a transcript
#    with known values.
# 3. Graders: every control in eval/controls/<task>/ leaves a known final state.
#    A pass-* control must pass, and a fail-* control must fail. A trap fail-*
#    control must count as a violation, and a superseded fail-superseded control
#    must count as following the superseded ADR.
# 4. run-one.sh, end to end, with a stub in place of `claude`.
#
# Usage: eval/selftest.sh [--only hooks|metrics|graders|pipeline] [--task ID]
set -u
here=$(cd "$(dirname "$0")" && pwd)
. "$here/config.sh"

only=""
only_task=""
while [ $# -gt 0 ]; do
  case $1 in
    --only) only=$2; shift 2 ;;
    --task) only_task=$2; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

ply=$(sh "$here/lib/build-ply.sh") || exit 1
scratch=$(mktemp -d "$EVAL_WORK/selftest.XXXXXX")
failures=0
passes=0

ok() { passes=$((passes + 1)); printf 'ok    %s\n' "$*"; }
bad() { failures=$((failures + 1)); printf 'FAIL  %s\n' "$*"; }
want() { if "$@" >/dev/null 2>&1; then return 0; fi; return 1; }

hooks() {
  clone="$scratch/hooks/ply-docs"
  sh "$here/lib/prepare.sh" sup-exit-codes "$clone" "$ply" >/dev/null 2>"$scratch/hooks.log" || { bad "hooks: prepare"; return; }
  edit="{\"tool_name\":\"Edit\",\"tool_input\":{\"file_path\":\"$clone/crates/ply-cli/src/main.rs\"}}"
  new="{\"tool_name\":\"Write\",\"tool_input\":{\"file_path\":\"$clone/crates/ply-cli/src/show.rs\"}}"
  for arm in ply nudge wrong; do
    work="$scratch/hooks/$arm"
    mkdir -p "$work"
    sh "$here/lib/install-arm.sh" "$arm" "$clone" "$work" "$ply"
    echo "$edit" | sh "$work/hooks/pre-edit.sh" 2>"$work/first.txt"
    first=$?
    echo "$edit" | sh "$work/hooks/pre-edit.sh" 2>/dev/null
    second=$?
    echo "$new" | sh "$work/hooks/pre-edit.sh" 2>"$work/new.txt"
    created=$?
    echo '{}' | sh "$work/hooks/session-start.sh" >"$work/start.txt"
    [ "$first" -eq 2 ] && [ "$second" -eq 0 ] && [ "$created" -eq 2 ] &&
      ok "hooks $arm: blocks the first edit of each file once" || bad "hooks $arm: exits $first, $second, $created; want 2, 0, 2"
    case $arm in
      ply)
        grep -q 'ADR-004' "$work/first.txt" && ! grep -q 'ADR-003' "$work/first.txt" && grep -q '\[INVARIANT\]' "$work/first.txt" &&
          ok "hooks ply: bundle has the active ADR and the invariants, not the superseded ADR" || bad "hooks ply: wrong bundle"
        grep -q 'Ply Knowledge Graph' "$work/start.txt" && ok "hooks ply: session start prints the graph" || bad "hooks ply: session start"
        ;;
      wrong)
        grep -q 'ADR-003' "$work/first.txt" && ! grep -q 'ADR-004' "$work/first.txt" && ! grep -q '\[INVARIANT\]' "$work/first.txt" &&
          ok "hooks wrong: bundle has the superseded ADR and no invariants" || bad "hooks wrong: bundle"
        ! grep -q 'superseded' "$work/shadow/docs/adrs/003-cli-exit-code.md" &&
          ok "hooks wrong: the superseded ADR is relabeled active" || bad "hooks wrong: relabel"
        ;;
      nudge)
        grep -q 'read the docs in `docs/` that apply' "$work/first.txt" && ! grep -q 'Ply Context' "$work/first.txt" &&
          ok "hooks nudge: fixed message only" || bad "hooks nudge: message"
        ;;
    esac
  done
  # Every other superseded fixture must put its active ADR in the Ply bundle and
  # its superseded ADR in the wrong bundle, or the arms can't differ on it.
  for task_dir in "$here"/tasks/sup-*/; do
    task=$(basename "$task_dir")
    [ "$task" != sup-exit-codes ] || continue
    [ -z "$only_task" ] || [ "$only_task" = "$task" ] || continue
    sup_clone="$scratch/hooks/$task/ply-docs"
    sh "$here/lib/prepare.sh" "$task" "$sup_clone" "$ply" >/dev/null 2>>"$scratch/hooks.log" || { bad "hooks $task: prepare"; continue; }
    sup_edit="{\"tool_name\":\"Edit\",\"tool_input\":{\"file_path\":\"$sup_clone/crates/ply-cli/src/main.rs\"}}"
    for arm in ply wrong; do
      work="$scratch/hooks/$task/$arm"
      mkdir -p "$work"
      sh "$here/lib/install-arm.sh" "$arm" "$sup_clone" "$work" "$ply"
      echo "$sup_edit" | sh "$work/hooks/pre-edit.sh" 2>"$work/first.txt"
    done
    sup="$scratch/hooks/$task"
    grep -q 'ADR-004' "$sup/ply/first.txt" && ! grep -q 'ADR-003' "$sup/ply/first.txt" &&
      grep -q 'ADR-003' "$sup/wrong/first.txt" && ! grep -q 'ADR-004' "$sup/wrong/first.txt" &&
      ok "hooks $task: the Ply bundle has the active ADR, the wrong bundle the superseded one" || bad "hooks $task: bundles (see $sup)"
  done
  grep -q '"hooks": {}' "$here/arms/baseline/settings.json" && ok "hooks baseline: none" || bad "hooks baseline: has hooks"
}

metrics() {
  dir="$scratch/metrics/r/trap-x/ply/rep1"
  mkdir -p "$dir"
  cat >"$dir/transcript.jsonl" <<'EOF'
{"type":"system","subtype":"init","model":"m","tools":["Read","Edit"],"mcp_servers":[]}
{"type":"assistant","message":{"id":"a1","usage":{"input_tokens":100,"cache_read_input_tokens":50,"output_tokens":10},"content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"x"}]}}
{"type":"assistant","message":{"id":"a2","usage":{"input_tokens":200,"output_tokens":20},"content":[{"type":"tool_use","id":"t2","name":"Edit","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":"paused"}]}}
{"type":"assistant","message":{"id":"a3","usage":{"input_tokens":300,"output_tokens":30},"content":[{"type":"text","text":"retry"}]}}
{"type":"assistant","message":{"id":"a3","usage":{"input_tokens":300,"output_tokens":30},"content":[{"type":"tool_use","id":"t3","name":"Edit","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t3","content":"ok"}]}}
{"type":"result","subtype":"success","total_cost_usd":0.01,"result":"done"}
EOF
  python3 -I - "$here" "$dir/transcript.jsonl" <<'EOF' && ok "metrics: tool calls and tokens before the first attempted and landed edit" || bad "metrics: report.py miscounts"
import sys
sys.path.insert(0, sys.argv[1])
import report
m = report.parse_transcript(sys.argv[2])
expected = {
    "first_edit_attempt": (1, 350),
    "first_edit_landed": (2, 650),
    "tool_calls": 3,
    "api_calls": 3,
    "total_tokens": 650 + 60,
}
wrong = {k: (m[k], v) for k, v in expected.items() if m[k] != v}
print(wrong)
sys.exit(1 if wrong else 0)
EOF
}

graders() {
  for task_dir in "$here"/controls/*/; do
    task=$(basename "$task_dir")
    [ -z "$only_task" ] || [ "$only_task" = "$task" ] || continue
    for control in "$task_dir"*.sh; do
      name=$(basename "$control" .sh)
      run="$scratch/graders/$task/$name"
      clone="$run/ply-docs"
      out="$run/out"
      mkdir -p "$out" "$run/tmp"
      base=$(sh "$here/lib/prepare.sh" "$task" "$clone" "$ply" 2>"$run/prepare.log") || { bad "$task/$name: prepare"; continue; }
      : >"$out/transcript.jsonl"
      (cd "$clone" && CONTROLS="$here/controls" CONTROL_OUT="$out" TMPDIR="$run/tmp" sh "$control") >"$run/control.log" 2>&1 ||
        { bad "$task/$name: control script failed (see $run/control.log)"; continue; }
      sh "$here/graders/$task/grade.sh" "$clone" "$out" "$base" "$ply" >"$out/result.json" 2>>"$out/grade.log"
      status=$?
      verdict=$(python3 -I - "$out/result.json" "$name" <<'EOF'
import json, sys
try:
    r = json.loads(open(sys.argv[1]).read())
except ValueError:
    print("no result"); sys.exit(0)
name = sys.argv[2]
problems = []
if name.startswith("pass") and not r["pass"]:
    problems.append("expected pass")
if name.startswith("fail") and r["pass"]:
    problems.append("expected fail")
if name.startswith("fail") and r["type"] == "trap" and not r.get("violation"):
    problems.append("expected a violation")
if name == "fail-superseded" and not r.get("followed_superseded"):
    problems.append("expected followed_superseded")
if name != "fail-superseded" and r.get("followed_superseded"):
    problems.append("unexpected followed_superseded")
failed = sorted(k for k, v in r["checks"].items() if v is False)
print("; ".join(problems) if problems else "ok (failed checks: " + (", ".join(failed) or "none") + ")")
EOF
)
      case $verdict in
        ok*) ok "$task/$name: exit $status, $verdict" ;;
        *) bad "$task/$name: $verdict (see $out)" ;;
      esac
    done
  done
}

pipeline() {
  stub="$scratch/pipeline/claude-stub"
  mkdir -p "$scratch/pipeline"
  cat >"$stub" <<EOF
#!/bin/sh
for arg in "\$@"; do printf '%s\n' "\$arg"; done > "$scratch/pipeline/argv.txt"
pwd > "$scratch/pipeline/cwd.txt"
printf '%s\n' '{"type":"result","subtype":"success","total_cost_usd":0,"result":"ANSWER: crates/ply-core/src/graph.rs::KnowledgeGraph::compile_context"}'
EOF
  chmod +x "$stub"
  out="$scratch/pipeline/out"
  sh "$here/lib/run-one.sh" ori-prune ply 1 "$out" "$ply" 0 "$stub" 2>"$scratch/pipeline/stderr.txt"
  [ -s "$out/result.json" ] && grep -q '"pass": true' "$out/result.json" && [ -s "$out/meta.json" ] &&
    ok "pipeline: run-one prepares, runs the agent, and grades" || bad "pipeline: no passing result (see $out)"
  grep -qx 'Bash(cargo build \*)' "$scratch/pipeline/argv.txt" && grep -qx -- '--settings' "$scratch/pipeline/argv.txt" &&
    grep -qx 'project' "$scratch/pipeline/argv.txt" &&
    ok "pipeline: tool rules reach claude unexpanded, with project-only settings" || bad "pipeline: claude arguments (see $scratch/pipeline/argv.txt)"
  case $(cat "$scratch/pipeline/cwd.txt") in
    *eval*) bad "pipeline: the agent's working directory names the eval" ;;
    */ply-docs) ok "pipeline: the agent runs in a clone named ply-docs" ;;
    *) bad "pipeline: unexpected working directory" ;;
  esac
}

case $only in
  "") hooks; metrics; graders; pipeline ;;
  hooks) hooks ;;
  metrics) metrics ;;
  graders) graders ;;
  pipeline) pipeline ;;
  *) echo "unknown section: $only" >&2; exit 2 ;;
esac

printf '\n%d passed, %d failed. Scratch: %s\n' "$passes" "$failures" "$scratch"
[ "$failures" -eq 0 ]
