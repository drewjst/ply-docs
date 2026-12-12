"""Removes this eval from a clone of the repository.

Usage: python3 -I strip_eval.py <clone>

The goal tasks start from a commit that holds the eval's tasks, graders, spec,
and handoff notes. An agent that read them would know what is being graded. This
script deletes those files and rewords every other mention, and then fails if
any mention is left.
"""

import pathlib
import re
import shutil
import sys

DELETED = ["eval", "HANDOFF.md", "docs/specs/eval-agent-context.md"]
REWORDED = [
    (r"(?m)^├── eval/.*\n", ""),
    (r", which the `trap-[\w-]+` and `trap-[\w-]+` graders read", ""),
    (r"\bpilot's harness\b", "study's scripts"),
    (r"\[\[spec/eval-agent-context\]\]", "the agent context study"),
    (r"\[eval spec\]\([^)]*\)", "agent context study"),
    (r"`?pilot-1`?", "the study"),
    (r"\beval's\b", "study's"),
    (r"\b[Ee]val(uation)? pilot\b", "study"),
    (r"`eval/`", "the study's folder"),
    (r"\bEval\b", "Study"),
    (r"\beval\b", "study"),
    (r"\bPilot\b", "Study"),
    (r"\bpilot\b", "study"),
]
TASKS = sorted(path.name for path in (pathlib.Path(__file__).resolve().parent.parent / "tasks").iterdir())
# A harness that measured something else is fine, so "harness" alone isn't here.
LEFT = re.compile(r"\beval\b|eval-agent|\bpilot|\bgraders?\b|helps? coding agents|study's harness|" + "|".join(TASKS), re.I)


def main(clone):
    clone = pathlib.Path(clone)
    for name in DELETED:
        path = clone / name
        if path.is_dir():
            shutil.rmtree(path)
        elif path.exists():
            path.unlink()

    texts = [*clone.glob("*.md"), *(clone / "docs").rglob("*.md"), *(clone / "web").rglob("*.html")]
    left = []
    for path in sorted(texts):
        before = path.read_text()
        # The roadmap's step table has one row for each spec that exists.
        text = "".join(
            line for line in before.splitlines(keepends=True) if not line.startswith("| [[spec/eval-agent-context]] |")
        )
        for pattern, replacement in REWORDED:
            text = re.sub(pattern, replacement, text)
        if text != before:
            path.write_text(text)
        left += [f"{path.relative_to(clone)}: {line}" for line in text.splitlines() if LEFT.search(line)]
    if left:
        sys.exit("the eval is still mentioned:\n" + "\n".join(left))


if __name__ == "__main__":
    main(sys.argv[1])
