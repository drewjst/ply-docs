"""A stand-in for a `ply index` command that doesn't exist yet.

Usage: python3 -I ply_index.py <ply-binary> <repository-root>

It prints the repository's rules, one line each, with the doc and the line that
state each rule and the code that it names. The eval's `index` arm shows the
output at the start of a session. It isn't product code. Standard library only.

It makes no judgment about what a rule is. It follows the headings that the docs
use:

- In a doc that is in force, a rule is a list item in a section named
  Constraints, Decision, Decisions, Guarantees, or Rules, or a subsection of one.
  In a binding doc, a list item before the first section is a rule too.
- A line holds the rule's first sentence, without the tests that it cites at its
  end. If the rule opens with a label in bold, the line holds the label too.
- Every other doc that `ply context` can deliver gets one line with its title: a
  doc that is only proposed, or that has no such section.
- A doc that `ply context` prunes isn't listed.

Ply supplies the docs, their status, their anchors, and each symbol's place.
"""

import collections
import json
import pathlib
import re
import subprocess
import sys

RULE_SECTIONS = {"constraints", "decision", "decisions", "guarantees", "rules"}
PRUNED = {"superseded", "deprecated", "archived"}
NOT_IN_FORCE = {"proposed", "draft"}
# An anchor, or a code span, whose content is never an anchor.
ANCHOR = re.compile(r"`[^`]*`|\[\[([^\]]+)\]\]")
ITEM = re.compile(r"(?:[-*+]|\d+[.)]) +(.*)")
LABEL = re.compile(r"\*\*(.+?)\*\*[.:]?(?: +|$)")
SENTENCE = re.compile(r"[.!?](?= +[A-Z\"(*]|$)")
# The tests that a sentence cites at its end. They're evidence, not the rule.
CITED = re.compile(r"(?:,? as verified by|[:,;]?) *(?:\[\[test:[^\]]+\]\](?:, (?:and )?| and )?)+(?=\.?$)")


def masked(text):
    """`text` with each code span and anchor as capitals, so that a period in one
    doesn't end a sentence, and one can start a sentence."""
    return re.sub(r"`[^`]*`|\[\[[^\]]*\]\]", lambda m: "X" * len(m.group()), text)


def first_sentence(text):
    end = SENTENCE.search(masked(text))
    return CITED.sub("", text[: end.end()] if end else text)


def headline(text):
    """The label in bold, if the text opens with one, and the first sentence."""
    label = LABEL.match(text)
    if not label:
        return first_sentence(text)
    rest = first_sentence(text[label.end() :])
    return f"{label.group(1).rstrip('.:')}: {rest}" if rest else label.group(1)


def blocks(lines):
    """Each Markdown block as (line number, text), with its lines joined. Code
    blocks are skipped, and an indented line belongs to the block above it."""
    fenced, start, held = False, 0, []
    for number, line in enumerate(lines + [""], 1):
        if line.lstrip().startswith("```"):
            fenced = not fenced
            line = ""
        if fenced:
            continue
        new = not line.strip() or line.startswith("#") or ITEM.match(line)
        if held and new:
            yield start, " ".join(held)
            held = []
        if line.strip():
            if not held:
                start = number
            held.append(line.strip())


def rules(lines, binding):
    """Each rule in a doc as (line number, text)."""
    section, pending, found = "" if binding else None, None, []
    for number, text in blocks(lines):
        heading = re.match(r"(#+) +(.*)", text)
        if heading and len(heading.group(1)) == 2:
            name = heading.group(2).strip().lower()
            section, pending = name if name in RULE_SECTIONS else None, None
        elif section is None:
            continue
        elif heading and len(heading.group(1)) == 3:
            pending = (number, heading.group(2).strip())
        elif heading:
            continue
        elif pending:
            # A subsection is one rule: its heading, and what it says first.
            if pending[1]:
                item = ITEM.match(text)
                found.append((pending[0], f"{pending[1]}: {headline(item.group(1) if item else text)}"))
            pending = (number, "")
        elif ITEM.match(text):
            found.append((number, headline(ITEM.match(text).group(1))))
    return found


