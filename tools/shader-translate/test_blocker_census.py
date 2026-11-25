"""Controls for blocker enumeration and incomplete-analysis accounting."""
import json
import sys
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "shader-decode"))
import blocker_census as census
import image_1d_selftest as fixture
import llvm_mc
import plan_blockers as plan
import rdna2


def listing(code):
    with llvm_mc.LLVMDisassembler() as llvm:
        return [[off, code[off:off + size].hex(), text]
                for off, size, text in llvm.disassemble(code)]


LLVM_OK = llvm_mc.available()


@unittest.skipUnless(LLVM_OK, "LLVM-C.dll with the AMDGPU target is required")
class CensusTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        path = Path(self.tmp.name)
        fixture.write(path, False)
        d = path / "image_1d_load"
        self.code = (d / "code.bin").read_bytes()
        self.meta = json.loads((d / "meta.json").read_text(encoding="utf-8"))
        self.abi = rdna2.launch_abi((d / "fssm.bin").read_bytes())

    def tearDown(self):
        self.tmp.cleanup()

    def test_admitted_program_has_complete_empty_blockers(self):
        blockers, incomplete, admission = census.analyse(
            self.meta, self.code, self.abi, listing(self.code), [], False)
        self.assertEqual((blockers, incomplete, admission), ({}, [], "strict"))

    def test_multiple_unsupported_instructions_and_tiers(self):
        sin = (0x7E000000 | (0x35 << 9) | 256).to_bytes(4, "little")
        cos = (0x7E000000 | (0x36 << 9) | 256).to_bytes(4, "little")
        atomic = (0xE0000000 | (0x3b << 18)).to_bytes(4, "little") + bytes(4)
        code = self.code[:-4] + sin + cos + atomic + self.code[-4:]
        llvm = listing(code)
        strict, incomplete, admitted = census.analyse(self.meta, code, self.abi, llvm, [], False)
        exp, exp_incomplete, _ = census.analyse(self.meta, code, self.abi, llvm, [], True)
        self.assertTrue({"decode VOP1 0x35", "decode VOP1 0x36", "decode MUBUF 0x3b"}
                        <= strict.keys(), strict)
        self.assertNotIn("decode VOP1 0x35", exp)
        self.assertNotIn("decode VOP1 0x36", exp)
        self.assertIn("decode MUBUF 0x3b", exp)
        self.assertTrue(incomplete and exp_incomplete)
        self.assertIsNone(admitted)

    def test_lds_gate_is_counted_after_unsupported_instruction(self):
        sin = (0x7E000000 | (0x35 << 9) | 256).to_bytes(4, "little")
        ds = ((0x36 << 26) | (0x0F << 18) | (1 << 8)).to_bytes(4, "little") + bytes(4)
        code = self.code[:-4] + sin + ds + self.code[-4:]
        blockers, incomplete, admission = census.analyse(
            self.meta, code, self.abi, listing(code), [], False)
        self.assertIn("decode VOP1 0x35", blockers)
        self.assertIn("lds ds_write2st64_b32", blockers)
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_mimg_form_keys_distinguish_dimension_and_flags(self):
        err = rdna2.Unsupported(0, "MIMG", 0, "(unsupported form)")
        def raw(dim, a16):
            return (((0x3C << 26) | (dim << 3)).to_bytes(4, "little")
                    + (a16 << 30).to_bytes(4, "little"))
        self.assertNotEqual(census.decode_key(raw(0, 0), "MIMG", 0, err, "(unsupported form)"),
                            census.decode_key(raw(1, 0), "MIMG", 0, err, "(unsupported form)"))
        self.assertNotEqual(census.decode_key(raw(1, 0), "MIMG", 0, err, "(unsupported form)"),
                            census.decode_key(raw(1, 1), "MIMG", 0, err, "(unsupported form)"))

    def test_unsupported_operand_key_is_not_enclosing_opcode(self):
        err = rdna2.Unsupported(0, "operand", 0xE9, "(special register not modelled)")
        key = census.decode_key(b"\x00" * 4, "VOP1", 1, err,
                                "(special register not modelled)")
        self.assertEqual(key, "decode operand 0xe9")

    def test_shadow_finds_multiple_descriptor_failures_after_vector_blocker(self):
        ins = next(i for i in rdna2.decode(self.code) if i.name == "image_load")
        load = self.code[ins.offset:ins.offset + ins.size]
        w1 = int.from_bytes(load[4:], "little")
        second = load[:4] + ((w1 & ~(31 << 16)) | (2 << 16)).to_bytes(4, "little")
        sin = (0x7E000000 | (0x35 << 9) | 256).to_bytes(4, "little")
        code = self.code[:4] + sin + load + second + self.code[-4:]
        blockers, incomplete, admission = census.analyse(
            self.meta, code, self.abi, listing(code), [], False)
        self.assertEqual(blockers["descriptor image is not one T#"]["count"], 2)
        self.assertIn("decode VOP1 0x35", blockers)
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_shadow_does_not_guess_after_unknown_scalar_write(self):
        ins = next(i for i in rdna2.decode(self.code) if i.name == "image_load")
        load = self.code[ins.offset:ins.offset + ins.size]
        vop3 = ((0x35 << 26) | (0x1B4 << 16)).to_bytes(4, "little") + bytes(4)
        code = self.code[:4] + vop3 + load + self.code[-4:]
        blockers, incomplete, admission = census.analyse(
            self.meta, code, self.abi, listing(code), [], False)
        self.assertIn("decode VOP3 0x1b4", blockers)
        self.assertNotIn("descriptor image is not one T#", blockers)
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_lowering_modifier_is_found_after_decode_blocker(self):
        mul_clamp = bytes.fromhex("008007d500030200")
        log_div2 = bytes.fromhex("0000a7d500010018")
        code = self.code[:-4] + mul_clamp + log_div2 + self.code[-4:]
        blockers, incomplete, admission = census.analyse(
            self.meta, code, self.abi, listing(code), [], False)
        self.assertIn("decode VOP3 0x1a7 (e64 log only supports src0 abs/neg)", blockers)
        self.assertNotIn("lowering modifiers on v_mul_legacy_f32_e64 not modelled", blockers)
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_binding_assignment_is_checked_past_neutral_decode_blocker(self):
        self.meta["psv0_bindings"][0]["kind"] = 2
        log_div2 = bytes.fromhex("0000a7d500010018")
        code = self.code[:-4] + log_div2 + self.code[-4:]
        blockers, incomplete, admission = census.analyse(
            self.meta, code, self.abi, listing(code), [], False)
        self.assertIn("decode VOP3 0x1a7 (e64 log only supports src0 abs/neg)", blockers)
        self.assertIn("descriptor has no PSV0 candidate", blockers)
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_bad_boundary_never_counts_as_complete(self):
        llvm = listing(self.code)
        llvm[0][1] = "ffffffff"
        _, incomplete, admitted = census.analyse(self.meta, self.code, self.abi, llvm, [], False)
        self.assertTrue(any("boundary" in reason for reason in incomplete))
        self.assertIsNone(admitted)

    def test_failed_binding_is_incomplete_and_not_admitted(self):
        self.meta["psv0_bindings"][0]["kind"] = 2
        blockers, incomplete, admission = census.analyse(
            self.meta, self.code, self.abi, listing(self.code), [], False)
        self.assertIn("descriptor has no PSV0 candidate", blockers)
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_missing_metadata_cannot_be_assumed_synthetic(self):
        self.meta["psv0_bindings"] = []
        blockers, incomplete, admission = census.analyse(
            self.meta, self.code, self.abi, listing(self.code), [], False,
            ["PSV0 unavailable and audited binding list is incomplete"])
        self.assertEqual(blockers, {})
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_full_stream_decode_disagreement_is_incomplete(self):
        err = rdna2.Unsupported(8, "VOP3", 0x100, "(disagreement)")
        with patch.object(census.tr, "translate", side_effect=err):
            blockers, incomplete, admission = census.analyse(
                self.meta, self.code, self.abi, listing(self.code), [], False)
        self.assertEqual(blockers, {})
        self.assertTrue(any("full-stream decoder disagrees" in reason for reason in incomplete))
        self.assertIsNone(admission)

    def test_unaccounted_translator_refusal_is_not_empty_complete(self):
        with patch.object(census.tr, "translate", side_effect=census.tr.Refused("later gate")):
            blockers, incomplete, admission = census.analyse(
                self.meta, self.code, self.abi, listing(self.code), [], False)
        self.assertIn("translation later gate", blockers)
        self.assertTrue(incomplete)
        self.assertIsNone(admission)

    def test_greedy_does_not_claim_incomplete_completion(self):
        def record(keys, incomplete):
            return {"blockers": dict.fromkeys(keys), "admission": None,
                    "incomplete_reasons": ["unknown"] if incomplete else []}
        rows = [record(["decode SOP1 0x14", "decode SOP1 0x47"], False),
                record(["decode SOP1 0x14", "decode SOP1 0x47"], True),
                record(["other"], True)]
        picks = plan.curve(rows)
        self.assertEqual(picks[0]["confirmed_increment"], 1)
        self.assertEqual(picks[0]["known_only_increment"], 2)
        self.assertEqual(picks[0]["keys"], ["decode SOP1 0x14", "decode SOP1 0x47"])
        self.assertEqual(picks[1]["confirmed_increment"], 0)


class CheckpointTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.path = Path(self.tmp.name)
        self.rows = {"a": {"payload_offset": "0x1"}, "b": {"payload_offset": "0x2"}}
        self.identity = {"schema": 1, "source": "abc"}

    def tearDown(self):
        self.tmp.cleanup()

    def item(self, sha):
        rec = {"sha256": sha, "offset": self.rows[sha]["payload_offset"],
               "blockers": {}, "incomplete_reasons": [], "admission": "strict"}
        return {"sha256": sha, "strict": rec, "experimental": dict(rec)}

    def test_resume_repairs_only_partial_final_line(self):
        c = census.Checkpoint(self.path, self.identity, self.rows)
        c.append(self.item("a"))
        c.close()
        with (self.path / "checkpoints.jsonl").open("ab") as f:
            f.write(b'{"sha256":"b"')
        c = census.Checkpoint(self.path, self.identity, self.rows)
        self.assertEqual(set(c.completed), {"a"})
        c.append(self.item("b"))
        c.close()
        c = census.Checkpoint(self.path, self.identity, self.rows)
        self.assertEqual(set(c.completed), {"a", "b"})
        c.close()

    def test_identity_mismatch_refused(self):
        c = census.Checkpoint(self.path, self.identity, self.rows)
        c.append(self.item("a"))
        c.close()
        with self.assertRaisesRegex(ValueError, "identity differs"):
            census.Checkpoint(self.path, {"schema": 1, "source": "changed"}, self.rows)

    def test_duplicate_or_corrupt_complete_line_refused(self):
        c = census.Checkpoint(self.path, self.identity, self.rows)
        c.append(self.item("a"))
        with self.assertRaisesRegex(ValueError, "duplicate"):
            c.append(self.item("a"))
        c.close()
        with (self.path / "checkpoints.jsonl").open("ab") as f:
            f.write(b"not json\n")
        with self.assertRaisesRegex(ValueError, "corrupt"):
            census.Checkpoint(self.path, self.identity, self.rows)


if __name__ == "__main__":
    unittest.main()
