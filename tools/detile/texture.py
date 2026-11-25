"""Read one TTDB texture, model its GFX10 surface, and decode/score mips."""
from __future__ import annotations

import math
import os
import sys

import numpy as np

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

from ttpftool.core import TTPF                      # noqa: E402
from ttpftool.logical import LogicalIndex           # noqa: E402
from ttpftool.texture_index import iter_textures    # noqa: E402

from formats import FORMATS, BC_FORMATS, DECODABLE, block_stats, boundary_mae, \
    decode_linear, descriptor_dxgi, format_for_dxgi, luma, mip_similarity, smoothness
from gfx10 import Unsupported, predicted_size, surface

# Modes accepted by the census/decode path.  The descriptor's layout field
# (word 1, top byte) is 0 for the 64 KiB pages, which the A/B controls show to
# be the AddrLib SW_64K_D pattern, and any other value for the 4 KiB pages.
MODES = ("SW_4K_S", "SW_64K_D")
# The old (incorrect) 64 KiB pattern, kept for negative controls only.
CONTROL_MODES = ("SW_4K_S", "SW_64K_S", "SW_64K_D")


def texture_by_ordinal(package: str, rel_path: str, ordinal: int):
    """Return descriptor + record metadata for one ETPF texture."""
    path = os.path.join(package, rel_path.replace("/", os.sep))
    with TTPF(path) as table:
        logical = LogicalIndex(table)
        for tex in iter_textures(table, logical):
            if tex.ordinal != ordinal:
                continue
            records = []
            for entry_index in range(tex.first_entry, tex.end_entry):
                rec = table.read_record(entry_index)
                if rec.codec != "zlib" or rec.error is not None:
                    raise Unsupported(
                        f"record {entry_index} codec={rec.codec} error={rec.error}; "
                        "alternate codec pages are out of scope")
                records.append({"index": entry_index, "tag": f"0x{rec.entry.tag:02x}",
                                "stored": rec.span, "decoded": len(rec.data),
                                "sha256": __import__("hashlib").sha256(rec.data).hexdigest(),
                                "data": rec.data})
            return {"shard": rel_path, "ordinal": tex.ordinal,
                    "key": [f"0x{tex.key[0]:08x}", f"0x{tex.key[1]:08x}"],
                    "width": tex.width, "height": tex.height,
                    "words": [f"0x{w:08x}" for w in tex.words],
                    "first_entry": tex.first_entry, "end_entry": tex.end_entry,
                    "records": records}
    raise KeyError(ordinal)


def payload(info: dict) -> bytes:
    return b"".join(r["data"] for r in info["records"])


def texture_from_entries(package: str, rel_path: str, first_entry: int,
                         end_entry: int, width: int, height: int,
                         words=None):
    """Read a texture directly from its RDS5 record range.

    ``first_entry`` is the record that starts the texture and ``end_entry`` is
    the next descriptor's first record (exclusive).  This avoids walking every
    descriptor when a census already resolved the range.
    """
    path = os.path.join(package, rel_path.replace("/", os.sep))
    with TTPF(path) as table:
        records = []
        for entry_index in range(first_entry, end_entry):
            rec = table.read_record(entry_index)
            if rec.codec != "zlib" or rec.error is not None:
                raise Unsupported(
                    f"record {entry_index} codec={rec.codec} error={rec.error}; "
                    "alternate codec pages are out of scope")
            records.append({"index": entry_index, "tag": f"0x{rec.entry.tag:02x}",
                            "stored": rec.span, "decoded": len(rec.data),
                            "sha256": __import__("hashlib").sha256(rec.data).hexdigest(),
                            "data": rec.data})
    return {"shard": rel_path, "ordinal": None,
            "key": ["", ""], "width": width, "height": height,
            "words": words or ["", "", "", ""],
            "first_entry": first_entry, "end_entry": end_entry,
            "records": records}


def max_mips(width: int, height: int) -> int:
    return max(1, int(math.floor(math.log2(max(width, height)))) + 1)


def mode_from_descriptor(desc1: int) -> str:
    """Layout mode from ETPF descriptor word 1.

    The layout is the low nibble of the top byte (bits 24-27); bits 28-31 are
    a separate field.  Value 0 selects the 64 KiB pages, 1-3 the 4 KiB pages.
    The A/B controls in
    ``extract/community-sync-2026-11-21/tilemode-ab*.json`` show the 64 KiB
    pages follow the AddrLib ``SW_64K_D`` pattern, not ``SW_64K_S``.

    Values 9-12 are still 4 KiB by stored span, but their field meaning is
    unconfirmed; callers should check :func:`layout_confirmed`.
    """
    return "SW_64K_D" if ((desc1 >> 24) & 0xF) == 0 else "SW_4K_S"


