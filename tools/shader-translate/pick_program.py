"""Rank corpus programs as next translation targets (run on Windows).

    python pick_program.py <corpus.jsonl> [--top N] [--json out.json]

A good next target is small, observable (writes an image the existing harness
can read back), and free of the parts that are still unmodelled (LDS, group
barriers, atomics, indirect control, sampler reads). Ranking is by the number
of distinct reachable mnemonics, then by instruction count.
"""
from __future__ import annotations

import argparse
import csv
import json
import re
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
AUDIT = ROOT / "extract" / "shader-audit"

SUFFIX = re.compile(r"_(e32|e64|sdwa|dpp)$")


def norm(m):
    while True:
        n = SUFFIX.sub("", m)
        if n == m:
            return n
        m = n


HARD = ("ds_", "s_barrier", "s_setpc", "s_swappc", "s_getpc", "s_sendmsg",
        "image_atomic", "buffer_atomic", "global_", "scratch_", "s_trap", "s_sleep")


def load_bindings():
    by_off = {}
    with (AUDIT / "bindings.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            by_off.setdefault(r["payload_offset"], []).append(r)
    return by_off


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("corpus")
    ap.add_argument("--top", type=int, default=40)
    ap.add_argument("--json")
    a = ap.parse_args()
    binds = load_bindings()

    rows = []
    with open(a.corpus, encoding="utf-8") as f:
        for line in f:
            p = json.loads(line)
            listing = p["listing"]
            # reachable, same rules as reach.py (small copy keeps this standalone)
            at = {o: i for i, (o, _, _) in enumerate(listing)}
            seen, work, out = set(), [0], []
            while work:
                o = work.pop()
                while o in at and o not in seen:
                    seen.add(o)
                    _, hx, t = listing[at[o]]
                    out.append(t)
                    m = t.split()[0] if t else "?"
                    if m == "s_endpgm" or m == "s_setpc_b64":
                        break
                    nxt = o + len(hx) // 2
                    if m.startswith("s_cbranch") or m == "s_branch":
                        v = int(t.split()[1], 0)
                        work.append(nxt + 4 * (v - 0x10000 if v & 0x8000 else v))
                        if m == "s_branch":
                            break
                    o = nxt
            if any(t == "<unknown>" for t in out):
                continue
            names = [norm(t.split()[0]) for t in out if t]
            distinct = sorted(set(names))
            if any(n.startswith(HARD) or n in HARD for n in distinct):
                continue
            if "image_store" not in distinct:
                continue
            bl = binds.get(p["offset"], [])
            if len(bl) != 1 or bl[0]["type"] != "6" or bl[0]["kind"] != "2":
                continue
            rows.append({
                "name": p["name"], "offset": p["offset"], "insts": len(out),
                "distinct": len(distinct), "mnemonics": distinct,
                "binding": bl[0], "branches": sum(n.startswith("s_cbranch") or n == "s_branch" for n in names),
            })
    rows.sort(key=lambda r: (r["distinct"], r["insts"]))
    print(f"{len(rows)} candidate programs (one typed-2D UAV, image_store, no LDS/atomics/indirect control)\n")
    print(f"{'distinct':>8} {'insts':>6} {'br':>3}  {'offset':>10}  name")
    for r in rows[:a.top]:
        print(f"{r['distinct']:>8} {r['insts']:>6} {r['branches']:>3}  {r['offset']:>10}  {r['name'][:70]}")
    if rows:
        print("\nnew mnemonics in the easiest target:")
        print(", ".join(rows[0]["mnemonics"]))
    if a.json:
        Path(a.json).write_text(json.dumps(rows, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
