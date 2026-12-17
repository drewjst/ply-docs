"""Tests for measure.py. Run them with the `ply` binary to measure:

    PLY=target/debug/ply python3 -m unittest discover -s scripts/context

The simulation is the spec's estimate of slicing, and Step 3 checks the real
slicer against it, so each test pins one rule of
docs/specs/v0.3.x-section-level-context.md and says why it matters.
"""

import contextlib
import io
import json
import os
import shutil
import subprocess
import tempfile
import unittest

import measure

DOC = """---
id: spec/big
---

# Big

Lead text.

## First

First text.

## Second

### Inner

[[sym:alpha]] is here.

## Third

[[sym:beta]] and [[sym:alpha]].
"""


def doc(doc_id, body, kind="spec", authority="advisory", offset=0, anchors=None):
    return {
        "id": doc_id, "body": body, "kind": kind, "authority": authority,
        "status": "accepted", "body_line_offset": offset,
        "approx_tokens": measure.tokens(body), "anchors": anchors or [],
    }


def anchor(target, line, kind="sym"):
    return {"kind": kind, "target": target, "raw": "%s:%s" % (kind, target), "line": line}


def big(first="First text."):
    body = DOC.split("---\n", 2)[2].replace("First text.", first)
    lines = body.split("\n")
    at = [(i + 1 + 3, t) for i, line in enumerate(lines) for t in ("alpha", "beta")
          if "[[sym:%s]]" % t in line]
    return doc("spec/big", body, offset=3, anchors=[anchor(t, n) for n, t in at])


def candidate(d, reason, current=True):
    entries = measure.anchoring(d, reason)
    return {
        "doc_id": d["id"], "entries": entries, "current": current,
        "required": bool(entries) and d["authority"] == "binding",
        "sliceable": d["authority"] != "binding" and d["kind"] not in ("invariant", "contract"),
    }


def within(room):
    """Whether a slice's body fits in `room` tokens."""
    return lambda part: part["approx_tokens"] <= room


class Metric(unittest.TestCase):
    def test_an_anchor_counts_only_when_its_text_is_in_the_slice(self):
        # A count of slices would score a slice of the wrong section as a
        # success. The metric reads the delivered text.
        d = big()
        pairs = [{"doc_id": d["id"], "entries": measure.anchoring(d, "anchors `alpha`")}]
        wrong = {"doc_id": d["id"], "body": "# Big\n## First\n", "partial": True, "approx_tokens": 4}
        right = dict(wrong, body="# Big\n### Inner\n[[sym:alpha]] is here.\n")
        self.assertEqual(measure.score(pairs, [wrong])["delivered"], 0)
        self.assertEqual(measure.score(pairs, [wrong])["pairs"]["none"], 1)
        self.assertEqual(measure.score(pairs, [right])["delivered"], 1)
        self.assertEqual(measure.score(pairs, [right])["pairs"]["all"], 1)

    def test_a_bundle_with_no_anchoring_doc_is_only_repo_wide(self):
        d = big()
        pairs = [{"doc_id": d["id"], "entries": measure.anchoring(d, "anchors `alpha`")}]
        rule = {"doc_id": "inv/x", "body": "rule", "partial": False, "approx_tokens": 1}
        self.assertTrue(measure.score(pairs, [rule])["only_repo_wide"])
        self.assertFalse(measure.score([], [rule])["only_repo_wide"])

    def test_the_reason_names_each_anchor_and_its_kind(self):
        d = doc("s", "x", anchors=[anchor("a.rs", 1, "file"), anchor("a.rs", 2, "sym")])
        entries = measure.anchoring(d, "anchors file `a.rs`; over the token budget")
        self.assertEqual([e["texts"] for e in entries], [["[[file:a.rs]]"]])


