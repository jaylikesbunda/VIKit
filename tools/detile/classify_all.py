"""Classify every TTDB texture from its ETPF descriptor.

The descriptor's word 1 carries the DXGI format in bits 3-9 (bit 10 is a
separate flag; the 0x80 bit is *not* part of the format).  That field is the
authority for the codec and therefore for the block width.  This tool does not
guess a codec from block statistics any more: it reads the descriptor, checks
that the texture's stored span fits the AddrLib surface of that format, and
classifies the row.

Status values written to ``status``:

* ``ok``                 - descriptor codec verified, layout fits, all records
                           are zlib (the preview path can decode this texture)
* ``opaque``             - the base mip's page uses the alternate codec
                           (BCPack); refused
* ``partial``            - the base mip is zlib but a lower mip is BCPack; the
                           base level is decodable, the lower levels are not
* ``no_layout``          - no AddrLib surface of this format explains the span
* ``unsupported_codec``  - descriptor code is known but the codec is not
                           implemented/verified (BC2, BC6H)
* ``unresolved_layout``  - uncompressed element layout is not verified
                           (R8/RG8/R16/R16F/RGBA16/RGBA16F/R32F/RGBA32F remain
                           unresolved; A8/RGBA8/BGRA8 are verified)
* ``unconfirmed_layout`` - descriptor layout nibble 9-12: the span fits a
                           4 KiB surface, but the field value is not one of
                           the confirmed 0-3 values

In addition, the additive columns ``readable_kind`` / ``readable_pairs`` /
``readable_levels`` / ``readable_base_slices`` record which (slice, level)
pairs lie wholly inside plain zlib records (see ``sparse.py``).  A texture whose
base level is plain but whose lower levels are BCPack is ``partial`` and
``readable_kind=base``; one whose base is BCPack but whose small levels are
plain is ``opaque`` and ``readable_kind=lower``.  ``status`` is unchanged.

Usage:
    python classify_all.py PACKAGE census.tsv output.tsv [--workers N]
"""
from __future__ import annotations

import argparse
import collections
import csv
import math
import os
import sys
import zlib
from concurrent.futures import ProcessPoolExecutor

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

from formats import (VERIFIED, descriptor_dxgi,  # noqa: E402
                     format_for_dxgi)
from gfx10 import Unsupported, predicted_size  # noqa: E402
import sparse  # noqa: E402

# Uncompressed codes whose element/tile layout has no verified sample yet.
# A8/RGBA8/BGRA8 are now decoded in the plain path (2026-11-22): the descriptor
# DXGI code states the element order and the AddrLib size gate is exact.
UNRESOLVED_CODECS = frozenset(("R8", "RG8", "R16",
                               "R16F", "RGBA16", "RGBA16F", "R32F", "RGBA32F"))
UNSUPPORTED_CODECS = frozenset(("BC2", "BC6H"))


def rounded(size: int) -> int:
    return (size + 4095) // 4096 * 4096


def best_layout(width: int, height: int, span: int, fmt, mode: str):
    """Best (mips, slices) whose AddrLib surface size explains *span*."""
    mx = max(1, int(math.floor(math.log2(max(width, height)))) + 1)
    best = None
    for mips in range(1, mx + 1):
        try:
            one = predicted_size(width, height, fmt.block_width,
                                 fmt.block_height, fmt.bytes_per_block,
                                 mode, mips)
        except Unsupported:
            return None
        if one <= 0:
            continue
        if rounded(one) == span:
            slices = 1
        elif span % one == 0 and span // one <= 64:
            slices = span // one
        else:
            continue
        key = (slices, -mips)
        if best is None or key < best[0]:
            best = (key, mips, slices, one)
    return None if best is None else {"mips": best[1], "slices": best[2],
                                      "surface": best[3]}


def zlib_prefix_ok(raw: bytes, limit: int = 1 << 16) -> bool:
    """True when the record starts with a real zlib stream.

    A bounded prefix is enough: the corrupt rows in this corpus are not zlib
    streams at all, while a large valid record does not need to be inflated
    in full to prove that.
    """
    if len(raw) < 2 or raw[0] != 0x78 or raw[1] not in (0x01, 0x5E, 0x9C, 0xDA):
        return False
    d = zlib.decompressobj()
    try:
        d.decompress(raw[:limit], limit)
    except zlib.error:
        return False
    return True


def _add_readable(table, shard: str, row: dict, rec: dict) -> dict:
    """Attach the exact independently-readable-level census to *rec*.

    Structural only: the AddrLib range of each (slice, level) is tested against
    the records' logical decoded ranges.  Rows that need a codec this track
    does not verify (unsupported/unresolved/unconfirmed/no layout) are left
    blank rather than promoted.
    """
    rec.update({"readable_kind": "", "readable_pairs": "",
                "readable_total_pairs": "", "readable_levels": "",
                "readable_base_slices": ""})
    if rec.get("status") not in ("ok", "partial", "opaque"):
        return rec
    if not rec.get("mips") or not rec.get("codec"):
        return rec
    try:
        plan = sparse.plan_texture(
            table, shard, int(row["first_entry"]), int(row["end_entry"]),
            int(row["width"]), int(row["height"]), rec["codec"],
            rec["mode"], int(rec["mips"]), int(rec["slices"] or 1))
    except (sparse.Refused, Unsupported, ValueError, KeyError):
        rec["readable_kind"] = "refused"
        return rec
    if rec["status"] != "ok":
        # A zlib tag is a hint; a corrupt page must not become readable.
        for seg in plan.segments:
            if seg.codec == "zlib" and not sparse.zlib_prefix_ok(
                    table.read_at(seg.stored_offset, min(seg.stored_size, 4096))):
                seg.codec = "opaque"
    summ = plan.summary()
    rec["readable_kind"] = summ["kind"]
    rec["readable_pairs"] = summ["readable_pairs"]
    rec["readable_total_pairs"] = summ["total_pairs"]
    rec["readable_levels"] = ",".join(str(x) for x in summ["levels"])
    rec["readable_base_slices"] = summ["base_slices"]
    return rec


