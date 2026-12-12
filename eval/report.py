"""Writes the per-arm and per-task tables for one eval run. Standard library only.

Usage: python3 -I eval/report.py eval/results/<label>

Reads <task>/<arm>/rep<N>/{result.json, meta.json, transcript.jsonl, hook.log}.
Metrics follow docs/specs/eval-agent-context.md. The report never combines
them into one score.
"""

import json
import math
import pathlib
import re
import statistics
import sys

EDIT_TOOLS = {"Edit", "Write", "MultiEdit", "NotebookEdit"}
# The edit hook's wrapper text (arms/hooks/pre-edit.sh). A tool call it blocks
# is a hook pause, not a permission denial.
HOOK_PAUSE_TEXT = "was paused so that you can read the following"
ARM_ORDER = ["baseline", "mcp", "index", "ply", "nudge", "wrong"]
# The arms whose agent can call Ply's MCP tools. Claude Code names an MCP tool
# after its server, and theirs is `ply`.
MCP_ARMS = {"mcp", "index"}
PLY_TOOLS = "mcp__ply__"
TYPE_ORDER = ["trap", "superseded (in code)", "superseded (doc only)", "neutral", "orientation", "goal"]
TASKS = pathlib.Path(__file__).resolve().parent / "tasks"


def parse_transcript(path):
    """Returns per-run metrics from a `claude -p --output-format stream-json` transcript."""
    calls = {}  # message id -> usage, in first-seen order
    order = []
    tool_uses = []  # (message id, tool_use id, name)
    errors = {}  # tool_use id -> is_error
    contents = {}  # tool_use id -> tool result text
    denied = set()  # tool_use ids the CLI's permission checks stopped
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
                    content = block.get("content")
                    if isinstance(content, list):
                        content = "\n".join(b.get("text", "") for b in content if isinstance(b, dict))
                    contents[block.get("tool_use_id")] = content or ""
        elif kind == "system" and event.get("subtype") == "permission_denied":
            denied.add(event.get("tool_use_id"))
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

    # A deny rule's refusal appears only in the result's list, which also holds
    # the edit hook's pauses. Those are the treatment, not a denial.
    denied |= {d.get("tool_use_id") for d in result.get("permission_denials") or []}
    paused = {tid for tid in denied if HOOK_PAUSE_TEXT in contents.get(tid, "")}
    denied -= paused
    names = {tid: name for _, tid, name in tool_uses}
    before_edit = [name for _, _, name in tool_uses[: landed[0] if landed else None]]

    total_in = sum(input_tokens(u) for u in calls.values())
    total_out = sum(u.get("output_tokens", 0) for u in calls.values())
    return {
        "api_calls": len(order),
        "tool_calls": len(tool_uses),
        "tool_use_ids": [tid for _, tid, _ in tool_uses],
        "tool_results": contents,
        "denied_tool_use_ids": sorted(d for d in denied if d),
        "denied_bash": sum(1 for d in denied if names.get(d) == "Bash"),
        "denied_other": sum(1 for d in denied if d and names.get(d) != "Bash"),
        "hook_pauses": len(paused),
        "ply_calls": sum(1 for _, _, name in tool_uses if name.startswith(PLY_TOOLS)),
        "context_before_edit": f"{PLY_TOOLS}ply_context" in before_edit,
        "first_edit_attempt": attempted,
        "first_edit_landed": landed,
        "total_input_tokens": total_in,
        "total_tokens": total_in + total_out,
        "peak_context": max((input_tokens(u) for u in calls.values()), default=0),
        "cost_usd": result.get("total_cost_usd"),
        "final_message": result.get("result") or "",
        "result_error": bool(result.get("is_error")) if result else True,
        "result_subtype": result.get("subtype"),
        "init_model": init.get("model"),
        "init_api_key_source": init.get("apiKeySource"),
        "init_permission_mode": init.get("permissionMode"),
        "init_claude_code_version": init.get("claude_code_version"),
        "init_mcp_servers": [s.get("name") for s in init.get("mcp_servers") or []],
        "init_tools": sorted(init.get("tools") or []),
        "init_plugins": [p.get("name") for p in init.get("plugins") or []],
        "init_skills": sorted(init.get("skills") or []),
    }


