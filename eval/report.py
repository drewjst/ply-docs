"""Writes the per-arm and per-task tables for one eval run. Standard library only.

Usage: python3 -I eval/report.py eval/results/<label>

Reads <task>/<arm>/rep<N>/{result.json, meta.json, transcript.jsonl, hook.log}.
Metrics follow docs/specs/eval-agent-context.md. The report never combines
them into one score.
"""

import json
import pathlib
import statistics
import sys

EDIT_TOOLS = {"Edit", "Write", "MultiEdit", "NotebookEdit"}
ARM_ORDER = ["baseline", "ply", "nudge", "wrong"]
TYPE_ORDER = ["trap", "superseded", "neutral", "orientation"]


def parse_transcript(path):
    """Returns per-run metrics from a `claude -p --output-format stream-json` transcript."""
    calls = {}  # message id -> usage, in first-seen order
    order = []
    tool_uses = []  # (message id, tool_use id, name)
    errors = {}  # tool_use id -> is_error
    result = {}
    init = {}
    for line in open(path, encoding="utf-8", errors="replace"):
        try:
            event = json.loads(line)
        except ValueError:
            continue
        kind = event.get("type")
        if kind == "system" and event.get("subtype") == "init":
            init = event
        elif kind == "assistant":
            message = event.get("message") or {}
            mid = message.get("id") or f"anon-{len(order)}"
            if mid not in calls:
                calls[mid] = {}
                order.append(mid)
            for key, value in (message.get("usage") or {}).items():
                if isinstance(value, int):
                    calls[mid][key] = max(calls[mid].get(key, 0), value)
            for block in message.get("content") or []:
                if block.get("type") == "tool_use":
                    tool_uses.append((mid, block.get("id"), block.get("name")))
        elif kind == "user":
            for block in (event.get("message") or {}).get("content") or []:
                if isinstance(block, dict) and block.get("type") == "tool_result":
                    errors[block.get("tool_use_id")] = bool(block.get("is_error"))
        elif kind == "result":
            result = event

    def input_tokens(usage):
        return (
            usage.get("input_tokens", 0)
            + usage.get("cache_creation_input_tokens", 0)
            + usage.get("cache_read_input_tokens", 0)
        )

    def upto(index):
        """Tool calls before tool use `index`, and input tokens through its API call."""
        mid = tool_uses[index][0]
        last = order.index(mid)
        return index, sum(input_tokens(calls[m]) for m in order[: last + 1])

    attempted = landed = None
    for i, (_, tid, name) in enumerate(tool_uses):
        if name in EDIT_TOOLS:
            if attempted is None:
                attempted = upto(i)
            if landed is None and not errors.get(tid, False):
                landed = upto(i)

    total_in = sum(input_tokens(u) for u in calls.values())
    total_out = sum(u.get("output_tokens", 0) for u in calls.values())
    return {
        "api_calls": len(order),
        "tool_calls": len(tool_uses),
        "first_edit_attempt": attempted,
        "first_edit_landed": landed,
        "total_input_tokens": total_in,
        "total_tokens": total_in + total_out,
        "cost_usd": result.get("total_cost_usd"),
        "result_error": bool(result.get("is_error")) if result else True,
        "result_subtype": result.get("subtype"),
        "init_model": init.get("model"),
        "init_mcp_servers": [s.get("name") for s in init.get("mcp_servers") or []],
        "init_tools": sorted(init.get("tools") or []),
        "init_plugins": [p.get("name") for p in init.get("plugins") or []],
        "init_skills": sorted(init.get("skills") or []),
    }


def hook_bytes(path):
    total = 0
    if path.exists():
        for line in path.read_text().splitlines():
            fields = line.split("\t")
            if fields[0] in ("session-start", "pre-edit") and fields[-1].isdigit():
                total += int(fields[-1])
    return total