class Sections(unittest.TestCase):
    def test_sections_follow_the_parsers_heading_rules(self):
        # A heading in a fence is code, and splitting there would cut a
        # section in two.
        body = "# T\n\n## A\n```\n## not\n```\n~~~~\n# not\n~~~~\n### B\n## C\n"
        shape = measure.outline(body)
        self.assertEqual(shape["title"], 1)
        self.assertEqual([(s["heading"], s["start"], s["end"]) for s in shape["sections"]],
                         [("## A", 3, 10), ("### B", 10, 10), ("## C", 11, 11)])
        self.assertEqual(measure.holding(shape, 5)["heading"], "## A")
        self.assertEqual(measure.holding(shape, 10)["heading"], "### B")

    def test_an_anchor_in_the_lead_is_in_the_lead_not_the_whole_doc(self):
        shape = measure.outline("# T\nlead\n## A\nx\n")
        lead = measure.holding(shape, 2)
        self.assertEqual((lead["start"], lead["end"], lead["heading"]), (1, 2, None))

    def test_only_body_anchors_select_lines_even_before_the_title(self):
        body = "[[sym:a]]\n## Rules\nKeep cents.\n# T\nIntro\n## History\n"
        d = doc("s", body, offset=3, anchors=[anchor("b", 1), anchor("a", 4)])
        shape = measure.outline(body)
        entries = measure.anchoring(d, "anchors `a`, anchors `b`")
        parts = measure.slice_sections(d, shape, entries)
        self.assertEqual([(s["start"], s["end"]) for s in parts], [(2, 3), (1, 1)])
        self.assertEqual(measure.slice_body(d, shape, parts), body.split("Intro")[0])
        # With only the YAML link, even the preamble has no matching line.
        yaml_only = measure.anchoring(d, "anchors `b`")
        self.assertEqual(measure.anchoring_sections(d, shape, yaml_only), [])

    def test_a_slice_carries_its_title_parent_headings_and_gap_markers(self):
        # The agent sees where the section sits and that lines are missing.
        d = big()
        shape = measure.outline(d["body"])
        inner = measure.holding(shape, 14)
        self.assertEqual(
            measure.slice_body(d, shape, [inner]),
            "# Big\n[ply: lines 6-12 omitted]\n## Second\n[ply: lines 14-14 omitted]\n"
            "### Inner\n\n[[sym:alpha]] is here.\n\n",
        )

    def test_nested_anchoring_sections_are_delivered_once(self):
        body = "# T\n## A\n[[sym:a]]\n### B\n[[sym:b]]\n## C\nc\n"
        d = doc("s", body, anchors=[anchor("a", 3), anchor("b", 5)])
        shape = measure.outline(body)
        sections = measure.anchoring_sections(d, shape, measure.anchoring(d, "anchors `a`, anchors `b`"))
        self.assertEqual([s["heading"] for s in sections], ["## A", "### B"])
        self.assertEqual(measure.slice_body(d, shape, sections).count("[[sym:b]]"), 1)

    def test_the_section_with_the_most_anchors_comes_first(self):
        body = "# T\n## A\n[[sym:a]]\n## B\n[[sym:b]] [[sym:c]]\n"
        d = doc("s", body, anchors=[anchor("a", 3), anchor("b", 5), anchor("c", 5)])
        shape = measure.outline(body)
        entries = measure.anchoring(d, "anchors `a`, anchors `b`, anchors `c`")
        self.assertEqual([s["heading"] for s in measure.anchoring_sections(d, shape, entries)],
                         ["## B", "## A"])

    def test_a_slice_holds_the_docs_rule_sections_first(self):
        # On the eval's goal tasks, every rule that anchoring sections missed
        # was in a `## Constraints` or `## Decisions` section, away from the
        # anchors. Only a level-2 section with one of the names counts, as in
        # the eval's index arm.
        body = ("# T\n## Decisions\nkeep\n### Constraints\nx\n## A\n[[sym:a]]\n"
                "## B\n[[sym:b]]\n## rules\nr\n#### Rules\n")
        d = doc("s", body, anchors=[anchor("a", 7), anchor("b", 9)])
        shape = measure.outline(body)
        entries = measure.anchoring(d, "anchors `a`, anchors `b`")
        self.assertEqual([s["heading"] for s in measure.slice_sections(d, shape, entries)],
                         ["## Decisions", "## rules", "## A", "## B"])

    def test_a_rule_with_an_anchor_gets_one_chance_in_the_fill(self):
        # A second attempt after a gap shrinks could change which sections fit.
        d = doc("s", "# T\n## Rules\n[[sym:a]]\n", anchors=[anchor("a", 3)])
        shape = measure.outline(d["body"])
        entries = measure.anchoring(d, "anchors `a`")
        self.assertEqual(measure.slice_sections(d, shape, entries), shape["sections"])
        self.assertEqual(len(shape["sections"]), 1)

    def test_shorter_lead_replaces_a_gap_so_both_sections_fit(self):
        both = "# Pay\n[[sym:a]]\n## Rules\nKeep cents.\n"
        d = doc("s", both + "## Rest\n" + "x" * 400, anchors=[anchor("a", 2)])
        entries = measure.anchoring(d, "anchors `a`")
        cut = measure.cut(d, entries, measure.slice_sections, within(measure.tokens(both)))
        self.assertEqual(cut["body"], both)

    def test_an_anchoring_section_inside_a_rule_section_can_fit_alone(self):
        # The rule section holds the anchoring one, which is delivered once
        # when both fit, and alone when the rule section is too large.
        body = "# T\n## Constraints\n" + "x" * 400 + "\n### A\n[[sym:a]]\n## B\nb\n"
        d = doc("s", body, anchors=[anchor("a", 5)])
        shape = measure.outline(body)
        entries = measure.anchoring(d, "anchors `a`")
        sections = measure.slice_sections(d, shape, entries)
        self.assertEqual([s["heading"] for s in sections], ["## Constraints", "### A"])
        self.assertEqual(measure.slice_body(d, shape, sections).count("[[sym:a]]"), 1)
        part = measure.cut(d, entries, measure.slice_sections, within(20))
        self.assertEqual(part["body"], "# T\n## Constraints\n[ply: lines 3-3 omitted]\n### A\n[[sym:a]]\n")

    def test_an_outer_section_counts_the_anchors_inside_it(self):
        # `## A` says more about the file than `## B`, through its subsection.
        body = "# T\n## B\n[[sym:c]]\n## A\n[[sym:a]]\n### A1\n[[sym:b]]\n"
        d = doc("s", body, anchors=[anchor("c", 3), anchor("a", 5), anchor("b", 7)])
        shape = measure.outline(body)
        entries = measure.anchoring(d, "anchors `a`, anchors `b`, anchors `c`")
        self.assertEqual([s["heading"] for s in measure.anchoring_sections(d, shape, entries)],
                         ["## A", "## B", "### A1"])


