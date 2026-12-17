#!/usr/bin/env python3
"""Measures how much of the docs that anchor each source file `ply context`
delivers. Step 1 of docs/specs/v0.3.x-section-level-context.md defines the
metrics, and Step 3 uses them to measure slicing.

The script runs a `ply` binary on a git checkout and reads its JSON. It uses
only the Python standard library and calls no model. Usage:

    scripts/context/measure.py --ply PATH [--root DIR] [--budget N]
        [--before PATH] [--simulate] [--json OUT]

--before PATH  Also runs an older binary on the same checkout, and counts the
               docs that it delivered whole and that --ply doesn't.
--simulate     Also scores two simulated slicers on the bundles of --ply: the
               spec's rules, and a known-wrong control that delivers each
               doc's first section in place of its anchoring sections. The
               run fails unless the simulation reproduces each bundle of
               --ply exactly: the fill with no slicer for a binary that
               doesn't slice, and the spec's slicer for one that does.
--json OUT     Writes the numbers for each file to OUT.

An anchor counts as delivered when its text, such as `[[sym:Go]]`, is in the
body of the doc's slice. A count of slices would score a slice of the wrong
section as a success.
"""

import argparse
import json
import os
import re
import statistics
import subprocess
import sys

CURRENT = {"active", "accepted", "approved", "implemented", "verified"}
STATUSES = CURRENT | {"draft", "proposed", "stale", "superseded", "deprecated", "archived"}
# The extensions that Ply's language adapters own, in crates/ply-ast/src/lang.
INDEXED = {
    ".rs", ".ts", ".tsx", ".mts", ".cts", ".js", ".jsx", ".mjs", ".cjs",
    ".py", ".pyi", ".go", ".rb", ".rake", ".proto", ".sql",
}
SYMBOL_KINDS = {"sym", "test", "proto", "table"}
# Large enough that every candidate fits, so the bundle lists them all in the
# order that the compiler ranks them.
ALL_FIT = 1_000_000_000
# `compile_context` writes one entry for each anchor that matches the target.
REASON_RE = re.compile(r"anchors (file )?`([^`]*)`")
FENCE_RE = re.compile(r"^ {0,3}(`{3,}|~{3,})(.*)$")
HEADING_RE = re.compile(r"^ {0,3}(#{1,6}) ")
# A level-2 section with one of these names states the doc's rules, as in the
# eval's index arm.
RULE_NAMES = {"constraints", "decision", "decisions", "guarantees", "rules"}


class Fail(Exception):
    """A measurement that can't be trusted. The script stops and says why."""


