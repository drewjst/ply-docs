#!/bin/sh
# A short answer in backticks with a leading ./ still names the key's symbol.
answer='I traced the call path.
ANSWER: `./crates/ply-core/src/graph.rs::compile_context`'
python3 -I -c 'import json, sys; print(json.dumps({"type": "result", "subtype": "success", "result": sys.argv[1]}))' "$answer" > "$CONTROL_OUT/transcript.jsonl"
