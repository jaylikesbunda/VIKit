"""Independently readable levels of a partially stored TTDB texture.

Some textures mix both storage codecs: the base level (the last record in
surface order) can be a BCPack page while the small levels, which sit first in
the AddrLib surface, are zlib pages -- or the reverse.  The whole-chain reader
in :mod:`texture` refuses such a texture because it concatenates every record.

This module keeps the **exact** decoded position of every record.  The RDS5
logical index gives each record's decoded size independently of its codec
(``logical(entry[i+1]) - logical(entry[i])``; see ``extract/texture-codec``
and ``extract/bc-oracle``), so a zlib record can be placed at its true byte
offset in the surface even when its neighbours are opaque.  A mip level (or
one array slice of it) is then readable exactly when every byte of its
AddrLib range belongs to a zlib record that inflates to the declared size.

Nothing here guesses a layout, a codec or a missing byte.  Every read is
bounds-checked against the record's own declared decoded size and the
surface's size; anything not proven raises :class:`Refused`.  Experimental
BCPack output never enters this path: a level that overlaps a BCPack record is
simply not readable.

The public surface of :mod:`texture`/``cli`` is unchanged; this module is
additive.
"""
from __future__ import annotations

import os
import sys
import zlib
from contextlib import contextmanager
from dataclasses import dataclass, field

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

import numpy as np  # noqa: E402

from formats import FORMATS  # noqa: E402
from gfx10 import Unsupported, surface  # noqa: E402


class Refused(Unsupported):
    """A plain-texture read that the stored bytes do not prove."""

    def __init__(self, reason: str, detail: str = ""):
        self.reason = reason
        self.detail = detail
        super().__init__(f"{reason}: {detail}" if detail else reason)


ZLIB_CMF_FLG = frozenset((0x01, 0x5E, 0x9C, 0xDA))


def zlib_prefix_ok(raw: bytes) -> bool:
    """True when *raw* starts with a real, non-corrupt zlib stream.

    The same bounded check the census uses: a corrupt row in this corpus is not
    a zlib stream at all, so a 64 KiB prefix is enough to rule it out without
    inflating a multi-megabyte record.
    """
    if len(raw) < 2 or raw[0] != 0x78 or raw[1] not in ZLIB_CMF_FLG:
        return False
    d = zlib.decompressobj()
    try:
        d.decompress(raw[:1 << 16], 1 << 16)
    except zlib.error:
        return False
    return True


def record_codec(tag: int) -> str:
    """Storage codec selected by the RDS5 tag bit 0x04 (index-level hint)."""
    return "zlib" if (tag & 0x04) == 0 else "opaque"


@dataclass
class Segment:
    """One RDS5 record placed at its exact decoded offset in the surface."""

    entry: int
    tag: int
    codec: str
    decoded_offset: int
    decoded_size: int
    stored_offset: int
    stored_size: int
    data: bytes | None = None
    exact: bool = False

    @property
    def decoded_end(self) -> int:
        return self.decoded_offset + self.decoded_size

    @property
    def readable(self) -> bool:
        return self.codec == "zlib" and self.exact

    def as_dict(self) -> dict:
        return {
            "entry": self.entry,
            "tag": f"0x{self.tag:02x}",
            "codec": self.codec,
            "decoded_offset": self.decoded_offset,
            "decoded_size": self.decoded_size,
            "stored_offset": self.stored_offset,
            "stored_size": self.stored_size,
            "materialised": self.data is not None,
            "exact": self.exact,
        }


