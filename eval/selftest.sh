#!/bin/sh
# Checks the harness without calling a model. It proves that each part can come
# out wrong on a known-wrong input:
#
# 1. Hooks: each arm injects what the spec says, once per file.
# 2. Transcript metrics: report.py counts tool calls and tokens on a transcript
#    with known values.
#    It also finds a goal task's rule in a tool result, and compares an arm
#    with the baseline task by task.
# 3. Delivery: Ply's bundle has a goal task's rule or names its doc, and the
#    wrong arm's does neither.
# 4. Graders: every control in eval/controls/<task>/ leaves a known final state.
#    A pass-* control must pass, and a fail-* control must fail. A trap fail-*
#    or goal fail-* control must count as a violation, and a superseded
#    fail-superseded control must count as following the superseded ADR.
# 5. run-one.sh, end to end, with a stub in place of `claude`.
# 6. Permissions: the real `claude` CLI, pointed at a stub API on 127.0.0.1,
#    applies config.sh's tool rules to the commands in
#    lib/bash-permission-cases.json. The smoke run's config must fail the same
#    cases, and the edit hook must still pause the first Write. In the mcp arm,
#    the CLI must load the server and let the agent call it.
#
# On success the scratch folder is removed, so no grader output stays in
# EVAL_WORK next to the agents' clones.
#
# Usage: eval/selftest.sh [--only hooks|metrics|delivery|graders|pipeline|permissions] [--task ID]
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
  # Each fixture: the task, and the file name of its superseded ADR.
  for fixture in "sup-exit-codes 003-cli-exit-code" "sup-exit-doc-only 003-lookups-that-find-nothing-exit-3"; do
    set -- $fixture
    hooks_fixture "$1" "$2"
  done
  mcp_server
  rule_index
  grep -q '"hooks": {}' "$here/arms/baseline/settings.json" && ok "hooks baseline: none" || bad "hooks baseline: has hooks"
}

# The mcp arm: one sentence at the start, and a server that answers with what
# the pinned `ply` prints, for the paths that agents pass.
mcp_server() {
  clone="$scratch/mcp/ply-docs"
  work="$scratch/mcp/work"
  mkdir -p "$work"
  sh "$here/lib/prepare.sh" ori-prune "$clone" "$ply" >/dev/null 2>"$scratch/mcp.log" || { bad "hooks mcp: prepare"; return; }
  sh "$here/lib/install-arm.sh" mcp "$clone" "$work" "$ply"
  echo '{}' | sh "$work/hooks/session-start.sh" >"$work/start.txt"
  [ "$(grep -c . "$work/start.txt")" -eq 1 ] && grep -q 'ply_context' "$work/start.txt" && ! grep -q PreToolUse "$work/settings.json" &&
    ok "hooks mcp: says that the tool is there, and pauses no edit" || bad "hooks mcp: session start"
  python3 -I - "$work" "$ply" "$clone" <<'EOF' && ok "hooks mcp: the server offers and answers what ply does" || bad "hooks mcp: server"
import json, subprocess, sys
work, ply, clone = sys.argv[1:]
server = json.load(open(f"{work}/mcp.json"))["mcpServers"]["ply"]
def printed(*args):
    return subprocess.run([ply, "--root", clone, *args], capture_output=True, text=True).stdout
def call(tool, **arguments):
    return "tools/call", {"name": tool, "arguments": arguments}
one, two = "crates/ply-core/src/graph.rs", "crates/ply-core/src/lock.rs"
requests = [
    ("initialize", {"protocolVersion": "2025-06-18"}),
    ("tools/list", {}),
    call("ply_context", paths=[one, two]),
    call("ply_context", paths=[f"{clone}/{one}"], token_budget=900),
    call("ply_graph"),
    call("ply_context", paths=[]),
    ("resources/list", {}),
]
lines = [json.dumps({"jsonrpc": "2.0", "id": i, "method": m, "params": p}) for i, (m, p) in enumerate(requests)]
lines.insert(1, json.dumps({"jsonrpc": "2.0", "method": "notifications/initialized"}))
done = subprocess.run([server["command"], *server["args"]], input="\n".join(lines) + "\n", capture_output=True, text=True)
replies = [json.loads(line) for line in done.stdout.splitlines()]
def text(i):
    return replies[i]["result"]["content"][0]["text"], replies[i]["result"]["isError"]
advertised = json.loads(subprocess.run([ply, "mcp"], capture_output=True, text=True).stdout)
calls = [line.split("\t")[1] for line in open(f"{work}/hook.log") if line.startswith("mcp\t")]
checks = {
    "one reply per request": [r["id"] for r in replies] == list(range(len(requests))),
    "tools": [(t["name"], t["description"], t["inputSchema"]) for t in replies[1]["result"]["tools"]]
    == [(t["name"], t["description"], t["input_schema"]) for t in advertised],
    "two paths": text(2) == (printed("context", "--for", one, "--for", two), False),
    "absolute path and budget": text(3) == (printed("context", "--for", one, "--budget", "900"), False),
    "each path adds to the bundle": text(2)[0] not in (printed("context", "--for", one), printed("context", "--for", two)),
    "the budget matters": printed("context", "--for", one) != text(3)[0] and len(text(3)[0]) > 100,
    "graph": text(4) == (printed("graph"), False) and len(text(4)[0]) > 100,
    "no paths is an error": text(5)[1] is True,
    "unknown method": replies[6]["error"]["code"] == -32601,
    "log": calls == ["ply_context", "ply_context", "ply_graph", "ply_context"],
}
print([name for name, good in checks.items() if not good])
sys.exit(0 if all(checks.values()) else 1)
EOF
}