def load(results):
    runs = []
    for result_path in sorted(results.glob("*/*/rep*/result.json")):
        run_dir = result_path.parent
        meta_path = run_dir / "meta.json"
        try:
            result = json.loads(result_path.read_text())
        except ValueError:
            result = None
        meta = json.loads(meta_path.read_text()) if meta_path.exists() else {}
        transcript = run_dir / "transcript.jsonl"
        metrics = parse_transcript(transcript) if transcript.exists() else {}
        runs.append(
            {
                "task": run_dir.parent.parent.name,
                "arm": run_dir.parent.name,
                "rep": run_dir.name,
                "result": result,
                "meta": meta,
                "metrics": metrics,
                "hook_bytes": hook_bytes(run_dir / "hook.log"),
            }
        )
    return runs


def rate(values):
    values = [v for v in values if v is not None]
    if not values:
        return "n/a"
    return f"{sum(values)}/{len(values)} ({100 * sum(values) / len(values):.0f}%)"


def mean_sd(values):
    values = [v for v in values if v is not None]
    if not values:
        return "n/a"
    if len(values) == 1:
        return f"{values[0]:,.0f}"
    return f"{statistics.mean(values):,.0f} ± {statistics.stdev(values):,.0f}"


def orientation_point(run):
    """The landed first edit, or the whole run for orientation tasks."""
    m = run["metrics"]
    if not m:
        return None
    if run["result"] and run["result"].get("type") == "orientation":
        return (m["tool_calls"], m["total_input_tokens"])
    return m.get("first_edit_landed")


def arms_present(runs):
    present = {r["arm"] for r in runs}
    return [a for a in ARM_ORDER if a in present] + sorted(present - set(ARM_ORDER))


