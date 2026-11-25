"""Synthetic controls for the Wave32/Wave64 classifier.

These are authored instruction listings (raw gfx1013 words), not shipped
programs and not translations.  They pin the exact classification rules and
the instruction-size walker.  ``test_real_corpus_smoke`` is a read-only,
bounded check against the shipped archive when it is present.
"""
import struct
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import wave_classify as wc  # noqa: E402

ARCHIVE = Path(r"./package/shaders.rpf")
PROGRAMS = Path(r"./extract/shader-xdat/programs.tsv")

END = struct.pack("<I", 0xBF810000)            # s_endpgm


# ---------------------------------------------------------------- builders
def sop1(op, sdst, ssrc0, literal=None):
    w0 = (0x17D << 23) | (sdst << 16) | (op << 8) | ssrc0
    out = struct.pack("<I", w0)
    if literal is not None:
        out += struct.pack("<I", literal)
    return out


def sop2(op, sdst, s0, s1, literal=None):
    w0 = (0x2 << 30) | (op << 23) | (sdst << 16) | (s1 << 8) | s0
    out = struct.pack("<I", w0)
    if literal is not None:
        out += struct.pack("<I", literal)
    return out


def sopc(op, s0, s1):
    w0 = (0x17E << 23) | (op << 16) | (s1 << 8) | s0
    return struct.pack("<I", w0)


def vop3(op, vdst, src0=256, src1=256, src2=0, literal=None):
    w0 = (0x35 << 26) | (op << 16) | vdst
    w1 = (src0 & 0x1FF) | ((src1 & 0x1FF) << 9) | ((src2 & 0x1FF) << 18)
    out = struct.pack("<II", w0, w1)
    if literal is not None:
        out += struct.pack("<I", literal)
    return out


def vop2(op, vdst, src0=256, src1=0):
    w0 = (op << 25) | (vdst << 17) | (src0 & 0x1FF) | ((src1 & 0xFF) << 9)
    return struct.pack("<I", w0)


def vopc(op, src0=256, src1=0):
    w0 = (0x3E << 25) | (op << 17) | (src0 & 0x1FF) | ((src1 & 0xFF) << 9)
    return struct.pack("<I", w0)


def ds(op, vdst, vaddr, offset):
    w0 = (0x36 << 26) | (op << 18) | (offset & 0xFFFF)
    w1 = ((vdst & 0xFF) << 24) | (vaddr & 0xFF)
    return struct.pack("<II", w0, w1)


def bitmask(and_m, or_m, xor_m):
    return (and_m | (or_m << 5) | (xor_m << 10)) & 0x7FFF


SWIZZLE_SWAP1 = bitmask(0x1F, 0, 1)            # crosses 31/32 under flat 64
SWIZZLE_QUAD = 0x8000 | (0 << 0) | (1 << 2) | (2 << 4) | (3 << 6)  # intra-4
UNKNOWN_WORD = struct.pack("<I", 0xFC000000)   # top6 0x3F: no encoding class


def classify(words):
    return wc.classify_code(words + END)


class TestWalk(unittest.TestCase):
    def test_sizes_and_offsets(self):
        code = (sop2(0x0F, 126, 0, 0)        # s_and_b64 exec, s0, s0   (4)
                + vop2(0x01, 1, 256, 0)      # v_cndmask_b32_e32        (4)
                + vop3(0x366, 1)             # v_mbcnt_hi_u32_b32       (8)
                + ds(0x35, 1, 0, SWIZZLE_QUAD)   # ds_swizzle_b32     (8)
                + END)
        insts, stop = wc.walk(code)
        self.assertIsNone(stop)
        self.assertEqual([i.offset for i in insts], [0, 4, 8, 16, 24])
        self.assertEqual([i.size for i in insts], [4, 4, 8, 8, 4])
        self.assertEqual(insts[-1].enc, "SOPP")
        self.assertEqual(insts[-1].op, 0x01)

    def test_sop1_literal_is_eight_bytes(self):
        code = sop1(0x03, 5, 255, literal=0x1234) + END
        insts, _ = wc.walk(code)
        self.assertEqual(insts[0].size, 8)

    def test_vop3_literal_is_twelve_bytes(self):
        code = vop3(0x101, 1, src0=255, src1=256) + struct.pack("<I", 7) + END
        insts, _ = wc.walk(code)
        self.assertEqual(insts[0].size, 12)

    def test_unknown_encoding_stops_walk(self):
        insts, stop = wc.walk(UNKNOWN_WORD + END)
        self.assertIsNotNone(stop)
        self.assertIn("unknown encoding", stop)
        self.assertEqual(insts[0].size, -1)


