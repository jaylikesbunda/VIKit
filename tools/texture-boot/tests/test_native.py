"""Cross-check the native GFX10 model against tools/detile/gfx10.py.

`native/test_native.cpp` builds a tiled surface from a known linear image with
the C model and writes `<case>.linear.bin` / `<case>.tiled.bin`.  This test
re-derives the tiled bytes from the same linear image with the Python addressing
oracle (`gfx10.py`, the clean-room AddrLib port) and requires byte equality.

It also re-checks the native mode table's names/refusals against the table in
`boot.py` where the two overlap, so a mode cannot silently change meaning.

Run from ./target-title:
    python -m unittest discover -s tools/texture-boot/tests -v
"""
from __future__ import annotations

import os
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
NATIVE = os.path.join(os.path.dirname(HERE), "native")
DETILE = os.path.normpath(os.path.join(HERE, "..", "..", "detile"))
sys.path.insert(0, DETILE)

import gfx10  # noqa: E402

CASES = {
    # name: (width, height, mips, slices, mode, block_w, block_h, bpe)
    "rgba8_64x64_256b_s": (64, 64, 1, 1, "SW_256_S", 1, 1, 4),
    "rgba8_64x64_4kb_s": (64, 64, 1, 1, "SW_4K_S", 1, 1, 4),
    "rgba8_100x60_mips": (100, 60, 4, 1, "SW_4K_S", 1, 1, 4),
    "bc1_128x128_4kb_s": (128, 128, 1, 1, "SW_4K_S", 4, 4, 8),
    "bc7_96x64_64kb_d": (96, 64, 3, 1, "SW_64K_D", 4, 4, 16),
    "bc5_normal_256x128_64kb_d_mips": (256, 128, 4, 1, "SW_64K_D", 4, 4, 16),
    "rgba8_64x64_64kb_s": (64, 64, 1, 2, "SW_64K_S", 1, 1, 4),
}


def pattern_byte(i: int) -> int:
    return (i * 131 + (i >> 7) * 17 + 0x5A) & 0xFF


def tight_layout(width, height, mips, slices, block_w, block_h, bpe):
    """The native test's upload layout: tight rows, mip-major, slice-major."""
    subs = []
    total = 0
    for _slice in range(slices):
        for level in range(mips):
            mw = max(1, (width + (1 << level) - 1) >> level)
            mh = max(1, (height + (1 << level) - 1) >> level)
            if block_w == 4:
                mw = max(1, (mw + 3) >> 2)
                mh = max(1, (mh + 3) >> 2)
            row = mw * bpe
            subs.append((total, row, mh))
            total += row * mh
    return subs, total


