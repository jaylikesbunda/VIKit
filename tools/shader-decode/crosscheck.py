"""Cross-check the extended decoder against LLVM MC (gfx1013), instruction by
instruction.

    python crosscheck.py <archive> <programs.tsv> [--out result.json]
                         [--stage vs] [--limit-per-stage N] [--details]

A program is counted as decoded when our decoder reaches its first s_endpgm.
It is LLVM-agreed only when every instruction's opcode and operands match the
LLVM gfx1013 listing exactly (modulo whitespace and LLVM's trailing warnings).
"""
from __future__ import annotations

import argparse
import collections
import csv
import json
import mmap
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-translate"))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2_ext  # noqa: E402
from llvm_mc import LLVMDisassembler  # noqa: E402
from xdat_audit import TAG, parse_record  # noqa: E402

STAGES = ("vs", "ps", "cs", "gs", "hs", "ds", "ms")


def norm(text: str) -> str:
    text = text.split(" ;")[0]
    return " ".join(text.split())


def load_code(data, offset: int, variant: int) -> bytes:
    _, (profile, _, fingerprint, programs) = parse_record(data, offset - 16 - len(TAG))
    return programs[variant].code


def stop_at_endpgm(listing):
    for i, (_, _, text) in enumerate(listing):
        if text.split() and text.split()[0] == "s_endpgm":
            return listing[:i + 1]
    return listing


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("archive")
    ap.add_argument("programs")
    ap.add_argument("--out", default=str(ROOT / "extract" / "shader-decode-2026-11-21"
                                        / "crosscheck.json"))
    ap.add_argument("--stage", action="append", default=[])
    ap.add_argument("--limit-per-stage", type=int, default=0)
    ap.add_argument("--offset", default="")
    ap.add_argument("--details", action="store_true")
    a = ap.parse_args()

    wanted = set(a.stage) if a.stage else set(STAGES)
    rows = []
    with open(a.programs, encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            stage = r["profile"].split("_")[0]
            if stage in wanted:
                rows.append(r)

    by_stage = collections.defaultdict(list)
    seen = set()
    for r in rows:
        stage = r["profile"].split("_")[0]
        key = (stage, r["code_sha256"])
        if key in seen:
            continue
        seen.add(key)
        by_stage[stage].append(r)
    if a.limit_per_stage:
        for stage in by_stage:
            by_stage[stage] = by_stage[stage][:a.limit_per_stage]

    stats = {s: {"unique": 0, "decoded": 0, "agreed": 0, "failed": 0}
             for s in STAGES}
    failures = collections.Counter()
    examples = {}
    records = []
    cache = {}

    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data, \
            LLVMDisassembler() as dis:
        for stage in STAGES:
            for row in by_stage.get(stage, []):
                stats[stage]["unique"] += 1
                off = int(row["payload_offset"], 16)
                variant = int(row["variant_index"])
                key = (off, variant)
                if key not in cache:
                    cache[key] = load_code(data, off, variant)
                code = cache[key]
                ref = stop_at_endpgm(dis.disassemble(code))
                rec = {"stage": stage, "name": row["name"], "offset": row["payload_offset"],
                       "sha": row["code_sha256"], "bytes": len(code),
                       "llvm_instructions": len(ref), "decoded": False, "agreed": False,
                       "reason": None, "first_mismatch": None}
                try:
                    ours = rdna2_ext.decode(code)
                except Exception as exc:
                    rec["reason"] = f"decode: {type(exc).__name__}: {exc}"
                    stats[stage]["failed"] += 1
                    failures[rec["reason"].split(": ", 1)[1]] += 1
                    examples.setdefault(rec["reason"].split(": ", 1)[1],
                                        (row["payload_offset"], row["name"]))
                    records.append(rec)
                    continue
                rec["decoded"] = True
                stats[stage]["decoded"] += 1
                rec["ours_instructions"] = len(ours)
                if len(ours) != len(ref):
                    rec["reason"] = f"length: {len(ours)} != {len(ref)}"
                    stats[stage]["failed"] += 1
                    failures["instruction count"] += 1
                    examples.setdefault("instruction count", (row["payload_offset"], row["name"]))
                    # record first differing position where available
                    for i in range(min(len(ours), len(ref))):
                        if norm(ours[i].text()) != norm(ref[i][2]):
                            rec["first_mismatch"] = {
                                "index": i, "llvm_offset": ref[i][0],
                                "llvm": ref[i][2], "ours": ours[i].text()}
                            break
                    records.append(rec)
                    continue
                ok = True
                for i, (inst, (pos, size, text)) in enumerate(zip(ours, ref)):
                    ot = norm(inst.text())
                    rt = norm(text)
                    if ot != rt:
                        ok = False
                        rec["reason"] = "text"
                        rec["first_mismatch"] = {
                            "index": i, "llvm_offset": pos,
                            "llvm": text, "ours": inst.text(),
                            "words": code[pos:pos + size].hex()}
                        failures[inst.name] += 1
                        examples.setdefault(inst.name, (row["payload_offset"], row["name"]))
                        break
                if ok:
                    rec["agreed"] = True
                    stats[stage]["agreed"] += 1
                else:
                    stats[stage]["failed"] += 1
                records.append(rec)
                if not a.details:
                    cache.clear()

    out = {
        "archive": a.archive,
        "stages": stats,
        "totals": {k: sum(s[k] for s in stats.values()) for k in
                   ("unique", "decoded", "agreed", "failed")},
        "failure_histogram": dict(failures.most_common()),
        "failure_examples": {k: {"offset": v[0], "name": v[1]}
                             for k, v in examples.items()},
        "records": records,
    }
    Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    Path(a.out).write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({"stages": stats, "totals": out["totals"],
                      "failure_histogram": out["failure_histogram"]}, indent=2))
    print(f"-> {a.out}")


if __name__ == "__main__":
    main()
