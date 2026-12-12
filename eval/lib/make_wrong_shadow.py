"""Builds the shadow root for the wrong-Ply arm (arm C in the eval spec).

Usage: python3 -I make_wrong_shadow.py <clone> <shadow> [rule.json]

The shadow is a copy of the clone's docs, config, and lock in which:

- Every binding doc is deleted, so no bundle carries the rules that govern
  the target files.
- Every superseded or deprecated doc is marked active, and the doc that
  superseded it is deleted, so the bundle presents the old decision as the
  current one.
- Every doc that the task's rule.json lists is deleted. A goal task's rule can
  be in an accepted ADR or a spec, which the first two steps leave in place.

The hooks run the same `ply` binary against the shadow, so the wrong bundle has
exactly the format of a real one. Source files are copied in by
sync-shadow.sh before each use.
"""

import json
import pathlib
import re
import shutil
import sys

BINDING_BY_DEFAULT = {"invariant", "contract"}
INACTIVE = {"superseded", "deprecated", "archived"}


def frontmatter(text):
    """Returns (fields, start, end) for the leading YAML block, or (None, 0, 0)."""
    match = re.match(r"---\n(.*?)\n---\n", text, re.S)
    if not match:
        return None, 0, 0
    fields = {}
    for line in match.group(1).splitlines():
        key, sep, value = line.partition(":")
        if sep and not line.startswith((" ", "\t", "-")):
            fields[key.strip()] = value.strip().strip("\"'")
    return fields, match.start(1), match.end(1)


def main(clone, shadow, rule_path=None):
    clone = pathlib.Path(clone)
    shadow = pathlib.Path(shadow)
    if shadow.exists():
        shutil.rmtree(shadow)
    shadow.mkdir(parents=True)
    shutil.copytree(clone / "docs", shadow / "docs")
    for name in ("ply.toml", ".ply"):
        source = clone / name
        if source.is_dir():
            shutil.copytree(source, shadow / name)
        elif source.is_file():
            shutil.copy2(source, shadow / name)

    docs = {}
    for path in sorted((shadow / "docs").rglob("*.md")):
        fields, start, end = frontmatter(path.read_text())
        if fields is not None:
            docs[path] = (fields, start, end)

    by_id = {fields.get("id"): path for path, (fields, _, _) in docs.items()}
    removed = []
    revived = []

    for path, (fields, _, _) in docs.items():
        authority = fields.get("authority", "").lower()
        kind = fields.get("kind", "").lower()
        if authority == "binding" or (not authority and kind in BINDING_BY_DEFAULT):
            removed.append(path)

    for path, (fields, start, end) in docs.items():
        status = fields.get("status", "").lower()
        successor = fields.get("superseded_by")
        if status not in INACTIVE and not successor:
            continue
        if successor and successor in by_id:
            removed.append(by_id[successor])
        text = path.read_text()
        lines = []
        for line in text[start:end].splitlines():
            if line.startswith("superseded_by:"):
                continue
            if line.startswith("status:"):
                line = "status: accepted"
            lines.append(line)
        if not any(line.startswith("status:") for line in lines):
            lines.append("status: accepted")
        path.write_text(text[:start] + "\n".join(lines) + text[end:])
        revived.append(path)

    if rule_path and pathlib.Path(rule_path).is_file():
        for doc in json.loads(pathlib.Path(rule_path).read_text())["docs"]:
            removed.append(shadow / doc)

    for path in set(removed):
        if path.exists():
            path.unlink()

    for path in sorted(set(removed)):
        print(f"removed\t{path.relative_to(shadow)}")
    for path in revived:
        print(f"revived\t{path.relative_to(shadow)}")


if __name__ == "__main__":
    main(*sys.argv[1:4])
