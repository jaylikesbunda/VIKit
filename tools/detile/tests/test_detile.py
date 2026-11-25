"""Unit tests for the GFX10 de-tiler.

Run from ``.``::

    python -m unittest discover -s tools/detile/tests -v
"""
from __future__ import annotations

import os
import sys
import unittest

import numpy as np

sys.path.insert(0, os.path.dirname(os.path.dirname(os.path.abspath(__file__))))

from formats import FORMATS, decode_linear  # noqa: E402
from gfx10 import (PitchMismatch, Unsupported, predicted_size, surface,  # noqa: E402
                   tile_geometry)


def gradient(width: int, height: int, bpe: int, seed: int = 0) -> bytes:
    """A deterministic, spatially smooth element image."""
    y, x = np.indices((height, width))
    out = np.empty((height, width, bpe), dtype=np.uint8)
    for c in range(bpe):
        out[..., c] = ((x * (3 + c) + y * (5 + c) + seed * 11 + c * 17) % 251)
    return out.tobytes()


class TestAddrlibReference(unittest.TestCase):
    def test_4k_16bpe_equation(self):
        # gfx10SwizzlePattern.h, SW_4K_S_PATINFO, 1 pipes 16 bpe
        tw, th, eq = tile_geometry("SW_4K_S", 16)
        self.assertEqual((tw, th), (16, 16))
        self.assertEqual([[t for t in terms] for terms in eq],
                         [[("y", 0)], [("y", 1)], [("x", 0)], [("x", 1)],
                          [("y", 2)], [("x", 2)], [("y", 3)], [("x", 3)]])

    def test_4k_8bpe_equation(self):
        tw, th, eq = tile_geometry("SW_4K_S", 8)
        self.assertEqual((tw, th), (32, 16))
        self.assertEqual([[t for t in terms] for terms in eq],
                         [[("x", 0)], [("y", 0)], [("y", 1)], [("x", 1)],
                          [("x", 2)], [("y", 2)], [("x", 3)], [("y", 3)],
                          [("x", 4)]])

    def test_64k_d_8bpe_equation(self):
        # gfx10SwizzlePattern.h, SW_64K_D_PATINFO, 1 pipes 8 bpe
        tw, th, eq = tile_geometry("SW_64K_D", 8)
        self.assertEqual((tw, th), (128, 64))
        self.assertEqual([[t for t in terms] for terms in eq],
                         [[("x", 0)], [("y", 0)], [("x", 1)], [("x", 2)],
                          [("y", 1)], [("y", 2)], [("x", 3)], [("y", 3)],
                          [("x", 4)], [("y", 4)], [("x", 5)], [("y", 5)],
                          [("x", 6)]])
        # The old SW_64K_S pattern differs in the low bits and must stay
        # available as the negative control.
        self.assertNotEqual(tile_geometry("SW_64K_S", 8)[2], eq)

    def test_64k_d_16bpe_equation(self):
        tw, th, eq = tile_geometry("SW_64K_D", 16)
        self.assertEqual((tw, th), (64, 64))
        self.assertEqual([[t for t in terms] for terms in eq],
                         [[("x", 0)], [("y", 0)], [("x", 1)], [("y", 1)],
                          [("y", 2)], [("x", 2)], [("y", 3)], [("x", 3)],
                          [("y", 4)], [("x", 4)], [("y", 5)], [("x", 5)]])

    def test_64k_d_matches_s_sizes(self):
        for bpe in (1, 2, 4, 8, 16):
            a = surface(1024, 1024, 4, 4, bpe, "SW_64K_D", 11)
            b = surface(1024, 1024, 4, 4, bpe, "SW_64K_S", 11)
            self.assertEqual(a.size, b.size)
            self.assertEqual(a.first_tail, b.first_tail)
            self.assertEqual(a.tile_width, b.tile_width)

    def test_known_surface_sizes(self):
        cases = [
            # (w, h, block, bpe, mode, mips, size, first_tail)
            (512, 512, 4, 16, "SW_4K_S", 10, 352256, 4),
            (128, 128, 4, 8, "SW_4K_S", 8, 12288, 1),
            (128, 128, 4, 16, "SW_4K_S", 8, 24576, 2),
            (512, 512, 4, 8, "SW_4K_S", 10, 176128, 3),
            (2048, 1024, 4, 8, "SW_64K_S", 12, 1441792, 3),
        ]
        for w, h, block, bpe, mode, mips, size, first in cases:
            s = surface(w, h, block, block, bpe, mode, mips)
            self.assertEqual(s.size, size, (w, h, bpe, mode))
            self.assertEqual(s.first_tail, first, (w, h, bpe, mode))
            self.assertEqual(predicted_size(w, h, block, block, bpe, mode, mips), size)


class TestRoundTrip(unittest.TestCase):
    def check(self, w, h, bpe, mode, mips):
        s = surface(w, h, 1, 1, bpe, mode, mips)
        payload = bytearray(s.size)
        expected = []
        for level, mip in enumerate(s.mips):
            linear = gradient(mip.width, mip.height, bpe, seed=level)
            expected.append(linear)
            encoded = s.encode_mip(linear, level)
            for i, value in enumerate(encoded):
                payload[i] |= value
        for level in range(mips):
            got = s.decode_mip(bytes(payload), level)
            self.assertEqual(got, expected[level], (w, h, bpe, mode, level))

    def test_4k_roundtrip_tail(self):
        self.check(128, 128, 4, "SW_4K_S", 8)

    def test_4k_roundtrip_16bpe(self):
        self.check(256, 256, 16, "SW_4K_S", 9)

    def test_64k_roundtrip(self):
        self.check(1024, 512, 8, "SW_64K_S", 11)

    def test_64k_d_roundtrip(self):
        self.check(1024, 512, 8, "SW_64K_D", 11)
        self.check(512, 512, 16, "SW_64K_D", 10)

    def test_non_power_two(self):
        self.check(96, 64, 4, "SW_4K_S", 7)

    def test_wrong_swizzle_does_not_roundtrip(self):
        s = surface(256, 256, 1, 1, 4, "SW_4K_S", 9)
        linear = gradient(s.mips[0].width, s.mips[0].height, 4)
        encoded = s.encode_mip(linear, 0)
        wrong = surface(256, 256, 1, 1, 4, "SW_64K_S", 9)
        # The 64K layout needs a larger surface; compare the common prefix.
        got = wrong.decode_mip(encoded.ljust(wrong.size, b"\0"), 0)
        different = sum(a != b for a, b in zip(got, linear))
        self.assertGreater(different / len(linear), 0.5)


