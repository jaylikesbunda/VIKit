"""Snapshot (or compare) the exact translator output of admitted shipped programs.

Reads each payload offset without changing the shader archive, runs both
translation tiers in-process, and hashes the generated HLSL and the resource
binding identities. With --compare, any digest or mode change in the previous
snapshot returns exit code 1. This is a translation stability check, not a
DXIL or GPU output comparison.
"""
import argparse
import hashlib
import json
import mmap
from pathlib import Path
import struct
import sys

import rdna2
import translate as tr


def snapshot(archive, offsets):
    out = {}
    with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for key in offsets:
            off = int(key, 16)
            profile, _, progs, raw = tr.load_program(data, off, True)
            prog, fssm = progs[0]
            abi = rdna2.launch_abi(fssm)
            binds, tg = tr.psv_meta(raw, profile, key)
            meta = {"payload_offset": key, "name": "", "profile": profile,
                    "code_sha256": hashlib.sha256(prog.code).hexdigest(),
                    "psv0_thread_group": tuple(tg), "psv0_bindings": binds,
                    "fssm_rsrc2": f"{struct.unpack_from('<I', fssm, rdna2.FSSM_RSRC2_OFFSET)[0]:#x}"}
            rec = {"code_sha256": meta["code_sha256"]}
            for mode, approx in (("strict", False), ("experimental", True)):
                try:
                    hlsl, insts, resources, _ = tr.translate(meta, prog.code, abi, approx_trig=approx)
                except (rdna2.Unsupported, tr.Refused) as err:
                    rec[mode] = {"refused": str(err)}
                    continue
                res = json.dumps([{k: r.get(k) for k in ("role", "cls", "reg", "space", "kind")}
                                  for r in resources], sort_keys=True)
                rec[mode] = {"hlsl_sha256": hashlib.sha256(hlsl.encode()).hexdigest(),
                             "resources_sha256": hashlib.sha256(res.encode()).hexdigest(),
                             "mode": tr.TRIG_MODE if any(i.name in tr.TRIG_OPS for i in insts) else "strict"}
            out[key] = rec
    return out


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("archive", type=Path)
    p.add_argument("offsets", type=Path, help="file with payload offsets, one per line")
    p.add_argument("--out", type=Path, required=True)
    p.add_argument("--compare", type=Path, help="previous snapshot that must be unchanged")
    a = p.parse_args()
    offsets = [x.strip() for x in a.offsets.read_text().split() if x.strip()]
    snap = snapshot(a.archive, offsets)
    a.out.write_text(json.dumps(snap, indent=1) + "\n", encoding="utf-8")
    admitted = sum("hlsl_sha256" in r["strict"] for r in snap.values())
    print(f"{len(snap)} programs; {admitted} strict translations -> {a.out}")
    if a.compare:
        old = json.loads(a.compare.read_text(encoding="utf-8"))
        bad = [k for k in old if old[k] != snap.get(k)]
        for k in bad:
            print(f"CHANGED {k}: {old[k]} -> {snap.get(k)}")
        print(f"bit-stability: {len(old) - len(bad)}/{len(old)} unchanged")
        return 1 if bad else 0
    return 0


if __name__ == "__main__":
    sys.exit(main())