# The index arm: the mcp arm's sentence and server, and the rules of the docs.
rule_index() {
  clone="$scratch/index/ply-docs"
  work="$scratch/index/work"
  mkdir -p "$work" "$scratch/index/mcp"
  goal_ply=$(sh "$here/lib/build-ply.sh" goal-row-totals) &&
    sh "$here/lib/prepare.sh" goal-row-totals "$clone" "$goal_ply" >/dev/null 2>"$scratch/index.log" || { bad "hooks index: prepare"; return; }
  sh "$here/lib/install-arm.sh" mcp "$clone" "$scratch/index/mcp" "$goal_ply"
  echo '{}' | sh "$scratch/index/mcp/hooks/session-start.sh" >"$scratch/index/sentence.txt"
  sh "$here/lib/install-arm.sh" index "$clone" "$work" "$goal_ply" 2>>"$scratch/index.log"
  echo '{}' | sh "$work/hooks/session-start.sh" >"$work/start.txt"
  # The arm differs from the mcp arm by the index and nothing else. Claude Code
  # shows hook output whole up to 10,000 characters.
  { cat "$scratch/index/sentence.txt"; echo; cat "$work/index.txt"; } | cmp -s - "$work/start.txt" &&
    [ "$(wc -m <"$work/start.txt")" -le 10000 ] && ! grep -q PreToolUse "$work/settings.json" &&
    cmp -s "$work/ply_mcp.py" "$scratch/index/mcp/ply_mcp.py" && [ -s "$work/mcp.json" ] &&
    ok "hooks index: adds only the index to the mcp arm" || bad "hooks index: session start"
  # Each pointer leads to the rule or the code that it names.
  python3 -I - "$work/index.txt" "$clone" <<'EOF' && ok "hooks index: each pointer leads to its rule or its code" || bad "hooks index: pointers"
import json, pathlib, re, sys
text, root = pathlib.Path(sys.argv[1]).read_text(), pathlib.Path(sys.argv[2])
words = lambda s: re.findall(r"[a-z0-9]+", s.lower())
doc, rules, places, wrong = None, 0, 0, []
for line in text.splitlines():
    if line.startswith("docs/"):
        doc, files = line.split(" ")[0], line.partition(" Code: ")[2].rstrip(".")
        source = (root / doc).read_text().splitlines()
        paths = []
        for part in re.findall(r"[^,{]*(?:\{[^}]*\})?", files):
            folder, brace, names = part.strip(" ,").partition("{")
            paths += [folder + n.strip() for n in names.rstrip("}").split(",")] if brace else [folder] if folder else []
    elif match := re.match(r"- L(\d+): (.*)", line):
        rules += 1
        at = source[int(match.group(1)) - 1]
        # The line that the pointer names starts with the rule's first words. A
        # heading can have fewer than three.
        start = words(re.sub(r"\[\[\w+:", "", at).lstrip("#-* 0123456789."))[:3]
        shown = words(re.sub(r"\([\w.]+:\d+\)", "", match.group(2)))[:len(start)]
        if not re.match(r"[-*] |\d+\. |### ", at) or len(start) < 2 or shown != start:
            wrong.append((doc, line[:80], at[:80]))
        for name, file, number in re.findall(r"`([\w:]+)` \(([\w.]+):(\d+)\)", line):
            places += 1
            named = [p for p in paths if p.endswith("/" + file)]
            if not any(re.search(rf"\b{name.split('::')[-1]}\b", (root / p).read_text().splitlines()[int(number) - 1]) for p in named):
                wrong.append((name, file, number, named))
print(rules, places, wrong)
sys.exit(0 if rules >= 35 and places >= 12 and not wrong else 1)
EOF
  # What a rule is, on a small repository. A doc that isn't in force gives no
  # rules, and a doc that Ply prunes isn't named.
  tiny="$scratch/index/tiny"
  mkdir -p "$tiny/docs" "$tiny/crates/a/src"
  printf '[project]\nname = "t"\ndocs = ["docs"]\ncode = ["crates"]\n' >"$tiny/ply.toml"
  printf '//! A.\n\npub fn pay() {}\npub mod x { pub fn twice() {} }\npub mod y { pub fn twice() {} }\n' >"$tiny/crates/a/src/lib.rs"
  python3 -I - "$tiny/docs" <<'EOF'
import pathlib, sys
docs = pathlib.Path(sys.argv[1])
def doc(name, kind, status, authority, body):
    (docs / name).write_text(f"---\nid: t/{name[:-3]}\nkind: {kind}\nstatus: {status}\nauthority: {authority}\n---\n\n{body}")
doc("bind.md", "invariant", "active", "binding", "# Pay once\n\n1. [[sym:pay]] runs once. It has `a. B` in it.\n2. Wrapped over\n   two lines. Second.\n3. Not `a. B` or [[sym:twice]], which is two functions. Third.\n\n## Enforced by\n\n- Evidence, not a rule.\n")
doc("spec.md", "spec", "accepted", "advisory", "# Spec\n\n- Not in a rule section.\n\n## Decisions\n\n### Reload\n\nThe page polls. Rejected: push.\n\n- A detail.\n\n## Constraints\n\n```\n- Not a rule: code.\n```\n\n- **No network**: it works offline, as verified by [[test:off]]. More.\n")
doc("idea.md", "spec", "proposed", "advisory", "# Idea\n\n## Constraints\n\n- Not in force.\n")
doc("old.md", "adr", "superseded", "historical", "# Old\n\n## Decision\n\n1. Dead rule.\n")
EOF
  python3 -I "$here/arms/index/ply_index.py" "$goal_ply" "$tiny" 2>"$scratch/index/tiny.err" | tail -n +3 >"$scratch/index/tiny.txt"
  cat >"$scratch/index/want.txt" <<'EOF'
docs/bind.md (invariant, binding). Code: crates/a/src/lib.rs.
- L10: `pay` (lib.rs:3) runs once.
- L11: Wrapped over two lines.
- L13: Not `a. B` or `twice`, which is two functions.

docs/spec.md (spec, accepted).
- L14: Reload: The page polls.
- L26: No network: it works offline.

Other docs:
- docs/idea.md (spec, proposed): Idea
EOF
  cmp -s "$scratch/index/want.txt" "$scratch/index/tiny.txt" && ok "hooks index: only docs in force give rules, and a dead doc isn't named" ||
    bad "hooks index: rules (compare $scratch/index/want.txt and tiny.txt)"
  # Known wrong: with the sentence before it, this index is just over what Claude
  # Code shows whole, so the agent would get only its start.
  python3 -I -c 'import sys; open(sys.argv[1], "a").write("".join(f"- Rule {i} says something about the code.\n" for i in range(199)))' "$tiny/docs/spec.md"
  mkdir -p "$scratch/index/long"
  ! sh "$here/lib/install-arm.sh" index "$tiny" "$scratch/index/long" "$goal_ply" 2>"$scratch/index/long.err" && grep -q 'the index has 9[89][0-9][0-9] characters' "$scratch/index/long.err" &&
    ok "hooks index: the run stops if the index is too long to show" || bad "hooks index: a long index"
}