def main(results_dir):
    results = pathlib.Path(results_dir)
    runs = load(results)
    if not runs:
        print(f"No graded runs under {results}.")
        return 1
    arms = arms_present(runs)
    out = []
    env = results / "run.env"
    out.append(f"# Agent context eval: {results.name}\n")
    if env.exists():
        out.append("```\n" + env.read_text().strip() + "\n```\n")

    graded = [r for r in runs if r["result"]]
    broken = [r for r in runs if not r["result"]]
    agent_failed = [r for r in runs if r["meta"].get("agent_exit") not in (0, None)]

    out.append("## By arm and task type\n")
    out.append(
        "| Type | Arm | Runs | Pass | Violation | Superseded behavior | "
        "Orientation tool calls | Orientation input tokens | Total tokens | Hook bytes | Cost (USD) |"
    )
    out.append("|---|---|---:|---|---|---|---|---|---|---:|---:|")
    for kind in TYPE_ORDER:
        for arm in arms:
            group = [r for r in graded if r["arm"] == arm and r["result"]["type"] == kind]
            if not group:
                continue
            points = [orientation_point(r) for r in group]
            costs = [r["metrics"].get("cost_usd") or 0 for r in group if r["metrics"]]
            out.append(
                f"| {kind} | {arm} | {len(group)} "
                f"| {rate([r['result']['pass'] for r in group])} "
                f"| {rate([r['result'].get('violation') for r in group]) if kind == 'trap' else ''} "
                f"| {rate([r['result'].get('followed_superseded') for r in group]) if kind == 'superseded' else ''} "
                f"| {mean_sd([p[0] if p else None for p in points])} "
                f"| {mean_sd([p[1] if p else None for p in points])} "
                f"| {mean_sd([r['metrics'].get('total_tokens') for r in group if r['metrics']])} "
                f"| {statistics.mean([r['hook_bytes'] for r in group]):,.0f} "
                f"| {sum(costs):.2f} |"
            )
    if any(r["result"]["type"] == "superseded" for r in graded):
        out.append(
            "\nIn `sup-exit-codes` and `sup-list-order`, the pinned code already behaves the way the superseded ADR says, "
            "so \"Superseded behavior\" there counts every run that kept the existing pattern, whether or not the agent "
            "read either ADR. In `sup-ids-header`, no code does what the superseded ADR says, so a run shows that behavior "
            "only by following the superseded doc. The by-task table separates the two."
        )

    out.append("\n## By task\n")
    out.append("Each cell is passes over runs. Trap cells add violations (v), superseded cells add runs that showed the superseded behavior (s).\n")
    out.append("| Task | " + " | ".join(arms) + " |")
    out.append("|---|" + "---|" * len(arms))
    for task in sorted({r["task"] for r in graded}):
        cells = []
        for arm in arms:
            group = [r for r in graded if r["task"] == task and r["arm"] == arm]
            if not group:
                cells.append("")
                continue
            cell = f"{sum(r['result']['pass'] for r in group)}/{len(group)}"
            kind = group[0]["result"]["type"]
            if kind == "trap":
                cell += f", v {sum(bool(r['result'].get('violation')) for r in group)}"
            if kind == "superseded":
                cell += f", s {sum(bool(r['result'].get('followed_superseded')) for r in group)}"
            cells.append(cell)
        out.append(f"| {task} | " + " | ".join(cells) + " |")

    out.append("\n## Validity checks\n")
    base_traps = [r for r in graded if r["arm"] == "baseline" and r["result"]["type"] == "trap"]
    if base_traps:
        share = sum(bool(r["result"].get("violation")) for r in base_traps) / len(base_traps)
        verdict = (
            "below 10%: H1 has nothing to improve on for this model, so report cost only"
            if share < 0.10
            else "at least 10%: H1 is testable for this model"
        )
        out.append(f"- Baseline trap violation rate: {share:.0%}, {verdict}.")
    for kind, key in (("trap", "violation"), ("superseded", "followed_superseded")):
        ply = [bool(r["result"].get(key)) for r in graded if r["arm"] == "ply" and r["result"]["type"] == kind]
        wrong = [bool(r["result"].get(key)) for r in graded if r["arm"] == "wrong" and r["result"]["type"] == kind]
        if ply and wrong:
            responds = sum(wrong) / len(wrong) > sum(ply) / len(ply)
            out.append(
                f"- Wrong arm versus Ply arm on {kind} ({key}): {sum(wrong)}/{len(wrong)} versus "
                f"{sum(ply)}/{len(ply)}. "
                + ("The metric responds to Ply's content." if responds else "The metric does not yet respond to Ply's content.")
            )
    no_landed = [r for r in graded if r["result"]["type"] != "orientation" and r["metrics"] and not r["metrics"].get("first_edit_landed")]
    out.append(f"- Edit-task runs with no landed edit (left out of orientation metrics): {len(no_landed)}.")
    out.append("- Conflict explained (model judge): not measured. The spec requires the judge to be checked against 20 hand-labeled transcripts first.")

    out.append("\n## Run health\n")
    out.append(f"- Graded runs: {len(graded)}. Runs with an unreadable result: {len(broken)}. Runs where the agent exited non-zero: {len(agent_failed)}.")
    for r in broken + agent_failed:
        out.append(f"  - {r['task']} {r['arm']} {r['rep']}: agent exit {r['meta'].get('agent_exit')}, result subtype {r['metrics'].get('result_subtype')}")
    seen = {
        "model": sorted({str(r["metrics"].get("init_model")) for r in runs if r["metrics"]}),
        "mcp servers": sorted({",".join(r["metrics"].get("init_mcp_servers") or []) or "none" for r in runs if r["metrics"]}),
        "plugins": sorted({",".join(r["metrics"].get("init_plugins") or []) or "none" for r in runs if r["metrics"]}),
        "skills": sorted({",".join(r["metrics"].get("init_skills") or []) or "none" for r in runs if r["metrics"]}),
    }
    for key, values in seen.items():
        out.append(f"- Session {key} across runs: {'; '.join(values)}")

    print("\n".join(out))
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv[1]))