def classify_shard(job):
    package, shard, rows = job
    from ttpftool.core import TTPF
    path = os.path.join(package, shard.replace("/", os.sep))
    out = []
    with TTPF(path) as table:
        for row in rows:
            key = f"{shard}#{row['ordinal']}"
            width, height, span = int(row["width"]), int(row["height"]), int(row["span"])
            first, end = int(row["first_entry"]), int(row["end_entry"])
            desc1 = int(row["desc1"], 16)
            code = descriptor_dxgi(desc1)
            flag = (desc1 >> 10) & 1
            mode_field = (desc1 >> 24) & 0xF
            mode = "SW_64K_D" if mode_field == 0 else "SW_4K_S"
            confirmed = mode_field in (0, 1, 2, 3)
            fmt = format_for_dxgi(code)
            record = {
                "key": key, "bpe": "", "codec": "", "strength": 0,
                "mode": mode, "mips": "", "slices": "",
                "codec_confidence": "n/a", "alternatives": "",
                "dxgi": code, "flag": flag, "mode_field": mode_field,
            }

            def emit(rec):
                out.append(_add_readable(table, shard, row, rec))

            if fmt is None:
                emit({**record, "status": "unsupported_codec",
                      "codec": f"DXGI{code}"})
                continue
            record["bpe"] = fmt.bytes_per_block
            record["codec"] = fmt.name
            layout = best_layout(width, height, span, fmt, mode)
            if layout is None:
                emit({**record, "status": "no_layout"})
                continue
            record.update({"mips": layout["mips"], "slices": layout["slices"]})

            if fmt.name in UNSUPPORTED_CODECS:
                emit({**record, "status": "unsupported_codec"})
                continue
            if fmt.name in UNRESOLVED_CODECS:
                emit({**record, "status": "unresolved_layout"})
                continue
            if fmt.name not in VERIFIED:
                emit({**record, "status": "unsupported_codec"})
                continue
            if not confirmed:
                emit({**record, "status": "unconfirmed_layout"})
                continue

            # Every record must be zlib for the whole chain to be readable.  The
            # tag says so cheaply.  The base mip lives in the last record, so a
            # texture whose base record is zlib but whose lower mips are BCPack
            # is classified `partial`: the base level is still decodable.
            last_opaque = (table.entries[end - 1].tag & 0x04) != 0
            if last_opaque:
                emit({**record, "status": "opaque"})
                continue
            if any((table.entries[i].tag & 0x04) != 0
                   for i in range(first, end - 1)):
                emit({**record, "status": "partial"})
                continue
            start, stop = table.record_bounds(end - 1)
            raw = table.read_at(start, min(stop - start, 4096))
            if not zlib_prefix_ok(raw):
                emit({**record, "status": "opaque"})
                continue
            # A few zlib-tagged lower records are not zlib streams in practice.
            bad_lower = False
            for idx in range(first, end - 1):
                start, stop = table.record_bounds(idx)
                raw = table.read_at(start, min(stop - start, 4096))
                if not zlib_prefix_ok(raw):
                    bad_lower = True
                    break
            if bad_lower:
                emit({**record, "status": "partial"})
                continue
            emit({**record, "status": "ok", "strength": 1,
                  "codec_confidence": "high"})
    return out


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package")
    p.add_argument("census")
    p.add_argument("output")
    p.add_argument("--workers", type=int, default=8)
    a = p.parse_args()
    rows = list(csv.DictReader(open(a.census, encoding="utf-8"), delimiter="\t"))
    by_shard = collections.defaultdict(list)
    for row in rows:
        by_shard[row["shard"]].append(row)
    jobs = [(a.package, shard, items) for shard, items in sorted(by_shard.items())]
    results = []
    with ProcessPoolExecutor(max_workers=a.workers) as pool:
        for i, chunk in enumerate(pool.map(classify_shard, jobs)):
            results.extend(chunk)
            print(f"  shard {i + 1}/{len(jobs)}: {len(chunk)}", flush=True)
    with open(a.output, "w", encoding="utf-8", newline="") as f:
        cols = ["key", "status", "bpe", "codec", "strength", "mode", "mips",
                "slices", "codec_confidence", "bc7_mode0_fraction",
                "bc7_mode_hist", "half_c0_gt_c1", "half_c0_eq_c1",
                "bc1_c0_gt_c1", "bc1_c0_eq_c1", "bc4_a0_gt_a1",
                "alternatives", "dxgi", "flag", "mode_field",
                "readable_kind", "readable_pairs", "readable_total_pairs",
                "readable_levels", "readable_base_slices"]
        w = csv.DictWriter(f, fieldnames=cols, delimiter="\t", extrasaction="ignore")
        w.writeheader()
        w.writerows(results)
    print(f"{len(results)} textures -> {a.output}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
