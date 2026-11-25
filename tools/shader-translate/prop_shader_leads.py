"""Index prop/material-related shader programs for the prop-rendering track.

    python prop_shader_leads.py [--out extract/shader-translate/prop-shader-leads.tsv]

Reads the read-only audit tables and writes one row per matching program:
family, profile, name, payload offset, thread group, binding count, and a
PSV0 binding summary. The console programs are not Blender-loadable; the index
is a lead map from a render family (foliage, glass, livery, ...) to the shipped
program and its resource layout.
"""
from __future__ import annotations

import argparse
import csv
from collections import Counter
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
AUDIT = ROOT / "extract" / "shader-audit"

CLASS = {1: "sampler", 2: "cbv", 3: "srv", 4: "srv", 5: "srv",
         6: "uav", 7: "uav", 8: "uav"}
KIND = {1: "tex1d", 2: "tex2d", 3: "tex1darray", 4: "tex3d", 5: "texcube",
        6: "tex2dms", 7: "tex2darray", 8: "tex2dmsarray", 9: "texcubearray",
        10: "typedbuf", 11: "byteaddr", 12: "structured", 13: "cbuffer",
        14: "sampler", 15: "tbuffer", 16: "rtas"}
# Family tokens. "ped" is unsafe (it is a substring of "_Wrapped").
TOKENS = ("foliage", "glass", "livery", "decal", "vehicle", "emissive",
          "tree", "window", "pbr", "material", "prop", "skin", "hair",
          "cloth", "water", "terrain", "foliage")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--out", default=str(AUDIT.parent / "shader-translate" / "prop-shader-leads.tsv"))
    a = ap.parse_args()

    binds = {}
    with (AUDIT / "bindings.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            binds.setdefault(r["payload_offset"], []).append(r)

    out, counts, famcount = [], Counter(), Counter()
    with (AUDIT / "shaders.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            low = r["name"].lower()
            fam = sorted({t for t in TOKENS if t in low})
            if not fam:
                continue
            bl = binds.get(r["payload_offset"], [])
            summary = ";".join(
                f"{CLASS.get(int(b['type']), 'type' + b['type'])}:"
                f"{KIND.get(int(b['kind']), 'kind' + b['kind'])}"
                f":s{b['space']}:r{b['low']}" + ("" if b["low"] == b["high"] else f"-{b['high']}")
                for b in bl)
            out.append({
                "families": ",".join(fam),
                "profile": r["profile"],
                "name": r["name"],
                "payload_offset": r["payload_offset"],
                "thread_group": r["thread_group"],
                "bindings": len(bl),
                "binding_summary": summary,
            })
            counts[r["profile"].split("_")[0]] += 1
            famcount.update(fam)

    out.sort(key=lambda x: (x["families"], x["profile"], x["name"]))
    dest = Path(a.out)
    dest.parent.mkdir(parents=True, exist_ok=True)
    with dest.open("w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=list(out[0]), delimiter="\t")
        w.writeheader()
        w.writerows(out)
    print(f"{len(out)} programs -> {dest}")
    print("by stage:", dict(counts))
    print("by family:", famcount.most_common())


if __name__ == "__main__":
    main()
