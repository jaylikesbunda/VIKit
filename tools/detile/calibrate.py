"""Stratified sampling: byte class, codec and swizzle evidence for TTDB textures.

Reads the census TSV, samples textures from each (width, height, span) group,
resolves the records through ``ttpftool`` (the same parser ``ttpf package``
uses), and writes one row per texture with the order-independent block
statistics used to identify the codec.

This is the calibration/evidence step for the census; it does not write to the
package and does not decode alternate-codec pages.
"""
from __future__ import annotations

import argparse
import collections
import csv
import math
import os
import sys

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

import numpy as np  # noqa: E402

from formats import FORMATS, block_stats  # noqa: E402
from gfx10 import Unsupported, predicted_size  # noqa: E402
import texture as tx  # noqa: E402


def _rounded(size: int) -> int:
    return (size + 4095) // 4096 * 4096


def span_candidates(width: int, height: int, span: int, names) -> list[dict]:
    out = []
    mx = tx.max_mips(width, height)
    for name in names:
        fmt = FORMATS[name]
        for mode in ("SW_4K_S", "SW_64K_S"):
            for mips in range(1, mx + 1):
                try:
                    one = predicted_size(width, height, fmt.block_width,
                                         fmt.block_height, fmt.bytes_per_block,
                                         mode, mips)
                except Unsupported:
                    continue
                if one <= 0:
                    continue
                # exact, or an array of the same slice size, or a page-rounded tail
                if _rounded(one) == span:
                    out.append({"format": name, "mode": mode, "mips": mips,
                                "slices": 1, "surface": one})
                elif span % one == 0 and span // one <= 64:
                    out.append({"format": name, "mode": mode, "mips": mips,
                                "slices": span // one, "surface": one})
                elif _rounded(one * 2) == span:
                    out.append({"format": name, "mode": mode, "mips": mips,
                                "slices": 2, "surface": one})
    return out


def base_bytes(info: dict, cand: dict) -> bytes:
    fmt = FORMATS[cand["format"]]
    data = tx.payload(info)
    bw = (info["width"] + fmt.block_width - 1) // fmt.block_width
    bh = (info["height"] + fmt.block_height - 1) // fmt.block_height
    size = bw * bh * fmt.bytes_per_block
    total = cand["surface"] * cand["slices"]
    start = total - size
    if start < 0 or start + size > len(data):
        raise Unsupported("base window outside payload")
    return data[start:start + size]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package")
    p.add_argument("census_tsv")
    p.add_argument("output_tsv")
    p.add_argument("--per-group", type=int, default=8)
    p.add_argument("--groups", type=int, default=40)
    a = p.parse_args()

    rows = list(csv.DictReader(open(a.census_tsv, encoding="utf-8"), delimiter="\t"))
    groups = collections.defaultdict(list)
    for row in rows:
        groups[(row["shard"], row["width"], row["height"], row["span"])].append(row)
    # Biggest groups first, then a deterministic sample from each.
    picked = []
    for key in sorted(groups, key=lambda k: -len(groups[k]))[: a.groups]:
        members = groups[key]
        step = max(1, len(members) // a.per_group)
        picked.extend(members[::step][: a.per_group])

    by_shard = collections.defaultdict(list)
    for row in picked:
        by_shard[row["shard"]].append(row)

    out_rows = []
    for shard, wanted in sorted(by_shard.items()):
        ordinals = {int(r["ordinal"]) for r in wanted}
        by_ordinal = {int(r["ordinal"]): r for r in wanted}
        with tx.TTPF(os.path.join(a.package, shard.replace("/", os.sep))) as table:
            from ttpftool.logical import LogicalIndex
            from ttpftool.texture_index import iter_textures
            logical = LogicalIndex(table)
            for tex in iter_textures(table, logical):
                if tex.ordinal not in ordinals:
                    continue
                row = by_ordinal[tex.ordinal]
                span = int(row["span"])
                width, height = tex.width, tex.height
                try:
                    info = tx.texture_by_ordinal(a.package, shard, tex.ordinal)
                except Exception as exc:
                    out_rows.append({"shard": shard, "ordinal": tex.ordinal,
                                     "width": width, "height": height, "span": span,
                                     "status": f"skipped:{type(exc).__name__}",
                                     "reason": str(exc)[:120]})
                    continue
                cands = span_candidates(width, height, span, list(FORMATS))
                classes = sorted({FORMATS[c["format"]].bytes_per_block for c in cands
                                  if c["slices"] <= 2})
                best = {}
                for c in cands:
                    bpe = FORMATS[c["format"]].bytes_per_block
                    if bpe not in classes:
                        continue
                    try:
                        base = base_bytes(info, c)
                    except Unsupported:
                        continue
                    stats = block_stats(base, FORMATS[c["format"]])
                    key = (c["mode"], bpe)
                    # prefer the longest chain / one slice for statistics
                    score = (c["slices"], -c["mips"])
                    if key not in best or score < best[key][0]:
                        best[key] = (score, c, stats)
                for (mode, bpe), (_, c, stats) in sorted(best.items()):
                    out_rows.append({
                        "shard": shard, "ordinal": tex.ordinal,
                        "width": width, "height": height, "span": span,
                        "status": "ok", "mode": mode, "bpe": bpe,
                        "format_guess": c["format"], "mips": c["mips"],
                        "slices": c["slices"],
                        "bc7_mode0": stats.get("bc7_mode0", ""),
                        "bc1_c0_gt_c1": stats.get("bc1_c0_gt_c1", ""),
                        "bc1_mode_hist": stats.get("bc7_mode_hist", ""),
                    })

    cols = ["shard", "ordinal", "width", "height", "span", "status", "mode", "bpe",
            "format_guess", "mips", "slices", "bc7_mode0", "bc1_c0_gt_c1",
            "bc7_mode_hist", "reason"]
    with open(a.output_tsv, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t", extrasaction="ignore")
        w.writeheader()
        w.writerows(out_rows)
    print(f"{len(out_rows)} rows -> {a.output_tsv}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
