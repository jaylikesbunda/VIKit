"""Independent CLI cross-check: clang assembler + llvm-objdump -d.

`stage_census.py` drives LLVM's MC disassembler in-process through LLVM-C.dll.
This script proves that path against the command-line tools for a random
sample: it wraps each program's raw bytes in an ELF section, assembles with
`clang -target amdgcn -mcpu=gfx1013`, disassembles with
`llvm-objdump -d --triple=amdgcn --mcpu=gfx1013`, and compares the text with
`rdna2_ext.decode()`.

    python llvm_cli_check.py <archive> <programs.tsv> [--per-stage 10] [--out x.json]
"""
from __future__ import annotations

import argparse
import collections
import csv
import json
import mmap
import random
import re
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-translate"))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2_ext  # noqa: E402
from xdat_audit import TAG, parse_record  # noqa: E402

TOOLCHAIN = ROOT / "extract" / "shader-decode-2026-11-21" / "toolchain" / "llvm17" / "bin"
CLANG = TOOLCHAIN / "clang.exe"
OBJDUMP = TOOLCHAIN / "llvm-objdump.exe"


def norm(text: str) -> str:
    return " ".join(text.split(" ;")[0].split())


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("archive")
    ap.add_argument("programs")
    ap.add_argument("--per-stage", type=int, default=10)
    ap.add_argument("--seed", type=int, default=1013)
    ap.add_argument("--out", default=str(ROOT / "extract" / "shader-decode-2026-11-21"
                                        / "census-verify" / "llvm-cli-check.json"))
    a = ap.parse_args()

    rows = []
    with open(a.programs, encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            rows.append(r)
    by_stage = collections.defaultdict(list)
    seen = set()
    for r in rows:
        s = r["profile"].split("_")[0]
        k = (s, r["code_sha256"])
        if k in seen:
            continue
        seen.add(k)
        by_stage[s].append(r)
    rng = random.Random(a.seed)
    sample = []
    for s in ("vs", "ps", "cs", "gs", "ms"):
        pool = by_stage.get(s, [])
        sample += rng.sample(pool, min(a.per_stage, len(pool)))

    work = Path(a.out).parent / "_cli"
    work.mkdir(parents=True, exist_ok=True)
    asm = work / "sample.s"
    obj = work / "sample.o"
    codes = {}
    lines = []
    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for i, r in enumerate(sample):
            off = int(r["payload_offset"], 16)
            variant = int(r["variant_index"])
            _, (profile, _, fingerprint, programs) = parse_record(
                data, off - 16 - len(TAG))
            code = programs[variant].code
            codes[i] = (r, code)
            name = f"p{i:05d}"
            lines += [f'.section .text.{name},"ax",@progbits', ".p2align 2",
                      f".globl {name}", f"{name}:"]
            for j in range(0, len(code), 16):
                lines.append(".byte " + ",".join(f"0x{b:02x}" for b in code[j:j + 16]))
    asm.write_text("\n".join(lines) + "\n", encoding="ascii")
    cp = subprocess.run([str(CLANG), "-target", "amdgcn", "-mcpu=gfx1013",
                         "-c", str(asm), "-o", str(obj)],
                        capture_output=True, text=True)
    if cp.returncode:
        print(cp.stderr, file=sys.stderr)
        raise SystemExit("clang failed")
    dp = subprocess.run([str(OBJDUMP), "-d", "--triple=amdgcn",
                         "--mcpu=gfx1013", str(obj)], capture_output=True, text=True)
    if dp.returncode:
        print(dp.stderr, file=sys.stderr)
        raise SystemExit("llvm-objdump failed")

    listings = collections.defaultdict(list)
    current = None
    sec_re = re.compile(r"^Disassembly of section \.text\.(p\d+):")
    for line in dp.stdout.splitlines():
        m = sec_re.match(line)
        if m:
            current = int(m.group(1)[1:])
            continue
        if current is None:
            continue
        if not line.startswith("\t"):
            continue
        text = line.split("//")[0].strip()
        if not text:
            continue
        listings[current].append(text)
        if text.split()[0] == "s_endpgm":
            current = None

    stats = collections.Counter()
    failures = []
    for i, (r, code) in codes.items():
        stage = r["profile"].split("_")[0]
        stats[f"{stage}:sample"] += 1
        ours = [inst.text() for inst in rdna2_ext.decode(code)]
        ours = ours[:next((k + 1 for k, t in enumerate(ours)
                           if t.split()[0] == "s_endpgm"), len(ours))]
        cli = listings.get(i, [])
        ok = len(ours) == len(cli) and all(norm(x) == norm(y) for x, y in zip(ours, cli))
        if ok:
            stats[f"{stage}:agreed"] += 1
        else:
            k = next((j for j in range(min(len(ours), len(cli)))
                      if norm(ours[j]) != norm(cli[j])), None)
            failures.append({"stage": stage, "offset": r["payload_offset"],
                             "name": r["name"],
                             "llvm_cli": cli[k] if k is not None else None,
                             "ours": ours[k] if k is not None else None,
                             "index": k,
                             "counts": [len(ours), len(cli)]})

    out = {
        "kind": "independent CLI check of the in-process LLVM MC path",
        "clang": str(CLANG), "llvm_objdump": str(OBJDUMP),
        "triple": "amdgcn", "cpu": "gfx1013",
        "sample": len(sample), "stats": dict(stats), "failures": failures,
    }
    Path(a.out).write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
    print(json.dumps(out, indent=2)[:4000])
    print(f"-> {a.out}")


if __name__ == "__main__":
    main()