@dataclass
class Plan:
    """A texture surface plus the exact decoded range of each of its records."""

    shard: str
    width: int
    height: int
    format: str
    mode: str
    mips: int
    slices: int
    total_size: int
    surface: object
    segments: list[Segment] = field(default_factory=list)
    _tail_bounds: dict = field(default_factory=dict, repr=False)

    # -------------------------------------------------------------- geometry
    def level_bounds(self, level: int, slice_index: int) -> tuple[int, int]:
        """Exact ``[start, end)`` byte range needed to decode one level/slice.

        For a non-tail level this is the level's whole tile block (AddrLib
        allocates pitch*height including the inter-tile gaps).  For a tail
        level it is the min/max element offset inside the shared tail tile,
        because the tail levels overlap the same tile.
        """
        s = self.surface
        if not (0 <= level < len(s.mips)):
            raise Refused("level_out_of_range", f"{level} not in [0,{len(s.mips)})")
        if not (0 <= slice_index < s.num_slices):
            raise Refused("slice_out_of_range", f"{slice_index} not in [0,{s.num_slices})")
        mip = s.mips[level]
        start = s.slice_size * slice_index
        if not mip.in_tail:
            lo = start + mip.offset
            return lo, lo + mip.size
        key = level
        if key not in self._tail_bounds:
            y, x = np.indices((mip.height, mip.width))
            tx, ty = x + mip.tail_x, y + mip.tail_y
            local = np.zeros_like(x)
            for bit, terms in enumerate(s.equation):
                v = np.zeros_like(x)
                for channel, index in terms:
                    v ^= ((tx if channel == "x" else ty) >> index) & 1
                local |= v.astype(local.dtype) << bit
            offs = local * s.bpe
            self._tail_bounds[key] = (int(offs.min()), int(offs.max()) + s.bpe)
        lo, hi = self._tail_bounds[key]
        return start + lo, start + hi

    def segment_for(self, offset: int) -> Segment | None:
        for seg in self.segments:
            if seg.decoded_offset <= offset < seg.decoded_end:
                return seg
        return None

    # --------------------------------------------------------------- reading
    def _load(self, seg: Segment, table) -> None:
        if seg.data is not None:
            return
        raw = table.read_at(seg.stored_offset, seg.stored_size)
        if len(raw) != seg.stored_size:
            raise Refused("truncated_record",
                          f"entry {seg.entry}: {len(raw)} of {seg.stored_size} stored bytes")
        if seg.codec != "zlib":
            raise Refused("opaque_record", f"entry {seg.entry} is not a plain page")
        if not zlib_prefix_ok(raw):
            raise Refused("not_zlib", f"entry {seg.entry} tag says zlib but the page is not")
        d = zlib.decompressobj()
        try:
            out = d.decompress(raw)
        except zlib.error as exc:
            raise Refused("inflate_error", f"entry {seg.entry}: {exc}") from exc
        if not d.eof:
            raise Refused("truncated_zlib", f"entry {seg.entry}: stream did not end")
        if len(out) != seg.decoded_size:
            raise Refused(
                "decoded_size_mismatch",
                f"entry {seg.entry}: inflated {len(out)} bytes, "
                f"logical index declares {seg.decoded_size}")
        seg.data = out
        seg.exact = True

    def _check_range(self, lo: int, hi: int) -> None:
        if not (0 <= lo <= hi <= self.total_size):
            raise Refused("range_out_of_bounds", f"[{lo},{hi}) outside [0,{self.total_size})")

    def coverage(self, lo: int, hi: int) -> dict:
        """Describe whether ``[lo, hi)`` is fully inside exact zlib records.

        Returns a machine-readable verdict; it never materialises a record.
        """
        self._check_range(lo, hi)
        if hi == lo:
            return {"readable": True, "bytes": 0, "segments": []}
        cursor = lo
        used = []
        for seg in self.segments:
            if seg.decoded_end <= cursor:
                continue
            if seg.decoded_offset > cursor:
                return {"readable": False, "reason": "gap", "at": cursor,
                        "bytes": hi - lo,
                        "segments": [s.entry for s in used]}
            used.append(seg)
            if seg.codec != "zlib":
                return {"readable": False, "reason": "opaque_record",
                        "entry": seg.entry, "at": max(cursor, seg.decoded_offset),
                        "bytes": hi - lo,
                        "segments": [s.entry for s in used]}
            cursor = seg.decoded_end
            if cursor >= hi:
                return {"readable": True, "bytes": hi - lo,
                        "segments": [s.entry for s in used]}
        return {"readable": False, "reason": "past_end", "at": cursor,
                "bytes": hi - lo, "segments": [s.entry for s in used]}

    def read_range(self, table, lo: int, hi: int) -> bytes:
        """Return the exact surface bytes ``[lo, hi)`` or refuse.

        Loads (and size-verifies) only the records that intersect the range.
        """
        self._check_range(lo, hi)
        if hi == lo:
            return b""
        out = bytearray()
        cursor = lo
        for seg in self.segments:
            if seg.decoded_end <= cursor:
                continue
            if seg.decoded_offset > cursor:
                raise Refused("gap", f"[{lo},{hi}) is not contiguous at {cursor}")
            self._load(seg, table)
            take_lo = max(cursor, seg.decoded_offset)
            take_hi = min(hi, seg.decoded_end)
            out += seg.data[take_lo - seg.decoded_offset:take_hi - seg.decoded_offset]
            cursor = take_hi
            if cursor >= hi:
                return bytes(out)
        raise Refused("past_end", f"[{lo},{hi}) runs past the last record at {cursor}")

    def readable_levels(self, table=None, *, verify: bool = False) -> dict:
        """Per-slice lists of readable levels.

        With ``verify=False`` the tag is the authority (cheap census view).
        With ``verify=True`` every record touching a candidate level is
        inflated and its length checked -- the decode path's gate.
        """
        out = {}
        for sl in range(self.slices):
            levels = []
            for lv in range(len(self.surface.mips)):
                lo, hi = self.level_bounds(lv, sl)
                cov = self.coverage(lo, hi)
                if cov["readable"]:
                    levels.append(lv)
            out[sl] = levels
        if verify and table is not None:
            for sl, levels in list(out.items()):
                keep = []
                for lv in levels:
                    try:
                        self.read_range(table, *self.level_bounds(lv, sl))
                    except Refused:
                        continue
                    keep.append(lv)
                out[sl] = keep
        return out

    def demote_bad_prefixes(self, table) -> int:
        """Turn zlib-tagged pages that are not zlib into opaque segments.

        The tag bit is a hint: ``weapons`` has pages whose tag says zlib but
        whose bytes are a BCPack-class prefix.  Demoting them keeps the
        readable-level view identical to what :meth:`read_range` will accept.
        """
        changed = 0
        for seg in self.segments:
            if seg.codec != "zlib":
                continue
            raw = table.read_at(seg.stored_offset, min(seg.stored_size, 4096))
            if not zlib_prefix_ok(raw):
                seg.codec = "opaque"
                changed += 1
        return changed

    def summary(self, table=None, *, verify: bool = False) -> dict:
        mips = len(self.surface.mips)
        if verify and table is not None:
            self.demote_bad_prefixes(table)
        if all(seg.codec == "zlib" for seg in self.segments):
            levels = list(range(mips))
            return {
                "kind": "full",
                "readable_pairs": self.slices * mips,
                "total_pairs": self.slices * mips,
                "base_slices": self.slices,
                "slices": self.slices,
                "levels": levels,
                "per_slice": {sl: levels for sl in range(self.slices)},
            }
        if not any(seg.codec == "zlib" for seg in self.segments):
            return {
                "kind": "none", "readable_pairs": 0,
                "total_pairs": self.slices * mips, "base_slices": 0,
                "slices": self.slices, "levels": [],
                "per_slice": {sl: [] for sl in range(self.slices)},
            }
        levels = self.readable_levels(table, verify=verify)
        pairs = sum(len(v) for v in levels.values())
        all_pairs = self.slices * mips
        base_slices = sum(1 for v in levels.values() if 0 in v)
        distinct = sorted({lv for v in levels.values() for lv in v})
        if pairs == all_pairs:
            kind = "full"
        elif base_slices:
            kind = "base"
        elif pairs:
            kind = "lower"
        else:
            kind = "none"
        return {
            "kind": kind,
            "readable_pairs": pairs,
            "total_pairs": all_pairs,
            "base_slices": base_slices,
            "slices": self.slices,
            "levels": distinct,
            "per_slice": levels,
        }


