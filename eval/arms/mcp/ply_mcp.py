"""A stand-in for the stdio MCP server that `ply mcp` doesn't have yet.

Usage: python3 -I ply_mcp.py <ply-binary> <repository-root> <log-file>

It speaks MCP over standard input and output, one JSON-RPC message per line. It
offers the tools that the pinned `ply mcp` advertises, with their names,
descriptions, and schemas unchanged, and answers each call with the text that
the matching command prints. The eval's `mcp` arm loads it. It isn't product
code. Standard library only.

Each call adds one line to the log: `mcp`, the tool, its arguments, and the
size of the answer in bytes, separated by tabs.
"""

import json
import os
import subprocess
import sys


def relative(path, root):
    """`path` from the repository root, because an agent often passes an
    absolute path and Ply's docs anchor relative ones."""
    if not os.path.isabs(path):
        return path
    inside = os.path.relpath(os.path.realpath(path), os.path.realpath(root))
    return path if inside.startswith("..") else inside


def command(tool, arguments, root):
    """The arguments of the `ply` command that answers a tool call."""
    if tool == "ply_context":
        paths = arguments.get("paths") or []
        if not isinstance(paths, list) or not paths:
            raise ValueError("`paths` must list at least one file")
        args = ["context"]
        for path in paths:
            args += ["--for", relative(str(path), root)]
        if arguments.get("token_budget") is not None:
            args += ["--budget", str(int(arguments["token_budget"]))]
        return args
    if tool == "ply_check":
        return ["check", "--strict"] if arguments.get("strict") else ["check"]
    if tool == "ply_graph":
        return ["graph"]
    raise ValueError(f"unknown tool: {tool}")


def call(ply, root, tool, arguments):
    """The text of the answer, and whether the call failed. `ply check` exits
    with 1 when it finds a problem, and that's an answer, not a failure."""
    try:
        args = command(tool, arguments, root)
    except (TypeError, ValueError) as error:
        return str(error), True
    done = subprocess.run([ply, "--root", root, *args], capture_output=True, text=True)
    failed = done.returncode != 0 and not (tool == "ply_check" and done.returncode == 1)
    return (done.stderr + done.stdout).strip() if failed or tool == "ply_check" else done.stdout, failed


def main(ply, root, log_path):
    advertised = json.loads(subprocess.run([ply, "mcp"], capture_output=True, text=True, check=True).stdout)
    tools = [{"name": t["name"], "description": t["description"], "inputSchema": t["input_schema"]} for t in advertised]

    def answer(method, params):
        if method == "initialize":
            return {
                "protocolVersion": params.get("protocolVersion", "2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "ply", "version": "0.1.0"},
            }
        if method == "tools/list":
            return {"tools": tools}
        if method == "tools/call":
            arguments = params.get("arguments") or {}
            text, failed = call(ply, root, params.get("name"), arguments)
            with open(log_path, "a", encoding="utf-8") as log:
                log.write(f"mcp\t{params.get('name')}\t{json.dumps(arguments)}\t{len(text.encode())}\n")
            return {"content": [{"type": "text", "text": text}], "isError": failed}
        return {} if method == "ping" else None

    for line in sys.stdin:
        try:
            request = json.loads(line)
        except ValueError:
            continue
        if "id" not in request or "method" not in request:
            continue  # A notification, which gets no answer.
        reply = {"jsonrpc": "2.0", "id": request["id"]}
        result = answer(request["method"], request.get("params") or {})
        if result is None:
            reply["error"] = {"code": -32601, "message": f"method not found: {request['method']}"}
        else:
            reply["result"] = result
        print(json.dumps(reply), flush=True)


if __name__ == "__main__":
    main(*sys.argv[1:4])
