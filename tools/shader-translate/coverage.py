"""Coverage statistics for a corpus produced by corpus_llvm.py.

    python coverage.py <corpus.jsonl> [--json out.json]

Reports reachable-instruction coverage per program using the same reachability
rules as reach.py, plus the "easiest programs first" cost curve: sort programs
by distinct normalized mnemonics, and record how many mnemonics must exist to
cover the first N programs.
"""
from __future__ import annotations

import argparse
import json
import re
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
from reach import reachable  # noqa: E402

SUFFIX = re.compile(r"_(e32|e64|sdwa|dpp)$")


def norm(m):
    while True:
        n = SUFFIX.sub("", m)
        if n == m:
            return n
        m = n


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("corpus")
    ap.add_argument("--json")
    a = ap.parse_args()

    freq = Counter()          # program count per mnemonic
    words = Counter()         # instruction count per mnemonic
    per_program = []
    unknown_programs = 0
    total_programs = 0
    with open(a.corpus, encoding="utf-8") as f:
        for line in f:
            p = json.loads(line)
            total_programs += 1
            r, _ = reachable(p["listing"])
            texts = [t for _, _, t in r]
            if any(t == "<unknown>" for t in texts):
                unknown_programs += 1
            names = [norm(t.split()[0]) for t in texts if t]
            words.update(names)
            per_program.append(set(names))
    for names in per_program:
        freq.update(names)

    ranked = sorted(freq.items(), key=lambda kv: (-kv[1], kv[0]))
    program_sets = sorted(per_program, key=len)
    union, curve = set(), []
    for i, s in enumerate(program_sets, 1):
        union |= s
        curve.append((i, len(union)))

    def easiest(mnemonics):
        covered = 0
        for _, u in curve:
            if u <= mnemonics:
                covered += 1
            else:
                break
        return covered

    def topk(mnemonics):
        top = {n for n, _ in ranked[:mnemonics]}
        return sum(s <= top for s in per_program)

    print(f"programs: {total_programs}, with reachable unknown words: {unknown_programs}")
    print(f"distinct reachable mnemonics: {len(freq)}")
    print("\ncost curve (mnemonics -> programs fully covered):")
    print(f"  {'k':>4}  {'easiest-first':>13}  {'top-k-frequent':>14}")
    for k in (25, 50, 100, 150, 200, 250, 300, 400, 500, len(freq)):
        if k <= len(freq):
            print(f"  {k:>4}  {easiest(k):>13}  {topk(k):>14}")
    print("\ntop 40 mnemonics by program count:")
    for name, c in ranked[:40]:
        print(f"  {c:>5}  {words[name]:>7}  {name}")
    rep = {
        "programs": total_programs,
        "programs_with_reachable_unknown": unknown_programs,
        "distinct_mnemonics": len(freq),
        "top_by_programs": [{"mnemonic": n, "programs": c, "instructions": words[n]} for n, c in ranked],
        "cost_curve": [{"mnemonics": k, "easiest_first": easiest(k), "top_k_frequent": topk(k)}
                       for k in (25, 50, 100, 150, 200, 250, 300, 400, 500, len(freq))],
    }
    if a.json:
        Path(a.json).write_text(json.dumps(rep, indent=1) + "\n", encoding="utf-8")
        print(f"\nwrote {a.json}")


if __name__ == "__main__":
    main()