class NativeModelTest(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.mkdtemp(prefix="texboot-native-")
        cls.exe = os.path.join(cls.tmp, "test_native.exe")
        gpp = shutil.which("g++")
        if not gpp:
            raise unittest.SkipTest("g++ not available")
        build = subprocess.run(
            [gpp, "-std=c++17", "-O2", "-o", cls.exe,
             os.path.join(NATIVE, "test_native.cpp"),
             os.path.join(NATIVE, "texboot_native.cpp")],
            capture_output=True, text=True)
        if build.returncode != 0:
            raise AssertionError(f"native build failed:\n{build.stderr}")
        cls.result = subprocess.run([cls.exe, cls.tmp], capture_output=True, text=True)

    @classmethod
    def tearDownClass(cls):
        shutil.rmtree(cls.tmp, ignore_errors=True)

    def test_native_self_test_passes(self):
        self.assertEqual(self.result.returncode, 0, self.result.stdout + self.result.stderr)
        self.assertIn("PASS", self.result.stdout)

    def test_3d_thick_round_trips(self):
        for name in ("rgba8_64x64x32_3d_64kb_s",
                     "rgba8_32x32x16_3d_64kb_d_mips",
                     "rg16_64x32x8_3d_64kb_s"):
            with self.subTest(case=name):
                self.assertIn(f"{name}: ok", self.result.stdout)
        self.assertNotIn("3D round trip differs", self.result.stdout + self.result.stderr)

    def test_tiled_bytes_match_gfx10_oracle(self):
        for name, (width, height, mips, slices, mode, bw, bh, bpe) in CASES.items():
            with self.subTest(case=name):
                with open(os.path.join(self.tmp, f"{name}.linear.bin"), "rb") as f:
                    linear = f.read()
                with open(os.path.join(self.tmp, f"{name}.tiled.bin"), "rb") as f:
                    tiled = f.read()
                subs, total = tight_layout(width, height, mips, slices, bw, bh, bpe)
                self.assertEqual(len(linear), total)
                self.assertEqual(linear,
                                 bytes(pattern_byte(i) for i in range(total)))
                if mode.startswith("SW_256"):
                    # gfx10.py refuses the 256 B modes (its mip-tail model does
                    # not cover them).  The C model supports single-mip 256 B
                    # surfaces from the same public pattern table; here we can
                    # only check the size formula and the round trip (done by
                    # the native self-test), not element addresses.
                    tile_w, tile_h = gfx10.BLOCK256_2D[{1: 0, 2: 1, 4: 2, 8: 3, 16: 4}[bpe]]
                    elem_w = width
                    elem_h = height
                    expected = ((elem_w + tile_w - 1) // tile_w) * tile_w
                    expected *= ((elem_h + tile_h - 1) // tile_h) * tile_h
                    expected *= bpe * slices
                    self.assertEqual(len(tiled), expected,
                                     f"{name}: 256 B tiled size")
                    continue
                surface = gfx10.surface(width, height, bw, bh, bpe, mode, mips, slices)
                self.assertEqual(len(tiled), surface.size,
                                 "native tiled size differs from gfx10.surface")
                expected = bytearray(surface.size)
                for sub, (offset, pitch, rows) in enumerate(subs):
                    level = sub % mips
                    slice_index = sub // mips
                    mip = surface.mips[level]
                    for y in range(mip.height):
                        for x in range(mip.width):
                            dst = surface.coord_to_offset(mip, x, y, slice_index)
                            src = offset + y * pitch + x * bpe
                            expected[dst:dst + bpe] = linear[src:src + bpe]
                self.assertEqual(bytes(expected), tiled,
                                 f"{name}: native tiled bytes differ from gfx10.py")

    def test_mode_names_and_refusals(self):
        out = self.result.stdout
        expect = {
            "0x101": "SW_256B_S [supported]",
            "0x102": "SW_256B_D [supported]",
            "0x103": "SW_256B_R",
            "0x104": "SW_4KB_Z",
            "0x105": "SW_4KB_S [supported]",
            "0x106": "SW_4KB_D [supported]",
            "0x107": "SW_4KB_R",
            "0x108": "SW_64KB_Z [supported]",
            "0x109": "SW_64KB_S [supported]",
            "0x10A": "SW_64KB_D [supported]",
            "0x10B": "SW_64KB_R",
        }
        for layout, text in expect.items():
            with self.subTest(layout=layout):
                self.assertIn(f"layout {layout} -> {text}", out)
        self.assertNotIn("FAIL", out)
        self.assertIn("PASS", out)

    def test_pattern_table_matches_json(self):
        """The generated C table must equal the JSON it claims to come from."""
        import json
        import re
        with open(os.path.join(NATIVE, "texboot_native_patterns.h"), encoding="utf-8") as f:
            header = f.read()
        with open(os.path.join(DETILE, "gfx10_patterns.json"), encoding="utf-8") as f:
            data = json.load(f)
        for mode in ("SW_256_S", "SW_256_D", "SW_4K_S", "SW_4K_D", "SW_64K_S", "SW_64K_D"):
            body = re.search(rf"tb_pattern_{mode}\[\] = \{{(.*?)\n\}};", header, re.S).group(1)
            rows = re.findall(r"\{\s*(\d+)u,\s*(\d+)u,\s*\{([^}]*)\},\s*(\d+)u\s*\}", body)
            self.assertEqual(len(rows), 5, mode)
            for bpe, (w, h, bits, count) in zip((1, 2, 4, 8, 16), rows):
                entry = data["modes"][mode][str(bpe)]
                self.assertEqual(int(w), entry["tile_width"], (mode, bpe))
                self.assertEqual(int(h), entry["tile_height"], (mode, bpe))
                expected = []
                for term in entry["bits"]:
                    channel, index = term[0].lower(), int(term[1:])
                    expected.append(index if channel == "x" else 8 + index)
                actual = [int(v) for v in bits.split(",")][: int(count)]
                self.assertEqual(actual, expected, (mode, bpe))


if __name__ == "__main__":
    unittest.main(verbosity=2)
