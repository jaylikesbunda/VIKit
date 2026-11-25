"""Which LLVM AMDGPU target decodes the shipped code best? (run in WSL)"""
import json, sys, ctypes
from pathlib import Path
sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shader-audit"))
sys.path.insert(0, str(Path(__file__).resolve().parent))
from xdat_disassemble import Disassembler
from reach import reachable
corpus, n = sys.argv[1], int(sys.argv[2])
codes = []
for i, line in enumerate(open(corpus, encoding="utf-8")):
    if i % (2559 // n) == 0:
        p = json.loads(line)
        codes.append(b"".join(bytes.fromhex(hx) for _, hx, t in p["listing"]))
for cpu in ["gfx1010", "gfx1011", "gfx1012", "gfx1013", "gfx1030", "gfx1031", "gfx1036", "gfx1100"]:
    try:
        d = Disassembler(Path("/usr/lib/libLLVM-17.so"), cpu, "+wavefrontsize32")
    except Exception as e:
        print(cpu, "init failed", e); continue
    unk = tot = progs_clean = 0
    for code in codes:
        info = d.inspect(code, include_listing=True)
        L = [[int(l[:6], 16), l[8:32].strip(), l[34:].strip()] for l in info["listing"]]
        r, _ = reachable(L)
        u = sum(1 for _, _, t in r if t == "<unknown>")
        unk += u; tot += len(r); progs_clean += (u == 0)
    d.close()
    print(f"{cpu}: reachable unknown {unk}/{tot}  programs fully decoded {progs_clean}/{len(codes)}")
