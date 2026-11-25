"""Diff two detile census files row by row.

Used to report what the descriptor-driven census changed relative to the
block-statistics census without rewriting either input.  Row identity is
``(shard, ordinal)``.

Usage:
    python census_diff.py OLD.tsv NEW.tsv OUTDIR
"""
from __future__ import annotations

import argparse
import collections
import csv
import json
import os

from formats import (DECODABLE, DXGI_NAME, descriptor_dxgi, descriptor_flag,
                     format_for_dxgi)


def read(path: str) -> dict[tuple[str, str], dict]:
    rows = {}
    with open(path, encoding="utf-8") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            rows[(row["shard"], row["ordinal"])] = row
    return rows


def write_tsv(path: str, header: list[str], rows: list[list]) -> None:
    with open(path, "w", encoding="utf-8", newline="") as f:
        w = csv.writer(f, delimiter="\t")
        w.writerow(header)
        w.writerows(rows)


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("old")
    p.add_argument("new")
    p.add_argument("outdir")
    a = p.parse_args()
    os.makedirs(a.outdir, exist_ok=True)
    old = read(a.old)
    new = read(a.new)
    common = sorted(set(old) & set(new))
    missing = len(set(old) ^ set(new))

    status = collections.Counter()
    fmt = collections.Counter()
    block = collections.Counter()
    mode = collections.Counter()
    samples = []
    changed_rows = 0
    for k in common:
        o, n = old[k], new[k]
        status[(o.get("status", ""), n.get("status", ""))] += 1
        fmt[(o.get("format", ""), n.get("format", ""))] += 1
        mode[(o.get("mode", ""), n.get("mode", ""))] += 1
        ob, nb = o.get("byte_class", ""), n.get("byte_class", "")
        block[(ob, nb)] += 1
        if (o.get("status") != n.get("status") or o.get("format") != n.get("format")
                or o.get("byte_class") != n.get("byte_class")
                or o.get("mode") != n.get("mode")):
            changed_rows += 1
            if len(samples) < 40 and n.get("format") != o.get("format"):
                samples.append([k[0], k[1], o.get("format"), n.get("format"),
                                o.get("byte_class"), n.get("byte_class"),
                                o.get("status"), n.get("status"),
                                n.get("desc1", "")])

    # Descriptor-mask audit on the new census.
    mask = collections.Counter()
    flag_rows = 0
    flag_resolved = 0
    for row in new.values():
        d1 = int(row["desc1"], 16)
        wide = (d1 >> 3) & 0xFF
        narrow = descriptor_dxgi(d1)
        mask[(wide, narrow)] += 1
        if descriptor_flag(d1):
            flag_rows += 1
            if narrow in DXGI_NAME:
                flag_resolved += 1

    summary = {
        "old_rows": len(old),
        "new_rows": len(new),
        "common_rows": len(common),
        "row_set_difference": missing,
        "rows_changed": changed_rows,
        "status_changes": [
            {"old": o, "new": n, "count": c}
            for (o, n), c in status.most_common() if o != n],
        "status_totals_old": dict(collections.Counter(
            r.get("status", "") for r in old.values()).most_common()),
        "status_totals_new": dict(collections.Counter(
            r.get("status", "") for r in new.values()).most_common()),
        "format_changes": [
            {"old": o, "new": n, "count": c}
            for (o, n), c in fmt.most_common() if o != n],
        "block_size_changes": [
            {"old": o, "new": n, "count": c}
            for (o, n), c in block.most_common() if o != n],
        "mode_changes": [
            {"old": o, "new": n, "count": c}
            for (o, n), c in mode.most_common() if o != n],
        "format_totals_new": dict(collections.Counter(
            r.get("format", "") for r in new.values()).most_common()),
        "mask": {
            "rows": len(new),
            "distinct_0xff_values": len({w for w, _ in mask}),
            "distinct_0x7f_values": len({n for _, n in mask}),
            "bit10_flag_rows": flag_rows,
            "bit10_flag_rows_resolving_under_0x7f": flag_resolved,
            "wide_values_not_a_known_dxgi_code": sorted(
                {w for w, n in mask if w not in DXGI_NAME}),
            "narrow_values_not_a_known_dxgi_code": sorted(
                {n for _, n in mask if n not in DXGI_NAME}),
            "example": [{"mask_0xff": w, "mask_0x7f": n, "count": c}
                        for (w, n), c in mask.most_common()
                        if (w >> 7)][:10],
        },
        "decodable_codecs": sorted(DECODABLE),
    }

    with open(os.path.join(a.outdir, "diff-summary.json"), "w",
              encoding="utf-8") as f:
        json.dump(summary, f, indent=2)
    write_tsv(os.path.join(a.outdir, "status-changes.tsv"),
              ["old_status", "new_status", "count"],
              [[o, n, c] for (o, n), c in status.most_common() if o != n])
    write_tsv(os.path.join(a.outdir, "format-changes.tsv"),
              ["old_format", "new_format", "count"],
              [[o, n, c] for (o, n), c in fmt.most_common() if o != n])
    write_tsv(os.path.join(a.outdir, "block-size-changes.tsv"),
              ["old_byte_class", "new_byte_class", "count"],
              [[o, n, c] for (o, n), c in block.most_common() if o != n])
    write_tsv(os.path.join(a.outdir, "mode-changes.tsv"),
              ["old_mode", "new_mode", "count"],
              [[o, n, c] for (o, n), c in mode.most_common() if o != n])
    write_tsv(os.path.join(a.outdir, "format-change-samples.tsv"),
              ["shard", "ordinal", "old_format", "new_format", "old_byte_class",
               "new_byte_class", "old_status", "new_status", "desc1"], samples)
    print(json.dumps(summary, indent=2))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
