"""Simulates how often the decision rule gives the wrong answer.

Usage: python3 -I eval/rule_power.py

The rule is in "Decision rule" in docs/specs/eval-agent-context.md. This script
draws made-up results whose true rates are known, applies the rule to each, and
prints how often the screening stops and how often Ply passes. It reads no
results and calls no model. Standard library only.
"""

import math
import random

ARMS = ("baseline", "nudge", "ply", "wrong")
GOAL_TASKS = 11
SCREEN_REPS = 3
KEEP_AT = 2  # A task is kept when the baseline breaks its rule this often in SCREEN_REPS.
MIN_KEPT = 4
MAX_COST_RATIO = 0.85

# Spread of one run's log cost after task and arm effects are removed, from the
# trap and superseded runs of the first pilot's stage 1. Goal tasks have no data
# yet, so check this number against the screening runs.
COST_SD = 0.44

# (name, true rate of broken rules per arm in ARMS order, true Ply/nudge cost ratio)
SHOULD_FAIL = (
    ("No hook does anything", (0.70, 0.70, 0.70, 0.70), 1.0),
    ("The reminder is the whole effect, 50% left", (0.70, 0.50, 0.50, 0.70), 1.0),
    ("The reminder is the whole effect, 30% left", (0.70, 0.30, 0.30, 0.70), 1.0),
    ("Any bundle helps, even the wrong one", (0.70, 0.50, 0.25, 0.25), 1.0),
    ("Ply is 25% cheaper but breaks more, 46% against 30%", (0.70, 0.30, 0.46, 0.70), 0.75),
)
SHOULD_PASS = (
    ("Ply breaks 20%, the reminder 50%", (0.70, 0.50, 0.20, 0.70), 1.0),
    ("Ply breaks 10%, the reminder 35%", (0.70, 0.35, 0.10, 0.60), 1.0),
    ("Both break 30%, and Ply is 25% cheaper", (0.70, 0.30, 0.30, 0.70), 0.75),
)
TOO_SMALL = (
    ("Ply breaks 40%, the reminder 50%", (0.70, 0.50, 0.40, 0.70), 1.0),
    ("Both break 30%, and Ply is 9% cheaper", (0.70, 0.30, 0.30, 0.70), 0.91),
)


def decide(broken, cost_ratio, margin, slack):
    """Applies the rule. `broken` maps each arm to its broken runs per task."""
    total = {arm: sum(counts) for arm, counts in broken.items()}
    fewer_tasks = sum(n > p for n, p in zip(broken["nudge"], broken["ply"]))
    accuracy = total["nudge"] - total["ply"] >= margin and fewer_tasks >= 2
    cost = total["ply"] - total["nudge"] <= slack and cost_ratio <= MAX_COST_RATIO
    if total["baseline"] - total["ply"] < margin or not (accuracy or cost):
        return "fail"
    return "pass" if total["wrong"] - total["ply"] >= margin else "invalid"


def task_rate(mean, position):
    """Spreads a mean rate unevenly: `position`, from 0 to 1, is how risky a task is."""
    if mean <= 0.5:
        return 2 * mean * position
    return 1 - 2 * (1 - mean) * (1 - position)


def simulate(rng, rates, true_ratio, tasks, reps, margin, slack):
    positions = [rng.random() for _ in range(tasks)]
    broken = {
        arm: [sum(rng.random() < task_rate(mean, p) for _ in range(reps)) for p in positions]
        for arm, mean in zip(ARMS, rates)
    }
    # The noise of a difference of two means over every run of the two arms.
    ratio = true_ratio * math.exp(rng.gauss(0, COST_SD * math.sqrt(2 / (tasks * reps))))
    return decide(broken, ratio, margin, slack)


def kept(rng, mean):
    """How many tasks a screening keeps when the baseline's true mean rate is `mean`."""
    rates = [task_rate(mean, rng.random()) for _ in range(GOAL_TASKS)]
    return sum(sum(rng.random() < rate for _ in range(SCREEN_REPS)) >= KEEP_AT for rate in rates)


def main(trials=20000):
    print(f"Screening: {GOAL_TASKS} tasks, {SCREEN_REPS} baseline runs each; stop below {MIN_KEPT} kept tasks")
    for mean in (0.05, 0.10, 0.20, 0.30, 0.40, 0.50, 0.60):
        rng = random.Random(f"screen {mean}")
        counts = [kept(rng, mean) for _ in range(trials)]
        print(f"  baseline breaks {mean:4.0%}   goes on {sum(c >= MIN_KEPT for c in counts) / trials:6.1%}   mean tasks kept {sum(counts) / trials:4.1f}")
    print()
    designs = ((4, 14), (6, 10), (8, 7), (6, 5), (6, 3))
    for tasks, reps in designs:
        runs = tasks * reps
        margin, slack = math.ceil(0.16 * runs), math.floor(0.07 * runs)
        print(f"{tasks} kept tasks, {reps} repetitions: {runs} runs an arm, margin {margin}, slack {slack}")
        for heading, cases in (("should fail", SHOULD_FAIL), ("should pass", SHOULD_PASS), ("gain below the margin", TOO_SMALL)):
            for name, rates, ratio in cases:
                rng = random.Random(name)
                passed = sum(simulate(rng, rates, ratio, tasks, reps, margin, slack) == "pass" for _ in range(trials))
                print(f"  {heading:22} {name:52} passes {passed / trials:6.1%}")
        print()


if __name__ == "__main__":
    main()
