"""Measure exact section hits at five on two frozen repositories."""
import argparse
import bisect
import csv
import json
import subprocess
import sys
import tempfile
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent))
from context.measure import outline, ply

PINS = {
    "ply": "a093507bbdeb1a819f1ea7aaf06da7ab0daec537",
    "openspec": "4c2da48f1e439ebb8666a2c13c96f7252a3b1cfb",
}


def corpus(binary, root, bodies):
    docs = json.loads(ply(binary, root, ["graph", "--json"]))
    inactive = {d["id"] for d in docs if d["superseded_by"]
                or d["status"] in ("archived", "superseded", "deprecated")}
    # Neither pin has a doc retired only through a one-way supersedes edge.
    if any(set(d["supersedes"]) - inactive for d in docs):
        raise ValueError("check the effective inactive set for this corpus")
    indexes = {}
    for doc in docs:
        if doc["id"] in inactive:
            continue
        path, body = doc["path"], doc["body"]
        shape = outline(body)
        starts = {1, *(s["start"] for s in shape["sections"])}
        if shape["title"]:
            starts.add(shape["title"])
        indexes[path] = (sorted(starts), doc["body_line_offset"])
        output = bodies / path
        output.parent.mkdir(parents=True, exist_ok=True)
        output.write_bytes(body.encode())
    return indexes


def ripgrep(bodies, indexes, term):
    proc = subprocess.run(
        ["rg", "--no-config", "--no-ignore", "--hidden", "--json", "-iF", "-e", term, "."],
        cwd=bodies, stdout=subprocess.PIPE)
    if proc.returncode != 1:  # 1 means no matches.
        proc.check_returncode()
    hits = set()
    for raw in proc.stdout.splitlines():
        event = json.loads(raw)
        if event["type"] == "match":
            data = event["data"]
            path = Path(data["path"]["text"]).as_posix()
            starts, offset = indexes[path]
            i = bisect.bisect_right(starts, data["line_number"]) - 1
            hits.add((path, offset + starts[i]))
    return hits


def ranked(binary, root, query, count):
    hits = []
    while True:
        page = json.loads(ply(binary, root, ["search", query, "--json",
                                            "--limit", "1000", "--offset", str(len(hits))]))
        if page["searched_docs"] != count:
            raise ValueError(f"corpus mismatch for {query}")
        hits.extend((item["path"], item["start_line"]) for item in page["results"])
        if len(hits) == page["view"]["matched"]:
            if len(set(hits)) != len(hits):
                raise ValueError(f"duplicate section for {query}")
            return hits
        if not page["results"] or len(hits) > page["view"]["matched"]:
            raise ValueError(f"incomplete page for {query}")


def measure(name, source, rows, args, folder):
    root, bodies = folder / name, folder / (name + "-docs")
    subprocess.run(["git", "clone", "-q", "--no-checkout", "--shared", source, root], check=True)
    subprocess.run(["git", "-C", root, "checkout", "-q", "--detach", PINS[name]], check=True)
    indexes = corpus(args.ply, root, bodies)
    print(f"{name} ({len(indexes)} docs)\tphrase\tall words" + ("" if args.rg_only else "\tpath\tPly"))
    totals = [0] * (2 if args.rg_only else 4)
    for row in rows:
        query, path, line = row["query"], row["path"], int(row["line"])
        starts, offset = indexes[path]
        if (root / path).read_text().splitlines()[line - 1] != row["heading"] or line-offset not in starts:
            raise ValueError(f"answer moved for {query}")
        runs = [sorted(ripgrep(bodies, indexes, query)),
                sorted(set.intersection(*(ripgrep(bodies, indexes, w) for w in query.split())))]
        if not args.rg_only:
            found = ranked(args.ply, root, query, len(indexes))
            runs.extend([sorted(found), found])
        ranks = []
        for i, run in enumerate(runs):
            rank = run.index((path, line)) + 1 if (path, line) in run else None
            ranks.append(str(rank or "-"))
            totals[i] += int(rank is not None and rank <= 5)
        print(query, *ranks, sep="\t")
    print(f"hits / {len(rows)}", *totals, sep="\t")
    return totals


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("openspec", type=Path, help="local clone containing the OpenSpec pin")
    parser.add_argument("--ply", type=Path, default=HERE.parents[1] / "target/release/ply")
    parser.add_argument("--rg-only", action="store_true")
    args = parser.parse_args()
    args.ply = args.ply.resolve()
    with (HERE / "queries.tsv").open() as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    if len(rows) != 20 or len({r["query"] for r in rows}) != 20:
        raise ValueError("expected 20 distinct queries")
    with tempfile.TemporaryDirectory() as tmp:
        results = []
        for name, source in [("ply", HERE.parents[1]), ("openspec", args.openspec.resolve())]:
            subset = [r for r in rows if r["corpus"] == name]
            if len(subset) != 10:
                raise ValueError(f"expected ten queries for {name}")
            results.append(measure(name, source, subset, args, Path(tmp)))
        totals = list(map(sum, zip(*results)))
        print("hits / 20", *totals, sep="\t")
        if not args.rg_only and totals[3] <= totals[2]:
            raise SystemExit("ranking failed to beat path order")


if __name__ == "__main__":
    main()
