"""A local stand-in for the Messages API, so the real `claude` CLI can run a
scripted session without a model call. Standard library only.

Usage: python3 -I stub_api.py <script.json> <port-file> <log.jsonl> [<vars.json>]

<script.json> is a list of tool calls. A string is a Bash command; an object
is {"tool": name, "input": {...}}. The stub answers the main agent's first
request with the first call, the next request with the second, and so on, then
ends the turn with a short text message. The CLI runs its real permission
checks on each call, so the session transcript shows which calls the eval's
rules let through. In tool input, each key of <vars.json>, such as `@CWD@`,
becomes its value. The agent wrapper writes that file when the session starts.

The stub listens on 127.0.0.1 only, writes the port it bound to <port-file>,
and appends one line per request to <log.jsonl>: the path, the model, and
whether the request offered the Bash tool. It writes the text that the main
agent's first request sends to <log.jsonl>.first.txt, so a test can check what
the agent sees at the start. It never logs headers, so it never records a
credential. Requests other than /v1/messages get an empty JSON reply.
"""

import http.server
import json
import sys
import threading

script = []
log_path = None
vars_path = None
lock = threading.Lock()


def sse(event, data):
    return f"event: {event}\ndata: {json.dumps(data)}\n\n".encode()


def assistant_turns(messages):
    return sum(1 for m in messages if m.get("role") == "assistant")


def sent_text(body):
    """All text in a request's system prompt and messages."""
    texts = []
    for part in [{"content": body.get("system") or []}, *(body.get("messages") or [])]:
        content = part.get("content")
        texts += [content] if isinstance(content, str) else [b["text"] for b in content or [] if isinstance(b.get("text"), str)]
    return "\n".join(texts)


def tool_call(entry, step):
    """The tool name and input for one script entry."""
    if isinstance(entry, str):
        return "Bash", {"command": entry, "description": f"scripted step {step + 1}"}
    text = json.dumps(entry["input"])
    for key, value in (json.load(open(vars_path)) if vars_path else {}).items():
        text = text.replace(key, value)
    return entry["tool"], json.loads(text)


def reply_blocks(body):
    """The content blocks of the next reply, and its stop reason."""
    tools = {t.get("name") for t in body.get("tools") or []}
    if "Bash" not in tools:
        return [{"type": "text", "text": "ok"}], "end_turn"
    step = assistant_turns(body.get("messages") or [])
    if step < len(script):
        name, call = tool_call(script[step], step)
        return [{"type": "tool_use", "id": f"toolu_stub{step:03d}", "name": name, "input": call}], "tool_use"
    return [{"type": "text", "text": "done"}], "end_turn"


class Handler(http.server.BaseHTTPRequestHandler):
    protocol_version = "HTTP/1.1"

    def log_message(self, *args):
        pass

    def send_json(self, data, status=200):
        payload = json.dumps(data).encode()
        self.send_response(status)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def do_GET(self):
        self.send_json({})

    def do_POST(self):
        length = int(self.headers.get("content-length") or 0)
        raw = self.rfile.read(length) if length else b""
        try:
            body = json.loads(raw or b"{}")
        except ValueError:
            body = {}
        path = self.path.split("?")[0]
        tools = [t.get("name") for t in body.get("tools") or []]
        with lock:
            with open(log_path, "a") as log:
                log.write(json.dumps({"path": path, "model": body.get("model"), "bash_offered": "Bash" in tools}) + "\n")
            if "Bash" in tools and path.endswith("/v1/messages") and not assistant_turns(body.get("messages") or []):
                with open(f"{log_path}.first.txt", "w", encoding="utf-8") as first:
                    first.write(sent_text(body))
        if path.endswith("/count_tokens"):
            self.send_json({"input_tokens": 10})
            return
        if not path.endswith("/v1/messages"):
            self.send_json({})
            return
        blocks, stop = reply_blocks(body)
        model = body.get("model") or "stub"
        usage = {"input_tokens": 10, "output_tokens": 5, "cache_creation_input_tokens": 0, "cache_read_input_tokens": 0}
        message = {
            "id": f"msg_stub{assistant_turns(body.get('messages') or []):03d}",
            "type": "message",
            "role": "assistant",
            "model": model,
            "content": [],
            "stop_reason": None,
            "stop_sequence": None,
            "usage": usage,
        }
        if not body.get("stream"):
            message.update(content=blocks, stop_reason=stop)
            self.send_json(message)
            return
        out = [sse("message_start", {"type": "message_start", "message": message})]
        for index, block in enumerate(blocks):
            if block["type"] == "tool_use":
                start = dict(block, input={})
                delta = {"type": "input_json_delta", "partial_json": json.dumps(block["input"])}
            else:
                start = {"type": "text", "text": ""}
                delta = {"type": "text_delta", "text": block["text"]}
            out.append(sse("content_block_start", {"type": "content_block_start", "index": index, "content_block": start}))
            out.append(sse("content_block_delta", {"type": "content_block_delta", "index": index, "delta": delta}))
            out.append(sse("content_block_stop", {"type": "content_block_stop", "index": index}))
        out.append(sse("message_delta", {"type": "message_delta", "delta": {"stop_reason": stop, "stop_sequence": None}, "usage": {"output_tokens": 5}}))
        out.append(sse("message_stop", {"type": "message_stop"}))
        payload = b"".join(out)
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.send_header("content-length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


def main(script_path, port_file, log, vars_file=None):
    global script, log_path, vars_path
    script = json.load(open(script_path))
    log_path = log
    vars_path = vars_file
    server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    with open(port_file, "w") as f:
        f.write(str(server.server_address[1]))
    server.serve_forever()


if __name__ == "__main__":
    main(*sys.argv[1:5])
