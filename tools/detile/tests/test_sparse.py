"""Unit tests for the sparse (partially stored) surface reader.

Synthetic only: no package bytes are read.  A fake RDS5-like table supplies
entries and record bytes; the AddrLib surface comes from ``gfx10`` and the
layout is encoded with ``encode_mip`` so the gather can be checked exactly.
"""
from __future__ import annotations

import os
import sys
import unittest
import zlib

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(
    os.path.dirname(os.path.abspath(__file__)))), "ttpf"))

import numpy as np  # noqa: E402

import sparse  # noqa: E402
from formats import FORMATS, decode_linear  # noqa: E402
from gfx10 import surface  # noqa: E402
from ttpftool.core import Entry  # noqa: E402


class FakeTable:
    def __init__(self, entries, stored, blob):
        self.entries = entries
        self._stored = stored          # entry index -> (start, end)
        self._blob = blob
        self.size = len(blob)

    def record_bounds(self, index):
        return self._stored[index]

    def read_at(self, offset, length):
        base = 0x1000
        if offset < base:
            return b""
        start = offset - base
        if start >= len(self._blob):
            return b""
        return self._blob[start:start + length]


def make_entry(index, start, size, codec, page):
    """Encode a logical start/size and a stored page into an RS5 Entry."""
    tag = (((start >> 12) & 3) << 6) | (0x04 if codec == "opaque" else 0)
    val = ((start >> 14) & 0xFFFF)
    key = (tag << 24) | ((page >> 8) & 0x00FFFFFF)
    return Entry(index, key, val)


def build_fixture(sizes, codecs, *, mips=7, corrupt=None):
    """Return (table, surface, [(level, linear_bytes)]).

    ``sizes`` are the decoded byte sizes of each record, in surface order.
    """
    fmt = FORMATS["BC1"]
    surf = surface(256, 256, fmt.block_width, fmt.block_height,
                   fmt.bytes_per_block, "SW_4K_S", mips, 1)
    assert sum(sizes) == surf.size, (sum(sizes), surf.size)
    # Fill every level with a deterministic gradient and scatter it.
    buf = bytearray(surf.size)
    levels = []
    for level in range(mips):
        mip = surf.mips[level]
        n = mip.width * mip.height
        blocks = np.zeros((n, 8), dtype=np.uint8)
        for i in range(n):
            blocks[i] = [(level * 7 + i) & 0xFF, i & 0xFF, (i >> 8) & 0xFF,
                         0, 0x55, 0xAA, i & 0xFF, (i >> 3) & 0xFF]
        linear = blocks.tobytes()
        scattered = surf.encode_mip(linear, level, 0)
        lo, hi = (0, surf.slice_size) if mip.in_tail else (mip.offset, mip.offset + mip.size)
        for off in range(lo, hi):
            if scattered[off]:
                buf[off] = scattered[off]
        levels.append((level, linear))

    starts = []
    off = 0x1000
    records = []
    stored = {}
    blob = bytearray()
    first = 1
    logical = 0x100000
    entries = [make_entry(0, 0, 0, "zlib", 0)]
    for i, (size, codec) in enumerate(zip(sizes, codecs)):
        raw = bytes(buf[sum(sizes[:i]):sum(sizes[:i]) + size])
        if codec == "zlib":
            payload = zlib.compress(raw, 6)
        else:
            payload = bytes(raw)
        page = 0x1000 + len(blob)
        raw = payload
        if corrupt is not None and corrupt[0] == i:
            raw = raw[:-corrupt[1]]
        blob.extend(raw)
        stored[first + i] = (page, page + len(raw))
        entries.append(make_entry(first + i, logical, size, codec, page))
        records.append((i, logical, size, codec))
        logical += size
    entries.append(make_entry(first + len(sizes), logical, 0, "zlib",
                              0x1000 + len(blob)))
    return FakeTable(entries, stored, bytes(blob)), surf, levels, records


class SparseTests(unittest.TestCase):
    def test_full_chain_is_full(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "zlib"])
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        summary = plan.summary()
        self.assertEqual(summary["kind"], "full")
        self.assertEqual(summary["readable_pairs"], 7)

    def test_base_readable_when_tail_is_opaque(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["opaque", "zlib", "zlib"])
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        summary = plan.summary()
        self.assertEqual(summary["kind"], "base")
        self.assertEqual(summary["levels"], [0, 1])
        # The opaque tail (levels 2..6) is not readable; the base is.
        self.assertTrue(plan.coverage(*plan.level_bounds(0, 0))["readable"])
        self.assertTrue(plan.coverage(*plan.level_bounds(1, 0))["readable"])
        self.assertFalse(plan.coverage(*plan.level_bounds(2, 0))["readable"])

    def test_lower_readable_when_base_is_opaque(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "opaque"])
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        summary = plan.summary()
        self.assertEqual(summary["kind"], "lower")
        self.assertNotIn(0, summary["levels"])
        self.assertIn(1, summary["levels"])

    def test_gather_matches_scatter_for_readable_levels(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "zlib"])
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        for level in (1, 2, 3):
            got = sparse.gather_level(plan, table, level, 0)
            want = levels[level][1]
            self.assertEqual(got, want, f"level {level}")
            rgba = decode_linear(FORMATS["BC1"], got,
                                 surf.mips[level].width * 4,
                                 surf.mips[level].height * 4)
            self.assertEqual(rgba.shape, (surf.mips[level].height * 4,
                                          surf.mips[level].width * 4, 4))

    def test_opaque_level_is_refused(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "opaque"])
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        with self.assertRaises(sparse.Refused) as ctx:
            plan.read_range(table, *plan.level_bounds(0, 0))
        self.assertEqual(ctx.exception.reason, "opaque_record")

    def test_size_gate_refuses_wrong_layout(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "zlib"])
        # sw_256 has no implementation; 64 KiB cannot explain 45,056 bytes.
        with self.assertRaises(sparse.Refused) as ctx:
            sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_64K_D", 7, 1)
        self.assertEqual(ctx.exception.reason, "size_gate")

    def test_truncated_record_is_refused(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "zlib"], corrupt=(0, 1))
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        with self.assertRaises(sparse.Refused) as ctx:
            plan.read_range(table, *plan.level_bounds(2, 0))
        self.assertIn(ctx.exception.reason,
                      ("truncated_zlib", "not_zlib", "inflate_error"))

    def test_decoded_size_overclaim_is_refused(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "zlib"])
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        # The first record's logical size is 4,096; claim 4,097.
        plan.segments[0].decoded_size += 1
        with self.assertRaises(sparse.Refused) as ctx:
            plan.read_range(table, plan.segments[0].decoded_offset,
                            plan.segments[0].decoded_end)
        self.assertEqual(ctx.exception.reason, "decoded_size_mismatch")

    def test_out_of_bounds_is_refused(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "zlib"])
        plan = sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        with self.assertRaises(sparse.Refused) as ctx:
            plan.read_range(table, plan.total_size - 1, plan.total_size + 1)
        self.assertEqual(ctx.exception.reason, "range_out_of_bounds")

    def test_non_monotonic_logical_offsets_are_refused(self):
        table, surf, levels, _ = build_fixture(
            [4096, 8192, 32768], ["zlib", "zlib", "zlib"])
        table.entries[2] = table.entries[1]
        with self.assertRaises(sparse.Refused) as ctx:
            sparse.plan_texture(table, "x", 1, 4, 256, 256, "BC1", "SW_4K_S", 7, 1)
        self.assertIn(ctx.exception.reason,
                      ("non_monotonic_logical", "invalid_entry_range"))


if __name__ == "__main__":
    unittest.main()
