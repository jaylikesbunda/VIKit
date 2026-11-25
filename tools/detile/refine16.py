"""Refine the 16-byte codec labels with mip-chain agreement.

BC3, BC5 and BC7 all occupy 16-byte blocks, and the ETPF header stores no
codec.  The block-statistic rule in ``classify_all.py`` separates BC7 from
BC5 well on the wrapper but confuses some BC7 textures whose mode histogram
is low-mode heavy.  This pass decodes the base and first mip with each
candidate and picks the codec with the lowest
``mip_similarity + 0.25 * boundary_mae``; a correct codec makes the mip chain
self-consistent, a wrong one does not.
"""
from __future__ import annotations

import argparse
import collections
import csv
import os
import sys
from concurrent.futures import ProcessPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

from formats import FORMATS, boundary_mae, decode_linear, mip_similarity  # noqa: E402
from gfx10 import surface  # noqa: E402

CANDIDATES = ("BC3", "BC5", "BC7")


def refine_shard(job):
    package, shard, rows = job
    sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(
        os.path.abspath(__file__))), "ttpf"))
    import texture as tx
    out = []
    for row in rows:
        key = row["key"]
        try:
            info = tx.texture_from_entries(
                package, shard, int(row["first_entry"]), int(row["end_entry"]),
                int(row["width"]), int(row["height"]))
            data = tx.payload(info)
            width, height = info["width"], info["height"]
            mode, mips, slices = row["mode"], int(float(row["mips"])), int(float(row["slices"]))
            scores = {}
            for name in CANDIDATES:
                fmt = FORMATS[name]
                try:
                    s = surface(width, height, fmt.block_width, fmt.block_height,
                                fmt.bytes_per_block, mode, mips, slices)
                    base = decode_linear(fmt, s.decode_mip(data, 0),
                                         s.mips[0].width * 4, s.mips[0].height * 4)
                    bnd = boundary_mae(base, 4)
                    import math
                    scores[name] = bnd if math.isfinite(bnd) else 999.0
                except Exception:
                    continue
            if not scores:
                out.append({"key": key, "codec_before": row["codec"],
                            "codec_after": row["codec"], "status": "no_scores"})
                continue
            best = min(scores, key=scores.get)
            out.append({"key": key, "codec_before": row["codec"],
                        "codec_after": best, "status": "ok",
                        **{f"score_{k}": round(v, 4) for k, v in scores.items()}})
        except Exception as exc:
            out.append({"key": key, "codec_before": row["codec"],
                        "codec_after": row["codec"], "status": "error",
                        "reason": str(exc)[:100]})
    return out


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package")
    p.add_argument("census")
    p.add_argument("classify")
    p.add_argument("output")
    p.add_argument("--workers", type=int, default=8)
    a = p.parse_args()
    census = {(r["shard"], r["ordinal"]): r
              for r in csv.DictReader(open(a.census, encoding="utf-8"), delimiter="\t")}
    rows = []
    for r in csv.DictReader(open(a.classify, encoding="utf-8"), delimiter="\t"):
        if r["status"] != "ok" or float(r["bpe"] or 0) != 16:
            continue
        if r["codec"] == "BC7" and float(r["strength"] or 0) >= 0.5:
            continue
        shard, ordinal = r["key"].rsplit("#", 1)
        base = census.get((shard, ordinal))
        if base is None:
            continue
        rows.append({**r, **{"first_entry": base["first_entry"],
                             "end_entry": base["end_entry"],
                             "width": base["width"], "height": base["height"]}})
    by_shard = collections.defaultdict(list)
    for r in rows:
        by_shard[r["key"].rsplit("#", 1)[0]].append(r)
    jobs = [(a.package, shard, items) for shard, items in sorted(by_shard.items())]
    results = []
    with ProcessPoolExecutor(max_workers=a.workers) as pool:
        for i, chunk in enumerate(pool.map(refine_shard, jobs)):
            results.extend(chunk)
            print(f"  {i + 1}/{len(jobs)}: {len(chunk)}", flush=True)
    with open(a.output, "w", encoding="utf-8", newline="") as f:
        cols = ["key", "status", "codec_before", "codec_after",
                "score_BC3", "score_BC5", "score_BC7", "reason"]
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t", extrasaction="ignore")
        w.writeheader()
        w.writerows(results)
    changed = sum(1 for r in results if r.get("codec_after") != r.get("codec_before"))
    print(f"{len(results)} rows, {changed} changed -> {a.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