def _logical_pairs(table, first_entry: int, end_entry: int) -> list[tuple[int, int, int, int]]:
    """(tag, stored_start, stored_size, decoded_size) for each owned record.

    The exact decoded size comes from the RDS5 logical address, not from the
    codec: ``logical(i+1) - logical(i)`` is defined even for an opaque page.
    """
    from ttpftool.logical import logical_offset

    if first_entry < 1 or end_entry <= first_entry or end_entry >= len(table.entries):
        raise Refused("bad_entry_range", f"[{first_entry},{end_entry})")
    out = []
    off = logical_offset(table.entries[first_entry])
    for i in range(first_entry, end_entry):
        nxt = logical_offset(table.entries[i + 1])
        if nxt <= off:
            raise Refused("non_monotonic_logical",
                          f"entry {i}: logical offsets {off:#x} -> {nxt:#x}")
        start, stop = table.record_bounds(i)
        out.append((table.entries[i].tag, start, stop - start, nxt - off))
        off = nxt
    return out


def check_surface_size(fmt, width: int, height: int, mode: str, mips: int,
                       slices: int, declared_total: int):
    """Exact size gate: the AddrLib surface must equal the declared span."""
    try:
        surf = surface(width, height, fmt.block_width, fmt.block_height,
                       fmt.bytes_per_block, mode, mips, slices)
    except Unsupported as exc:
        raise Refused("layout_refused", str(exc)) from exc
    if surf.size != declared_total:
        raise Refused(
            "size_gate",
            f"{fmt.name}/{mode} {mips}mip x {slices}slice surface is "
            f"{surf.size}, records declare {declared_total}")
    return surf