class Fill(unittest.TestCase):
    def test_slicing_never_takes_a_whole_doc_out_of_a_bundle(self):
        # A high-scoring spec that doesn't fit and a lower one that does: the
        # small doc stays whole, and the spec gets what's left. Slicing the
        # spec first would take both of its sections and leave no room.
        spec = big(first="Text about no code. " * 30)
        adr = doc("adr/small", "# Small\n[[sym:alpha]]\n", anchors=[anchor("alpha", 2)])
        docs = {spec["id"]: spec, adr["id"]: adr}
        cands = [candidate(spec, "anchors `alpha`, anchors `beta`"), candidate(adr, "anchors `alpha`")]
        shape = measure.outline(spec["body"])
        both = measure.tokens(measure.slice_body(
            spec, shape, measure.anchoring_sections(spec, shape, cands[0]["entries"])))
        budget = adr["approx_tokens"] + both - 1
        slices, used = measure.simulate(cands, docs, budget, measure.anchoring_sections)
        self.assertEqual([(s["doc_id"], s["partial"]) for s in slices],
                         [("spec/big", True), ("adr/small", False)])
        self.assertIn("## Third", slices[0]["body"])
        self.assertNotIn("### Inner", slices[0]["body"])
        self.assertLessEqual(used, budget)

    def test_a_current_section_comes_before_a_whole_proposal(self):
        # The lifecycle order: a proposal that fits whole doesn't take the room
        # of a current doc's section.
        spec = big()
        prop = doc("spec/prop", "# P\n" + "p" * 60 + "\n[[sym:alpha]]\n", anchors=[anchor("alpha", 3)])
        docs = {spec["id"]: spec, prop["id"]: prop}
        cands = [candidate(spec, "anchors `alpha`"), candidate(prop, "anchors `alpha`", current=False)]
        slices, _ = measure.simulate(cands, docs, prop["approx_tokens"] + 3, measure.anchoring_sections)
        self.assertEqual([s["doc_id"] for s in slices], ["spec/big"])

    def test_binding_invariant_and_contract_docs_are_never_sliced(self):
        # Ply can't tell which lines of a rule doc state the rule.
        for kind, authority in (("spec", "binding"), ("invariant", "advisory"), ("contract", "advisory")):
            d = dict(big(), kind=kind, authority=authority)
            cand = candidate(d, "anchors `alpha`")
            cand["required"] = False
            slices, _ = measure.simulate([cand], {d["id"]: d}, 20, measure.anchoring_sections)
            self.assertEqual(slices, [], kind + " " + authority)

    def test_a_binding_doc_that_anchors_the_file_is_whole_even_over_budget(self):
        # The budget never drops a required doc, and a slice could drop a rule.
        rule = dict(big(), id="spec/rule", authority="binding")
        repo_wide = doc("inv/other", "# Other\n", kind="invariant", authority="binding")
        docs = {rule["id"]: rule, repo_wide["id"]: repo_wide}
        full = {"omitted": [], "slices": [
            {"doc_id": rule["id"], "reason": "anchors `alpha`"},
            {"doc_id": repo_wide["id"], "reason": "repo-wide invariant"}]}
        cands = measure.candidates_of(full, docs)
        self.assertEqual([c["required"] for c in cands], [True, False])
        slices, used = measure.simulate(cands, docs, 5, measure.anchoring_sections)
        self.assertEqual([(s["doc_id"], s["partial"]) for s in slices], [("spec/rule", False)])
        self.assertGreater(used, 5)

    def test_with_no_slicer_the_fill_is_todays(self):
        spec = big()
        adr = doc("adr/small", "# Small\n", anchors=[])
        docs = {spec["id"]: spec, adr["id"]: adr}
        cands = [candidate(spec, "anchors `alpha`"), candidate(adr, "repo-wide adr")]
        slices, used = measure.simulate(cands, docs, adr["approx_tokens"], None)
        self.assertEqual([s["doc_id"] for s in slices], ["adr/small"])
        self.assertEqual(used, adr["approx_tokens"])


