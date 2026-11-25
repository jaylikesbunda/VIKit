"""Controls for the PS/VS decoder families added in this pass.

Every family is pinned against authored instruction words (not shipped
programs), and each is checked in the layers it actually reaches:

  * decode: the exact field layout and the LLVM-style text,
  * execution: the WaveInterpreter value, where an exact rule exists,
  * lowering: the HLSL text `translate_wave` emits, where an exact rule exists,
  * or a refusal that names the instruction (never a bare encoding).

The authored words are not shipped programs and are never counted as one.
"""
import struct
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import rdna2  # noqa: E402
import translate as tr  # noqa: E402

END = bytes.fromhex("000081bf")          # s_endpgm


# ------------------------------------------------------------------ encoding
def _sopp(op, simm16=0):
    return 0xBF800000 | (op << 16) | simm16


def _vop1(op, dst, src0):
    return 0x7E000000 | (op << 9) | (dst << 17) | (src0 & 0x1FF)


def _vop3(op, dst, s0, s1, s2=0, abs_=0, opsel=0, clamp=0, omod=0, neg=0):
    w0 = (0x35 << 26) | (op << 16) | (abs_ << 8) | (opsel << 11) | (clamp << 15) | dst
    w1 = ((s0 & 0x1FF) | ((s1 & 0x1FF) << 9) | ((s2 & 0x1FF) << 18)
          | (omod << 27) | (neg << 29))
    return w0, w1


def _vop3p(op, dst, s0, s1, s2=0):
    w0 = (0x33 << 26) | (op << 16) | dst
    w1 = (s0 & 0x1FF) | ((s1 & 0x1FF) << 9) | ((s2 & 0x1FF) << 18)
    return w0, w1


def _vintrp(op, vdst, attr, chan, vsrc):
    return (0x32 << 26) | (op << 16) | (vdst << 18) | (attr << 10) | (chan << 8) | vsrc


def _sop1(op, sdst, ssrc0):
    return (0x17D << 23) | (op << 8) | (sdst << 16) | ssrc0


def _sop2(op, sdst, ssrc0, ssrc1):
    return (0x2 << 30) | (op << 23) | (sdst << 16) | ssrc1 << 8 | ssrc0


def _sopc(op, ssrc0, ssrc1):
    return (0x17E << 23) | (op << 16) | (ssrc1 << 8) | ssrc0


def code_of(words):
    flat = []
    for w in words:
        flat.extend(w if isinstance(w, (tuple, list)) else [w])
    return b"".join(struct.pack("<I", w) for w in flat)


def decode_one(words):
    return rdna2.decode(code_of(words) + END)[0]


def _abi():
    return rdna2.LaunchAbi(user_sgprs=0, tgid=(0, 0, 0), tidig_comp_cnt=-1,
                           numthreads_x=1)


def _meta():
    return {"name": "authored", "payload_offset": "0x0", "code_sha256": "authored",
            "psv0_thread_group": [64, 1, 1], "psv0_bindings": [], "fssm_rsrc2": "0x0"}


def _resources():
    return [{"role": "uav", "reg": 0, "space": 0, "name": "out", "cls": "buffer",
             "key": (0, 0), "synthetic": True}]


def run_wave(words, preload=None):
    code = code_of(words)
    insts = rdna2.decode(code)
    interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
    interp.run_wave((0, 0, 0), [(0, 0, 0)], preload=preload or {})
    return interp


def hlsl_of(words):
    code = code_of(words)
    insts = rdna2.decode(code)
    text, _insts, _res, _loads = tr.translate_wave(_meta(), code, _abi(), insts,
                                                   _resources())
    return text