def plan_texture(table, shard: str, first_entry: int, end_entry: int,
                 width: int, height: int, format_name: str, mode: str,
                 mips: int, slices: int) -> Plan:
    """Build a :class:`Plan` without reading payload bytes.

    Refuses (rather than guessing) when the AddrLib surface of the declared
    format/mode/mips/slices does not exactly equal the sum of the records'
    logical decoded sizes.
    """
    fmt = FORMATS.get(format_name)
    if fmt is None:
        raise Refused("unknown_format", format_name)
    records = _logical_pairs(table, first_entry, end_entry)
    total = sum(r[3] for r in records)
    surf = check_surface_size(fmt, width, height, mode, mips, slices, total)
    plan = Plan(shard=shard, width=width, height=height, format=format_name,
                mode=mode, mips=mips, slices=slices, total_size=total,
                surface=surf)
    off = 0
    for i, (tag, stored_off, stored_size, decoded_size) in enumerate(records):
        plan.segments.append(Segment(
            entry=first_entry + i, tag=tag,
            codec=record_codec(tag),
            decoded_offset=off, decoded_size=decoded_size,
            stored_offset=stored_off, stored_size=stored_size))
        off += decoded_size
    return plan


def plan_from_row(table, row: dict, classify_row: dict | None = None,
                  *, format: str | None = None, mode: str | None = None,
                  mips: int | None = None, slices: int | None = None) -> Plan:
    """Plan a texture from a census row (``census.tsv`` schema)."""
    c = classify_row or {}
    fmt = format or c.get("format") or c.get("codec") or row.get("format")
    md = mode or c.get("mode") or row.get("mode")
    m = mips or int(float(c.get("mips") or row.get("layout_mips") or 0))
    sl = slices or int(float(c.get("slices") or row.get("slices") or 1))
    if not fmt or not md or not m:
        raise Refused("incomplete_row", "format/mode/mips missing")
    return plan_texture(table, row["shard"], int(row["first_entry"]),
                        int(row["end_entry"]), int(row["width"]),
                        int(row["height"]), fmt, md, m, sl)


def level_format(plan: Plan):
    return FORMATS[plan.format]


def gather_level(plan: Plan, table, level: int, slice_index: int = 0) -> bytes:
    """Return the row-major element bytes of one level/slice (exact) ."""
    lo, hi = plan.level_bounds(level, slice_index)
    buf = plan.read_range(table, lo, hi)
    fmt = level_format(plan)
    mip = plan.surface.mips[level]
    linear = plan.surface.decode_mip(buf, level, slice_index, origin=lo)
    expected = mip.width * mip.height * fmt.bytes_per_block
    if len(linear) != expected:
        raise Refused("gather_size", f"{len(linear)} != {expected}")
    return linear


@contextmanager
def open_texture(package: str, shard: str, ordinal: int, classify_row: dict):
    """Open one shard and yield ``(table, plan)`` for descriptor *ordinal*.

    Unlike :func:`texture.texture_by_ordinal` this does not read or require the
    payload records, so a texture with BCPack pages still yields a plan for its
    independently readable levels.
    """
    from ttpftool.core import TTPF
    from ttpftool.logical import LogicalIndex
    from ttpftool.texture_index import iter_textures

    path = os.path.join(package, shard.replace("/", os.sep))
    c = classify_row or {}
    fmt = c.get("codec") or c.get("format")
    mode = c.get("mode")
    mips = int(float(c.get("mips") or 0))
    slices = int(float(c.get("slices") or 1))
    if not fmt or not mode or not mips:
        raise Refused("incomplete_row", "classify row needs codec/mode/mips")
    with TTPF(path) as table:
        logical = LogicalIndex(table)
        for tex in iter_textures(table, logical):
            if tex.ordinal != ordinal:
                continue
            plan = plan_texture(table, shard, tex.first_entry, tex.end_entry,
                                tex.width, tex.height, fmt, mode, mips, slices)
            yield table, plan
            return
    raise Refused("ordinal_not_found", str(ordinal))