FAKE_PLY = """#!/usr/bin/env python3
import json, sys
data = json.load(open(%r))
args = sys.argv[1:]
if args[0] in ("graph", "check"):
    print(json.dumps(data[args[0]]))
elif "--json" not in args:
    print("# bundle")
else:
    budget = args[args.index("--budget") + 1] if "--budget" in args else None
    print(json.dumps(data["full"] if budget == "1000000000" else data["real"]))
"""


class Guards(unittest.TestCase):
    """The run fails, and says why, when its numbers can't be trusted."""

    def fake(self, real, extra_docs=(), slicing=False, first="First text."):
        root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, root)
        d = big(first)
        small = doc("adr/small", "# Small\n[[sym:alpha]]\n", kind="adr", anchors=[anchor("alpha", 2)])
        data = {
            "graph": [d, small] + list(extra_docs),
            "check": {"index": {"files": 1}},
            "full": {"token_budget": measure.ALL_FIT, "tokens_used": 0, "omitted": [], "slices": [
                {"doc_id": "spec/big", "reason": "anchors `alpha`", "body": d["body"],
                 "approx_tokens": d["approx_tokens"]},
                {"doc_id": "adr/small", "reason": "anchors `alpha`", "body": small["body"],
                 "approx_tokens": small["approx_tokens"]},
            ]},
            "real": real(d, small),
        }
        if slicing:
            for s in data["full"]["slices"]:
                s["partial"] = False
        with open(os.path.join(root, "data.json"), "w") as f:
            json.dump(data, f)
        binary = os.path.join(root, "ply")
        with open(binary, "w") as f:
            f.write(FAKE_PLY % os.path.join(root, "data.json"))
        os.chmod(binary, 0o755)
        os.makedirs(os.path.join(root, "src"))
        with open(os.path.join(root, "src", "lib.rs"), "w") as f:
            f.write("pub fn alpha() {}\n")
        subprocess.run(["git", "init", "-q", root], check=True)
        subprocess.run(["git", "-C", root, "add", "-A"], check=True)
        return binary, root

    def run_script(self, binary, root, *extra):
        err = io.StringIO()
        with contextlib.redirect_stdout(io.StringIO()), contextlib.redirect_stderr(err):
            code = measure.main(["--ply", binary, "--root", root] + list(extra))
        return code, err.getvalue()

    def test_a_simulation_that_does_not_reproduce_the_bundle_stops_the_run(self):
        # The estimate is only worth something if, with no slicer, the
        # simulated fill is today's. Here the bundle leaves out a doc that fits.
        def real(d, small):
            return {"token_budget": 6000, "tokens_used": 0, "slices": [], "omitted": [
                {"doc_id": "spec/big", "reason": "anchors `alpha`; over the token budget",
                 "approx_tokens": d["approx_tokens"]},
                {"doc_id": "adr/small", "reason": "anchors `alpha`; over the token budget",
                 "approx_tokens": small["approx_tokens"]}]}
        code, err = self.run_script(*self.fake(real), "--simulate")
        self.assertEqual(code, 1, err)
        self.assertIn("doesn't reproduce the bundle", err)

    def test_a_slicer_that_cuts_other_lines_than_the_simulation_stops_the_run(self):
        # A slicing binary's bundle must be the simulated slicer's, or the
        # simulation's numbers describe another slicer. Here the binary
        # delivers the doc's lead.
        def real(d, small):
            shape = measure.outline(d["body"])
            right = measure.slice_body(d, shape, measure.slice_sections(
                d, shape, measure.anchoring(d, "anchors `alpha`")))
            body = measure.slice_body(d, shape, [shape["lead"]])
            budget = small["approx_tokens"] + measure.tokens(right)
            assert measure.tokens(body) <= measure.tokens(right) and d["approx_tokens"] > budget
            return {"token_budget": budget, "tokens_used": budget,
                    "omitted": [], "slices": [
                        {"doc_id": "spec/big", "reason": "anchors `alpha`", "body": body,
                         "partial": True, "approx_tokens": measure.tokens(body)},
                        {"doc_id": "adr/small", "reason": "anchors `alpha`", "body": small["body"],
                         "partial": False, "approx_tokens": small["approx_tokens"]}]}
        binary, root = self.fake(real, slicing=True, first="Text about no code. " * 30)
        code, err = self.run_script(binary, root, "--simulate")
        self.assertEqual(code, 1, err)
        self.assertIn("doesn't reproduce the bundle", err)

    def test_a_control_that_scores_as_high_as_the_slicer_fails_the_run(self):
        # Here the only anchor is in the doc's first section, so the control
        # is right by chance, and the run can't show that the metric works.
        first = doc("spec/first", "# F\n## One\n[[sym:alpha]]\n" + "x" * 400 + "\n## Two\nmore\n",
                    anchors=[anchor("alpha", 3)])
        m = {"root": ".", "budget": 50, "docs": {first["id"]: first}, "per_file": {}}
        cands = [candidate(first, "anchors `alpha`")]
        pairs = [{"doc_id": first["id"], "entries": cands[0]["entries"]}]
        f = {"today": measure.score(pairs, []), "unsliced": measure.score(pairs, []),
             "printed_tokens": 1, "omitted_over_budget_alone": True}
        for key, slicer in (("simulated", measure.anchoring_sections), ("control", measure.first_section)):
            f[key] = measure.score(pairs, measure.simulate(cands, m["docs"], 200, slicer)[0])
        m["per_file"]["src/lib.rs"] = f
        args = measure.argparse.Namespace(ply="ply", before=None, simulate=True)
        _, failures = measure.report(m, args)
        self.assertEqual(len(failures), 1, failures)
        self.assertIn("known-wrong control", failures[0])

    def test_a_current_doc_that_loses_its_whole_place_fails_the_run(self):
        # Slicing must take nothing away: a current doc that was whole stays whole.
        d = big()
        m = {"root": ".", "budget": 50, "docs": {d["id"]: d}, "per_file": {}}
        pairs = [{"doc_id": d["id"], "entries": measure.anchoring(d, "anchors `alpha`")}]
        before = measure.score(pairs, [measure.whole(d)])
        part = {"doc_id": d["id"], "body": "[[sym:alpha]]", "partial": True, "approx_tokens": 3}
        m["per_file"]["src/lib.rs"] = {"before": before, "today": measure.score(pairs, [part]),
                                       "printed_tokens": 1, "omitted_over_budget_alone": False}
        args = measure.argparse.Namespace(ply="ply", before="old", simulate=False)
        _, failures = measure.report(m, args)
        self.assertEqual(len(failures), 1, failures)
        self.assertIn("1 current docs", failures[0])
        d["status"] = "proposed"
        self.assertEqual(measure.report(m, args)[1], [])


