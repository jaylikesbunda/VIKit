"""Decode every unique native program and compare it with LLVM, instruction by
instruction.

    python decode_all.py <outdir> [--stage vs,ps,cs,gs,ms] [--limit N]
                                 [--sha SHA] [--show N] [--json out.json]

The LLVM side is real ``llvm-mc --disassemble --triple=amdgcn --mcpu=gfx1013``
output (``llvm-listings.jsonl``).  A single opcode or operand difference is a
failure: the program is counted as *not LLVM-agreed*.
"""
from __future__ import annotations

import argparse
import json
import sys
from collections import Counter, defaultdict
from pathlib import Path

import rdna2_full as dec

HERE = Path(__file__).resolve().parent


def norm(s):
    return " ".join(s.split())


def load_listings(path, wanted):
    out = {}
    with Path(path).open(encoding="utf-8") as f:
        for line in f:
            r = json.loads(line)
            if r["sha"] in wanted:
                out[r["sha"]] = r["listing"]
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("outdir")
    ap.add_argument("--stage", default="")
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--sha", default="")
    ap.add_argument("--show", type=int, default=5)
    ap.add_argument("--json", default="")
    a = ap.parse_args()
    outdir = Path(a.outdir)
    rows = [json.loads(x) for x in (outdir / "corpus" / "index.jsonl").open(encoding="utf-8")]
    stages = set(a.stage.split(",")) if a.stage else None
    if stages:
        rows = [r for r in rows if r["stage"] in stages]
    if a.sha:
        rows = [r for r in rows if r["sha"].startswith(a.sha)]
    if a.limit:
        rows = rows[:a.limit]
    wanted = {r["sha"] for r in rows}
    listings = load_listings(outdir / "llvm-listings.jsonl", wanted)

    refused = Counter()
    refused_ex = {}
    by_stage = defaultdict(Counter)
    mism = Counter()
    mismatch_ex = {}
    per_sha = {}
    tot_instr = 0
    agreed_instr = 0
    for n, r in enumerate(rows, 1):
        sha = r["sha"]
        code = (outdir / "corpus" / f"{sha}.bin").read_bytes()
        try:
            insts = dec.decode(code)
        except dec.Unsupported as e:
            msg = str(e)
            why = msg.split(": ", 1)[1] if ": " in msg else msg
            bucket = why.split("(")[0].strip()
            refused[bucket] += 1
            by_stage[r["stage"]][bucket] += 1
            refused_ex.setdefault(bucket, (sha, why))
            per_sha[sha] = {"decoded": False, "reason": why}
            continue
        try:
            ours = [i.text() for i in insts]
        except dec.Unsupported as e:
            msg = str(e)
            bucket = "text: " + (msg.split(": ", 1)[1] if ": " in msg else msg)
            refused[bucket] += 1
            by_stage[r["stage"]][bucket] += 1
            refused_ex.setdefault(bucket, (sha, bucket))
            per_sha[sha] = {"decoded": True, "agreed": False, "reason": bucket}
            continue
        ref = listings.get(sha)
        if ref is None:
            refused["no LLVM listing"] += 1
            per_sha[sha] = {"decoded": True, "agreed": False, "reason": "no LLVM listing"}
            continue
        # The native program ends at the first s_endpgm; bytes after it are
        # span tail, not part of the program.  Compare the same prefix.
        for k, t in enumerate(ref):
            if t.split()[:1] == ["s_endpgm"]:
                ref = ref[:k + 1]
                break
        tot_instr += len(ref)
        bad = []
        for k in range(max(len(ours), len(ref))):
            o = norm(ours[k]) if k < len(ours) else "<missing>"
            l = norm(ref[k]) if k < len(ref) else "<missing>"
            if o == l:
                agreed_instr += 1
                continue
            bad.append({"index": k, "offset": insts[k].offset if k < len(insts) else None,
                        "ours": o, "llvm": l,
                        "mnemonic": l.split()[0] if l else "<missing>"})
            mism[l.split()[0] if l else "<missing>"] += 1
            mismatch_ex.setdefault(l.split()[0] if l else "<missing>",
                                   (sha, r["stage"], k, o, l))
            if len(bad) >= 8:
                break
        ok = not bad and len(ours) == len(ref)
        per_sha[sha] = {"decoded": True, "agreed": ok, "stage": r["stage"],
                        "instructions": len(ref), "mismatches": bad[:8]}
        if n % 500 == 0:
            print(f"  {n}/{len(rows)}", file=sys.stderr)

    summary = {
        "programs": len(rows),
        "decoded": sum(1 for v in per_sha.values() if v["decoded"]),
        "llvm_agreed": sum(1 for v in per_sha.values() if v.get("agreed")),
        "instructions_llvm": tot_instr,
        "instructions_agreed": agreed_instr,
        "refusals": dict(refused.most_common()),
        "refusal_examples": {k: v for k, v in refused_ex.items()},
        "first_refusal_by_stage": {s: dict(c.most_common(10)) for s, c in by_stage.items()},
        "mismatch_opcodes": dict(mism.most_common()),
        "mismatch_examples": mismatch_ex,
    }
    print(json.dumps(summary, indent=1))
    print("\nTop mismatches:")
    for op, cnt in mism.most_common(a.show):
        sha, st, k, o, l = mismatch_ex[op]
        print(f"  {cnt:6d}  {op}  ({st} {sha[:12]} #{k})\n         ours: {o}\n         llvm: {l}")
    if a.json:
        Path(a.json).write_text(json.dumps({"summary": summary, "programs": per_sha},
                                           indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
