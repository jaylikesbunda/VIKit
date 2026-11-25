"""Emit the XDAT-fingerprint graphics pipeline table.

There is no shipped PS\\x00\\x09 cache in the scanned archives (see
extract/shader-translate/pso-cache.md).  The shipped evidence that pairs a
vertex and a pixel program is the 128-bit XDAT fingerprint in each container:
containers that share a fingerprint are the same effect/pipeline variant.
This tool groups programs.tsv by fingerprint and emits every VS+PS pair.

    python graphics_pipelines.py <programs.tsv> <out.tsv>
"""
from __future__ import annotations

import csv
import sys
from collections import defaultdict
from pathlib import Path


def main():
    src, out = Path(sys.argv[1]), Path(sys.argv[2])
    binds = {}
    if len(sys.argv) > 3:
        import csv as _csv
        with Path(sys.argv[3]).open(encoding="utf-8", newline="") as f:
            for r in _csv.DictReader(f, delimiter="\t"):
                binds.setdefault(r["payload_offset"], []).append(r)
    rows = list(csv.DictReader(src.open(encoding="utf-8", newline=""), delimiter="\t"))
    groups = defaultdict(list)
    for r in rows:
        groups[r["xdat_fingerprint"]].append(r)

    def bind_summary(offsets):
        outv = []
        for off in offsets.split(","):
            for b in binds.get(off, []):
                t = int(b["type"])
                kind = "b" if t == 2 else "t" if t in (3, 4, 5) else "u" if t in (6, 7, 8) else "s"
                outv.append(f"{kind}{b['low']}s{b['space']}")
        return " ".join(outv)
    out.parent.mkdir(parents=True, exist_ok=True)
    n = 0
    with out.open("w", encoding="utf-8", newline="") as f:
        w = csv.writer(f, delimiter="\t")
        w.writerow(("xdat_fingerprint", "vs_offsets", "ps_offsets", "gs_offsets",
                    "ms_offsets", "vs_name", "ps_name", "stage_shape", "root_signature",
                    "psv0_bindings"))
        for fp, g in sorted(groups.items()):
            stages = defaultdict(list)
            for r in g:
                stages[r["profile"].split("_", 1)[0]].append(r)
            if not (stages.get("vs") and stages.get("ps")):
                continue
            vs = stages["vs"][0]
            ps = stages["ps"][0]
            vs_offsets = ",".join(r["payload_offset"] for r in stages["vs"])
            ps_offsets = ",".join(r["payload_offset"] for r in stages["ps"])
            w.writerow((
                fp, vs_offsets, ps_offsets,
                ",".join(r["payload_offset"] for r in stages.get("gs", [])),
                ",".join(r["payload_offset"] for r in stages.get("ms", [])),
                vs["name"], ps["name"],
                "+".join(sorted(stages)),
                "unknown (community 0x41/0x42/0x43 records not present)",
                bind_summary(vs_offsets + "," + ps_offsets),
            ))
            n += 1
    print(f"{n} VS+PS fingerprint groups -> {out}")


if __name__ == "__main__":
    main()
