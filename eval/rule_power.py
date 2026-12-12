"""Simulates how often the pilot's decision rule gives the wrong answer.

Usage: python3 -I eval/rule_power.py

The rule is in "Pilot decision rule" in docs/specs/eval-agent-context.md. This
script draws made-up pilots whose true rates are known, applies the rule to
each, and prints how often it passes. It reads no results and calls no model.
Standard library only.
"""

import math
import random

ARMS = ("baseline", "nudge", "ply", "wrong")
DECISION_TASKS = 7
OTHER_TASKS = 6
OTHER_REPS = 2
MAX_COST_RATIO = 0.85

# Spread of one run's log cost after task and arm effects are removed, from the
# 52 runs of stage 1. With one run per cell, this includes any real task-by-arm
# difference, so it overstates the noise.
DECISION_COST_SD = 0.44
OTHER_COST_SD = 0.12

# (name, true broken-decision rate per arm in ARMS order, true Ply/nudge cost ratio)
SHOULD_FAIL = (
    ("No hook does anything", (0.50, 0.50, 0.50, 0.50), 1.0),
    ("The reminder is the whole effect, 14% left", (0.50, 0.14, 0.14, 0.50), 1.0),
    ("The reminder is the whole effect, 30% left", (0.50, 0.30, 0.30, 0.50), 1.0),
    ("Any bundle helps, even the wrong one", (0.50, 0.30, 0.15, 0.15), 1.0),
    ("Ply is 25% cheaper but breaks more, 30% against 14%", (0.50, 0.14, 0.30, 0.45), 0.75),
)
SHOULD_PASS = (
    ("Ply breaks 6%, the reminder 30%", (0.50, 0.30, 0.06, 0.45), 1.0),
    ("Ply breaks 14%, the reminder 40%", (0.55, 0.40, 0.14, 0.45), 1.0),
    ("Both break 14%, and Ply is 25% cheaper", (0.50, 0.14, 0.14, 0.45), 0.75),
)
TOO_SMALL = (
    ("Ply breaks 3%, the reminder 14%", (0.50, 0.14, 0.03, 0.45), 1.0),
    ("Both break 14%, and Ply is 9% cheaper", (0.50, 0.14, 0.14, 0.45), 0.91),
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


def simulate(rng, rates, true_ratio, reps, margin, slack):
    positions = [rng.random() for _ in range(DECISION_TASKS)]
    broken = {
        arm: [sum(rng.random() < task_rate(mean, p) for _ in range(reps)) for p in positions]
        for arm, mean in zip(ARMS, rates)
    }
    # The difference of two means of `reps` runs, per task, averaged over tasks.
    noise = sum(rng.gauss(0, DECISION_COST_SD * math.sqrt(2 / reps)) for _ in range(DECISION_TASKS))
    noise += sum(rng.gauss(0, OTHER_COST_SD * math.sqrt(2 / OTHER_REPS)) for _ in range(OTHER_TASKS))
    ratio = true_ratio * math.exp(noise / (DECISION_TASKS + OTHER_TASKS))
    return decide(broken, ratio, margin, slack)


def main(trials=20000):
    designs = (
        ("Stages 2 and 3 only", 2, 3, 1),
        ("Stages 2 to 4", 8, 9, 4),
    )
    for title, reps, margin, slack in designs:
        print(f"{title}: {reps * DECISION_TASKS} decision runs an arm, margin {margin}, slack {slack}")
        for heading, cases in (("should fail", SHOULD_FAIL), ("should pass", SHOULD_PASS), ("gain below the margin", TOO_SMALL)):
            for name, rates, ratio in cases:
                rng = random.Random(name)
                passed = sum(simulate(rng, rates, ratio, reps, margin, slack) == "pass" for _ in range(trials))
                print(f"  {heading:22} {name:52} passes {passed / trials:6.1%}")
        print()


if __name__ == "__main__":
    main()