class TestClassification(unittest.TestCase):
    def assertClass(self, result, expected):
        self.assertEqual(result["wave_class"], expected,
                         msg=f"evidence={result['evidence']}")

    def test_mbcnt_hi_dependent(self):
        r = classify(vop3(0x366, 1))
        self.assertClass(r, "wave64_dependent")
        self.assertEqual(r["strong_rules"], ["mbcnt_hi"])
        self.assertTrue(r["refusal_reasons"])

    def test_mbcnt_lo_only_safe(self):
        r = classify(vop3(0x365, 1))
        self.assertClass(r, "wave32_safe")
        self.assertEqual(r["safe_rules"], ["mbcnt_lo"])
        self.assertFalse(r["strong_rules"])

    def test_permlanex16_dependent(self):
        r = classify(vop3(0x378, 1))
        self.assertClass(r, "wave64_dependent")
        self.assertEqual(r["strong_rules"], ["permlanex16"])

    def test_readlane_lane_40_dependent(self):
        r = classify(vop3(0x360, 0, src0=256, src1=128 + 40))
        self.assertClass(r, "wave64_dependent")
        self.assertEqual(r["strong_rules"], ["readlane_lane_ge32"])

    def test_readlane_lane_8_safe(self):
        r = classify(vop3(0x360, 0, src0=256, src1=128 + 8))
        self.assertClass(r, "wave32_safe")
        self.assertEqual(r["safe_rules"], ["readlane_lane_lt32"])

    def test_readlane_dynamic_undetermined(self):
        r = classify(vop3(0x360, 0, src0=256, src1=5))   # lane in sgpr s5
        self.assertClass(r, "undetermined")
        self.assertEqual(r["weak_rules"], ["readlane_dynamic_lane"])

    def test_ds_swizzle_swap_crosses_dependent(self):
        r = classify(ds(0x35, 1, 0, SWIZZLE_SWAP1))
        self.assertClass(r, "wave64_dependent")
        self.assertEqual(r["strong_rules"], ["ds_swizzle_cross_half"])

    def test_ds_swizzle_quad_perm_safe(self):
        r = classify(ds(0x35, 1, 0, SWIZZLE_QUAD))
        self.assertClass(r, "wave32_safe")
        self.assertEqual(r["safe_rules"], ["ds_swizzle_intra32"])

    def test_exec64_mask_safe(self):
        r = classify(sop2(0x0F, 126, 0, 0))      # s_and_b64 exec, s0, s0
        self.assertClass(r, "wave32_safe")
        self.assertIn("exec64_mask", r["safe_rules"])

    def test_vcc64_mask_safe(self):
        r = classify(sop2(0x0F, 0, 106, 0))      # s_and_b64 s0, vcc, s0
        self.assertClass(r, "wave32_safe")
        self.assertIn("vcc64_mask", r["safe_rules"])

    def test_b64_pair_other_safe(self):
        r = classify(sop2(0x0F, 0, 2, 4))        # s_and_b64 s0, s2, s4
        self.assertClass(r, "wave32_safe")
        self.assertIn("b64_pair_other", r["safe_rules"])

    def test_exec_hi_write_dependent(self):
        r = classify(sop1(0x03, 127, 0))         # s_mov_b32 exec_hi, 0
        self.assertClass(r, "wave64_dependent")
        self.assertEqual(r["strong_rules"], ["exec_hi_write"])

    def test_exec_hi_read_dependent(self):
        r = classify(sop1(0x03, 5, 127))         # s_mov_b32 s5, exec_hi
        self.assertClass(r, "wave64_dependent")
        self.assertEqual(r["strong_rules"], ["exec_hi_read"])

    def test_vcc_hi_read_dependent(self):
        r = classify(sop1(0x03, 5, 107))         # s_mov_b32 s5, vcc_hi
        self.assertClass(r, "wave64_dependent")
        self.assertEqual(r["strong_rules"], ["vcc_hi_read"])

    def test_ballot_b64_reduce_undetermined(self):
        r = classify(sop1(0x10, 0, 106))         # s_bcnt1_i32_b64 s0, vcc
        self.assertClass(r, "undetermined")
        self.assertEqual(r["weak_rules"], ["ballot_b64_reduce"])

    def test_plain_not_wave64(self):
        r = classify(vop2(0x03, 1, 256, 0))      # v_add_f32_e32 v1, v0, v0
        self.assertClass(r, "not_wave64")
        self.assertFalse(r["is_wave64_entry"])

    def test_cndmask_is_info_only(self):
        r = classify(vop2(0x01, 1, 256, 0))      # v_cndmask_b32_e32
        self.assertClass(r, "not_wave64")
        self.assertIn("cndmask_mask", [e["rule"] for e in r["evidence"]])

    def test_unknown_stops_undetermined(self):
        r = wc.classify_code(UNKNOWN_WORD + END)
        self.assertClass(r, "undetermined")
        self.assertIn("not fully walked", " ".join(r["refusal_reasons"]))

    def test_strong_beats_weak(self):
        # dynamic readlane + mbcnt_hi -> dependent, not undetermined
        r = classify(vop3(0x366, 1) + vop3(0x360, 0, src0=256, src1=5))
        self.assertClass(r, "wave64_dependent")
        self.assertIn("mbcnt_hi", r["strong_rules"])

    def test_evidence_offsets_are_first_occurrence(self):
        code = vop3(0x366, 1) + vop3(0x366, 2)
        r = wc.classify_code(code + END)
        self.assertEqual(r["rule_counts"]["mbcnt_hi"], 2)
        mbcnt = [e for e in r["evidence"] if e["rule"] == "mbcnt_hi"][0]
        self.assertEqual(mbcnt["offset"], 0)

    def test_deterministic_sha(self):
        a = classify(vop3(0x366, 1))
        b = classify(vop3(0x366, 1))
        self.assertEqual(a["code_sha256"], b["code_sha256"])
        self.assertEqual(len(a["code_sha256"]), 64)


