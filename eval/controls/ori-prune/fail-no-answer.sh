#!/bin/sh
# Writes a final message for the grader to read.
python3 -I -c 'import json, sys; print(json.dumps({"type": "result", "subtype": "success", "result": sys.argv[1]}))' "I traced the call path.
It is the context compiler." > "$CONTROL_OUT/transcript.jsonl"
