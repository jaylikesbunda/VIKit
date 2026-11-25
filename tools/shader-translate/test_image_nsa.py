"""Packed NSA controls against LLVM's gfx1013 wave32 disassembler."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shader-decode"))

import image_nsa_selftest as fixture
import llvm_mc
import rdna2

END = b"\x00\x00\x81\xbf"


class ImageNsaTests(unittest.TestCase):
    @unittest.skipUnless(llvm_mc.available(),
                         "LLVM-C.dll with the AMDGPU target is required")
    def test_llvm_and_decoded_registers(self):
        cases = [
            (fixture.mimg(0, 10, [9, 4], 4, unorm=True), [9, 4]),
            (fixture.mimg(8, 10, [2, 9], 16, unorm=True), [2, 9]),
            (fixture.mimg(0x24, 10, [7, 8, 22], 4, sampler=24), [7, 8, 22]),
        ]
        with llvm_mc.LLVMDisassembler() as llvm:
            for code, addresses in cases:
                with self.subTest(addresses=addresses):
                    ins, _ = rdna2.decode(code + END)
                    row, = llvm.disassemble(code)
                    self.assertEqual(ins.size, row[1])
                    self.assertEqual(ins.extra["addrs"], addresses)
                    self.assertEqual(" ".join(ins.text().split()), " ".join(row[2].split()))

    def test_nsa_padding_does_not_add_operands(self):
        code = fixture.mimg(0x24, 10, [7, 8, 22, 123, 234], 4, sampler=24)
        ins, _ = rdna2.decode(code + END)
        self.assertEqual(ins.extra["addrs"], [7, 8, 22])

    def test_excess_nsa_and_truncated_word_refused(self):
        code = bytearray(fixture.mimg(0x24, 10, [7, 8, 22], 4, sampler=24))
        with self.assertRaises(rdna2.Unsupported):
            rdna2.decode(code[:-4])
        code[0] = (code[0] & ~6) | 4
        with self.assertRaises(rdna2.Unsupported):
            rdna2.decode(code + b"\0" * 4 + END)


if __name__ == "__main__":
    unittest.main()