# ---------------------------------------------------------------------- VINTRP
class VintrpTests(unittest.TestCase):
    def test_fields_and_text(self):
        # v_interp_p10_f32 v7, v3, attr2.z  /  v_interp_p2_f32  /  mov p10
        i = decode_one([_vintrp(0, 7, 2, 2, 3)])
        self.assertEqual((i.enc, i.op, i.name), ("VINTRP", 0, "v_interp_p10_f32"))
        self.assertEqual(i.dst, ("vgpr", 7, 1))
        self.assertEqual((i.extra["attr"], i.extra["chan"], i.extra["vsrc"]), (2, 2, 3))
        self.assertEqual((i.extra["attr_index"], i.extra["attr_component"]), (2, 2))
        self.assertEqual(i.srcs[0].kind, "vgpr")
        self.assertEqual(i.text(), "v_interp_p10_f32 v7, v3, attr2.z")

        j = decode_one([_vintrp(1, 9, 31, 3, 1)])
        self.assertEqual(j.name, "v_interp_p2_f32")
        self.assertEqual(j.text(), "v_interp_p2_f32 v9, v1, attr31.w")

        k = decode_one([_vintrp(2, 4, 0, 1, 1)])
        self.assertEqual(k.name, "v_interp_mov_f32")
        self.assertEqual(k.extra["param"], "p20")
        self.assertEqual(k.text(), "v_interp_mov_f32 v4, p20, attr0.y")

    def test_op3_is_not_an_opcode_slot(self):
        with self.assertRaisesRegex(rdna2.Unsupported, "VINTRP"):
            decode_one([_vintrp(3, 4, 0, 0, 0)])

    def test_interpreter_refuses_by_name(self):
        with self.assertRaisesRegex(RuntimeError, "v_interp_p10_f32"):
            run_wave([_sopp(0x20, 0x3), _vintrp(0, 1, 0, 0, 0), _sopp(0x01)])

    def test_lowering_refuses_by_name(self):
        with self.assertRaisesRegex(tr.Refused, "v_interp_p10_f32"):
            hlsl_of([_sopp(0x20, 0x3), _vintrp(0, 1, 0, 0, 0), _sopp(0x01)])


# ------------------------------------------------------- VOP3 16-bit interp
class Vop3InterpTests(unittest.TestCase):
    def test_p1ll_fields_and_text(self):
        # src0 carries ATTR[5:0], CHAN[7:6], HIGH[8]
        aw = 2 | (2 << 6) | (1 << 8)
        i = decode_one([_vop3(0x342, 10, aw, 256 + 0, 0)])
        self.assertEqual(i.name, "v_interp_p1ll_f16")
        self.assertEqual((i.extra["attr"], i.extra["chan"], i.extra["high"]), (2, 2, 1))
        self.assertEqual(i.text(), "v_interp_p1ll_f16 v10, v0, attr2.z high")
        self.assertEqual(i.srcs[0].kind, "vgpr")

    def test_p1lv_and_p2_take_a_third_operand(self):
        aw = 2 | (2 << 6)
        i = decode_one([_vop3(0x343, 6, aw, 256 + 1, 256 + 8)])
        self.assertEqual(i.name, "v_interp_p1lv_f16")
        self.assertEqual(i.text(), "v_interp_p1lv_f16 v6, v1, attr2.z, v8")
        j = decode_one([_vop3(0x35A, 9, aw, 256 + 1, 256 + 8)])
        self.assertEqual(j.name, "v_interp_p2_f16")
        self.assertEqual(j.text(), "v_interp_p2_f16 v9, v1, attr2.z, v8")
        # LLVM appends the "high" selector after the last explicit operand on
        # the four-operand forms.
        k = decode_one([_vop3(0x35A, 9, aw | (1 << 8), 256 + 1, 256 + 8)])
        self.assertEqual(k.text(), "v_interp_p2_f16 v9, v1, attr2.z, v8 high")

    def test_interpreter_refuses_by_name(self):
        aw = 2 | (2 << 6)
        with self.assertRaisesRegex(RuntimeError, "v_interp_p1ll_f16"):
            run_wave([_sopp(0x20, 0x3), _vop3(0x342, 3, aw, 256, 0), _sopp(0x01)])

    def test_lowering_refuses_by_name(self):
        aw = 2 | (2 << 6)
        with self.assertRaisesRegex(tr.Refused, "v_interp_p2_f16"):
            hlsl_of([_sopp(0x20, 0x3), _vop3(0x35A, 3, aw, 256, 257), _sopp(0x01)])