class TestBlockDecoding(unittest.TestCase):
    def test_bc3_reads_alpha_then_four_colour_data_in_each_block(self):
        first = bytes.fromhex("4d00000000000000 1f0000f8ffffffff")
        second = bytes.fromhex("c900000000000000 e007000000000000")
        image = decode_linear(FORMATS["BC3"], first + second, 8, 4)
        self.assertTrue(np.all(image[:, :4] == (170, 0, 85, 77)))
        self.assertTrue(np.all(image[:, 4:] == (0, 255, 0, 201)))

    def test_bc5_reads_red_then_green_in_each_block(self):
        first = bytes.fromhex("1f00000000000000 3f00000000000000")
        second = bytes.fromhex("7f00000000000000 fb00000000000000")
        image = decode_linear(FORMATS["BC5"], first + second, 8, 4)
        self.assertTrue(np.all(image[:, :4] == (31, 63, 0, 255)))
        self.assertTrue(np.all(image[:, 4:] == (127, 251, 0, 255)))


class TestControls(unittest.TestCase):
    def test_wrong_pitch_rejected(self):
        s = surface(512, 512, 4, 4, 16, "SW_4K_S", 10)
        required = s.required_pitch(0)
        s.validate_pitch(required)
        with self.assertRaises(PitchMismatch):
            s.validate_pitch(required + 16)
        with self.assertRaises(PitchMismatch):
            s.validate_pitch(required + 1)

    def test_wrong_pitch_metric(self):
        w = h = 256
        good = surface(w, h, 1, 1, 4, "SW_4K_S", 8)
        shifted = surface(w, h, 1, 1, 4, "SW_4K_S", 8, tiles_per_row_delta=1)
        linear = gradient(good.mips[0].width, good.mips[0].height, 4)
        encoded = good.encode_mip(linear, 0)
        a = decode_linear(FORMATS["RGBA8"], good.decode_mip(encoded, 0), w, h)
        b = decode_linear(FORMATS["RGBA8"], shifted.decode_mip(
            encoded.ljust(shifted.slice_size * 3, b"\0"), 0), w, h)
        from formats import boundary_mae
        self.assertLess(boundary_mae(a, 4), 20.0)
        self.assertGreater(boundary_mae(b, 4), boundary_mae(a, 4) * 1.2)
        mismatch = sum(x != y for x, y in zip(a.tobytes(), b.tobytes()))
        self.assertGreater(mismatch / a.nbytes, 0.1)

    def test_unsupported_mode_refused(self):
        for mode in ("SW_256_S", "SW_256_D", "SW_VAR", "LINEAR", "SW_4K_S_X",
                     "SW_64K_S_T"):
            with self.assertRaises(Unsupported):
                surface(128, 128, 4, 4, 8, mode, 4)

    def test_descriptor_dxgi_mask(self):
        from formats import DECODABLE, descriptor_dxgi, descriptor_flag, format_for_dxgi
        # 0x0220023b -> BC1; 0x02200313 -> BC7; 0x012000e0 -> RGBA8
        self.assertEqual(descriptor_dxgi(0x0220023b), 71)
        self.assertEqual(descriptor_dxgi(0x02200313), 98)
        self.assertEqual(descriptor_dxgi(0x012000e0), 28)
        # bit 10 is a flag: 0x0a401711 -> 0x7f mask = 98 (BC7), 0xff mask = 226
        self.assertEqual((0x0a401711 >> 3) & 0xFF, 226)
        self.assertEqual(descriptor_dxgi(0x0a401711), 98)
        self.assertEqual(descriptor_flag(0x0a401711), 1)
        self.assertEqual(format_for_dxgi(71).name, "BC1")
        self.assertEqual(format_for_dxgi(98).name, "BC7")
        self.assertEqual(format_for_dxgi(28).name, "RGBA8")
        # A8/RGBA8/BGRA8 are verified in the 2026-11-22 pass; the remaining
        # uncompressed layouts stay out of the decode path.
        self.assertIn("RGBA8", DECODABLE)
        self.assertIn("BGRA8", DECODABLE)
        self.assertIn("A8", DECODABLE)
        self.assertNotIn("R16F", DECODABLE)
        self.assertNotIn("RGBA16F", DECODABLE)
        self.assertNotIn("BC6H", DECODABLE)

    def test_unsupported_bpe_refused(self):
        with self.assertRaises(Unsupported):
            surface(128, 128, 4, 4, 3, "SW_4K_S", 4)

    def test_mip_tail_pitch_has_no_pitch(self):
        s = surface(128, 128, 4, 4, 8, "SW_4K_S", 8)
        with self.assertRaises(PitchMismatch):
            s.validate_pitch(32, level=s.first_tail)


if __name__ == "__main__":
    unittest.main()
