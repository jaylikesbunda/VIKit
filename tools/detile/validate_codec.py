"""Validate the per-texture codec labels against decode-based evidence.

For a sample of classified textures, decode the base and first mip with the
chosen codec and with the other codecs that share its byte class.  The codec
with the lowest ``mip_similarity + 0.25*boundary_mae`` is the independent
winner.  This does not use the classifier's block-statistic rules.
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

from formats import FORMATS, boundary_mae, decode_linear, mip_similarity  # noqa: E402
from gfx10 import surface  # noqa: E402
import texture as tx  # noqa: E402

ALTERNATIVES = {
    8: ("BC1", "BC4"),
    16: ("BC3", "BC5", "BC7"),
}


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package")
    p.add_argument("census")
    p.add_argument("classify")
    p.add_argument("output")
    p.add_argument("--per-codec", type=int, default=12)
    a = p.parse_args()
    census = {(r["shard"], r["ordinal"]): r
              for r in csv.DictReader(open(a.census, encoding="utf-8"), delimiter="\t")}
    rows = [r for r in csv.DictReader(open(a.classify, encoding="utf-8"), delimiter="\t")
            if r["status"] == "ok"]
    by_codec = collections.defaultdict(list)
    for r in rows:
        by_codec[r["codec"]].append(r)
    out = []
    for codec, members in sorted(by_codec.items()):
        members.sort(key=lambda r: -float(r["strength"]))
        step = max(1, len(members) // a.per_codec)
        for r in members[::step][:a.per_codec]:
            shard, ordinal = r["key"].rsplit("#", 1)
            row = census.get((shard, ordinal))
            if row is None:
                continue
            try:
                info = tx.texture_by_ordinal(a.package, shard, int(ordinal))
            except Exception as exc:
                out.append({"key": r["key"], "chosen": codec, "status": "skipped",
                            "reason": str(exc)[:80]})
                continue
            bpe = int(float(r["bpe"]))
            mode, mips = r["mode"], int(float(r["mips"]))
            slices = int(float(r["slices"]))
            data = tx.payload(info)
            scores = {}
            for name in ALTERNATIVES.get(bpe, (codec,)):
                fmt = FORMATS[name]
                try:
                    s = surface(info["width"], info["height"], fmt.block_width,
                                fmt.block_height, fmt.bytes_per_block, mode, mips, slices)
                    base = decode_linear(fmt, s.decode_mip(data, 0), s.mips[0].width * 4,
                                         s.mips[0].height * 4)
                    if len(s.mips) > 1:
                        small = decode_linear(fmt, s.decode_mip(data, 1),
                                              s.mips[1].width * 4, s.mips[1].height * 4)
                        sim = mip_similarity(small, base)
                    else:
                        sim = float("nan")
                    bnd = boundary_mae(base, 4)
                    scores[name] = (sim + 0.25 * bnd) if np.isfinite(sim) else 40 + 0.25 * bnd
                    out.append({"key": r["key"], "chosen": codec, "candidate": name,
                                "mode": mode, "bpe": bpe, "mip_similarity": round(sim, 4)
                                if np.isfinite(sim) else "",
                                "boundary_mae": round(bnd, 4),
                                "score": round(scores[name], 4),
                                "status": "ok"})
                except Exception as exc:
                    out.append({"key": r["key"], "chosen": codec, "candidate": name,
                                "status": "error", "reason": str(exc)[:80]})
            if scores:
                winner = min(scores, key=scores.get)
                for rec in out:
                    if rec["key"] == r["key"] and rec.get("candidate"):
                        rec["winner"] = winner
                        rec["chosen_wins"] = winner == codec
    with open(a.output, "w", encoding="utf-8", newline="") as f:
        cols = ["key", "chosen", "candidate", "winner", "chosen_wins", "mode", "bpe",
                "mip_similarity", "boundary_mae", "score", "status", "reason"]
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t", extrasaction="ignore")
        w.writeheader()
        w.writerows(out)
    ok = [r for r in out if r.get("chosen_wins") not in (None, "")]
    won = sum(1 for r in ok if str(r["chosen_wins"]).lower() == "true")
    print(f"{won}/{len(ok)} samples: chosen codec is the decode-metric winner")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
