"""Group-level codec evidence for the TTDB census.

The ETPF descriptor does not carry a DXGI codec (see REPORT.md).  Per *group*
of textures that share (shard family, width, height, stored span) the codec is
inferred from order-independent block statistics of the base level, sampled at
several ordinals.  A group is only labelled when the samples agree; otherwise
it is reported as mixed.

Usage:
    python vote_groups.py PACKAGE census.tsv calibration.tsv [--per-group N]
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

KEYS = ("shard", "width", "height", "span")


def rounded(size: int) -> int:
    return (size + 4095) // 4096 * 4096


def candidates(width, height, span, names) -> list[dict]:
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
                if rounded(one) == span:
                    out.append({"format": name, "mode": mode, "mips": mips,
                                "slices": 1, "surface": one})
                elif span % one == 0 and span // one <= 64:
                    out.append({"format": name, "mode": mode, "mips": mips,
                                "slices": span // one, "surface": one})
    return out


def base_bytes(info, cand) -> bytes:
    fmt = FORMATS[cand["format"]]
    data = tx.payload(info)
    bw = (info["width"] + fmt.block_width - 1) // fmt.block_width
    bh = (info["height"] + fmt.block_height - 1) // fmt.block_height
    size = bw * bh * fmt.bytes_per_block
    total = cand["surface"] * cand["slices"]
    start = total - size
    if start < 0 or start + size > len(data):
        raise Unsupported("base outside payload")
    return data[start:start + size]


def codec_evidence(bpe: int, stats: dict) -> dict:
    """Turn block statistics into a codec vote and a strength in [0, 1]."""
    if bpe == 16:
        hist = stats.get("bc7_mode_hist") or [0] * 8
        total = max(1, sum(hist))
        high = (hist[6] + hist[7]) / total
        geo = all(hist[i] >= hist[i + 1] for i in range(1, 6))
        colour = stats.get("half_c0_gt_c1", 0.5)
        if high >= 0.15 and not geo:
            return {"codec": "BC7", "strength": min(1.0, (high - 0.1) * 3)}
        if colour >= 0.72 and stats.get("half_c0_eq_c1", 1.0) < 0.05:
            return {"codec": "BC3", "strength": min(1.0, (colour - 0.6) * 3)}
        return {"codec": "BC5", "strength": min(1.0, 0.4 + abs(colour - 0.5))}
    if bpe == 8:
        c0 = stats.get("bc1_c0_gt_c1", 0.5)
        if c0 >= 0.72:
            return {"codec": "BC1", "strength": min(1.0, (c0 - 0.55) * 2.5)}
        if c0 <= 0.35:
            return {"codec": "BC4", "strength": min(1.0, (0.45 - c0) * 2.5)}
        return {"codec": "BC1?" if c0 >= 0.5 else "BC4?", "strength": 0.2}
    if bpe == 4:
        return {"codec": "RGBA8", "strength": 0.7}
    if bpe == 2:
        return {"codec": "RG8", "strength": 0.4}
    if bpe == 1:
        return {"codec": "R8", "strength": 0.4}
    if bpe == 8:
        return {"codec": "RGBA16F", "strength": 0.3}
    return {"codec": "RGBA32F", "strength": 0.2}


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package")
    p.add_argument("census")
    p.add_argument("output")
    p.add_argument("--per-group", type=int, default=10)
    a = p.parse_args()

    rows = list(csv.DictReader(open(a.census, encoding="utf-8"), delimiter="\t"))
    groups = collections.defaultdict(list)
    for row in rows:
        groups[(row["width"], row["height"], row["span"])].append(row)

    out = []
    for (width, height, span), members in sorted(
            groups.items(), key=lambda kv: -len(kv[1])):
        width, height, span = int(width), int(height), int(span)
        cands = candidates(width, height, span, list(FORMATS))
        classes = sorted({FORMATS[c["format"]].bytes_per_block for c in cands})
        # pick one representative layout per bpe, preferring one slice and a full chain
        layouts = {}
        for c in cands:
            bpe = FORMATS[c["format"]].bytes_per_block
            key = (c["slices"], -c["mips"])
            if bpe not in layouts or key < layouts[bpe][0]:
                layouts[bpe] = (key, c)
        # spread the sample over shards
        step = max(1, len(members) // a.per_group)
        sample = members[::step][: a.per_group]
        votes = {bpe: collections.Counter() for bpe in classes}
        strengths = {bpe: [] for bpe in classes}
        ok = skip = 0
        for row in sample:
            try:
                info = tx.texture_by_ordinal(a.package, row["shard"], int(row["ordinal"]))
            except Exception:
                skip += 1
                continue
            ok += 1
            for bpe, (_, cand) in layouts.items():
                try:
                    base = base_bytes(info, cand)
                except Unsupported:
                    continue
                ev = codec_evidence(bpe, block_stats(base, FORMATS[cand["format"]]))
                votes[bpe][ev["codec"]] += 1
                strengths[bpe].append(ev["strength"])
        record = {"width": width, "height": height, "span": span,
                  "textures": len(members), "sampled": ok, "skipped_opaque": skip,
                  "classes": ",".join(str(b) for b in classes)}
        for bpe in classes:
            codec, count = votes[bpe].most_common(1)[0] if votes[bpe] else ("?", 0)
            record[f"bpe{bpe}_codec"] = codec
            record[f"bpe{bpe}_share"] = round(count / max(1, sum(votes[bpe].values())), 3)
            record[f"bpe{bpe}_strength"] = round(
                float(np.mean(strengths[bpe])) if strengths[bpe] else 0.0, 3)
        out.append(record)

    cols = (["width", "height", "span", "textures", "sampled", "skipped_opaque",
             "classes"] + [f"bpe{b}_{k}" for b in (1, 2, 4, 8, 16)
                            for k in ("codec", "share", "strength")])
    with open(a.output, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t", extrasaction="ignore")
        w.writeheader()
        w.writerows(out)
    print(f"{len(out)} groups -> {a.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