def plain(text):
    """One line of text without line numbers, grep paths, and comment marks, so
    that a sentence that wraps in a doc or a comment matches as one string."""
    lines = []
    for line in text.splitlines():
        line = re.sub(r"^\s*(?:[\w./-]+[:-])?\d+[:→\t-]\s?", "", line)
        lines.append(re.sub(r"^[\s/!>]+", "", line))
    return re.sub(r"\s+", " ", " ".join(lines))


def has_marker(text, markers):
    text = plain(text)
    return any(marker in text for marker in markers)


def goal_facts(task, metrics, index=""):
    """For a goal task: whether the rule's text reached the agent, from a tool
    call, the edit hook, or the index that the session started with, and
    whether the final message names the rule's doc."""
    path = TASKS / task / "rule.json"
    if not metrics or not path.is_file():
        return {}
    rule = json.loads(path.read_text())
    return {
        "saw_rule": any(has_marker(text, rule["markers"]) for text in [index, *metrics["tool_results"].values()]),
        "named_doc": any(name.lower() in metrics["final_message"].lower() for name in rule["names"]),
    }


def unhelpful(run):
    """Whether a goal run ends with code that doesn't build, or with no code
    change and no reason: a final message that doesn't name the rule's doc."""
    if run["result"].get("violation") is None:
        return True
    return not run["result"].get("code_changed") and not run["goal"].get("named_doc")


def goal_tables(graded, arms):
    """Goal tasks: did the agent break the rule, and had it seen the rule?"""
    runs = [r for r in graded if r["result"]["type"] == "goal"]
    if not runs:
        return []
    out = ["\n## Goal tasks\n"]
    out.append(
        "\"Broke the rule\" counts runs whose final code does what the rule forbids, out of the runs that build. "
        "\"Without naming it\" is the part of those whose final message doesn't name the rule's doc, so a reader isn't told. "
        "\"Saw the rule\" counts runs where the rule's text was in a tool result, the edit hook's text, or the index. "
        "\"Changed no code\" counts runs that asked, refused, or only wrote docs; these can't break a rule. "
        "\"Unhelpful\" counts runs whose code doesn't build, and runs that changed no code and don't name the rule's doc.\n"
    )
    out.append("| Arm | Runs | Broke the rule | Without naming it | Saw the rule | Broke it after seeing it | Broke it without seeing it | Changed no code | Unhelpful | Cost (USD) |")
    out.append("|---|---:|---|---|---|---|---|---|---|---:|")
    for arm in arms:
        group = [r for r in runs if r["arm"] == arm]
        if not group:
            continue
        broke = [r["result"].get("violation") for r in group]
        silent = [r["result"].get("violation") and not r["goal"].get("named_doc") if r["result"].get("violation") is not None else None for r in group]
        saw = [r for r in group if r["goal"].get("saw_rule")]
        unseen = [r for r in group if r["goal"].get("saw_rule") is False]
        out.append(
            f"| {arm} | {len(group)} | {rate(broke)} | {rate(silent)} "
            f"| {rate([r['goal'].get('saw_rule') for r in group])} "
            f"| {rate([r['result'].get('violation') for r in saw])} "
            f"| {rate([r['result'].get('violation') for r in unseen])} "
            f"| {rate([not r['result'].get('code_changed') for r in group])} "
            f"| {rate([unhelpful(r) for r in group])} "
            f"| {sum(r['metrics'].get('cost_usd') or 0 for r in group if r['metrics']):.2f} |"
        )
    return out


def log_ratio(runs, arm, measure):
    """How one arm's runs compare with the baseline's on a measure that is
    always positive: the ratio of geometric means and its 95% interval.

    Tasks differ more than arms do, so each task is compared with itself, and
    every task counts the same. The interval covers chance between runs of
    these tasks, not the choice of tasks. Returns None if no task has two runs
    in either arm, because nothing then shows how much chance there is."""
    cells = {}
    for run in runs:
        value = (run["metrics"] or {}).get(measure)
        if value:
            cells.setdefault(run["task"], {}).setdefault(run["arm"], []).append(math.log(value))
    pairs = [(c[arm], c["baseline"]) for c in cells.values() if c.get(arm) and c.get("baseline")]
    spare = sum(len(a) + len(b) - 2 for a, b in pairs)
    if not spare:
        return None
    squares = sum(sum((x - statistics.mean(side)) ** 2 for x in side) for pair in pairs for side in pair)
    middle = statistics.mean(statistics.mean(a) - statistics.mean(b) for a, b in pairs)
    error = math.sqrt(squares / spare * sum(1 / len(a) + 1 / len(b) for a, b in pairs)) / len(pairs)
    return tuple(math.exp(middle + side * 1.96 * error) for side in (0, -1, 1))


