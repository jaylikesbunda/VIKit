"""Bounded 1D image-load decoder tests, including LLVM disassembly."""
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shader-decode"))
import image_1d_selftest as fixture
import llvm_mc
import rdna2
import translate


class Image1DTests(unittest.TestCase):
    @unittest.skipUnless(llvm_mc.available(),
                         "LLVM-C.dll with the AMDGPU target is required")
    def test_llvm_and_operands(self):
        code = fixture.build()
        decoded = rdna2.decode(code)
        ins = next(i for i in decoded if i.name == "image_load")
        with llvm_mc.LLVMDisassembler() as llvm:
            row = next(r for r in llvm.disassemble(code) if r[0] == ins.offset)
        self.assertEqual(ins.size, row[1])
        self.assertEqual(ins.extra["dim"], 0)
        self.assertEqual(ins.extra["addrs"], [0])
        self.assertEqual(" ".join(ins.text().split()), " ".join(row[2].split()))

    def test_unsupported_1d_variants(self):
        code = bytearray(fixture.build())
        off = next(i.offset for i in rdna2.decode(code) if i.name == "image_load")
        cases = [
            (off + 1, 0x00, 0x10),   # clear unorm
            (off, 0x02, 0x02),       # NSA
            (off + 7, 0x80, 0x00),   # d16
            (off + 7, 0x40, 0x00),   # a16
            (off + 2, 0x20, 0x00),   # image_store
        ]
        for pos, set_bits, clear_bits in cases:
            mutated = bytearray(code)
            mutated[pos] = (mutated[pos] & ~clear_bits) | set_bits
            with self.subTest(position=pos, mask=set_bits, clear=clear_bits):
                with self.assertRaises(rdna2.Unsupported):
                    rdna2.decode(mutated)

    def test_wrong_resource_dimension_refused(self):
        code = fixture.build()
        fssm = bytearray(0x200)
        fssm[0x138:0x13C] = (2 | (1 << 11)).to_bytes(4, "little")
        fssm[0x13C:0x140] = (8).to_bytes(4, "little")
        meta = {
            "name": "synthetic", "payload_offset": "0x0", "code_sha256": "0" * 64,
            "psv0_thread_group": [8, 8, 1], "fssm_rsrc2": "0x802", "image_view": "float",
            "psv0_bindings": [
                {"type": 3, "space": 1, "low": 267, "high": 267, "kind": 2},
                {"type": 6, "space": 1, "low": 19, "high": 19, "kind": 2},
            ],
        }
        with self.assertRaisesRegex(translate.Refused, "0 candidates"):
            translate.translate(meta, code, rdna2.launch_abi(fssm))
        meta["psv0_bindings"][0]["kind"] = 1
        del meta["image_view"]
        with self.assertRaisesRegex(translate.Refused, "explicit numeric image view"):
            translate.translate(meta, code, rdna2.launch_abi(fssm))


if __name__ == "__main__":
    unittest.main()