# --------------------------------------------------------- VOP3 v_mac_f32_e64
class MacTests(unittest.TestCase):
    def test_mac_is_dst_plus_product(self):
        pre = {1: 0x3FC00000, 2: 0x40200000, 3: 0x40000000}   # 1.5, 2.5, 2.0
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x11F, 3, 256 + 1, 256 + 2),
                        _sopp(0x01)], preload=pre)
        # 1.5*2.5 + 2.0 = 5.75
        self.assertEqual(got.last_v[0][3], 0x40B80000)

    def test_mac_matches_fmac_e64(self):
        pre = {1: 0x40490FDB, 2: 0xC0200000, 3: 0x3F800000}
        mac = run_wave([_sopp(0x20, 0x3), _vop3(0x11F, 3, 256 + 1, 256 + 2),
                        _sopp(0x01)], preload=pre)
        fmac = run_wave([_sopp(0x20, 0x3), _vop3(0x12B, 3, 256 + 1, 256 + 2),
                         _sopp(0x01)], preload=pre)
        self.assertEqual(mac.last_v[0][3], fmac.last_v[0][3])

    def test_lowering_emits_mad(self):
        text = hlsl_of([_sopp(0x20, 0x3), _vop3(0x11F, 3, 256 + 1, 256 + 2),
                        _sopp(0x01)])
        self.assertIn("v3 = asuint(mad(asfloat(v1), asfloat(v2), asfloat(v3)));", text)


# ------------------------------------------------------- VOP3 v_bcnt_u32_b32
class BcntTests(unittest.TestCase):
    def test_popcount_plus_addend(self):
        # src0 = 0x12345678 (literal), src1 = inline 0
        lit = 0x12345678
        code = code_of([_sopp(0x20, 0x3),
                        (0x35 << 26) | (0x364 << 16) | 3,
                        (255) | (128 << 9) | (128 << 18), lit, _sopp(0x01)])
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_v[0][3], bin(lit).count("1"))

    def test_lowering_emits_countbits(self):
        text = hlsl_of([_sopp(0x20, 0x3), _vop3(0x364, 3, 256 + 1, 256 + 2),
                        _sopp(0x01)])
        self.assertIn("v3 = asuint(countbits(v1)) + v2;", text)


# ------------------------------------------------ VOP3 one-source float forms
class OneSourceTests(unittest.TestCase):
    def test_cvt_f32_i32_e64(self):
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x185, 3, 256 + 1, 0),
                        _sopp(0x01)], preload={1: 0xFFFFFFFB})   # -5
        self.assertEqual(got.last_v[0][3], struct.unpack("<I", struct.pack("<f", -5.0))[0])

    def test_exp_f32_e64(self):
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x1A5, 3, 256 + 1, 0),
                        _sopp(0x01)], preload={1: 0x40400000})   # 3.0 -> 8.0
        self.assertEqual(got.last_v[0][3], 0x41000000)

    def test_trunc_f32_e64(self):
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x1A1, 3, 256 + 1, 0),
                        _sopp(0x01)], preload={1: 0xC0700000})   # -3.75 -> -3.0
        self.assertEqual(got.last_v[0][3], 0xC0400000)

    def test_rsq_and_rcp_iflag_e64_decode(self):
        for op, name in ((0x1AE, "v_rsq_f32_e64"), (0x1AB, "v_rcp_iflag_f32_e64")):
            i = decode_one([_vop3(op, 3, 256 + 1, 0)])
            self.assertEqual(i.name, name)

    def test_mul_u32_u24_e64(self):
        i = decode_one([_vop3(0x10B, 3, 256 + 1, 128 + 6)])
        self.assertEqual(i.name, "v_mul_u32_u24_e64")
        self.assertEqual(i.text(), "v_mul_u32_u24_e64 v3, v1, 6")
        # 0x1000001 * 6 keeps only the low 24 bits of each source: 1 * 6 = 6
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x10B, 3, 256 + 1, 256 + 2),
                        _sopp(0x01)], preload={1: 0x01000001, 2: 6})
        self.assertEqual(got.last_v[0][3], 6)

    def test_cvt_f32_f16_e64(self):
        i = decode_one([_vop3(0x18B, 3, 256 + 1, 0)])
        self.assertEqual(i.name, "v_cvt_f32_f16_e64")
        # 0x3C00 is f16 1.0
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x18B, 3, 256 + 1, 0),
                        _sopp(0x01)], preload={1: 0x00003C00})
        self.assertEqual(got.last_v[0][3], 0x3F800000)
        # the neg modifier is refused by name (f16 sign is bit 15, not bit 31)
        with self.assertRaisesRegex(RuntimeError, "v_cvt_f32_f16_e64"):
            run_wave([_sopp(0x20, 0x3), _vop3(0x18B, 3, 256 + 1, 0, neg=1),
                      _sopp(0x01)], preload={1: 0x00003C00})

    def test_fract_f32_e64(self):
        i = decode_one([_vop3(0x1A0, 3, 256 + 1, 0)])
        self.assertEqual(i.name, "v_fract_f32_e64")
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x1A0, 3, 256 + 1, 0),
                        _sopp(0x01)], preload={1: 0x40600000})    # 3.5 -> 0.5
        self.assertEqual(got.last_v[0][3], 0x3F000000)