class Code:
    """Where each symbol is, from `ply symbols`."""

    def __init__(self, symbols):
        self.places = collections.defaultdict(set)
        for symbol in symbols:
            parts = symbol["symbol"].split("::")
            for i in range(len(parts)):
                self.places["::".join(parts[i:])].add((symbol["file"], symbol["line"]))

    def place(self, anchor):
        """The file and line of an anchor that names one symbol or file."""
        kind, _, target = anchor.partition(":")
        if kind == "file":
            return target, None
        found = self.places.get(target, ()) if kind == "sym" else ()
        return next(iter(found)) if len(found) == 1 else None


def plain(text, code):
    """`text` with each anchor written as a name, and the file and line of code.
    The line above the rules has the file's whole path."""

    def write(match):
        anchor = match.group(1)
        if anchor is None:
            return match.group()
        kind, _, target = anchor.partition(":")
        if kind not in ("sym", "test", "file"):
            return anchor
        place = code.place(anchor) if kind == "sym" else None
        return f"`{target}` ({place[0].rpartition('/')[2]}:{place[1]})" if place else f"`{target}`"

    return ANCHOR.sub(write, text)


def grouped(files):
    """`a/c.rs, a/d.rs, e.rs` as `a/{c.rs, d.rs}, e.rs`."""
    folders = collections.defaultdict(list)
    for file in sorted(files):
        folder, slash, name = file.rpartition("/")
        folders[folder + slash].append(name)
    return ", ".join(
        f"{folder}{{{', '.join(names)}}}" if folder and len(names) > 1 else ", ".join(folder + name for name in names)
        for folder, names in folders.items()
    )


def index(docs, symbols, read):
    code = Code(symbols)
    listed, others = [], []
    rank = {"binding": 0, "historical": 1, "advisory": 2}
    for doc in sorted(docs, key=lambda d: (rank.get(d["authority"], 3), d["path"])):
        if doc["status"] in PRUNED or doc["superseded_by"] or doc["kind"] == "scratch":
            continue
        binding = doc["authority"] == "binding"
        found = [] if doc["status"] in NOT_IN_FORCE else rules(read(doc["path"]), binding)
        places = [code.place(a["raw"]) for a in doc["anchors"] if a["kind"] in ("sym", "file")]
        files = grouped({place[0] for place in places if place})
        state = "binding" if binding else doc["status"]
        if found:
            listed.append(f"\n{doc['path']} ({doc['kind']}, {state})." + (f" Code: {files}." if files else ""))
            listed += [f"- L{number}: {plain(text, code)}" for number, text in found]
        else:
            others.append(f"- {doc['path']} ({doc['kind']}, {state}): {doc['title']}")
    out = ["Ply index: the rules in this repository's docs. `L16` is the line of the doc that states the rule, and `Code` is the code that the doc links to. A rule can cover other files too."]
    out += listed
    if others:
        out += ["", "Other docs:", *others]
    return "\n".join(out)


# Claude Code replaces a hook's output with a 2 KB preview if it's longer than
# 10,000 characters. The session-start sentence needs some of that room.
LIMIT = 9500


def main(ply, root):
    def printed(*args):
        return json.loads(subprocess.run([ply, "--root", root, *args, "--json"], capture_output=True, text=True, check=True).stdout)

    def read(path):
        return (pathlib.Path(root) / path).read_text(encoding="utf-8").splitlines()

    text = index(printed("graph"), printed("symbols"), read)
    if len(text) > LIMIT:
        sys.exit(f"the index has {len(text)} characters, and the limit is {LIMIT}")
    print(text)


if __name__ == "__main__":
    main(*sys.argv[1:3])
