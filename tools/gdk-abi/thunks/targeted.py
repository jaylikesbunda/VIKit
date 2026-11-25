#!/usr/bin/env python3
"""targeted.py -- thunk-layer scan for very large images (read-only).

thunkscan.Scan disassembles every .pdata function, which is fine for the
package DLLs but too slow in pure Python for a 90 MB game executable.  This
mode only analyses the functions that matter, found by vectorised byte-level
cross-reference search over .text:

  1. functions referencing the runtime entry-point strings (QueryApiImpl...)
  2. functions referencing the cached QueryApiImpl pointer
  3. functions calling a query wrapper           (call/jmp rel32)
  4. functions calling those thunk functions      (call/jmp rel32)

and then reuses thunkscan.Scan for everything else, so the output JSON has
the same shape.  The file is opened 'rb'; nothing is mapped or executed.

  python -B targeted.py <exe> --json out.json
"""
from __future__ import annotations

import argparse
import json
import os
import sys

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

import numpy as np  # noqa: E402

from flow import Flow  # noqa: E402
from thunkscan import RUNTIME_ENTRY_NAMES, Scan  # noqa: E402


class TargetedScan(Scan):
    def __init__(self, path):
        super().__init__(path)
        self._text = None
        for name, va, size, raw, rsz, ch in self.pe.sections:
            if name == ".text":
                self._text = (va, raw, min(size, rsz))
        self.stats = {}

    # ---------------------------------------------------------- xrefs
    def _xref_offsets(self, targets, branch_only=False, ends=(4, 5, 8)):
        """Byte offsets (rva) of rel32 fields in .text whose target is in
        `targets`.  For branch_only, the byte before must be E8/E9."""
        if not targets or self._text is None:
            return []
        va, raw, size = self._text
        tg = np.array(sorted(set(targets)), dtype=np.int64)
        data = np.frombuffer(self.pe.data, dtype=np.uint8, count=size, offset=raw)
        hits = []
        chunk = 1 << 22
        for base in range(0, size - 4, chunk):
            end = min(size - 4, base + chunk)
            b0 = data[base:end].astype(np.int64)
            b1 = data[base + 1:end + 1].astype(np.int64)
            b2 = data[base + 2:end + 2].astype(np.int64)
            b3 = data[base + 3:end + 3].astype(np.int64)
            d = b0 | (b1 << 8) | (b2 << 16) | (b3 << 24)
            d = np.where(d >= 0x80000000, d - 0x100000000, d)
            idx = np.arange(base, end, dtype=np.int64)
            for e in ((4,) if branch_only else ends):
                tgt = va + idx + e + d
                m = np.isin(tgt, tg)
                if branch_only:
                    prev = data[max(base - 1, 0):end - 1] if base > 0 else \
                        np.concatenate([np.array([0], dtype=np.uint8), data[0:end - 1]])
                    m &= (prev == 0xE8) | (prev == 0xE9)
                for o in idx[m]:
                    hits.append(va + int(o))
        return hits

    def _branch_funcs(self, targets):
        """Functions that call/jmp to any target, following incremental-link
        jump stubs (a jmp rel32 outside every .pdata function)."""
        targets = set(targets)
        funcs = set()
        for _ in range(3):
            hits = self._xref_offsets(list(targets), branch_only=True)
            new = set()
            for h in hits:
                f = self.pe.func_containing(h)
                if f:
                    funcs.add(f[0])
                elif self.pe.read(h - 1, 1) == bytes([0xE9]):
                    new.add(h - 1)
            new -= targets
            if not new:
                break
            targets |= new
        return funcs

    def _funcs_of(self, rvas):
        out = set()
        for r in rvas:
            f = self.pe.func_containing(r)
            if f:
                out.add(f[0])
        return out

    def _analyse(self, funcs):
        pe = self.pe
        for a in sorted(funcs):
            if a in self.events:
                continue
            z = pe.func_starts.get(a)
            if z is None:
                continue
            fl = Flow(pe, a, z)
            evs = fl.run()
            self.events[a] = evs
            self.stores[a] = fl.stores
            for ev in evs:
                if ev.kind == "direct" and ev.target is not None:
                    self.callers[ev.target[1]].append((a, ev))

    # ---------------------------------------------------------- pass
    def pass_all(self):
        pe = self.pe
        strings = []
        for name in RUNTIME_ENTRY_NAMES:
            strings += pe.find_all(name.encode() + b"\0")
        for needle in (b"xgameruntime", "xgameruntime".encode("utf-16-le"),
                       b"gameplatformservices", "gameplatformservices".encode("utf-16-le")):
            for r in pe.find_all(needle):
                strings.append(r)
        f1 = self._funcs_of(self._xref_offsets(strings))
        # module-name strings are often reached through a pointer in .data
        ptr_slots = []
        for s in strings:
            va = pe.base + s
            for r in pe.find_all(va.to_bytes(8, "little")):
                ptr_slots.append(r)
        f1 |= self._funcs_of(self._xref_offsets(ptr_slots))
        self._analyse(f1)
        loader = self.find_runtime_loader()
        qglobs = loader["query_globals"]
        f2 = self._funcs_of(self._xref_offsets(qglobs))
        self._analyse(f2)
        wrappers, _direct = self.find_wrappers(set(qglobs))
        f3 = self._branch_funcs(list(wrappers))
        self._analyse(f3)
        f4 = self._branch_funcs(list(f3))
        self._analyse(f4)
        self.stats = {"string_refs": len(strings), "loader_funcs": len(f1), "global_ref_funcs": len(f2),
                      "thunk_candidates": len(f3), "thunk_callers": len(f4),
                      "functions_analysed": len(self.events), "functions_total": len(pe.funcs)}


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("input")
    ap.add_argument("--json", required=True)
    a = ap.parse_args(argv)
    sc = TargetedScan(a.input)
    r = sc.scan()
    r["targeted_stats"] = sc.stats
    print("%s funcs=%d analysed=%d thunk_layer=%s query_sites=%d" % (
        r["file"], r["functions"], sc.stats.get("functions_analysed", 0), r["thunk_layer"],
        len(r["query_sites"])))
    with open(a.json, "w", encoding="utf-8") as fh:
        json.dump([r], fh, indent=1)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