# ---------------------------------------------------------- VOP3 compare forms
class CompareFormTests(unittest.TestCase):
    def test_not_equal_family_decodes(self):
        for op, name in ((0x09, "v_cmp_nge_f32_e64"), (0x0B, "v_cmp_ngt_f32_e64"),
                         (0x0C, "v_cmp_nle_f32_e64"), (0x0E, "v_cmp_nlt_f32_e64")):
            i = decode_one([_vop3(op, 5, 256 + 1, 256 + 2)])
            self.assertEqual(i.name, name)
            self.assertEqual(i.dst[0], "sgpr")

    def test_cmpx_forms_write_exec(self):
        for op, name in ((0x13, "v_cmpx_le_f32_e64"), (0x14, "v_cmpx_gt_f32_e64"),
                         (0x16, "v_cmpx_ge_f32_e64")):
            i = decode_one([_vop3(op, 5, 256 + 1, 256 + 2)])
            self.assertEqual(i.name, name)
            self.assertEqual(i.dst[0], "exec")

    def test_nle_mask(self):
        # v_cmp_nle_f32: true when NOT (a <= b) => a > b or unordered
        got = run_wave([_sopp(0x20, 0x3), _vop3(0x0C, 0, 256 + 1, 256 + 2),
                        _sopp(0x01)], preload={1: 0x40000000, 2: 0x3F800000})
        self.assertEqual(got.last_s[0], 1)


# ------------------------------------------------- VOP3P half-precision mix
class HalfMixTests(unittest.TestCase):
    def test_decode(self):
        for op, name in ((0x21, "v_fma_mixlo_f16"), (0x22, "v_fma_mixhi_f16")):
            i = decode_one([_vop3p(op, 7, 256 + 22, 256 + 26, 256 + 26)])
            self.assertEqual(i.name, name)
            self.assertEqual(i.enc, "VOP3P")

    def test_interpreter_refuses_by_name(self):
        with self.assertRaisesRegex(RuntimeError, "v_fma_mixlo_f16"):
            run_wave([_sopp(0x20, 0x3), _vop3p(0x21, 7, 256, 257, 258), _sopp(0x01)])

    def test_lowering_refuses_by_name(self):
        with self.assertRaisesRegex(tr.Refused, "v_fma_mixhi_f16"):
            hlsl_of([_sopp(0x20, 0x3), _vop3p(0x22, 7, 256, 257, 258), _sopp(0x01)])


# ------------------------------------------------------------- VOP3 pack ops
class PackTests(unittest.TestCase):
    def test_decode(self):
        i = decode_one([_vop3(0x15E, 5, 128 + 0, 128 + 3, 128 + 0)])
        self.assertEqual(i.name, "v_cvt_pk_u8_f32")
        self.assertEqual(len(i.srcs), 3)
        j = decode_one([_vop3(0x311, 4, 256 + 1, 256 + 2)])
        self.assertEqual(j.name, "v_pack_b32_f16")

    def test_refusals_name_the_instruction(self):
        with self.assertRaisesRegex(RuntimeError, "v_cvt_pk_u8_f32"):
            run_wave([_sopp(0x20, 0x3), _vop3(0x15E, 5, 128, 128, 128), _sopp(0x01)])
        with self.assertRaisesRegex(tr.Refused, "v_pack_b32_f16"):
            hlsl_of([_sopp(0x20, 0x3), _vop3(0x311, 4, 256, 257), _sopp(0x01)])


