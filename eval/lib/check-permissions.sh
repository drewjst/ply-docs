#!/bin/sh
# Usage: check-permissions.sh <arm> <scratch-dir> <pinned-ply> [cases-file] [task-id]
#
# Checks the tool rules in config.sh with the real `claude` CLI and no model
# call. stub_api.py stands in for the Messages API and asks for each call in
# lib/bash-permission-cases.json in turn: Bash commands, and a few Write and
# Edit calls. run-one.sh runs the session exactly as a pilot run does, so the
# CLI applies the same tool rules and permission mode. The transcript then
# shows which calls the CLI denied.
#
# The agent gets a placeholder API key, a base URL on 127.0.0.1, and an empty
# config folder, so it has no credential that the real API would accept. Its
# HOME is an empty folder, so a write that the rules fail to stop under `~`
# lands there and not in your home folder. Cargo and rustup keep their real
# folders.
#
# Prints one ok or FAIL line per case. Exits 1 if any case fails.
set -u
evaldir=$(cd "$(dirname "$0")/.." && pwd)
arm=$1
dir=$2
ply=$3
cases=${4:-$evaldir/lib/bash-permission-cases.json}
task=${5:-ori-prune}

command -v claude >/dev/null || { echo "FAIL  permissions: claude is not on PATH"; exit 1; }
rm -rf "$dir"
mkdir -p "$dir/config" "$dir/home"
printf 'a\n' >"$dir/home/todo.txt"
python3 -I -c '
import json, sys
calls = [c.get("command") or {"tool": c["tool"], "input": c["input"]} for c in json.load(open(sys.argv[1]))]
json.dump(calls, open(sys.argv[2], "w"))
' "$cases" "$dir/script.json"

python3 -I "$evaldir/lib/stub_api.py" "$dir/script.json" "$dir/port" "$dir/requests.jsonl" "$dir/vars.json" &
stub=$!
trap 'kill "$stub" 2>/dev/null' EXIT INT TERM
tries=0
while [ ! -s "$dir/port" ] && [ "$tries" -lt 50 ]; do
  sleep 0.2
  tries=$((tries + 1))
done
[ -s "$dir/port" ] || { echo "FAIL  permissions: the stub API didn't start"; exit 1; }

real_claude=$(command -v claude)
cat >"$dir/agent.sh" <<EOF
#!/bin/sh
export CARGO_HOME="${CARGO_HOME:-$HOME/.cargo}" RUSTUP_HOME="${RUSTUP_HOME:-$HOME/.rustup}"
export HOME="$dir/home"
unset ANTHROPIC_AUTH_TOKEN CLAUDE_CODE_OAUTH_TOKEN CLAUDE_CODE_USE_BEDROCK CLAUDE_CODE_USE_VERTEX
export ANTHROPIC_BASE_URL=http://127.0.0.1:$(cat "$dir/port")
export ANTHROPIC_API_KEY=stub-placeholder-not-a-key
export CLAUDE_CONFIG_DIR="$dir/config"
export CLAUDE_CODE_DISABLE_NONESSENTIAL_TRAFFIC=1 DISABLE_TELEMETRY=1 DISABLE_AUTOUPDATER=1 DISABLE_ERROR_REPORTING=1
printf '{"@CWD@": "%s", "@HOME@": "%s"}\n' "\$(pwd)" "\$HOME" >"$dir/vars.json"
exec "$real_claude" "\$@"
EOF
chmod +x "$dir/agent.sh"

sh "$evaldir/lib/run-one.sh" "$task" "$arm" 1 "$dir/out" "$ply" 0 "$dir/agent.sh" 2>"$dir/run-one.log"

python3 -I - "$evaldir" "$cases" "$dir/out/transcript.jsonl" "$dir/requests.jsonl" "$arm" <<'PY'
import json
import sys

sys.path.insert(0, sys.argv[1])
import report

cases = json.load(open(sys.argv[2]))
metrics = report.parse_transcript(sys.argv[3])
arm = sys.argv[5]
called = set(metrics["tool_use_ids"])
denied = set(metrics["denied_tool_use_ids"])
requests = sum(1 for _ in open(sys.argv[4]))
failures = 0
if requests < len(cases) + 1:
    print(f"FAIL  permissions {arm}: the stub answered {requests} requests; want at least {len(cases) + 1}")
    failures += 1
for i, case in enumerate(cases):
    tid = f"toolu_stub{i:03d}"
    short = (case.get("command") or f"{case.get('tool')} {case['input'].get('file_path', '')}").splitlines()[0][:70]
    if tid not in called:
        print(f"FAIL  permissions {arm}: case {i + 1} never ran ({short})")
        failures += 1
        continue
    got = "deny" if tid in denied else "allow"
    if got == case["expect"]:
        print(f"ok    permissions {arm}: {got} `{short}` ({case['why']})")
    else:
        reason = metrics["tool_results"].get(tid, "")[:120].replace("\n", " ")
        print(f"FAIL  permissions {arm}: {got}, want {case['expect']}: `{short}` {reason}")
        failures += 1
sys.exit(1 if failures else 0)
PY
