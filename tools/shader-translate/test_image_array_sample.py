"""GFX10 2D-array / sample MIMG decode (image_sample, image_sample_c_lz).

The shipped target title post-process PS use `image_sample` (0x20) and
`image_sample_lz` (0x27) with dim=5 (2D array), plus `image_sample_c_lz`
(0x2f).  These tests pin the decoder's address-word accounting so a change
cannot silently widen or narrow the register window.
"""
import struct
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shader-decode"))

import rdna2

END = b"\x00\x00\x81\xbf"
VDATA = 8


def mimg(op, dim, addrs, *, nsa=0, dmask=15, unorm=True):
    w0 = ((0x3C << 26) | (op << 18) | (dim << 3) | (nsa << 1) |
          (dmask << 8) | (int(unorm) << 12))
    w1 = addrs[0] | (VDATA << 8)
    if nsa:
        packed = sum(v << (8 * i) for i, v in enumerate(addrs[1:]))
        return struct.pack("<III", w0, w1, packed)
    return struct.pack("<II", w0, w1)


class ImageArraySampleTests(unittest.TestCase):
    def _decode(self, code):
        ins, _ = rdna2.decode(code + END)
        return ins

    def test_image_sample_2d(self):
        ins = self._decode(mimg(0x20, 1, [4]))
        self.assertEqual(ins.name, "image_sample")
        self.assertEqual(ins.extra["dim"], 1)
        self.assertEqual(ins.extra["nsa"], 0)

    def test_image_sample_lz_2d_array(self):
        ins = self._decode(mimg(0x27, 5, [6]))
        self.assertEqual(ins.name, "image_sample_lz")
        self.assertEqual(ins.extra["dim"], 5)
        self.assertEqual(ins.extra["addrs"], [6])

    def test_image_sample_c_lz_2d_array(self):
        ins = self._decode(mimg(0x2f, 5, [9]))
        self.assertEqual(ins.name, "image_sample_c_lz")
        self.assertEqual(ins.extra["dim"], 5)

    def test_image_load_2d_array(self):
        ins = self._decode(mimg(0x00, 5, [2]))
        self.assertEqual(ins.name, "image_load")
        self.assertEqual(ins.extra["dim"], 5)

    def test_image_sample_array_nsa_addresses(self):
        ins = self._decode(mimg(0x20, 5, [7, 11, 13], nsa=1))
        self.assertEqual(ins.extra["nsa"], 1)
        self.assertEqual(ins.extra["addrs"], [7, 11, 13])

    def test_unknown_dimension_still_refused(self):
        with self.assertRaises(rdna2.Unsupported):
            self._decode(mimg(0x20, 3, [1, 2, 3]))


if __name__ == "__main__":
    unittest.main()