# --------------------------------------------------------- SOP1 64-bit source
class Sop1Source64Tests(unittest.TestCase):
    def test_bcnt1_i32_b64(self):
        i = decode_one([_sop1(0x10, 5, 3)])
        self.assertEqual(i.name, "s_bcnt1_i32_b64")
        self.assertTrue(i.extra["src64"])
        self.assertEqual(i.text(), "s_bcnt1_i32_b64 s5, s[3:4]")
        # 0xFFFF0000_0000FFFF has 32 set bits
        got = run_wave([_sopp(0x20, 0x3), _sop1(0x10, 5, 3), _sopp(0x01)],
                       preload=None)
        self.assertEqual(got.last_s[5], 0)      # s3/s4 were zero
        code = code_of([_sopp(0x20, 0x3), _sop1(0x10, 5, 3), _sopp(0x01)])
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.user[3], interp.user[4] = 0x0000FFFF, 0xFFFF0000
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_s[5], 32)

    def test_ff1_i32_b64(self):
        code = code_of([_sopp(0x20, 0x3), _sop1(0x14, 5, 3), _sopp(0x01)])
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.user[3], interp.user[4] = 0, 0x00000010
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_s[5], 36)
        # no bit set anywhere -> -1
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_s[5], 0xFFFFFFFF)

    def test_lowering(self):
        init = _sop1(0x03, 3, 128)                 # s3 = 0
        text = hlsl_of([_sopp(0x20, 0x3), init, _sop1(0x10, 5, 3), _sopp(0x01)])
        self.assertIn("s5 = asuint(countbits(s3) + countbits(s4));", text)
        text = hlsl_of([_sopp(0x20, 0x3), init, _sop1(0x14, 5, 3), _sopp(0x01)])
        self.assertIn("s5 = (s3 != 0u) ? firstbitlow(s3)", text)


# ------------------------------------------------------------- SOP1 bitset
class Sop1BitsetTests(unittest.TestCase):
    def test_decode_and_text(self):
        self.assertEqual(decode_one([_sop1(0x1D, 5, 3)]).text(), "s_bitset1_b32 s5, s3")
        self.assertEqual(decode_one([_sop1(0x1B, 5, 3)]).text(), "s_bitset0_b32 s5, s3")

    def test_values(self):
        code = code_of([_sopp(0x20, 0x3), _sop1(0x1D, 5, 3), _sopp(0x01)])
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.user[3], interp.user[5] = 7, 0
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_s[5], 1 << 7)

        code = code_of([_sopp(0x20, 0x3), _sop1(0x1B, 5, 3), _sopp(0x01)])
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.user[3], interp.user[5] = 7, 0xFFFFFFFF
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_s[5], 0xFFFFFFFF & ~(1 << 7))

    def test_lowering(self):
        init = _sop1(0x03, 3, 128)                 # s3 = 0
        text = hlsl_of([_sopp(0x20, 0x3), init, _sop1(0x1D, 5, 3), _sopp(0x01)])
        self.assertIn("s5 = s5 | (1u << (s3 & 31u));", text)


# ------------------------------------------- SOP1/SOP2 64-bit decoded, refused
class SopWideRefusalTests(unittest.TestCase):
    def test_andn2_wrexec_b64_decodes_and_refuses(self):
        i = decode_one([_sop1(0x3A, 126, 3)])
        self.assertEqual(i.name, "s_andn2_wrexec_b64")
        self.assertEqual(i.text(), "s_andn2_wrexec_b64 exec, s[3:4]")
        with self.assertRaisesRegex(RuntimeError, "s_andn2_wrexec_b64"):
            run_wave([_sopp(0x20, 0x3), _sop1(0x3A, 126, 3), _sopp(0x01)])

    def test_bfm_b64_decodes_and_refuses(self):
        i = decode_one([_sop2(0x25, 126, 3, 128)])
        self.assertEqual(i.name, "s_bfm_b64")
        self.assertEqual(i.dst, ("special", 126, 2))
        self.assertEqual(i.text(), "s_bfm_b64 exec, s3, 0")
        with self.assertRaisesRegex(tr.Refused, "s_bfm_b64"):
            hlsl_of([_sopp(0x20, 0x3), _sop1(0x03, 3, 128),
                     _sop2(0x25, 5, 3, 128), _sopp(0x01)])