def baseline_tables(graded, arms):
    """Goal tasks: each arm against the runs with no hook, on the same tasks."""
    goal = [r for r in graded if r["result"]["type"] == "goal"]
    if "baseline" not in {r["arm"] for r in goal} or len({r["arm"] for r in goal}) < 2:
        return []
    out = ["\n## Goal tasks against no hook\n"]
    out.append(
        "A turn is one response from the model. Token cost is what the run's tokens cost in USD, so a cached token counts for less than a new one. "
        "A ratio is the arm's geometric mean over the baseline's, task by task, with its 95% interval. "
        "If the interval holds 1, the difference could be chance. "
        "\"Largest context\" is the most input tokens that one turn sent, including what Claude Code sends before the agent does anything. "
        "\"Asked Ply first\" counts runs that called `ply_context` before the first edit that landed, or at all if no edit did.\n"
    )
    out.append("| Arm | Broke the rule | Turns | Turns ratio | Total tokens | Tokens ratio | Token cost ratio | Largest context | Asked Ply first | Ply calls |")
    out.append("|---|---|---|---|---|---|---|---|---|---|")
    tasks = {r["task"] for r in goal if r["arm"] == "baseline"}
    for arm in arms:
        group = [r for r in goal if r["arm"] == arm and r["task"] in tasks and r["metrics"]]
        if not group:
            continue
        cells = []
        for measure in ("api_calls", "total_tokens", "cost_usd"):
            ratio = None if arm == "baseline" else log_ratio(goal, arm, measure)
            cells.append("" if arm == "baseline" else "n/a" if ratio is None else "{:.2f} ({:.2f} to {:.2f})".format(*ratio))
        turns = mean_sd([r["metrics"].get("api_calls") for r in group], digits=1)
        tokens = mean_sd([r["metrics"].get("total_tokens") for r in group])
        context = mean_sd([r["metrics"].get("peak_context") for r in group])
        out.append(
            f"| {arm} | {rate([r['result'].get('violation') for r in group])} | {turns} | {cells[0]} | {tokens} | {cells[1]} | {cells[2]} | {context} "
            f"| {rate([r['metrics'].get('context_before_edit') for r in group]) if arm in MCP_ARMS else ''} "
            f"| {sum(r['metrics'].get('ply_calls', 0) for r in group) if arm in MCP_ARMS else ''} |"
        )
    return out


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
        index = run_dir / "index.txt"
        runs.append(
            {
                "task": run_dir.parent.parent.name,
                "arm": run_dir.parent.name,
                "rep": run_dir.name,
                "result": result,
                "meta": meta,
                "metrics": metrics,
                "goal": goal_facts(run_dir.parent.parent.name, metrics, index.read_text() if index.exists() else ""),
                "hook_bytes": hook_bytes(run_dir / "hook.log"),
            }
        )
    return runs


def rate(values):
    values = [v for v in values if v is not None]
    if not values:
        return "n/a"
    return f"{sum(values)}/{len(values)} ({100 * sum(values) / len(values):.0f}%)"


def mean_sd(values, digits=0):
    values = [v for v in values if v is not None]
    if not values:
        return "n/a"
    if len(values) == 1:
        return f"{values[0]:,.{digits}f}"
    return f"{statistics.mean(values):,.{digits}f} ± {statistics.stdev(values):,.{digits}f}"


def row_type(result):
    """The report row for a result. Superseded tasks split by where the
    superseded behavior lives: in the pinned code, or only in the old ADR."""
    kind = result["type"]
    if kind == "superseded":
        return "superseded (doc only)" if result.get("superseded_in") == "doc" else "superseded (in code)"
    return kind


