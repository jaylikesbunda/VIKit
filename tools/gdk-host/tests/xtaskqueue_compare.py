#!/usr/bin/env python3
"""xtaskqueue_compare.py -- compare two xtaskqueue_scenarios traces.

  python -B xtaskqueue_compare.py oracle.txt gdkhost.txt [--explained F]
                                  [--json out.json] [--expect-diff]

Per scenario:
  O lines  ordered events: must match exactly, in order
  U lines  unordered events: compared as multisets
  X lines  informational: never compared
A disagreement listed in the --explained file (scenario + exact oracle
line + exact gdkhost line, with a reason and a documentation citation) is
reported as EXPLAINED instead of FAIL.  Exit 0 when every scenario agrees
or is explained; 1 otherwise.  --expect-diff inverts the exit code (the
mutation control must be caught).
"""
import argparse
import json
import sys
from collections import Counter, OrderedDict

sys.dont_write_bytecode = True


def load(path):
    scen = OrderedDict()
    impl = None
    with open(path, encoding="utf-8", errors="replace") as fh:
        for raw in fh:
            line = raw.rstrip("\r\n")
            if line.startswith("# impl="):
                impl = line
                continue
            if len(line) < 3 or line[1] != " " or line[0] not in "OUX":
                continue
            kind = line[0]
            rest = line[2:]
            name, _, text = rest.partition(" ")
            s = scen.setdefault(name, {"O": [], "U": [], "X": []})
            s[kind].append(text)
    return scen, impl


def diff_ordered(a, b):
    """First index where the sequences differ, or None."""
    for i in range(max(len(a), len(b))):
        x = a[i] if i < len(a) else None
        y = b[i] if i < len(b) else None
        if x != y:
            return i, x, y
    return None


def main(argv=None):
    ap = argparse.ArgumentParser()
    ap.add_argument("oracle")
    ap.add_argument("candidate")
    ap.add_argument("--explained")
    ap.add_argument("--json")
    ap.add_argument("--expect-diff", action="store_true")
    a = ap.parse_args(argv)
    o, oimpl = load(a.oracle)
    c, cimpl = load(a.candidate)
    explained = []
    if a.explained:
        with open(a.explained, encoding="utf-8") as fh:
            explained = json.load(fh)["explained"]

    def is_explained(name, ol, cl):
        for e in explained:
            if e["scenario"] == name and e.get("oracle") == ol and e.get("gdkhost") == cl:
                return e
        return None

    rows = []
    for name in list(o.keys()) + [n for n in c.keys() if n not in o]:
        so = o.get(name)
        sc = c.get(name)
        row = {"scenario": name, "status": "AGREE", "ordered_events": 0, "unordered_events": 0,
               "differences": []}
        if so is None or sc is None:
            row["status"] = "FAIL"
            row["differences"].append({"what": "missing in %s" % ("oracle" if so is None else "gdkhost")})
            rows.append(row)
            continue
        row["ordered_events"] = len(so["O"])
        row["unordered_events"] = len(so["U"])
        # ordered: walk with explanations allowed to substitute single lines
        ao, bo = list(so["O"]), list(sc["O"])
        i = j = 0
        while i < len(ao) or j < len(bo):
            x = ao[i] if i < len(ao) else None
            y = bo[j] if j < len(bo) else None
            if x == y:
                i += 1
                j += 1
                continue
            e = is_explained(name, x, y)
            if e:
                row["differences"].append({"kind": "ordered", "oracle": x, "gdkhost": y,
                                           "explained": e["reason"], "citation": e["citation"]})
                i += 1 if x is not None else 0
                j += 1 if y is not None else 0
                if x is None and y is None:
                    break
                continue
            row["differences"].append({"kind": "ordered", "index": i, "oracle": x, "gdkhost": y})
            break
        mo, mc = Counter(so["U"]), Counter(sc["U"])
        if mo != mc:
            only_o = list((mo - mc).elements())
            only_c = list((mc - mo).elements())
            for x in only_o + [None] * max(0, len(only_c) - len(only_o)):
                pass
            unexplained = []
            for k in range(max(len(only_o), len(only_c))):
                x = only_o[k] if k < len(only_o) else None
                y = only_c[k] if k < len(only_c) else None
                e = is_explained(name, x, y)
                if e:
                    row["differences"].append({"kind": "unordered", "oracle": x, "gdkhost": y,
                                               "explained": e["reason"], "citation": e["citation"]})
                else:
                    unexplained.append({"kind": "unordered", "oracle": x, "gdkhost": y})
            row["differences"].extend(unexplained)
        if any("explained" not in d for d in row["differences"]):
            row["status"] = "FAIL"
        elif row["differences"]:
            row["status"] = "EXPLAINED"
        rows.append(row)

    counts = Counter(r["status"] for r in rows)
    print("oracle   : %s (%s)" % (a.oracle, oimpl))
    print("candidate: %s (%s)" % (a.candidate, cimpl))
    print("%-40s %-9s %4s %4s" % ("scenario", "status", "ord", "unord"))
    for r in rows:
        print("%-40s %-9s %4d %4d" % (r["scenario"], r["status"], r["ordered_events"], r["unordered_events"]))
        for d in r["differences"]:
            tag = "explained" if "explained" in d else "DIFF"
            print("    %s [%s] oracle=%r gdkhost=%r" % (tag, d["kind"], d.get("oracle"), d.get("gdkhost")))
    print("scenarios=%d agree=%d explained=%d fail=%d" % (
        len(rows), counts["AGREE"], counts["EXPLAINED"], counts["FAIL"]))
    if a.json:
        with open(a.json, "w", encoding="utf-8") as fh:
            json.dump({"oracle": a.oracle, "candidate": a.candidate, "rows": rows,
                       "counts": dict(counts)}, fh, indent=1)
    failed = counts["FAIL"] > 0
    if a.expect_diff:
        print("mutation control: %s" % ("CAUGHT" if failed else "NOT CAUGHT"))
        return 0 if failed else 1
    return 1 if failed else 0


if __name__ == "__main__":
    raise SystemExit(main())