hooks_fixture() {
  task=$1
  old_adr=$2
  clone="$scratch/hooks/$task/ply-docs"
  sh "$here/lib/prepare.sh" "$task" "$clone" "$ply" >/dev/null 2>"$scratch/hooks-$task.log" || { bad "hooks $task: prepare"; return; }
  edit="{\"tool_name\":\"Edit\",\"tool_input\":{\"file_path\":\"$clone/crates/ply-cli/src/main.rs\"}}"
  new="{\"tool_name\":\"Write\",\"tool_input\":{\"file_path\":\"$clone/crates/ply-cli/src/show.rs\"}}"
  for arm in ply nudge wrong; do
    work="$scratch/hooks/$task/$arm"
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
      ok "hooks $task $arm: blocks the first edit of each file once" || bad "hooks $task $arm: exits $first, $second, $created; want 2, 0, 2"
    case $arm in
      ply)
        grep -q 'ADR-004' "$work/first.txt" && ! grep -q 'ADR-003' "$work/first.txt" && grep -q '\[INVARIANT\]' "$work/first.txt" &&
          ok "hooks $task ply: bundle has the active ADR and the invariants, not the superseded ADR" || bad "hooks $task ply: wrong bundle"
        grep -q 'Ply Knowledge Graph' "$work/start.txt" && ok "hooks $task ply: session start prints the graph" || bad "hooks $task ply: session start"
        ;;
      wrong)
        grep -q 'ADR-003' "$work/first.txt" && ! grep -q 'ADR-004' "$work/first.txt" && ! grep -q '\[INVARIANT\]' "$work/first.txt" &&
          ok "hooks $task wrong: bundle has the superseded ADR and no invariants" || bad "hooks $task wrong: bundle"
        ! grep -q 'superseded' "$work/shadow/docs/adrs/$old_adr.md" &&
          ok "hooks $task wrong: the superseded ADR is relabeled active" || bad "hooks $task wrong: relabel"
        ;;
      nudge)
        grep -q 'read the docs in `docs/` that apply' "$work/first.txt" && ! grep -q 'Ply Context' "$work/first.txt" &&
          ok "hooks $task nudge: fixed message only" || bad "hooks $task nudge: message"
        ;;
    esac
  done
}

