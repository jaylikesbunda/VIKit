"""Independent address/atomic expectations and LLVM controls for LDS forms."""
import argparse
import contextlib
import io
import json
from pathlib import Path
import struct
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shader-decode"))
import lds_selftest as fixture
import llvm_mc
import rdna2
import translate

END = bytes.fromhex("000081bf")


class LdsTests(unittest.TestCase):
    @unittest.skipUnless(llvm_mc.available(),
                         "LLVM-C.dll with the AMDGPU target is required")
    def test_llvm_ds_forms(self):
        forms = [fixture.ds(0x0E, 1, 2, 3, offset0=1, offset1=2),
                 fixture.ds(0x0F, 1, 2, 3, offset0=0, offset1=1),
                 fixture.ds(0x37, 4, dst=4, offset0=1, offset1=64),
                 fixture.ds(0x00, 7, 2)]
        with llvm_mc.LLVMDisassembler() as llvm:
            for code in forms:
                ins, _ = rdna2.decode(code + END)
                _, length, text = llvm.disassemble(code)[0]
                self.assertEqual(ins.size, length)
                self.assertEqual(" ".join(ins.text().split()), " ".join(text.split()))

    def test_reference_known_values_both_pair_forms_and_mutation(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            for name, st64, mutate in (("normal", False, False), ("mut", False, True)):
                d = root / name
                fixture.write(d, fixture.build(st64, mutate), name)
                args = argparse.Namespace(outdir=str(d), tex="1x1", dispatch="1,1,1",
                                          out=str(d / "cpu.bin"), buf_stride=None,
                                          cbv_float=False, cbv_file=None, sampler_filter=None)
                with contextlib.redirect_stdout(io.StringIO()):
                    self.assertIsNone(translate.cmd_reference(args))
                data = (d / "cpu.bin").read_bytes()
                self.assertEqual(len(data), 4096)
                total = sum(i + (2 if mutate else 1) for i in range(64))
                for i in range(64):
                    self.assertEqual(struct.unpack_from("<4I", data, i * 16),
                                     (i + 1, i + 2, total, 0x7FF0))

    def test_allocation_gate(self):
        insts = rdna2.decode(fixture.build())
        for rsrc2 in ("0x2", hex((65 << 15) | 2)):
            with self.subTest(rsrc2=rsrc2), self.assertRaises(translate.Refused):
                translate.checked_lds_bytes({"fssm_rsrc2": rsrc2}, insts)
        self.assertEqual(translate.checked_lds_bytes({"fssm_rsrc2": hex((64 << 15) | 2)}, insts), 32768)

    def test_proof_rejects_mismatched_fssm_allocation(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "fixture"
            fixture.write(d, fixture.build(), "fixture")
            args = argparse.Namespace(outdir=str(d), uav=None, space=1, buf_stride=None)
            with contextlib.redirect_stdout(io.StringIO()):
                self.assertEqual(translate.cmd_translate(args), 0)
                self.assertEqual(translate.cmd_verify(args), 0)
                fssm = bytearray((d / "fssm.bin").read_bytes())
                fssm[0x138:0x13C] = ((32 << 15) | 2).to_bytes(4, "little")
                (d / "fssm.bin").write_bytes(fssm)
                self.assertEqual(translate.cmd_verify(args), 3)

    def test_reference_refuses_out_of_bounds_and_divergent_barriers(self):
        with tempfile.TemporaryDirectory() as tmp:
            d = Path(tmp) / "fixture"
            fixture.write(d, fixture.build(), "fixture")
            args = argparse.Namespace(outdir=str(d), tex="1x1", dispatch="1,1,1",
                                      out=str(d / "cpu.bin"), buf_stride=None,
                                      cbv_float=False, cbv_file=None, sampler_filter=None)
            meta = json.loads((d / "meta.json").read_text())
            meta["fssm_rsrc2"] = hex((1 << 15) | 2)
            (d / "meta.json").write_text(json.dumps(meta))
            with self.assertRaisesRegex(RuntimeError, "LDS access exceeds FSSM allocation"):
                translate.cmd_reference(args)
            meta["fssm_rsrc2"] = hex((64 << 15) | 2)
            (d / "meta.json").write_text(json.dumps(meta))

            def nonconverged(_self, _gid, tids):
                yield 0x10 if tids[0][0] == 0 else 0x20

            with patch.object(rdna2.WaveInterpreter, "run_wave_steps", nonconverged):
                with self.assertRaisesRegex(translate.Refused, "did not converge"):
                    translate.cmd_reference(args)

    def test_pair_destination_overflow_is_refused(self):
        with self.assertRaisesRegex(rdna2.Unsupported, "destination exceeds v255"):
            rdna2.decode(fixture.ds(0x37, 0, dst=255) + END)

    def test_pair_write_same_address_is_refused(self):
        for op in (0x0E, 0x0F):
            with self.subTest(op=op), self.assertRaisesRegex(rdna2.Unsupported, "distinct offsets"):
                rdna2.decode(fixture.ds(op, 0, 1, 2, offset0=7, offset1=7) + END)

    def test_existing_unverified_lds_forms_remain_refused(self):
        for opcode in (0x0F, 0x38, 0x01, 0x20):
            with self.subTest(opcode=opcode):
                ins, _ = rdna2.decode(fixture.ds(opcode, 0, offset1=1) + END)
                with self.assertRaises(translate.Refused):
                    translate.require_checked_lds([ins])


if __name__ == "__main__":
    unittest.main()