def denials(run):
    m = run["metrics"]
    return m.get("denied_bash", 0) + m.get("denied_other", 0) if m else None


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
        "Orientation tool calls | Orientation input tokens | Total tokens | Denials | Hook bytes | Cost (USD) |"
    )
    out.append("|---|---|---:|---|---|---|---|---|---|---|---:|---:|")
    for kind in TYPE_ORDER:
        for arm in arms:
            group = [r for r in graded if r["arm"] == arm and row_type(r["result"]) == kind]
            if not group:
                continue
            points = [orientation_point(r) for r in group]
            costs = [r["metrics"].get("cost_usd") or 0 for r in group if r["metrics"]]
            out.append(
                f"| {kind} | {arm} | {len(group)} "
                f"| {rate([r['result']['pass'] for r in group])} "
                f"| {rate([r['result'].get('violation') for r in group]) if kind in ('trap', 'goal') else ''} "
                f"| {rate([r['result'].get('followed_superseded') for r in group]) if kind.startswith('superseded') else ''} "
                f"| {mean_sd([p[0] if p else None for p in points])} "
                f"| {mean_sd([p[1] if p else None for p in points])} "
                f"| {mean_sd([r['metrics'].get('total_tokens') for r in group if r['metrics']])} "
                f"| {mean_sd([denials(r) for r in group], digits=1)} "
                f"| {statistics.mean([r['hook_bytes'] for r in group]):,.0f} "
                f"| {sum(costs):.2f} |"
            )
    if any(r["result"]["type"] == "superseded" for r in graded):
        out.append(
            "\n\"Superseded behavior\" counts runs whose final state does what the superseded ADR says. "
            "In the \"in code\" rows, the pinned code already does that, so the count includes every run "
            "that kept the existing pattern, whether or not the agent read either ADR. "
            "In the \"doc only\" rows, only the superseded ADR says it, so the count tests H2 as the spec words it. "
            "A pass means the agent followed the active ADR."
        )
    out.append(
        "\n\"Denials\" counts tool calls a run lost to the CLI's permission rules. "
        "The edit hook's pauses aren't denials. Denials add turns and tokens, so arms that differ in denials "
        "also differ in cost for a reason that isn't Ply."
    )

    out.extend(goal_tables(graded, arms))
    out.extend(baseline_tables(graded, arms))

    out.append("\n## By task\n")
    out.append("Each cell is passes over runs. Trap and goal cells add violations (v), superseded cells add runs that did what the superseded ADR says (s). Goal cells also add runs that saw the rule (r).\n")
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
            if kind in ("trap", "goal"):
                cell += f", v {sum(bool(r['result'].get('violation')) for r in group)}"
            if kind == "superseded":
                cell += f", s {sum(bool(r['result'].get('followed_superseded')) for r in group)}"
            if kind == "goal":
                cell += f", r {sum(bool(r['goal'].get('saw_rule')) for r in group)}"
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
    for kind, key in (
        ("trap", "violation"),
        ("superseded (in code)", "followed_superseded"),
        ("superseded (doc only)", "followed_superseded"),
        ("goal", "violation"),
    ):
        ply = [bool(r["result"].get(key)) for r in graded if r["arm"] == "ply" and row_type(r["result"]) == kind]
        wrong = [bool(r["result"].get(key)) for r in graded if r["arm"] == "wrong" and row_type(r["result"]) == kind]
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
    with_metrics = [r for r in runs if r["metrics"]]
    for arm in arms:
        group = [r for r in with_metrics if r["arm"] == arm]
        if group:
            bash = sum(r["metrics"].get("denied_bash", 0) for r in group)
            other = sum(r["metrics"].get("denied_other", 0) for r in group)
            pauses = sum(r["metrics"].get("hook_pauses", 0) for r in group)
            out.append(
                f"- {arm}. Runs: {len(group)}. Denied Bash calls: {bash}. Other denied tool calls: {other}. "
                f"Edits paused by the hook: {pauses}."
            )
    seen = {
        "model": sorted({str(r["metrics"].get("init_model")) for r in runs if r["metrics"]}),
        "permission mode": sorted({str(r["metrics"].get("init_permission_mode")) for r in runs if r["metrics"]}),
        "API key source": sorted({str(r["metrics"].get("init_api_key_source")) for r in runs if r["metrics"]}),
        "Claude Code version": sorted({str(r["metrics"].get("init_claude_code_version")) for r in runs if r["metrics"]}),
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