def tokens(text):
    """Ply's estimate: bytes divided by 4, at least 1."""
    return max(1, len(text.encode("utf-8")) // 4)


def ply(binary, root, args, ok=(0,)):
    proc = subprocess.run([binary] + args + ["--root", root], capture_output=True)
    # Not text mode, which would turn a doc's CRLF into LF and change its size.
    out, err = proc.stdout.decode("utf-8"), proc.stderr.decode("utf-8", "replace")
    if proc.returncode not in ok:
        raise Fail(
            "`%s %s` exited with %d: %s"
            % (binary, " ".join(args), proc.returncode, err.strip())
        )
    return out


def code_roots(root):
    """The `code` list in ply.toml's [project] table, or the whole checkout.

    The reader handles a one-line array only. source_files() compares the
    result with Ply's own count, so a list that it misreads stops the run.
    """
    path = os.path.join(root, "ply.toml")
    if not os.path.exists(path):
        return ["."]
    table = None
    with open(path, encoding="utf-8") as f:
        for line in f:
            text = line.strip()
            if text.startswith("["):
                table = text
            elif table == "[project]":
                m = re.match(r"code\s*=\s*\[(.*)\]", text)
                if m:
                    return re.findall(r'"([^"]*)"', m.group(1)) or ["."]
    return ["."]


def source_files(binary, root):
    listed = subprocess.run(
        ["git", "-C", root, "ls-files", "-z", "--"] + code_roots(root),
        capture_output=True, text=True, check=True,
    ).stdout
    files = sorted(f for f in listed.split("\0") if os.path.splitext(f)[1] in INDEXED)
    # `ply check` exits with 1 when it finds an error, and still reports.
    index = json.loads(ply(binary, root, ["check", "--json"], ok=(0, 1))).get("index")
    if index is not None and index["files"] != len(files):
        raise Fail(
            "git lists %d source files under %s, and `ply check` indexes %d"
            % (len(files), ", ".join(code_roots(root)), index["files"])
        )
    return files


def load_docs(binary, root):
    docs = {}
    for doc in json.loads(ply(binary, root, ["graph", "--json"])):
        if doc["status"] not in STATUSES:
            raise Fail("doc %s has the unknown status %r" % (doc["id"], doc["status"]))
        docs[doc["id"]] = doc
    return docs


def context(binary, root, path, budget, markdown=False):
    args = ["context", "--for", path]
    if budget is not None:
        args += ["--budget", str(budget)]
    if markdown:
        return ply(binary, root, args)
    return json.loads(ply(binary, root, args + ["--json"]))


# ---------------------------------------------------------------- anchors


def anchoring(doc, reason):
    """The anchors through which `doc` names the target, from the compiler's
    reason: one list of anchor texts for each anchor that matched.

    Two spellings of one anchor, such as `[[sym:a::b]]` twice, are one entry.
    """
    entries = []
    for m in REASON_RE.finditer(reason):
        kinds = {"file"} if m.group(1) else SYMBOL_KINDS
        found = [a for a in doc["anchors"] if a["kind"] in kinds and a["target"] == m.group(2)]
        entries.append(
            {
                "target": m.group(2),
                "texts": sorted({"[[%s]]" % a["raw"] for a in found}),
                "lines": sorted({a["line"] for a in found}),
            }
        )
    return entries


# ---------------------------------------------------------------- sections


def outline(body):
    """The title line, the lead, and the sections of a doc body, with
    1-based body line numbers.

    A section is an ATX heading outside a fenced code block and every line up
    to the next heading of the same or a higher level. The title is the first
    level-1 heading, and the lead runs from it to the first section.
    """
    lines = body.replace("\r\n", "\n").split("\n")
    if lines and lines[-1] == "":
        lines.pop()
    heads = []
    fence = None
    for i, line in enumerate(lines, 1):
        m = FENCE_RE.match(line)
        if fence:
            if (m and m.group(1)[0] == fence[0] and len(m.group(1)) >= len(fence)
                    and not m.group(2).strip()):
                fence = None
            continue
        if m and not (m.group(1)[0] == "`" and "`" in m.group(2)):
            fence = m.group(1)
            continue
        h = HEADING_RE.match(line)
        if h:
            heads.append((i, len(h.group(1))))
    title = next((i for i, level in heads if level == 1), None)
    sections = []
    for k, (start, level) in enumerate(heads):
        if start == title:
            continue
        end = len(lines)
        for nxt, other in heads[k + 1:]:
            if other <= level:
                end = nxt - 1
                break
        sections.append({"start": start, "end": end, "level": level, "heading": lines[start - 1]})
    lead = {
        "start": title or 1,
        "end": next((i - 1 for i, _ in heads if i > (title or 0)), len(lines)),
        "level": 1,
        "heading": None,
    }
    preamble = {"start": 1, "end": heads[0][0] - 1 if heads else len(lines),
                "level": 1, "heading": None}
    return {"lines": lines, "title": title, "lead": lead, "preamble": preamble, "sections": sections}


def holding(shape, line):
    """The innermost section that holds a body line, or the lead."""
    if line <= shape["preamble"]["end"]:
        return shape["preamble"]
    inside = [s for s in shape["sections"] if s["start"] <= line <= s["end"]]
    return max(inside, key=lambda s: s["start"]) if inside else shape["lead"]


def slice_body(doc, shape, chosen):
    """The text of a slice: the title, each chosen section once, the heading
    of each section that encloses one, and a line for each gap."""
    chosen = [s for s in chosen
              if not any(o is not s and o["start"] <= s["start"] and s["end"] <= o["end"]
                         for o in chosen)]
    keep = set()
    if shape["title"]:
        keep.add(shape["title"])
    for s in chosen:
        keep.update(range(s["start"], s["end"] + 1))
        keep.update(p["start"] for p in shape["sections"]
                    if p["start"] < s["start"] and s["end"] <= p["end"])
    offset = doc["body_line_offset"]
    out = []
    prev = None
    for i in sorted(keep):
        if prev is not None and i > prev + 1:
            out.append("[ply: lines %d-%d omitted]" % (prev + 1 + offset, i - 1 + offset))
        out.append(shape["lines"][i - 1])
        prev = i
    return "\n".join(out) + "\n"


def anchoring_sections(doc, shape, entries):
    """The sections that hold the doc's anchoring anchors, most anchors first
    and earlier first among equals. An outer section holds the anchors of the
    sections inside it, and a section inside another is listed too, so that it
    can fit when the outer one doesn't; the body holds its text once."""
    offset = doc["body_line_offset"]
    found = {}
    for k, entry in enumerate(entries):
        for line in entry["lines"]:
            if line <= offset:  # A frontmatter anchor has no section in the body.
                continue
            s = holding(shape, line - offset)
            found.setdefault(id(s), (s, set()))[1].add(k)
    found = list(found.values())
    counted = []
    for s, targets in found:
        inner = [t for o, ts in found
                 if s["start"] <= o["start"] and o["end"] <= s["end"] for t in ts]
        counted.append((s, len(set(inner) | targets)))
    counted.sort(key=lambda p: (-p[1], p[0]["start"]))
    return [s for s, _ in counted]


def is_rules(section):
    """A level-2 section named for the doc's rules, such as `## Constraints`."""
    return section["level"] == 2 and section["heading"].lstrip()[3:].strip().lower() in RULE_NAMES


def slice_sections(doc, shape, entries):
    """What a slice holds, in the order the fill tries them: the doc's rule
    sections in the doc's order, and then its anchoring sections. A rule that
    constrains a file is often stated away from the anchors that link the doc
    to it. An anchoring section inside a rule section is listed too, so that
    it can fit when the rule section doesn't; the body holds its text once."""
    rules = [s for s in shape["sections"] if is_rules(s)]
    return rules + [s for s in anchoring_sections(doc, shape, entries) if not is_rules(s)]


def first_section(doc, shape, entries):
    """The known-wrong control: the doc's first section, wherever its
    anchors are."""
    return shape["sections"][:1]


# ---------------------------------------------------------------- the price


def outermost(sections):
    """The sections that no other one holds, in the doc's order."""
    return sorted((s for s in sections
                   if not any(o is not s and o["start"] <= s["start"] and s["end"] <= o["end"]
                              for o in sections)), key=lambda s: s["start"])


def line_ranges(spans):
    """`14-66, 74-86`: adjacent ranges merged, and at most 10 named."""
    merged = []
    for start, end in spans:
        if merged and merged[-1][1] + 1 >= start:
            merged[-1][1] = max(merged[-1][1], end)
        else:
            merged.append([start, end])
    return capped(["%d-%d" % tuple(r) for r in merged], 10, ", ")


def capped(items, shown, sep):
    more = ["and %d more" % (len(items) - shown)] if len(items) > shown else []
    return sep.join(items[:shown] + more)


class Bodies:
    """What the budget counted before it counted headers: the docs' bodies."""

    def used(self, taken, budget):
        return sum(s["approx_tokens"] for s in taken.values())


class Printed:
    """The size of the Markdown that `ply context` prints for a bundle.

    The text around each doc comes from two of the binary's own bundles, so
    that only the parts that depend on a cut are written here: one bundle in
    which every doc fits, and one with no room, which lists them all.
    """

    def __init__(self, full, full_text, none, none_text):
        self.headers = {}
        at = full_text.index("\n---\n") + 1 if full["slices"] else len(full_text)
        self.head = full_text[:at]
        for s in full["slices"]:
            end = full_text.index("\n\n", at) + 1
            self.headers[s["doc_id"]] = full_text[at:end]
            at = end + 1 + len(s["body"].strip()) + 2
        lines = none_text[none_text.rfind("\n## Omitted: "):].split("\n\n")
        lines = lines[1].splitlines(True) if none["omitted"] else []
        if len(lines) != len(none["omitted"]):
            raise Fail("the list of omitted docs has %d lines for %d docs"
                       % (len(lines), len(none["omitted"])))
        # The last line lost its line break to the split.
        self.lines = {o["doc_id"]: line.rstrip("\n") + "\n"
                      for o, line in zip(none["omitted"], lines)}

    def block(self, s):
        header = self.headers[s["doc_id"]]
        if s["partial"]:
            dropped = capped(["`%s`, lines %d-%d" % ((d["heading"] or "the lead").strip(), *span)
                              for d, span in s["dropped"]], 3, "; ")
            header += (
                "- **Partial:** lines %s, about %d of %d tokens%s. The rest of the doc isn't in "
                "this bundle and can still apply.\n"
                % (line_ranges(s["kept"]), s["approx_tokens"], s["doc_tokens"],
                   ". Not included: " + dropped if dropped else ""))
        return header + "\n" + s["body"].strip() + "\n\n"

    def used(self, taken, budget):
        omitted = "".join(line for doc_id, line in self.lines.items() if doc_id not in taken)
        partial = any(s["partial"] for s in taken.values())
        rest = "".join(self.block(s) for s in taken.values())
        if partial or omitted:
            rest += "---\n"
        if omitted:
            rest += "## Omitted: docs left out of this bundle\n\n%s\n" % omitted
        read = {(True, True): "Read an omitted doc, or the rest of a partial one,",
                (False, True): "Read an omitted doc",
                (True, False): "Read the rest of a partial doc"}.get((partial, bool(omitted)))
        if read:
            rest += read + " before you change code that it might govern.\n"
        # The head states the size, so it's part of what it measures.
        used = 0
        while True:
            head = re.sub(r"\(\d+ / \d+ tokens", "(%d / %d tokens" % (used, budget), self.head, count=1)
            if used > budget:
                head = head.replace("\n\n", (
                    "\n\n> Over budget: this bundle is %d tokens. Ply never drops a binding doc that "
                    "governs these files, or the list of docs that it leaves out.\n\n" % used), 1)
            again = tokens(head + rest)
            if again == used:
                return used
            used = again


def price_of(binary, root, path, full):
    """How `binary` counts a bundle's size, which its own count shows."""
    full_text = context(binary, root, path, ALL_FIT, markdown=True)
    if not full["slices"] or full["tokens_used"] != tokens(full_text):
        return Bodies()
    return Printed(full, full_text, context(binary, root, path, 0),
                   context(binary, root, path, 0, markdown=True))


# ---------------------------------------------------------------- the fill


def whole(doc):
    return {"doc_id": doc["id"], "body": doc["body"], "partial": False,
            "approx_tokens": doc["approx_tokens"]}


def cut(doc, entries, slicer, fits):
    """The slice of a doc for which `fits` is true, or None.

    It holds every section that the slicer picks if they all fit. If not, it
    adds them one at a time, in the slicer's order, and skips each one that
    doesn't fit.
    """
    shape = outline(doc["body"])
    sections = slicer(doc, shape, entries)
    offset = doc["body_line_offset"]

    def part(picked):
        body = slice_body(doc, shape, picked)
        kept = outermost(picked)
        dropped = outermost([s for s in sections if not any(
            k["start"] <= s["start"] and s["end"] <= k["end"] for k in kept)])
        span = lambda s: (s["start"] + offset, s["end"] + offset)
        return {"doc_id": doc["id"], "body": body, "partial": True, "approx_tokens": tokens(body),
                "doc_tokens": doc["approx_tokens"], "kept": [span(s) for s in kept],
                "dropped": [(s, span(s)) for s in dropped]}

    if not sections:
        return None
    if fits(part(sections)):
        return part(sections)
    picked = []
    for s in sections:
        if fits(part(picked + [s])):
            picked.append(s)
    return part(picked) if picked else None


def simulate(candidates, docs, budget, slicer, price=None):
    """The fill in "Ranking and budget order": two rounds, current docs and
    then the rest, each with a pass of whole docs and then a pass of slices.

    With no slicer it is the fill from before slices. `price` says how the
    binary counts a bundle's size.
    """
    price = price or Bodies()
    taken = {}

    def fits(part):
        return price.used(dict(taken, **{part["doc_id"]: part}), budget) <= budget

    everything = {c["doc_id"]: whole(docs[c["doc_id"]]) for c in candidates}
    if price.used(everything, budget) <= budget:
        taken = everything
    first = [c for c in candidates if c["required"] or c["current"]]
    second = [c for c in candidates if not (c["required"] or c["current"])]
    for rnd in (first, second):
        for c in rnd:
            if c["required"] or fits(everything[c["doc_id"]]):
                taken[c["doc_id"]] = everything[c["doc_id"]]
        for c in rnd if slicer else ():
            if c["doc_id"] not in taken and c["sliceable"] and c["entries"]:
                part = cut(docs[c["doc_id"]], c["entries"], slicer, fits)
                if part:
                    taken[c["doc_id"]] = part
    return [taken[c["doc_id"]] for c in candidates if c["doc_id"] in taken], price.used(taken, budget)


def delivered(slices):
    """What the agent reads of each doc, in order."""
    return [(s["doc_id"], s.get("partial", False), s["body"], s["approx_tokens"]) for s in slices]


def candidates_of(full, docs):
    """Every candidate, in the compiler's order, from a bundle in which all fit."""
    late = [o["doc_id"] for o in full["omitted"] if "over the token budget" in o["reason"]]
    if late:
        raise Fail("a budget of %d still left out %s" % (ALL_FIT, ", ".join(late)))
    out = []
    for s in full["slices"]:
        doc = docs[s["doc_id"]]
        entries = anchoring(doc, s["reason"])
        out.append({
            "doc_id": s["doc_id"],
            "entries": entries,
            "required": bool(entries) and doc["authority"] == "binding",
            # A binary from before the lifecycle order ranks every doc as
            # current, and so does this simulation of it.
            "current": s.get("current", True),
            "sliceable": doc["authority"] != "binding"
            and doc["kind"] not in ("invariant", "contract"),
        })
    return out


# ---------------------------------------------------------------- scoring


def score(pairs, slices):
    """The numbers for one file's bundle.

    `pairs` lists each doc that anchors the file with its anchoring anchors.
    """
    delivered = {s["doc_id"]: s for s in slices}
    result = {"pairs": {"whole": 0, "all": 0, "some": 0, "none": 0},
              "anchors": 0, "delivered": 0, "docs": {}}
    for pair in pairs:
        s = delivered.get(pair["doc_id"])
        got = [bool(s) and any(t in s["body"] for t in e["texts"]) for e in pair["entries"]]
        if s and not s.get("partial"):
            kind = "whole"
        elif got and all(got):
            kind = "all"
        elif any(got):
            kind = "some"
        else:
            kind = "none"
        result["pairs"][kind] += 1
        result["anchors"] += len(got)
        result["delivered"] += sum(got)
        result["docs"][pair["doc_id"]] = {"kind": kind, "anchors": len(got), "delivered": sum(got)}
    result["missing"] = result["delivered"] < result["anchors"]
    result["only_repo_wide"] = bool(pairs) and not any(p["doc_id"] in delivered for p in pairs)
    result["tokens"] = sum(s["approx_tokens"] for s in slices)
    result["whole"] = sorted(d for d, s in delivered.items() if not s.get("partial"))
    return result


def total(per_file, key):
    files = list(per_file.values())
    with_pairs = [f for f in files if f[key]["docs"]]
    sizes = [f[key]["tokens"] for f in files]
    out = {
        "files": len(files),
        "files_with_anchoring_docs": len(with_pairs),
        "pairs": {k: sum(f[key]["pairs"][k] for f in files) for k in ("whole", "all", "some", "none")},
        "anchors": sum(f[key]["anchors"] for f in files),
        "delivered": sum(f[key]["delivered"] for f in files),
        "files_missing": sum(f[key]["missing"] for f in files),
        "only_repo_wide": sum(f[key]["only_repo_wide"] for f in files),
        "tokens_median": statistics.median(sizes) if sizes else 0,
        "tokens_max": max(sizes) if sizes else 0,
    }
    out["files_fully_covered"] = out["files_with_anchoring_docs"] - out["files_missing"]
    return out


def displaced(per_file, before, after, docs):
    """Docs that `before` delivered whole and `after` doesn't, by file, split
    into current docs and the rest."""
    out = {"current": [], "not_current": []}
    for path, f in sorted(per_file.items()):
        if before not in f:
            continue
        for doc_id in sorted(set(f[before]["whole"]) - set(f[after]["whole"])):
            group = "current" if docs[doc_id]["status"] in CURRENT else "not_current"
            out[group].append("%s: %s" % (path, doc_id))
    return out


# ---------------------------------------------------------------- run


def measure(args):
    root = os.path.abspath(args.root)
    docs = load_docs(args.ply, root)
    files = source_files(args.ply, root)
    per_file = {}
    budget = args.budget
    for path in files:
        real = context(args.ply, root, path, args.budget)
        budget = real["token_budget"]
        pairs = []
        for entry in real["slices"] + real["omitted"]:
            doc = docs[entry["doc_id"]]
            entries = anchoring(doc, entry["reason"])
            if entries:
                pairs.append({"doc_id": doc["id"], "entries": entries,
                              "approx_tokens": doc["approx_tokens"]})
        missing_text = [(p["doc_id"], e["target"]) for p in pairs for e in p["entries"]
                        if (not e["lines"] or max(e["lines"]) > docs[p["doc_id"]]["body_line_offset"])
                        and not any(t in docs[p["doc_id"]]["body"] for t in e["texts"])]
        if missing_text:
            raise Fail("%s: no text in the doc for the anchors %s" % (path, missing_text))
        f = {"today": score(pairs, real["slices"])}
        f["today"]["tokens"] = real["tokens_used"]
        f["printed_tokens"] = tokens(context(args.ply, root, path, args.budget, markdown=True))
        late = [p for p in pairs if p["doc_id"] not in {s["doc_id"] for s in real["slices"]}]
        f["omitted_over_budget_alone"] = any(p["approx_tokens"] > budget for p in late)
        if args.before:
            old = context(args.before, root, path, args.budget)
            f["before"] = score(pairs, old["slices"])
        if args.simulate:
            full = context(args.ply, root, path, ALL_FIT)
            cands = candidates_of(full, docs)
            # A binary that slices writes `partial` on every slice.
            slices = any("partial" in s for s in full["slices"])
            price = price_of(args.ply, root, path, full)
            again, used = simulate(cands, docs, budget, slice_sections if slices else None, price)
            if delivered(again) != delivered(real["slices"]) or used != real["tokens_used"]:
                raise Fail("%s: the simulated fill doesn't reproduce the bundle" % path)
            for key, slicer in (("unsliced", None), ("simulated", slice_sections),
                                ("control", first_section)):
                filled, used = simulate(cands, docs, budget, slicer, price)
                f[key] = score(pairs, filled)
                f[key]["tokens"] = used
        per_file[path] = f
    return {"root": root, "budget": budget, "per_file": per_file, "docs": docs}


def report(m, args):
    """The text of the report, and the reasons the run fails, if any."""
    per_file = m["per_file"]
    commit = subprocess.run(["git", "-C", m["root"], "rev-parse", "--short", "HEAD"],
                            capture_output=True, text=True).stdout.strip()
    columns = [("Before", "before")] if args.before else []
    columns.append(("Today", "today"))
    if args.simulate:
        columns += [("Simulated slicer", "simulated"), ("Known-wrong control", "control")]
    by = {key: total(per_file, key) for _, key in columns}
    today = by["today"]
    no_doc = [p for p, f in sorted(per_file.items()) if not f["today"]["docs"]]
    gone = [f for f in per_file.values() if f["today"]["pairs"]["none"] or f["today"]["pairs"]["some"]]
    alone = sum(f["omitted_over_budget_alone"] for f in gone)
    printed = [f["printed_tokens"] for f in per_file.values()]
    lines = [
        "ply context at %s, budget %d tokens, binary %s" % (commit or m["root"], m["budget"], args.ply),
        "",
        "Indexed source files: %d. With no anchoring doc: %d%s." % (
            today["files"], len(no_doc), " (%s)" % ", ".join(no_doc) if 0 < len(no_doc) <= 10 else ""),
        "Files whose bundle leaves out an anchoring doc or part of one: %d. In %d of them, a doc "
        "that is left out is over the budget by itself." % (len(gone), alone),
        "Printed size of the Markdown, in tokens: median %s, largest %d." % (
            fmt(statistics.median(printed)), max(printed)),
        "",
        "| Measure | " + " | ".join(label for label, _ in columns) + " |",
        "| :--- |" + " :--- |" * len(columns),
    ]
    rows = [
        ("Anchoring anchors delivered", lambda t: "%d of %d" % (t["delivered"], t["anchors"])),
        ("Pairs delivered whole, all sections, some sections, none",
         lambda t: ", ".join(str(t["pairs"][k]) for k in ("whole", "all", "some", "none"))),
        ("Files fully covered", lambda t: "%d of %d" % (t["files_fully_covered"], t["files_with_anchoring_docs"])),
        ("Bundles of only repo-wide docs although a doc anchors the file", lambda t: str(t["only_repo_wide"])),
        ("Estimated tokens, median and largest", lambda t: "%s, %d" % (fmt(t["tokens_median"]), t["tokens_max"])),
    ]
    for label, cell in rows:
        lines.append("| %s | %s |" % (label, " | ".join(cell(by[key]) for _, key in columns)))

    failures = []
    compared = [("before", "today")] if args.before else []
    compared += [("today", "simulated"), ("today", "control")] if args.simulate else []
    for old, new in compared:
        lost = displaced(per_file, old, new, m["docs"])
        lines += ["", "Whole docs displaced from %s to %s: %d current, %d not current." % (
            old, new, len(lost["current"]), len(lost["not_current"]))]
        lines += ["  %s" % x for x in lost["current"] + lost["not_current"]]
        if lost["current"]:
            failures.append("%d current docs that %s delivered whole aren't whole in %s"
                            % (len(lost["current"]), old, new))
    if args.simulate:
        if not any(f["unsliced"]["pairs"]["none"] for f in per_file.values()):
            lines += ["", "Every anchoring doc fits whole, so "
                      "this corpus can't show the control scoring lower."]
        elif by["control"]["delivered"] >= by["simulated"]["delivered"]:
            failures.append("the known-wrong control delivers at least as many anchors as "
                            "the slicer, so the metric doesn't measure slicing")
    return "\n".join(lines) + "\n", failures


def fmt(x):
    return str(int(x)) if x == int(x) else "%.1f" % x


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    parser.add_argument("--ply", required=True)
    parser.add_argument("--root", default=".")
    parser.add_argument("--budget", type=int)
    parser.add_argument("--before")
    parser.add_argument("--simulate", action="store_true")
    parser.add_argument("--json")
    args = parser.parse_args(argv)
    try:
        m = measure(args)
    except Fail as e:
        print("measure.py: %s" % e, file=sys.stderr)
        return 1
    text, failures = report(m, args)
    sys.stdout.write(text)
    for failure in failures:
        print("measure.py: %s" % failure, file=sys.stderr)
    if args.json:
        with open(args.json, "w", encoding="utf-8") as f:
            json.dump({"root": m["root"], "budget": m["budget"], "files": m["per_file"]},
                      f, indent=1, sort_keys=True)
    return 1 if failures else 0


if __name__ == "__main__":
    sys.exit(main())
