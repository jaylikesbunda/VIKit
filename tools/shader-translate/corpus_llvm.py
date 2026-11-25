"""Disassemble every unique compute program with LLVM (run in WSL where libLLVM-17 has AMDGPU).

python3 corpus_llvm.py <shaders.rpf> <programs.tsv> <out.jsonl> --llvm /usr/lib/libLLVM-17.so
One JSON line per unique code hash: offset, name, bytes, listing [[off, hex, text]], unknown.
"""
import argparse
import csv
import json
import mmap
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "shader-audit"))
from xdat_disassemble import Disassembler  # noqa: E402
from xdat_audit import TAG, parse_record  # noqa: E402

ap = argparse.ArgumentParser()
ap.add_argument("archive"); ap.add_argument("programs"); ap.add_argument("out")
ap.add_argument("--llvm", default="/usr/lib/libLLVM-17.so")
ap.add_argument("--cpu", default="gfx1030")
ap.add_argument("--features", default="+wavefrontsize32")
ap.add_argument("--profile", default="cs_")
a = ap.parse_args()
dis = Disassembler(Path(a.llvm), a.cpu, a.features)
seen = set()
n = 0
with open(a.programs, encoding="utf-8", newline="") as f:
    rows = [r for r in csv.DictReader(f, delimiter="\t") if r["profile"].startswith(a.profile)]
with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data, \
        open(a.out, "w", encoding="utf-8") as out:
    for r in rows:
        if r["code_sha256"] in seen:
            continue
        seen.add(r["code_sha256"])
        off = int(r["payload_offset"], 16)
        _, (_, _, _, progs) = parse_record(data, off - 16 - len(TAG))
        code = progs[int(r["variant_index"])].code
        info = dis.inspect(code, include_listing=True)
        listing = []
        for line in info["listing"]:
            o, hx, txt = line[:6], line[8:32].strip(), line[34:].strip()
            listing.append([int(o, 16), hx, txt])
        out.write(json.dumps({"offset": r["payload_offset"], "name": r["name"], "variant": r["variant_index"],
                              "sha": r["code_sha256"], "bytes": len(code), "cpu": a.cpu,
                              "features": a.features,
                              "unknown": info["unknown_word_offsets"], "listing": listing}) + "\n")
        n += 1
dis.close()
print(f"{n} programs -> {a.out}")
