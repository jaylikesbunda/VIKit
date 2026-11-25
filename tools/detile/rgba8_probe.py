"""Test the unresolved 4-byte (RGBA8/BGRA8) layouts.

For each sampled uncompressed 4-byte texture, decode mip 0 under the four
AddrLib standard patterns and a row-major control, then score horizontal
smoothness (lower is smoother) and mip-1 agreement.  The row stays
``unresolved_layout`` unless one candidate beats the row-major control on a
clear majority *and* the mip agreement agrees.

Usage:
    python rgba8_probe.py PACKAGE CENSUS OUTDIR [--samples N]
"""
from __future__ import annotations

import argparse
import csv
import json
import os
import random
import statistics
import sys

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

from formats import FORMATS, decode_linear, mip_similarity, smoothness  # noqa: E402
from gfx10 import Unsupported, surface  # noqa: E402
import texture as tx  # noqa: E402

MODES = ("SW_4K_S", "SW_4K_D", "SW_64K_S", "SW_64K_D")


def linear_base(fmt, data: bytes, width: int, height: int) -> bytes:
    size = width * height * fmt.bytes_per_block
    return data[len(data) - size:]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package")
    p.add_argument("census")
    p.add_argument("outdir")
    p.add_argument("--samples", type=int, default=64)
    p.add_argument("--seed", type=int, default=5)
    a = p.parse_args()
    os.makedirs(a.outdir, exist_ok=True)
    rows = [r for r in csv.DictReader(open(a.census, encoding="utf-8"),
                                      delimiter="\t")
            if r.get("format") in ("RGBA8", "BGRA8")
            and r.get("status") == "unresolved_layout"]
    random.Random(a.seed).shuffle(rows)
    rows = rows[:a.samples]
    out = []
    better = {m: 0 for m in MODES}
    for r in rows:
        fmt = FORMATS[r["format"]]
        w, h = int(r["width"]), int(r["height"])
        try:
            info = tx.texture_from_entries(
                a.package, r["shard"], int(r["first_entry"]),
                int(r["end_entry"]), w, h)
            data = tx.payload(info)
        except Exception as exc:
            out.append({"key": f'{r["shard"]}#{r["ordinal"]}',
                        "error": str(exc)[:120]})
            continue
        row = {"key": f'{r["shard"]}#{r["ordinal"]}', "format": r["format"],
               "mode": r["mode"], "w": w, "h": h, "desc1": r["desc1"]}
        base = linear_base(fmt, data, w, h)
        row["LINEAR"] = round(smoothness(
            decode_linear(fmt, base, w, h)), 4)
        for mode in MODES:
            try:
                s = surface(w, h, fmt.block_width, fmt.block_height,
                            fmt.bytes_per_block, mode, int(r["layout_mips"]))
                padded = data.ljust(s.size, b"\0")
                img = decode_linear(fmt, s.decode_mip(padded, 0), w, h)
                row[mode] = round(smoothness(img), 4)
                if len(s.mips) > 1:
                    m1 = decode_linear(fmt, s.decode_mip(padded, 1),
                                       s.mips[1].width * fmt.block_width,
                                       s.mips[1].height * fmt.block_height)
                    row[mode + "_mip"] = round(mip_similarity(m1, img), 4)
            except (Unsupported, IndexError) as exc:
                row[mode] = "err: " + str(exc)[:60]
        for mode in MODES:
            v = row.get(mode)
            if isinstance(v, (int, float)) and v < row["LINEAR"]:
                better[mode] += 1
        out.append(row)
    tested = [r for r in out if "error" not in r]
    summary = {"candidates": len(rows), "tested": len(tested),
               "smoother_than_linear": better,
               "median": {
                   name: statistics.median(
                       [r[name] for r in tested
                        if isinstance(r.get(name), (int, float))])
                   for name in ("LINEAR",) + MODES
                   if any(isinstance(r.get(name), (int, float)) for r in tested)
               }}
    with open(os.path.join(a.outdir, "rgba8-probe.json"), "w",
              encoding="utf-8") as f:
        json.dump({"summary": summary, "rows": out}, f, indent=2)
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