# ------------------------------------------------------- SOPC 64-bit compare
class SopcU64Tests(unittest.TestCase):
    def test_decode_and_text(self):
        i = decode_one([_sopc(0x12, 3, 128)])
        self.assertEqual(i.name, "s_cmp_eq_u64")
        self.assertEqual(i.text(), "s_cmp_eq_u64 s[3:4], 0")
        j = decode_one([_sopc(0x13, 3, 5)])
        self.assertEqual(j.name, "s_cmp_lg_u64")
        self.assertEqual(j.text(), "s_cmp_lg_u64 s[3:4], s[5:6]")

    def test_scc(self):
        # s_cselect_b32 s10, 0, 1 makes the SCC result observable: s10 = scc?0:1
        tail = _sop2(0x0A, 10, 128, 129)
        code = code_of([_sopp(0x20, 0x3), _sopc(0x12, 3, 5), tail, _sopp(0x01)])
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.user[3:7] = [0x11111111, 0x22222222, 0x11111111, 0x22222222]
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_s[10], 0)
        # high halves differ -> eq false -> s10 = 1
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.user[3:7] = [0x11111111, 0x22222222, 0x11111111, 0x33333333]
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual(interp.last_s[10], 1)

    def test_lowering(self):
        init = _sop1(0x03, 3, 128)
        text = hlsl_of([_sopp(0x20, 0x3), init, _sopc(0x12, 3, 128), _sopp(0x01)])
        self.assertIn("scc = ((s3) == (0x00000000u)) && ((s4) == (0u));", text)


# ------------------------------------------------------------- SOP1 s_not_b64
class SopNot64Tests(unittest.TestCase):
    def test_decode_and_value(self):
        i = decode_one([_sop1(0x08, 5, 3)])
        self.assertEqual(i.name, "s_not_b64")
        self.assertEqual(i.text(), "s_not_b64 s[5:6], s[3:4]")
        code = code_of([_sopp(0x20, 0x3), _sop1(0x08, 5, 3), _sopp(0x01)])
        insts = rdna2.decode(code)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        interp.user[3], interp.user[4] = 0x0000FFFF, 0xFFFF0000
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        self.assertEqual((interp.last_s[5], interp.last_s[6]), (0xFFFF0000, 0x0000FFFF))

    def test_lowering(self):
        init = _sop1(0x03, 3, 128)
        text = hlsl_of([_sopp(0x20, 0x3), init, _sop1(0x08, 5, 3), _sopp(0x01)])
        self.assertIn("s5 = ~(s3); s6 = ~(s4);", text)


# ------------------------------------------------------- VOP1 sin/cos refusal
class TrigRefusalTests(unittest.TestCase):
    def test_strict_decode_refuses(self):
        # The strict decoder keeps the bare encoding refusal so the census key
        # stays `decode VOP1 0x35`; the *named* refusal is the interpreter's.
        for op in (0x35, 0x36):
            with self.assertRaisesRegex(rdna2.Unsupported, f"VOP1 op 0x{op:x}"):
                decode_one([_vop1(op, 1, 256)])

    def test_approx_decode_names_the_instruction(self):
        for op, name in ((0x35, "v_sin_f32_e32"), (0x36, "v_cos_f32_e32")):
            code = code_of([_sopp(0x20, 0x3), _vop1(op, 1, 256), _sopp(0x01)])
            insts = rdna2.decode(code, approx_trig=True)
            self.assertEqual(insts[1].name, name)

    def test_interpreter_refuses_by_name(self):
        code = code_of([_sopp(0x20, 0x3), _vop1(0x35, 1, 256), _sopp(0x01)])
        insts = rdna2.decode(code, approx_trig=True)
        interp = rdna2.WaveInterpreter(insts, _abi(), {}, {}, [0] * 128)
        with self.assertRaisesRegex(RuntimeError, "v_sin_f32_e32"):
            interp.run_wave((0, 0, 0), [(0, 0, 0)])

    def test_comparison_sampler_decodes(self):
        # word0 clamp X/Y/Z=2 plus compare=3 (GFX LESS_EQUAL -> D3D 4); word2
        # point filters; word3 no border colour.
        sd = rdna2.decode_sampler_descriptor([0x3092, 0x00C00000, 0x14500000, 0])
        self.assertTrue(sd["comparison"])
        self.assertEqual(sd["comparison_func"], 4)
        self.assertEqual(sd["d3d_filter"] & 0x80, 0x80)
        self.assertEqual(sd["address"], {"u": 3, "v": 3, "w": 3})

    def test_point_sampler_still_non_comparison(self):
        sd = rdna2.decode_sampler_descriptor([0x92, 0x00C00000, 0x14500000, 0])
        self.assertFalse(sd["comparison"])
        # word2's MAG/MIN/MIP fields are linear -> D3D12_FILTER_MIN_MAG_MIP_LINEAR (0x15)
        self.assertEqual(sd["d3d_filter"], 0x15)
        self.assertEqual(sd["address"], {"u": 3, "v": 3, "w": 3})


if __name__ == "__main__":
    unittest.main()