@unittest.skipUnless(os.environ.get("PLY"), "set PLY to a ply binary to run")
class EndToEnd(unittest.TestCase):
    """Runs the script and a real `ply` on a small repository."""

    def setUp(self):
        self.root = tempfile.mkdtemp()
        self.addCleanup(shutil.rmtree, self.root)
        self.write("ply.toml", '[project]\ndocs = ["docs"]\ncode = ["src"]\n')
        self.write("src/lib.rs", "pub fn alpha() {}\npub fn beta() {}\n")
        filler = "Background that is about no code. " * 40
        self.write("docs/specs/big.md",
                   "---\nid: spec/big\nkind: spec\nstatus: accepted\n---\n\n# Big\n\n"
                   "## Intro\n\n%s\n\n## Alpha\n\nThe [[sym:alpha]] rule.\n\n## Rest\n\n%s\n"
                   % (filler, filler))
        subprocess.run(["git", "init", "-q", self.root], check=True)
        subprocess.run(["git", "-C", self.root, "add", "-A"], check=True)

    def write(self, rel, text):
        path = os.path.join(self.root, rel)
        os.makedirs(os.path.dirname(path), exist_ok=True)
        with open(path, "w", encoding="utf-8") as f:
            f.write(text)

    def run_script(self, *extra):
        out = os.path.join(self.root, "out.json")
        stdout, stderr = io.StringIO(), io.StringIO()
        with contextlib.redirect_stdout(stdout), contextlib.redirect_stderr(stderr):
            code = measure.main(["--ply", os.path.abspath(os.environ["PLY"]), "--root", self.root,
                                 "--json", out] + list(extra))
        with open(out, encoding="utf-8") if code == 0 else io.StringIO("{}") as f:
            return code, json.load(f), stdout.getvalue() + stderr.getvalue()

    def test_the_control_scores_lower_than_the_slicer(self):
        # The known-wrong control is the check that the metric measures
        # slicing: it delivers the first section, which holds no anchor. With
        # no slicer, the doc is left out.
        code, out, text = self.run_script("--budget", "400", "--simulate")
        self.assertEqual(code, 0, text)
        f = out["files"]["src/lib.rs"]
        self.assertEqual((f["unsliced"]["anchors"], f["unsliced"]["delivered"]), (1, 0), text)
        self.assertTrue(f["unsliced"]["only_repo_wide"], text)
        self.assertEqual(f["simulated"]["delivered"], 1, text)
        self.assertEqual(f["control"]["delivered"], 0, text)
        self.assertEqual(f["control"]["pairs"]["none"], 1, text)
        self.assertNotIn("can't show the control", text)

    def test_frontmatter_links_are_not_text_delivered_in_the_body(self):
        self.write("docs/specs/big.md", '---\nanchors: ["sym:alpha"]\n---\n## Details\n' + "x" * 2000)
        code, out, text = self.run_script("--budget", "230")
        self.assertEqual(code, 0, text)
        today = out["files"]["src/lib.rs"]["today"]
        self.assertEqual((today["anchors"], today["delivered"], today["pairs"]["none"]), (1, 0, 1))

    def test_rule_indent_and_crlf_match_the_slicers_body_and_cost(self):
        # Legal heading indentation and checkout line endings must not
        # change which rule the simulation expects the agent to read.
        for indent, newline in [("  ", "\n"), ("", "\r\n")]:
            with self.subTest(indent=indent, newline=newline):
                body = ("# Big\n## Intro\n" + "history " * 200 + "\n" +
                        indent + "## Rules\nKeep cents.\n## Details\n[[sym:alpha]]\n")
                self.write("docs/specs/big.md", body.replace("\n", newline))
                code, out, text = self.run_script("--budget", "230", "--simulate")
                self.assertEqual(code, 0, text)
                f = out["files"]["src/lib.rs"]
                self.assertEqual(f["simulated"]["delivered"], 1)
                self.assertEqual(f["simulated"]["pairs"]["all"], 1, text)
                self.assertEqual(f["simulated"]["tokens"], f["printed_tokens"], text)

    def test_the_real_slicer_is_the_simulated_one(self):
        # Step 3 measures the slicer through the simulation, so the two must
        # cut the same lines. A binary from before Step 2 leaves the doc out.
        full = measure.context(os.environ["PLY"], self.root, "src/lib.rs", measure.ALL_FIT)
        if "partial" not in full["slices"][0]:
            self.skipTest("PLY is a binary that doesn't slice")
        code, out, text = self.run_script("--budget", "400", "--simulate")
        self.assertEqual(code, 0, text)
        f = out["files"]["src/lib.rs"]
        self.assertEqual(f["today"], f["simulated"], text)
        self.assertEqual(f["today"]["pairs"]["all"], 1, text)

    def test_rule_only_delivery_cannot_excuse_a_winning_control(self):
        # The rules consume the available room. The wrong slicer can give
        # the agent an anchor that neither the real nor unsliced fill did.
        self.write("docs/specs/big.md", "# Pay\n## Detail\n[[sym:alpha]] " + "word " * 40 +
                   "\n## Rules\n" + "Do pay. " * 25 + "\n## Else\n" + "tail " * 400)
        code, _, text = self.run_script("--budget", "190", "--simulate")
        self.assertEqual(code, 1, text)
        self.assertIn("Anchoring anchors delivered | 0 of 1 | 0 of 1 | 1 of 1 |", text)
        self.assertIn("known-wrong control delivers", text)

    def test_the_simulation_counts_what_the_binary_prints(self):
        # The budget is the size of the printed bundle. A simulation that
        # counted the docs alone would fill bundles that no binary prints.
        # The budgets go from a list of omitted docs alone to every doc whole.
        self.write("docs/specs/more.md",
                   "---\nkind: spec\nstatus: proposed\n---\n# More\n\n## Rules\n\nOne.\n\n"
                   "## Beta\n\n[[sym:beta]] %s\n\n## Rest\n\n%s\n" % ("b " * 200, "r " * 200))
        kinds = set()
        for budget in range(60, 1400, 45):
            code, out, text = self.run_script("--budget", str(budget))
            self.assertEqual(code, 0, text)
            f = out["files"]["src/lib.rs"]
            self.assertEqual(f["today"]["tokens"], f["printed_tokens"], budget)
            real = measure.context(os.environ["PLY"], self.root, "src/lib.rs", budget)
            docs = measure.load_docs(os.environ["PLY"], self.root)
            full = measure.context(os.environ["PLY"], self.root, "src/lib.rs", measure.ALL_FIT)
            price = measure.price_of(os.environ["PLY"], self.root, "src/lib.rs", full)
            self.assertIsInstance(price, measure.Printed)
            again, used = measure.simulate(measure.candidates_of(full, docs), docs, budget,
                                           measure.slice_sections, price)
            self.assertEqual(measure.delivered(again), measure.delivered(real["slices"]), budget)
            self.assertEqual(used, real["tokens_used"], budget)
            kinds.add(tuple(s["partial"] for s in again))
        self.assertGreaterEqual(len(kinds), 4, kinds)

    def test_a_doc_that_fits_is_delivered_whole(self):
        code, out, text = self.run_script("--simulate")
        self.assertEqual(code, 0, text)
        self.assertEqual(out["files"]["src/lib.rs"]["today"]["pairs"]["whole"], 1, text)
        self.assertIn("can't show the control scoring lower", text)

    def test_a_file_that_ply_does_not_index_stops_the_run(self):
        # A file list that disagrees with Ply's would measure other bundles.
        # The script reads a one-line `code` array only, so it lists the
        # whole checkout here, and Ply indexes `src` alone.
        self.write("ply.toml", '[project]\ndocs = ["docs"]\ncode = [\n"src"]\n')
        self.write("other/x.rs", "pub fn x() {}\n")
        subprocess.run(["git", "-C", self.root, "add", "-A"], check=True)
        code, _, text = self.run_script()
        self.assertEqual(code, 1, text)
        self.assertIn("`ply check` indexes", text)


if __name__ == "__main__":
    unittest.main()
