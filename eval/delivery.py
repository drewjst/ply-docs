"""Checks whether `ply context` gives an agent each goal task's rule. Calls no model.

Usage: python3 -I eval/delivery.py [--ply BINARY] [task-id ...]

A bundle can hold the rule, or name the rule's doc as omitted and tell the agent
to read it, or not mention it. For each task, this script prepares the clone
that a run starts from and reads the bundle that the edit hook shows for each
file in the task's rule.json. It also checks the wrong arm, whose bundle must
never do either. It also checks the index that the `index` arm shows at the
start of a session, which is the same for every file. Run it before any paid run.

`--ply` reads the bundles with another build, such as one from a later commit.

Exits 1 if a wrong arm's bundle holds a rule or names a doc that states it, or if
a doc that the task names doesn't state the rule. A rule that Ply doesn't deliver is a
finding, not an error.
"""

import argparse
import json
import pathlib
import shutil
import subprocess
import sys
import tempfile

HERE = pathlib.Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import report


def run(*command):
    done = subprocess.run([str(c) for c in command], capture_output=True, text=True)
    if done.returncode:
        sys.exit(f"{command}: exit {done.returncode}\n{done.stderr}")
    return done.stdout


def bundle(ply, root, target):
    """What the edit hook shows, and the docs that the bundle leaves out."""
    text = run(ply, "--root", root, "context", "--for", target)
    omitted = json.loads(run(ply, "--root", root, "context", "--for", target, "--json"))["omitted"]
    return text, {doc["path"] for doc in omitted}


def shown_index(ply, root):
    """What the index arm shows, and the docs that it lists."""
    text = run(sys.executable, "-I", HERE / "arms/index/ply_index.py", ply, root)
    return text, {str(doc.relative_to(root)) for doc in (root / "docs").rglob("*.md") if str(doc.relative_to(root)) in text}


HOLDS, NAMES, NOTHING = "has the rule", "names the doc, over budget", "doesn't mention it"


def describe(root, text, omitted, rule):
    if report.has_marker(text, rule["markers"]):
        return HOLDS
    # Any doc can state the rule, not only the ones that rule.json names.
    states_it = any(report.has_marker((root / doc).read_text(), rule["markers"]) for doc in omitted)
    return NAMES if states_it else NOTHING


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--ply")
    parser.add_argument("tasks", nargs="*")
    args = parser.parse_args()
    tasks = args.tasks or sorted(p.parent.name for p in HERE.glob("tasks/goal-*/rule.json"))
    errors = []
    found = []  # one list of cells per task
    indexed = {}  # what the index says about each task's rule
    print("| Task | File | Ply's bundle | Wrong arm's bundle |")
    print("|---|---|---|---|")
    for task in tasks:
        rule_path = HERE / "tasks" / task / "rule.json"
        rule = json.loads(rule_path.read_text())
        pinned = run("sh", HERE / "lib/build-ply.sh", task).strip()
        ply = args.ply or pinned
        work = pathlib.Path(tempfile.mkdtemp())
        clone, shadow = work / "ply-docs", work / "shadow"
        run("sh", HERE / "lib/prepare.sh", task, clone, pinned)
        run(sys.executable, "-I", HERE / "lib/make_wrong_shadow.py", clone, shadow, rule_path)
        shutil.copytree(clone / "crates", shadow / "crates")  # sync-shadow.sh does this in a run
        for doc in rule["docs"]:
            if not report.has_marker((clone / doc).read_text(), rule["markers"]):
                errors.append(f"{task}: {doc} has none of the markers")
        cells = []
        for target in rule["files"]:
            text, omitted = bundle(ply, clone, target)
            wrong, wrong_omitted = bundle(ply, shadow, target)
            cells.append(describe(clone, text, omitted, rule))
            wrong_cell = describe(shadow, wrong, wrong_omitted, rule)
            if wrong_cell != NOTHING:
                errors.append(f"{task}: the wrong arm's bundle for {target} {wrong_cell}")
            print(f"| {task} | `{target}` | {cells[-1]} | {wrong_cell} |")
        found.append((task, cells))
        indexed[task] = describe(clone, *shown_index(ply, clone), rule)
        shutil.rmtree(work)
    every = [task for task, cells in found if all(c == HOLDS for c in cells)]
    none = [(task, cells) for task, cells in found if HOLDS not in cells]
    files = [c for _, cells in none for c in cells]
    print(f"\nThe bundle has the rule for every listed file in {len(every)} of {len(found)} tasks, "
          f"and for no listed file in {len(none)}: {', '.join(task for task, _ in none) or 'none'}. "
          f"In those {len(none)}, it names the rule's doc for {files.count(NAMES)} of {len(files)} files.")
    print("\n| Task | Index |\n|---|---|")
    for task, cell in indexed.items():
        print(f"| {task} | {'lists the doc, without the rule' if cell == NAMES else cell} |")
    print(f"\nThe index has the rule in {sum(c == HOLDS for c in indexed.values())} of {len(indexed)} tasks.")
    for error in errors:
        print(f"error: {error}", file=sys.stderr)
    return 1 if errors else 0


if __name__ == "__main__":
    sys.exit(main())