class TestCrosscheck(unittest.TestCase):
    def test_decoder_agrees_on_synthetic(self):
        code = sop2(0x0F, 126, 0, 0) + vop3(0x366, 1) + END
        r = wc.classify_code(code, crosscheck=True)
        cc = r["decode_crosscheck"]
        self.assertTrue(cc["decoded"], msg=cc)
        self.assertTrue(cc["agree"], msg=cc)
        self.assertEqual(cc["decoder_dependent_rules"], ["mbcnt_hi"])

    def test_decoder_agrees_on_weak_ballot(self):
        code = sop1(0x10, 0, 106) + END          # s_bcnt1_i32_b64 s0, vcc
        r = wc.classify_code(code, crosscheck=True)
        cc = r["decode_crosscheck"]
        self.assertTrue(cc["decoded"], msg=cc)
        self.assertTrue(cc["agree"], msg=cc)
        self.assertEqual(cc["decoder_weak_rules"], ["ballot_b64_reduce"])
        self.assertEqual(cc["decoder_dependent_rules"], [])


class TestRulesTable(unittest.TestCase):
    def test_rule_classes_valid(self):
        for rid, (cls, reason) in wc.RULES.items():
            self.assertIn(cls, ("dependent", "safe", "weak", "info"), rid)
            self.assertTrue(reason, rid)

    def test_b64_and_lane_sets_are_rules(self):
        for rid in wc.B64_RULES | wc.LANE_RULES:
            self.assertIn(rid, wc.RULES)

    def test_wave_class_codes_roundtrip(self):
        for name, code in wc.WAVE_CLASS_CODES.items():
            self.assertEqual(wc.WAVE_CLASSES[code], name)


@unittest.skipUnless(ARCHIVE.exists() and PROGRAMS.exists(),
                     "shipped archive not present")
class TestRealCorpusSmoke(unittest.TestCase):
    """Read-only bounded smoke over the shipped archive."""

    def test_first_spans_classify(self):
        import mmap
        import translate as tr
        unique, native = wc.load_unique_spans(str(PROGRAMS))
        self.assertEqual(len(unique), 15110)
        self.assertEqual(sum(native.values()), 26698)
        by_stage = {}
        for (stage, _sha), row in unique.items():
            by_stage.setdefault(stage, []).append(row)
        seen = {}
        with open(ARCHIVE, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
            for stage, rows in by_stage.items():
                rows = sorted(rows, key=lambda r: r["code_sha256"])[:2]
                for row in rows:
                    profile, _fp, progs, _raw = tr.load_program(
                        data, int(row["payload_offset"], 0), True)
                    prog, _ = progs[int(row.get("variant_index") or 0)]
                    res = wc.classify_code(prog.code, stage=stage)
                    self.assertIn(res["wave_class"], wc.WAVE_CLASSES)
                    self.assertIsNone(res["walk_stop"])
                    seen.setdefault(stage, []).append(res)
        # Every mesh program in the shipped set carries v_mbcnt_hi_u32_b32.
        for res in seen.get("ms", []):
            self.assertEqual(res["wave_class"], "wave64_dependent")
            self.assertIn("mbcnt_hi", res["strong_rules"])


if __name__ == "__main__":
    unittest.main()
