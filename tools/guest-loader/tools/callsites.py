#!/usr/bin/env python3
"""callsites.py -- read-only call-site evidence for selected imports.

For each requested import (module!symbol, or a whole module) this finds every
RIP-relative reference to its IAT slot in executable sections
(`call [rip+d]`, `jmp [rip+d]`, `mov reg,[rip+d]`, `lea reg,[rip+d]`), then
disassembles the containing function (bounded by .pdata) and prints the
instructions that set up the argument registers / stack slots before the call
and the instructions that consume RAX after it.

The target is opened read-only; nothing is executed, patched or copied.
Output is a JSON receipt plus a text listing, used as the OBSERVED provenance
of a stand-in signature.

    python callsites.py <exe> --out <dir> [--import MOD!SYM ...] [--module MOD ...]
           [--before 24] [--after 8] [--max-sites 12]
"""
from __future__ import annotations

import argparse
import bisect
import hashlib
import json
import os
import re
import struct
import sys

import capstone
import pefile


def sha256_file(path: str) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("exe")
    ap.add_argument("--out", required=True)
    ap.add_argument("--import", dest="imports", action="append", default=[])
    ap.add_argument("--module", dest="modules", action="append", default=[])
    ap.add_argument("--before", type=int, default=24)
    ap.add_argument("--after", type=int, default=8)
    ap.add_argument("--max-sites", type=int, default=12)
    ap.add_argument("--rva", dest="rvas", action="append", default=[],
                    help="also dump the function containing this RVA")
    args = ap.parse_args()

    if "package".lower() in os.path.abspath(args.exe).lower():
        print("refused: package tree", file=sys.stderr)
        return 14

    pe = pefile.PE(args.exe, fast_load=True)
    pe.parse_data_directories(directories=[
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_IMPORT"],
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT"],
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_EXCEPTION"],
    ])
    base = pe.OPTIONAL_HEADER.ImageBase
    image = pe.get_memory_mapped_image()

    want_syms = {s.lower() for s in args.imports}
    want_mods = {m.lower() for m in args.modules}
    slots = {}  # iat rva -> "mod!sym"
    for attr, kind in (("DIRECTORY_ENTRY_IMPORT", "import"),
                       ("DIRECTORY_ENTRY_DELAY_IMPORT", "delay")):
        for entry in getattr(pe, attr, []) or []:
            mod = entry.dll.decode("ascii", "replace")
            for imp in entry.imports:
                sym = imp.name.decode("ascii", "replace") if imp.name else f"#{imp.ordinal}"
                key = f"{mod}!{sym}"
                if key.lower() in want_syms or mod.lower() in want_mods:
                    slots[imp.address - base] = key

    # function table
    funcs = []
    for rf in getattr(pe, "DIRECTORY_ENTRY_EXCEPTION", []) or []:
        s = rf.struct
        funcs.append((s.BeginAddress, s.EndAddress))
    funcs.sort()
    starts = [f[0] for f in funcs]

    def func_for(rva):
        i = bisect.bisect_right(starts, rva) - 1
        if i >= 0 and funcs[i][0] <= rva < funcs[i][1]:
            return funcs[i]
        return None

    md = capstone.Cs(capstone.CS_ARCH_X86, capstone.CS_MODE_64)
    md.detail = False

    sites = {k: [] for k in sorted(set(slots.values()))}
    exec_secs = [s for s in pe.sections if s.Characteristics & 0x20000000]
    for sec in exec_secs:
        va0 = sec.VirtualAddress
        data = image[va0: va0 + max(sec.Misc_VirtualSize, sec.SizeOfRawData)]
        # every disp32 that lands on a slot when measured from p+4
        for m in re.finditer(rb"(?s)(?:\xff[\x15\x25]|[\x48\x4c][\x8b\x8d][\x05\x0d\x15\x1d\x25\x2d\x35\x3d])....", data):
            p = m.start()
            oplen = 2 if data[p] == 0xFF else 3
            disp = struct.unpack_from("<i", data, p + oplen)[0]
            end = va0 + p + oplen + 4
            tgt = end + disp
            if tgt in slots:
                sites[slots[tgt]].append(va0 + p)

    # Import thunks: `jmp [rip+slot]` has no .pdata entry; the real call
    # sites are `call rel32` / `jmp rel32` to the thunk.  Follow them.
    import numpy as np
    thunks = {}
    for key, rvas in sites.items():
        for rva in rvas:
            if image[rva] == 0xFF and image[rva + 1] == 0x25 and func_for(rva) is None:
                thunks[rva] = key
    if thunks:
        want = np.array(sorted(thunks), dtype=np.int64)
        for sec in exec_secs:
            va0 = sec.VirtualAddress
            data = np.frombuffer(image[va0: va0 + max(sec.Misc_VirtualSize, sec.SizeOfRawData)], dtype=np.uint8)
            n = len(data) - 5
            if n <= 0:
                continue
            disp = (data[1:n+1].astype(np.int64) | (data[2:n+2].astype(np.int64) << 8) |
                    (data[3:n+3].astype(np.int64) << 16) | (data[4:n+4].astype(np.int64) << 24))
            disp = np.where(disp >= 1 << 31, disp - (1 << 32), disp)
            tgt = va0 + np.arange(n, dtype=np.int64) + 5 + disp
            op = data[:n]
            hit = ((op == 0xE8) | (op == 0xE9)) & np.isin(tgt, want)
            for p in np.nonzero(hit)[0]:
                t = int(tgt[p])
                caller = va0 + int(p)
                if func_for(caller) is not None:
                    sites[thunks[t]].append(caller)
        for key in sites:
            sites[key] = sorted(set(sites[key]))

    rep = {"target": os.path.abspath(args.exe), "sha256": sha256_file(args.exe),
           "image_base": hex(base), "imports": {}}
    lines = []

    def dump_function(label, site_rva, fn):
        out = []
        if not fn:
            out.append(f"  (no .pdata function for 0x{site_rva:X})")
            return out, []
        code = image[fn[0]:fn[1]]
        insns = list(md.disasm(code, base + fn[0]))
        idx = None
        for i, ins in enumerate(insns):
            if ins.address - base == site_rva:
                idx = i
                break
        if idx is None:
            # site not on a linear-sweep boundary; resync from the site
            insns2 = list(md.disasm(image[site_rva:fn[1]], base + site_rva))
            pre = [ins for ins in insns if ins.address - base < site_rva][-args.before:]
            window = pre + insns2[: args.after + 1]
            idx = len(pre)
        else:
            window = insns[max(0, idx - args.before): idx + args.after + 1]
            idx = min(idx, args.before)
        text = []
        for i, ins in enumerate(window):
            mark = "=>" if i == idx else "  "
            text.append(f"  {mark} {ins.address - base:08X}  {ins.mnemonic} {ins.op_str}")
        out.append(f"  function 0x{fn[0]:X}..0x{fn[1]:X}")
        out.extend(text)
        return out, text

    for key, rvas in sites.items():
        entry = {"site_count": len(rvas), "sites": []}
        lines.append(f"== {key}: {len(rvas)} reference(s)")
        for rva in rvas[: args.max_sites]:
            fn = func_for(rva)
            out, text = dump_function(key, rva, fn)
            lines.append(f"-- site 0x{rva:X}")
            lines.extend(out)
            entry["sites"].append({"rva": f"0x{rva:X}",
                                   "function": f"0x{fn[0]:X}" if fn else None,
                                   "listing": text})
        rep["imports"][key] = entry

    for r in args.rvas:
        rva = int(r, 16)
        fn = func_for(rva)
        out, text = dump_function("rva", rva, fn)
        lines.append(f"== function containing 0x{rva:X}")
        lines.extend(out)
        rep.setdefault("functions", {})[f"0x{rva:X}"] = text

    os.makedirs(args.out, exist_ok=True)
    with open(os.path.join(args.out, "callsites.json"), "w", encoding="utf-8") as f:
        json.dump(rep, f, indent=1)
    with open(os.path.join(args.out, "callsites.txt"), "w", encoding="utf-8") as f:
        f.write("\n".join(lines) + "\n")
    print(f"wrote {args.out} ({sum(len(v) for v in sites.values())} references)")
    return 0


if __name__ == "__main__":
    sys.exit(main())