def layout_confirmed(desc1: int) -> bool:
    """True when the descriptor's layout nibble is one of the fitted values."""
    return ((desc1 >> 24) & 0xF) in (0, 1, 2, 3)


def format_from_descriptor(info: dict):
    """Return ``(dxgi_code, name, Format|None)`` from the descriptor."""
    desc1 = int(info["words"][1], 16)
    code = descriptor_dxgi(desc1)
    fmt = format_for_dxgi(code)
    return code, (fmt.name if fmt is not None else ""), fmt


def candidates(width: int, height: int, span: int, formats=None,
               modes=MODES) -> list[dict]:
    """Every (format, mode, mips, slices) whose AddrLib surface size is *span*.

    Used only when a caller does not know the descriptor format; the normal
    path passes the descriptor's format and mode directly.
    """
    out = []
    names = formats if formats is not None else sorted(DECODABLE)
    mx = max_mips(width, height)
    for name in names:
        fmt = FORMATS[name]
        for mode in modes:
            for mips in range(1, mx + 1):
                try:
                    one = predicted_size(width, height, fmt.block_width,
                                         fmt.block_height, fmt.bytes_per_block,
                                         mode, mips)
                except Unsupported:
                    continue
                if one <= 0 or span % one:
                    continue
                slices = span // one
                if 1 <= slices <= 256:
                    out.append({"format": name, "mode": mode, "mips": mips,
                                "slices": slices})
    return out


def _element_bytes(surface_obj, mip, data: bytes, slice_index: int = 0) -> bytes:
    """Gather one mip level into row-major element order."""
    bpe = surface_obj.bpe
    n = mip.width * mip.height
    out = bytearray(n * bpe)
    for y in range(mip.height):
        for x in range(mip.width):
            off = surface_obj.coord_to_offset(mip, x, y, slice_index)
            src = data[off:off + bpe]
            if len(src) != bpe:
                raise Unsupported("mip extends past the decoded payload")
            dst = (y * mip.width + x) * bpe
            out[dst:dst + bpe] = src
    return bytes(out)


def render_mip(info: dict, fmt_name: str, mode: str, mips: int,
               level: int = 0, slice_index: int = 0):
    """Return (rgba, linear_bytes, MipInfo) for one mip level."""
    fmt = FORMATS[fmt_name]
    data = payload(info)
    s = surface(info["width"], info["height"], fmt.block_width, fmt.block_height,
                fmt.bytes_per_block, mode, mips)
    if level >= len(s.mips):
        return None, None, None
    mip = s.mips[level]
    linear = _element_bytes(s, mip, data, slice_index)
    width = mip.width * fmt.block_width
    height = mip.height * fmt.block_height
    return decode_linear(fmt, linear, width, height), linear, mip


def score_candidate(info: dict, cand: dict) -> dict:
    """Decode base and mip 1 and return no-reference quality signals."""
    fmt = FORMATS[cand["format"]]
    bpe = fmt.bytes_per_block
    data = payload(info)
    s = surface(info["width"], info["height"], fmt.block_width, fmt.block_height,
                bpe, cand["mode"], cand["mips"])
    base_mip = s.mips[0]
    base_bytes = _element_bytes(s, base_mip, data)
    width = base_mip.width * fmt.block_width
    height = base_mip.height * fmt.block_height
    base = decode_linear(fmt, base_bytes, width, height)
    stats = block_stats(base_bytes, fmt)
    result = {"format": cand["format"], "mode": cand["mode"],
              "mips": cand["mips"], "slices": cand["slices"],
              "boundary_mae": boundary_mae(base, 4),
              "smoothness": smoothness(base), **stats}
    mip1 = None
    if len(s.mips) > 1:
        try:
            rgba1, _, _ = render_mip(info, cand["format"], cand["mode"],
                                     cand["mips"], 1)
            mip1 = rgba1
        except (Unsupported, IndexError):
            mip1 = None
    result["mip_similarity"] = (mip_similarity(mip1, base)
                                if mip1 is not None else float("nan"))
    penalty = 0.0
    ms = result["mip_similarity"]
    if np.isfinite(ms):
        quality = ms + 0.25 * (0.0 if not np.isfinite(result["boundary_mae"])
                               else result["boundary_mae"])
    else:
        quality = 40.0       # no cross-mip evidence at all
    # Priors: full chains and single slices are the common case; they only
    # break ties between candidates that explain the same byte span.
    prior = 1.0 * (max_mips(info["width"], info["height"]) - cand["mips"])
    prior += 1.5 * (cand["slices"] - 1)
    if not fmt.compressed:
        prior += 2.0
    result["penalty"] = penalty
    result["score"] = penalty + quality + prior
    return result
