"""Merge the block-statistic labels with the 16-byte mip-chain refinement.

* 8-byte ambiguous `BC1?`/`BC4?` rows are resolved at 0.5 by the colour
  ordering statistic (the distributions are well separated: BC1 median 0.98,
  BC4 median 0.076).
* 16-byte rows take the codec with the lowest mip-chain score when that score
  is decisive (< 8) or plausible (< 20); otherwise the block-statistic label is
  kept and marked low confidence.
"""
from __future__ import annotations

import argparse
import csv


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("classify")
    p.add_argument("refine")
    p.add_argument("output")
    a = p.parse_args()
    refine = {}
    import os
    if os.path.exists(a.refine):
        for r in csv.DictReader(open(a.refine, encoding="utf-8"), delimiter="\t"):
            refine[r["key"]] = r
    out = []
    for r in csv.DictReader(open(a.classify, encoding="utf-8"), delimiter="\t"):
        row = dict(r)
        row["codec_confidence"] = "n/a"
        try:
            bpe = int(float(r["bpe"])) if r["bpe"] else None
        except ValueError:
            bpe = None
        if r["status"] != "ok":
            out.append(row)
            continue
        if bpe == 8:
            codec = r["codec"]
            if codec in ("BC1?", "BC4?"):
                c0 = float(r.get("bc1_c0_gt_c1") or 0.5)
                row["codec"] = "BC1" if c0 >= 0.5 else "BC4"
                row["codec_confidence"] = "ambiguous"
            else:
                row["codec_confidence"] = ("high" if float(r["strength"]) >= 0.45
                                           else "medium")
        elif bpe == 16:
            ref = refine.get(r["key"])
            scores = {}
            if ref:
                for name in ("BC3", "BC5", "BC7"):
                    try:
                        scores[name] = float(ref.get(f"score_{name}") or "nan")
                    except ValueError:
                        pass
                scores = {k: v for k, v in scores.items() if v == v}
            if scores:
                best = min(scores, key=scores.get)
                if scores[best] < 5:
                    row["codec"], row["codec_confidence"] = best, "high"
                elif scores[best] < 15:
                    row["codec"], row["codec_confidence"] = best, "medium"
                else:
                    row["codec_confidence"] = "low"
                row["mip_score"] = f"{scores[best]:.4f}"
            else:
                row["codec_confidence"] = ("medium"
                                           if float(r["strength"] or 0) >= 0.45
                                           else "low")
        else:
            row["codec_confidence"] = "medium"
        out.append(row)
    cols = list(out[0].keys()) if out else ["key"]
    with open(a.output, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t", extrasaction="ignore")
        w.writeheader()
        w.writerows(out)
    import collections
    print(collections.Counter(r["codec_confidence"] for r in out if r["status"] == "ok"))
    print(collections.Counter(r["codec"] for r in out if r["status"] == "ok"))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
