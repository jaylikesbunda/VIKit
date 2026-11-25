"""Stratified real-asset sample: 4 KiB vs 64 KiB, 8- vs 16-byte BC blocks.

Decodes a deterministic sample under the descriptor's format and mode, then
re-decodes the same bytes under a negative control:

* 64 KiB rows: ``SW_64K_S`` (the equation this tool used before the fix);
* 4 KiB rows: ``SW_64K_D`` (wrong tile size);
* 8-byte rows: BC4 instead of BC1 (the old block-statistics confusion).

Metrics are the no-reference signals used by ``cli verify``: mean absolute
luma delta across compression-block edges (lower is better) and mip-1 vs
mip-0 downscale similarity (lower is better).  Both mips come from the same
record set, so a wrong layout destroys the cross-mip agreement.

Usage:
    python sample_matrix.py PACKAGE CENSUS CLASSIFY OUTDIR [--per-group N]
"""
from __future__ import annotations

import argparse
import collections
import csv
import json
import os
import random
import statistics
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

from formats import FORMATS, boundary_mae, decode_linear, mip_similarity  # noqa: E402
from gfx10 import surface  # noqa: E402
import texture as tx  # noqa: E402

GROUPS = [
    ("SW_4K_S", "8", ("BC1", "BC4"), "SW_64K_D"),
    ("SW_4K_S", "16", ("BC3", "BC5", "BC7"), "SW_64K_D"),
    ("SW_64K_D", "8", ("BC1", "BC4"), "SW_64K_S"),
    ("SW_64K_D", "16", ("BC3", "BC5", "BC7"), "SW_64K_S"),
]


def metrics(info, fmt_name, mode, mips):
    fmt = FORMATS[fmt_name]
    data = tx.payload(info)
    s = surface(info["width"], info["height"], fmt.block_width, fmt.block_height,
                fmt.bytes_per_block, mode, mips)
    if s.size > len(data):
        # The negative control can need a larger surface than the payload;
        # zero-pad it so the wrong-layout decode still produces a metric.
        data = data.ljust(s.size, b"\0")
    m0 = decode_linear(fmt, s.decode_mip(data, 0),
                       s.mips[0].width * fmt.block_width,
                       s.mips[0].height * fmt.block_height)
    out = {"edge": round(boundary_mae(m0, 4), 4)}
    if len(s.mips) > 1:
        m1 = decode_linear(fmt, s.decode_mip(data, 1),
                           s.mips[1].width * fmt.block_width,
                           s.mips[1].height * fmt.block_height)
        out["mip"] = round(mip_similarity(m1, m0), 4)
    else:
        out["mip"] = None
    return out


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package")
    p.add_argument("census")
    p.add_argument("classify")
    p.add_argument("outdir")
    p.add_argument("--per-group", type=int, default=12)
    p.add_argument("--seed", type=int, default=11)
    a = p.parse_args()
    os.makedirs(a.outdir, exist_ok=True)
    rows = list(csv.DictReader(open(a.census, encoding="utf-8"), delimiter="\t"))
    rows = [r for r in rows if r.get("status") == "ok"]
    rng = random.Random(a.seed)
    out = []
    summary = {}
    for mode, bpe, formats, wrong in GROUPS:
        pool = [r for r in rows if r["mode"] == mode
                and r["byte_class"] == bpe and r["format"] in formats]
        rng.shuffle(pool)
        chosen = pool[:a.per_group]
        edges_r, edges_w, mips_r, mips_w = [], [], [], []
        wins = 0
        for r in chosen:
            try:
                info = tx.texture_from_entries(
                    a.package, r["shard"], int(r["first_entry"]),
                    int(r["end_entry"]), int(r["width"]), int(r["height"]),
                    [r["desc0"], r["desc1"], r["desc2"], r["desc3"]])
                mips = int(r["layout_mips"])
                right = metrics(info, r["format"], mode, mips)
                wrongs = metrics(info, r["format"], wrong, mips)
            except Exception as exc:
                out.append({"mode": mode, "bpe": bpe, "format": r["format"],
                            "key": f'{r["shard"]}#{r["ordinal"]}',
                            "error": str(exc)[:120]})
                continue
            row = {"mode": mode, "bpe": bpe, "format": r["format"],
                   "key": f'{r["shard"]}#{r["ordinal"]}',
                   "width": r["width"], "height": r["height"],
                   "control_mode": wrong,
                   "right_edge": right["edge"], "wrong_edge": wrongs["edge"],
                   "right_mip": right["mip"], "wrong_mip": wrongs["mip"]}
            if right["edge"] == right["edge"] and wrongs["edge"] == wrongs["edge"]:
                wins += right["edge"] < wrongs["edge"]
            if right["edge"] == right["edge"]:
                edges_r.append(right["edge"])
            if wrongs["edge"] == wrongs["edge"]:
                edges_w.append(wrongs["edge"])
            if right["mip"] is not None:
                mips_r.append(right["mip"])
            if wrongs["mip"] is not None:
                mips_w.append(wrongs["mip"])
            out.append(row)
        summary[f"{mode}/{bpe}"] = {
            "formats": list(formats), "control": wrong,
            "tested": len(chosen),
            "right_edge_median": statistics.median(edges_r) if edges_r else None,
            "wrong_edge_median": statistics.median(edges_w) if edges_w else None,
            "edge_wins": wins,
            "right_mip_median": statistics.median(mips_r) if mips_r else None,
            "wrong_mip_median": statistics.median(mips_w) if mips_w else None,
        }
    with open(os.path.join(a.outdir, "samples.tsv"), "w", encoding="utf-8",
              newline="") as f:
        cols = ["mode", "bpe", "format", "key", "width", "height",
                "control_mode", "right_edge", "wrong_edge", "right_mip",
                "wrong_mip", "error"]
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t",
                           extrasaction="ignore")
        w.writeheader()
        w.writerows(out)
    with open(os.path.join(a.outdir, "samples-summary.json"), "w",
              encoding="utf-8") as f:
        json.dump(summary, f, indent=2)
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