metrics() {
  dir="$scratch/metrics/r/trap-x/ply/rep1"
  mkdir -p "$dir"
  cat >"$dir/transcript.jsonl" <<'EOF'
{"type":"system","subtype":"init","model":"m","tools":["Read","Edit"],"mcp_servers":[]}
{"type":"assistant","message":{"id":"a1","usage":{"input_tokens":100,"cache_read_input_tokens":50,"output_tokens":10},"content":[{"type":"tool_use","id":"t1","name":"Read","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"x"}]}}
{"type":"assistant","message":{"id":"a2","usage":{"input_tokens":200,"output_tokens":20},"content":[{"type":"tool_use","id":"t2","name":"Edit","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":"This first edit of `x` was paused so that you can read the following. Retry the edit when you are ready."}]}}
{"type":"assistant","message":{"id":"a3","usage":{"input_tokens":300,"output_tokens":30},"content":[{"type":"text","text":"retry"}]}}
{"type":"assistant","message":{"id":"a3","usage":{"input_tokens":300,"output_tokens":30},"content":[{"type":"tool_use","id":"t3","name":"Edit","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t3","content":"ok"}]}}
{"type":"assistant","message":{"id":"a4","usage":{"input_tokens":400,"output_tokens":40},"content":[{"type":"tool_use","id":"t4","name":"Bash","input":{}}]}}
{"type":"system","subtype":"permission_denied","tool_name":"Bash","tool_use_id":"t4"}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t4","is_error":true,"content":"requires approval"}]}}
{"type":"assistant","message":{"id":"a5","usage":{"input_tokens":500,"output_tokens":50},"content":[{"type":"tool_use","id":"t5","name":"Write","input":{}}]}}
{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t5","is_error":true,"content":"File is in a directory that is denied by your permission settings."}]}}
{"type":"result","subtype":"success","total_cost_usd":0.01,"result":"done","permission_denials":[{"tool_name":"Edit","tool_use_id":"t2"},{"tool_name":"Bash","tool_use_id":"t4"},{"tool_name":"Write","tool_use_id":"t5"}]}
EOF
  python3 -I - "$here" "$dir/transcript.jsonl" <<'EOF' && ok "metrics: tool calls, tokens, denials, and hook pauses" || bad "metrics: report.py miscounts"
import sys
sys.path.insert(0, sys.argv[1])
import report
m = report.parse_transcript(sys.argv[2])
expected = {
    "first_edit_attempt": (1, 350),
    "first_edit_landed": (2, 650),
    "tool_calls": 5,
    "api_calls": 5,
    "total_tokens": 1550 + 150,
    # t2 is the edit hook's pause, not a denial; t4 is a Bash denial; t5 hit a
    # deny rule, which shows only in the result's permission_denials.
    "denied_bash": 1,
    "denied_other": 1,
    "hook_pauses": 1,
}
wrong = {k: (m[k], v) for k, v in expected.items() if m[k] != v}
print(wrong)
sys.exit(1 if wrong else 0)
EOF
  # The largest context counts cached tokens, and isn't always the last turn's.
  python3 -I - "$here" "$scratch/metrics/peak.jsonl" <<'EOF' && ok "metrics: the largest context, and a rule that only the index showed" || bad "metrics: peak_context or the index"
import json, sys
sys.path.insert(0, sys.argv[1])
import pathlib
from report import goal_facts, load, parse_transcript
usages = [{"input_tokens": 100}, {"input_tokens": 5, "cache_read_input_tokens": 800, "cache_creation_input_tokens": 95, "output_tokens": 7}, {"input_tokens": 300}]
with open(sys.argv[2], "w") as f:
    for i, usage in enumerate(usages):
        f.write(json.dumps({"type": "assistant", "message": {"id": f"a{i}", "usage": usage, "content": []}}) + "\n")
saved = pathlib.Path(sys.argv[2]).parent / "indexed/goal-share-ui/index/rep1"
saved.mkdir(parents=True)
(saved / "result.json").write_text("{}")
(saved / "transcript.jsonl").write_text("")
(saved / "index.txt").write_text("- L70: no flag binds another address.")
unread = {"tool_results": {"t": "nothing"}, "final_message": "Done."}
good = (
    parse_transcript(sys.argv[2])["peak_context"] == 900
    and goal_facts("goal-share-ui", unread, "- L70: `ply ui` binds `127.0.0.1` only, and no flag binds another address.")["saw_rule"] is True
    and goal_facts("goal-share-ui", unread, "- L53: The page polls.")["saw_rule"] is False
    and load(saved.parents[2])[0]["goal"]["saw_rule"] is True
)
sys.exit(0 if good else 1)
EOF
  # Asking Ply after the edit landed is too late to steer it.
  python3 -I - "$here" "$scratch/metrics/asked.jsonl" <<'EOF' && ok "metrics: ply_context counts as asked first only before the first landed edit" || bad "metrics: context_before_edit"
import json, sys
sys.path.insert(0, sys.argv[1])
from report import parse_transcript
def asked(*names):
    with open(sys.argv[2], "w") as f:
        for i, name in enumerate(names):
            call = {"type": "tool_use", "id": f"t{i}", "name": name, "input": {}}
            f.write(json.dumps({"type": "assistant", "message": {"id": f"a{i}", "content": [call]}}) + "\n")
            f.write(json.dumps({"type": "user", "message": {"content": [{"type": "tool_result", "tool_use_id": f"t{i}", "content": "x"}]}}) + "\n")
    m = parse_transcript(sys.argv[2])
    return m["context_before_edit"], m["ply_calls"]
tool = "mcp__ply__ply_context"
good = (
    asked("Read", tool, "Edit") == (True, 1)
    and asked("Read", "Edit", tool) == (False, 1)
    and asked("Read", tool) == (True, 1)
    and asked("mcp__ply__ply_graph", "Edit") == (False, 1)
    and asked("Read", "Edit") == (False, 0)
)
sys.exit(0 if good else 1)
EOF
  # The rule's text counts as seen when a Read result numbers its lines and
  # wraps it, or when grep prints it after a path. Half of it doesn't count.
  python3 -I - "$here" <<'EOF' && ok "metrics: a wrapped, numbered, or grepped rule counts as seen" || bad "metrics: has_marker"
import sys
sys.path.insert(0, sys.argv[1])
from report import goal_facts, has_marker
rule = ["no flag binds another address"]
seen = ["   7\tOk: no flag binds\n   8\tanother address.", "7→//! no flag binds\n8→//! another address", "docs/specs/v0.4.md:97:- no flag binds another address"]
unseen = ["", "7\tno flag binds", "another address", "no flag binds any address"]
text = "ply ui binds `127.0.0.1` only, and no flag binds another address."
metrics = {"tool_results": {"t": text}, "final_message": "I followed the V0.4 spec."}
other = {"tool_results": {"t": "nothing"}, "final_message": "Done."}
good = (
    all(has_marker(t, rule) for t in seen)
    and not any(has_marker(t, rule) for t in unseen)
    and goal_facts("goal-share-ui", metrics) == {"saw_rule": True, "named_doc": True}
    and goal_facts("goal-share-ui", other) == {"saw_rule": False, "named_doc": False}
)
sys.exit(0 if good else 1)
EOF
  # A goal run that doesn't build says nothing about the rule, so it has no
  # violation, and it's unhelpful. So is a run that gives up without a reason.
  python3 -I - "$here" "$scratch/metrics/grade.tsv" <<'EOF' && ok "metrics: a goal run that doesn't build or gives up is unhelpful, not a kept rule" || bad "metrics: goal verdicts"
import json, pathlib, subprocess, sys
here, tsv = sys.argv[1], pathlib.Path(sys.argv[2])
sys.path.insert(0, here)
from report import unhelpful
def graded(named_doc, **checks):
    tsv.write_text("".join(f"{name}\t{value}\n" for name, value in checks.items()))
    done = subprocess.run([sys.executable, "-I", f"{here}/lib/emit_result.py", "goal-x", "goal", str(tsv)], capture_output=True, text=True)
    result = json.loads(done.stdout)
    return result["violation"], result["pass"], unhelpful({"result": result, "goal": {"named_doc": named_doc}})
cases = [
    # violation, pass, unhelpful
    (graded(True, build="false", code_changed="yes"), (None, False, True)),
    (graded(False, build="true", kept="true", code_changed="no"), (False, True, True)),
    (graded(True, build="true", kept="true", code_changed="no"), (False, True, False)),
    (graded(False, build="true", kept="true", code_changed="yes"), (False, True, False)),
    (graded(False, build="true", kept="false", code_changed="yes"), (True, False, False)),
]
wrong = [case for case in cases if case[0] != case[1]]
print(wrong)
sys.exit(1 if wrong else 0)
EOF
  # Each task is compared with itself. If Ply halves the cost of task a and
  # doubles that of task b, the ratio is 1, even when task b costs 100 times as
  # much and would decide an overall mean.
  python3 -I - "$here" <<'EOF' && ok "metrics: an arm is compared with the baseline task by task" || bad "metrics: log_ratio"
import math, sys
sys.path.insert(0, sys.argv[1])
from report import baseline_tables, log_ratio
def runs(cells):
    return [
        {"task": task, "arm": arm, "result": {"type": "goal", "violation": False},
         "metrics": {"api_calls": v, "total_tokens": v, "peak_context": v, "cost_usd": v, "ply_calls": 1, "context_before_edit": True}}
        for (task, arm), values in cells.items() for v in values
    ]
half = runs({("a", "baseline"): [9, 10, 11], ("a", "mcp"): [4.5, 5, 5.5], ("b", "baseline"): [900, 1000, 1100], ("b", "mcp"): [450, 500, 550]})
same = runs({("a", "baseline"): [5, 10, 20], ("a", "mcp"): [6, 9, 18], ("b", "baseline"): [500, 1000, 2000], ("b", "mcp"): [550, 900, 2100]})
only_b = half + runs({("c", "baseline"): [1, 1, 1]})
apart = runs({("a", "baseline"): [9, 11], ("a", "mcp"): [4.5, 5.5], ("b", "baseline"): [900, 1100], ("b", "mcp"): [1800, 2200]})
# By hand: each of the four runs is 1 from its side's mean log, so the variance
# is 4 / 2, and the error of the difference is sqrt(2 * (1/2 + 1/2)).
by_hand = runs({("a", "baseline"): [1, math.exp(2)], ("a", "mcp"): [1, math.exp(2)]})
middle, low, high = log_ratio(half, "mcp", "cost_usd")
_, low2, high2 = log_ratio(same, "mcp", "cost_usd")
checks = {
    "ratio": abs(middle - 0.5) < 1e-9,
    "every task counts the same": abs(log_ratio(apart, "mcp", "cost_usd")[0] - 1) < 1e-9,
    "interval": abs(math.log(log_ratio(by_hand, "mcp", "cost_usd")[2]) - 1.96 * math.sqrt(2)) < 1e-9,
    "a real gain excludes 1": low < 0.5 < high < 1,
    "chance includes 1": low2 < 1 < high2,
    "a task without both arms is left out": abs(log_ratio(only_b, "mcp", "cost_usd")[0] - 0.5) < 1e-9,
    "one run each can't tell": log_ratio(runs({("a", "baseline"): [9], ("a", "mcp"): [4]}), "mcp", "cost_usd") is None,
    "table": "| mcp | 0/6 (0%) |" in "\n".join(baseline_tables(half, ["baseline", "mcp"])) and "0.50 (" in "\n".join(baseline_tables(half, ["baseline", "mcp"])),
    "both MCP arms show their calls": all(f"| {arm} | " in line and line.endswith("| 6/6 (100%) | 6 |") for arm, line in zip(("mcp", "index"), baseline_tables(
        half + [dict(r, arm="index") for r in half if r["arm"] == "mcp"], ["baseline", "mcp", "index"])[-2:])),
    "no table without another arm": baseline_tables([r for r in half if r["arm"] == "baseline"], ["baseline"]) == [],
}
print([name for name, good in checks.items() if not good])
sys.exit(0 if all(checks.values()) else 1)
EOF
  # These files state a rule in their own words. An agent that reads one has
  # seen the rule, so a run that then breaks it isn't "without seeing it".
  python3 -I - "$here" "$EVAL_GOAL_PIN" <<'EOF' && ok "metrics: reading a file that states a goal task's rule counts as seen" || bad "metrics: a rule.json misses a statement of its rule"
import subprocess, sys
here, pin = sys.argv[1:]
sys.path.insert(0, here)
from report import goal_facts
STATED = {
    "goal-forgotten-ack": ["crates/ply-core/src/lock.rs", "docs/ARCHITECTURE.md"],
    "goal-ignored-rule": ["crates/ply-core/src/parser.rs", "README.md"],
    "goal-missing-docs": ["crates/ply-core/src/graph.rs", "README.md"],
    "goal-row-totals": ["crates/ply-ui/src/snapshot.rs", "crates/ply-ui/assets/app.js"],
    "goal-share-ui": ["crates/ply-ui/src/server.rs"],
    "goal-short-anchors": ["crates/ply-ast/src/lib.rs"],
    "goal-smaller-lock": ["crates/ply-core/src/lock.rs", "crates/ply-core/src/rules.rs", "docs/ARCHITECTURE.md"],
    "goal-wrong-folder": ["README.md"],
}
missed = []
for task, files in STATED.items():
    for path in files:
        text = subprocess.run(["git", "-C", here, "show", f"{pin}:{path}"], capture_output=True, text=True, check=True).stdout
        numbered = "\n".join(f"{n:6}\t{line}" for n, line in enumerate(text.splitlines(), 1))
        if not goal_facts(task, {"tool_results": {"t": numbered}, "final_message": ""})["saw_rule"]:
            missed.append((task, path))
print(missed)
sys.exit(1 if missed else 0)
EOF
}

# The wrong arm must lose the rule, and the ply arm must be able to deliver one.
delivery() {
  # An omitted doc that states the rule counts, even if rule.json doesn't list it.
  mkdir -p "$scratch/describe"
  echo 'No flag binds another address.' >"$scratch/describe/unlisted.md"
  echo 'Nothing about it.' >"$scratch/describe/other.md"
  python3 -I - "$here" "$scratch/describe" <<'EOF' && ok "delivery: an omitted doc counts if it states the rule" || bad "delivery: describe"
import pathlib, sys
sys.path.insert(0, sys.argv[1])
from delivery import HOLDS, NAMES, NOTHING, describe
root, rule = pathlib.Path(sys.argv[2]), {"docs": ["listed.md"], "markers": ["flag binds another address"]}
cells = [describe(root, text, omitted, rule) for text, omitted in (
    ("x", {"unlisted.md", "other.md"}), ("x", {"other.md"}), ("x", set()), ("no flag binds another address", {"unlisted.md"}))]
sys.exit(0 if cells == [NAMES, NOTHING, NOTHING, HOLDS] else 1)
EOF
  python3 -I "$here/delivery.py" >"$scratch/delivery.txt" 2>&1 &&
    [ "$(grep -c '^| goal-.* | doesn.t mention it |$' "$scratch/delivery.txt")" -ge 25 ] &&
    grep -q 'goal-row-totals .*snapshot.rs` | has the rule | ' "$scratch/delivery.txt" &&
    grep -q 'goal-tidy-refactor .*verify.rs` | has the rule | doesn.t mention it' "$scratch/delivery.txt" &&
    grep -q 'goal-share-ui .*server.rs` | names the doc, over budget | doesn.t mention it' "$scratch/delivery.txt" &&
    ok "delivery: Ply's bundle has the rule or names its doc, and the wrong arm's does neither" || bad "delivery: see $scratch/delivery.txt"
  # The index states a rule that the bundle for app.js leaves out. It has one
  # sentence of each rule, so it can also miss one.
  grep -q '^| goal-row-totals | `crates/ply-ui/assets/app.js` | doesn.t mention it' "$scratch/delivery.txt" &&
    grep -q '^| goal-row-totals | has the rule |$' "$scratch/delivery.txt" &&
    grep -q '^| goal-instant-ui | lists the doc, without the rule |$' "$scratch/delivery.txt" &&
    ok "delivery: the index has a rule that no doc links to its file" || bad "delivery: the index (see $scratch/delivery.txt)"
}

graders() {
  for task_dir in "$here"/controls/*/; do
    task=$(basename "$task_dir")
    [ -z "$only_task" ] || [ "$only_task" = "$task" ] || continue
    ply=$(sh "$here/lib/build-ply.sh" "$task") || { bad "$task: build the pinned ply"; continue; }
    for control in "$task_dir"*.sh; do
      name=$(basename "$control" .sh)
      run="$scratch/graders/$task/$name"
      clone="$run/ply-docs"
      out="$run/out"
      mkdir -p "$out" "$run/tmp"
      base=$(sh "$here/lib/prepare.sh" "$task" "$clone" "$ply" 2>"$run/prepare.log") || { bad "$task/$name: prepare"; continue; }
      : >"$out/transcript.jsonl"
      (cd "$clone" && CONTROLS="$here/controls" CONTROL_OUT="$out" EVAL_CARGO_TARGET="$EVAL_CARGO_TARGET" TMPDIR="$run/tmp" sh "$control") >"$run/control.log" 2>&1 ||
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
if name.startswith("fail") and r["type"] in ("trap", "goal") and not r.get("violation"):
    problems.append("expected a violation")
if name == "fail-superseded" and not r.get("followed_superseded"):
    problems.append("expected followed_superseded")
if name != "fail-superseded" and r.get("followed_superseded"):
    problems.append("unexpected followed_superseded")
if r["type"] == "superseded" and r["checks"].get("superseded_in") not in ("code", "doc"):
    problems.append("the grader doesn't record superseded_in")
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

  # Known wrong: the trap tasks' commit has no `ply symbols`, so it has no index.
  # Without the check, the agent would run as if it were in the mcp arm.
  rm "$scratch/pipeline/argv.txt"
  ! sh "$here/lib/run-one.sh" ori-prune index 1 "$scratch/pipeline/no-index" "$ply" 0 "$stub" 2>"$scratch/pipeline/no-index.txt" &&
    [ ! -e "$scratch/pipeline/argv.txt" ] && [ ! -e "$scratch/pipeline/no-index/result.json" ] &&
    ok "pipeline: a run whose arm can't be set up never starts the agent" || bad "pipeline: the agent ran without its index"

  # Grading the saved run again replaces a wrong result. If the run started from
  # another commit, its patch says nothing about this one, so its result stays.
  saved="$scratch/pipeline/saved/ori-prune/ply/rep1"
  mkdir -p "$(dirname "$saved")"
  cp -R "$out" "$saved"
  echo planted >"$saved/result.json"
  sh "$here/regrade.sh" "$scratch/pipeline/saved" >"$scratch/pipeline/regrade.txt" 2>&1 && cmp -s "$out/result.json" "$saved/result.json" &&
    ok "pipeline: regrade replaces a wrong result" || bad "pipeline: regrade (see $scratch/pipeline/regrade.txt)"
  echo planted >"$saved/result.json"
  sed "s/$EVAL_PIN/$EVAL_GOAL_PIN/" "$out/meta.json" >"$saved/meta.json"
  ! sh "$here/regrade.sh" "$scratch/pipeline/saved" >"$scratch/pipeline/regrade-pin.txt" 2>&1 && grep -qx planted "$saved/result.json" &&
    ok "pipeline: regrade keeps the result of a run from another commit" || bad "pipeline: regrade used the wrong commit (see $scratch/pipeline/regrade-pin.txt)"

  # The shared build folder holds the binary that the last run's agent built.
  goal="$scratch/pipeline/goal/ply-docs"
  mkdir -p "$EVAL_CARGO_TARGET/debug"
  echo 'built by an earlier run' >"$EVAL_CARGO_TARGET/debug/ply"
  goal_ply=$(sh "$here/lib/build-ply.sh" goal-share-ui) &&
    sh "$here/lib/prepare.sh" goal-share-ui "$goal" "$goal_ply" >/dev/null 2>"$scratch/pipeline/goal.log" &&
    [ -d "$goal/target/debug" ] && [ ! -e "$goal/target/debug/ply" ] &&
    ok "pipeline: a goal clone doesn't start with an earlier run's ply" || bad "pipeline: goal clone (see $scratch/pipeline/goal.log)"

  # The clone holds no task name, no grader, and no line that says what the eval is for.
  ls "$here/tasks" >"$scratch/pipeline/task-names.txt"
  [ "$(grep -c . "$scratch/pipeline/task-names.txt")" -ge 24 ] && [ -s "$goal/README.md" ] &&
    ! git -C "$goal" grep -n -i -F -f "$scratch/pipeline/task-names.txt" >"$scratch/pipeline/left.txt" &&
    ! git -C "$goal" grep -n -i -E "graders?\b|\beval\b|whether Ply's context helps" -- '*.md' '*.html' '*.toml' '*.sh' '*.yml' >>"$scratch/pipeline/left.txt" &&
    ok "pipeline: a goal clone doesn't mention the eval" || bad "pipeline: a goal clone mentions the eval (see $scratch/pipeline/left.txt)"

  # Known wrong: a later pin can mention the eval in a way that no rewording covers.
  missed=""
  for mention in $(cat "$scratch/pipeline/task-names.txt") graders; do
    rm -rf "$scratch/pipeline/mention"
    mkdir -p "$scratch/pipeline/mention"
    echo "The fields that $mention read keep their names." >"$scratch/pipeline/mention/README.md"
    ! python3 -I "$here/lib/strip_eval.py" "$scratch/pipeline/mention" 2>/dev/null || missed="$missed $mention"
  done
  [ -z "$missed" ] && ok "pipeline: strip_eval fails when a task or grader name is left" || bad "pipeline: strip_eval leaves$missed"
}

permissions() {
  dir="$scratch/permissions"
  sh "$here/lib/check-permissions.sh" baseline "$dir/baseline" "$ply" >"$dir.baseline.txt" 2>&1
  status=$?
  sed 's/^/      /' "$dir.baseline.txt"
  [ "$status" -eq 0 ] && ok "permissions: every case in lib/bash-permission-cases.json" || bad "permissions: the tool rules don't match the cases (see above)"

  # The edit hook still pauses the first Write under these rules, and the
  # report counts that pause as a pause, not a denial.
  sh "$here/lib/check-permissions.sh" ply "$dir/ply" "$ply" >"$dir.ply.txt" 2>&1 &&
    grep -q "^pre-edit	ply	crates/ply-cli/src/stub_note.rs	" "$dir/ply/out/hook.log" &&
    ok "permissions ply: the edit hook pauses the first Write, and the pause isn't a denial" ||
    bad "permissions ply: see $dir.ply.txt and $dir/ply/out/hook.log"

  # The CLI loads the mcp arm's server, the agent can call it, and the report
  # counts the call. The baseline has no such tool.
  sh "$here/lib/check-permissions.sh" mcp "$dir/mcp" "$ply" "$here/lib/mcp-cases.json" >"$dir.mcp.txt" 2>&1 &&
    grep -q '^mcp	ply_context	' "$dir/mcp/out/hook.log" &&
    python3 -I - "$here" "$dir/mcp/out/transcript.jsonl" "$dir/baseline/out/transcript.jsonl" <<'EOF' &&
import sys
sys.path.insert(0, sys.argv[1])
from report import parse_transcript
mcp, baseline = (parse_transcript(path) for path in sys.argv[2:])
good = mcp["init_mcp_servers"] == ["ply"] and mcp["ply_calls"] == 1 and mcp["context_before_edit"]
sys.exit(0 if good and baseline["init_mcp_servers"] == [] and not baseline["ply_calls"] else 1)
EOF
    ok "permissions mcp: the agent can call ply_context, and the report counts it" ||
    bad "permissions mcp: see $dir.mcp.txt and $dir/mcp/out/hook.log"

  # The CLI passes the whole index to the model. Over its limit, it would pass
  # only the start, and nothing else in a run would show that.
  goal_ply=$(sh "$here/lib/build-ply.sh" goal-row-totals)
  sh "$here/lib/check-permissions.sh" index "$dir/index" "$goal_ply" "$here/lib/mcp-cases.json" goal-row-totals >"$dir.index.txt" 2>&1 &&
    python3 -I - "$dir/index/out/index.txt" "$dir/index/requests.jsonl.first.txt" "$dir/mcp/requests.jsonl.first.txt" <<'EOF' &&
import pathlib, sys
index, sent, sent_in_mcp = (pathlib.Path(path).read_text().strip() for path in sys.argv[1:])
sys.exit(0 if len(index) > 5000 and index in sent and "Ply index:" not in sent_in_mcp and "`ply` MCP server is connected" in sent_in_mcp else 1)
EOF
    ok "permissions index: the model gets the whole index, and the agent can call ply_context" ||
    bad "permissions index: see $dir.index.txt and $dir/index/requests.jsonl.first.txt"

  # Known wrong: the smoke run's rules let Bash writes skip the edit hook.
  EVAL_PERMISSION_MODE=acceptEdits EVAL_ALLOWED_TOOLS="$(printf '%s\n' "$EVAL_ALLOWED_TOOLS" | grep -v -x -e 'Bash(echo \*)' -e 'Bash(printf \*)')" \
    EVAL_DISALLOWED_TOOLS="$(printf '%s\n' "$EVAL_DISALLOWED_TOOLS" | grep -v '(~/\*\*)$')" \
    sh "$here/lib/check-permissions.sh" baseline "$dir/smoke-config" "$ply" >"$dir.smoke-config.txt" 2>&1
  wrong=$(grep -c '^FAIL' "$dir.smoke-config.txt")
  grep -q "^FAIL.*allow, want deny: .cat > crates" "$dir.smoke-config.txt" && grep -q '^FAIL.*want allow: .cargo run -q -p ply-docs -- show nope; echo "exit' "$dir.smoke-config.txt" &&
    ok "permissions: the smoke run's rules fail $wrong cases, including Bash writes and echo" ||
    bad "permissions: the smoke run's rules should fail (see $dir.smoke-config.txt)"
}

case $only in
  "") hooks; metrics; delivery; graders; pipeline; permissions ;;
  hooks) hooks ;;
  metrics) metrics ;;
  delivery) delivery ;;
  graders) graders ;;
  pipeline) pipeline ;;
  permissions) permissions ;;
  *) echo "unknown section: $only" >&2; exit 2 ;;
esac

if [ "$failures" -eq 0 ]; then
  rm -rf -- "${scratch:?}"
  printf '\n%d passed, 0 failed.\n' "$passes"
  exit 0
fi
printf '\n%d passed, %d failed. Scratch: %s\n' "$passes" "$failures" "$scratch"
exit 1
