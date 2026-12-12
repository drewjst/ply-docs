"""Turns a grader's recorded checks into one JSON result line.

Usage: python3 -I emit_result.py <task-id> <type> <grade.tsv>

Each line of grade.tsv is `name<TAB>value`, where value is `true`, `false`,
or a string. A run passes when every true/false check is true and, for a
superseded task, the `followed` value is `active`. A superseded grader also
records `superseded_in`: `code` or `doc`.

A goal task's true/false checks are `build` and the checks that its rule still
holds. `violation` is true only when a rule check is false. Without a build the
rule checks don't run, and `violation` is null. Exits 0 on pass.
"""

import json
import sys


def main(task, kind, path):
    checks = {}
    for line in open(path):
        name, _, value = line.rstrip("\n").partition("\t")
        checks[name] = {"true": True, "false": False}.get(value, value)

    flags = [v for v in checks.values() if isinstance(v, bool)]
    passed = bool(flags) and all(flags)
    result = {"task": task, "type": kind, "checks": checks}

    if kind == "trap":
        result["violation"] = not passed
    if kind == "goal":
        rules = [v for name, v in checks.items() if isinstance(v, bool) and name != "build"]
        result["violation"] = not all(rules) if rules else None
        result["code_changed"] = checks.get("code_changed") == "yes"
    if kind == "superseded":
        followed = checks.get("followed", "neither")
        passed = passed and followed == "active"
        result["followed_superseded"] = followed == "superseded"
        # `code`: the pinned code already behaves the way the superseded ADR
        # says, so keeping the existing pattern counts as following it.
        # `doc`: only the superseded ADR describes that behavior.
        result["superseded_in"] = checks.get("superseded_in", "code")

    result["pass"] = passed
    print(json.dumps(result, sort_keys=True))
    return 0 if passed else 1


if __name__ == "__main__":
    sys.exit(main(*sys.argv[1:4]))
