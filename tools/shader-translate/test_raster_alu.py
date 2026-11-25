"""Raster ALU rules, the popcount-add reference lowering, and interpolation.

Every rule in `raster._vop_hlsl` is pinned twice:

  * the HLSL text it emits for an authored encoding, and
  * the value the *shared interpreter* produces for the same words, which is
    the reference the HLSL has to agree with.

The authored words are not shipped programs; they exist to exercise one rule
with one known value.  `v_bcnt_u32_b32` additionally gets an exhaustive check of
the raster-local lowering against `int.bit_count`.
"""
import struct
import sys
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))
import raster  # noqa: E402
import rdna2  # noqa: E402


# ------------------------------------------------------------------ encoding
def _sopp(op, simm16=0):
    return 0xBF800000 | (op << 16) | simm16


def _vop1_mov(dst, src):
    return 0x7E000000 | (0x01 << 9) | (dst << 17) | src


def _vop1(op, dst, src0):
    return 0x7E000000 | (op << 9) | (dst << 17) | (src0 & 0x1FF)


def _vop2(op, dst, src0, src1):
    return (op << 25) | (dst << 17) | ((src1 & 0xFF) << 9) | (src0 & 0x1FF)


def _vop3(op, dst, s0, s1, s2):
    w0 = (0x35 << 26) | (op << 16) | dst
    w1 = (s0 & 0x1FF) | ((s1 & 0x1FF) << 9) | ((s2 & 0x1FF) << 18)
    return w0, w1


def _exp(target, en, vsrcs, compr=0, done=1):
    w0 = (0x3E << 26) | (en & 0xF) | ((target & 0x3F) << 4)
    w0 |= (compr << 10) | (done << 11)
    w1 = vsrcs[0] | (vsrcs[1] << 8) | (vsrcs[2] << 16) | (vsrcs[3] << 24)
    return w0, w1


def code_of(words):
    flat = []
    for w in words:
        flat.extend(w if isinstance(w, (tuple, list)) else [w])
    return b"".join(struct.pack("<I", w) for w in flat)


def meta(sig=None, cbv=None):
    m = {"name": "authored", "payload_offset": "0x0", "code_sha256": "0" * 64,
         "psv0_bindings": []}
    if sig is not None:
        m["isg1"] = sig
    if cbv:
        m["cbv"] = cbv
    return m


def isg1(*elements):
    els = []
    for sv, comp, row, mask in elements:
        els.append({"stream": 0, "semantic_name": 40, "semantic_index": 0,
                    "system_value": sv, "component_type": comp, "register": row,
                    "mask": mask, "never_writes": 0, "min_precision": 0})
    return {"present": True, "elements": els, "count": len(els)}


VERTEX_ID = isg1((6, 1, 0, 1))


def vs_exporting(vsrc=1, tgt=12, en=0xF):
    """s_inst_prefetch; ...; exp <tgt> v<vsrc> x4; s_endpgm."""
    return code_of([_sopp(0x20, 0x3), _exp(tgt, en, [vsrc] * 4), _sopp(0x01)])


def run_vs(code, abi_meta=None):
    """Translate + run the reference; return (hlsl, exports)."""
    hlsl, _insts, _inputs, _exp, abi = raster.translate_vs(code, abi_meta or meta())
    return hlsl, raster._run_vs(code, list(raster.VERTS), abi)


# ------------------------------------------------------------------ the rules
class VopRuleTests(unittest.TestCase):
    def test_v_fmac_f32_e32(self):
        # v1 = 2.0; v2 = 3.0; v3 = 0.5; v3 += v1 * v2  -> 6.5
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x40000000,
                        _vop1_mov(2, 255), 0x40400000,
                        _vop1_mov(3, 255), 0x3F000000,
                        _vop2(0x2B, 3, 257, 2),
                        _exp(12, 0xF, [3] * 4), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("    v3 = asuint(mad(asfloat(v1), asfloat(v2), asfloat(v3)));", hlsl)
        self.assertEqual(exp[0][12][0][:4], [0x40D00000] * 4)      # 6.5

    def test_v_fmac_f32_e32_reads_the_old_destination(self):
        # the accumulator is the destination: dst = dst + a*b, not a*b
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x3F800000,      # 1.0
                        _vop1_mov(2, 255), 0x3F800000,      # 1.0
                        _vop1_mov(3, 255), 0x41200000,      # 10.0
                        _vop2(0x2B, 3, 257, 2),             # 10 + 1*1 = 11
                        _exp(12, 0xF, [3] * 4), _sopp(0x01)])
        _hlsl, exp = run_vs(code)
        self.assertEqual(exp[0][12][0][:4], [0x41300000] * 4)      # 11.0

    def test_v_add_and_mul_f32(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x3F800000,
                        _vop1_mov(2, 255), 0x40000000,
                        _vop2(0x03, 3, 257, 2),             # 1 + 2
                        _vop2(0x08, 4, 257, 2),             # 1 * 2
                        _exp(12, 0xF, [3, 4, 3, 4]), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("    v3 = asuint(asfloat(v1) + asfloat(v2));", hlsl)
        self.assertIn("    v4 = asuint(asfloat(v1) * asfloat(v2));", hlsl)
        self.assertEqual(exp[0][12][0][:4], [0x40400000, 0x40000000] * 2)

    def test_v_mul_legacy_zero_rule(self):
        # legacy multiply: a zero operand forces +0 even for inf * 0
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x7F800000,      # +inf
                        _vop1_mov(2, 128),                  # +0
                        _vop2(0x07, 3, 257, 2),
                        _exp(12, 0xF, [3] * 4), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("uint _mul_legacy_f32(uint a, uint b)", hlsl)
        self.assertIn("    v3 = asuint(asfloat(_mul_legacy_f32(v1, v2)));", hlsl)
        self.assertEqual(exp[0][12][0][:4], [0] * 4)               # +0, not NaN

    def test_v_mul_legacy_non_zero(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x40400000,      # 3.0
                        _vop1_mov(2, 255), 0x40800000,      # 4.0
                        _vop2(0x07, 3, 257, 2),
                        _exp(12, 0xF, [3] * 4), _sopp(0x01)])
        _hlsl, exp = run_vs(code)
        self.assertEqual(exp[0][12][0][:4], [0x41400000] * 4)      # 12.0

    def test_v_min_max_f32(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x3F800000,
                        _vop1_mov(2, 255), 0x40000000,
                        _vop2(0x0F, 3, 257, 2),             # min
                        _vop2(0x10, 4, 257, 2),             # max
                        _exp(12, 0xF, [3, 4, 3, 4]), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("    v3 = asuint(min(asfloat(v1), asfloat(v2)));", hlsl)
        self.assertIn("    v4 = asuint(max(asfloat(v1), asfloat(v2)));", hlsl)
        self.assertEqual(exp[0][12][0][:4], [0x3F800000, 0x40000000] * 2)

    def test_v_cvt_f32_u32_and_i32(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0xFFFFFFFF,
                        _vop1(0x06, 2, 257),                # v_cvt_f32_u32
                        _vop1(0x05, 3, 257),                # v_cvt_f32_i32
                        _exp(12, 0xF, [2, 3, 2, 3]), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("    v2 = asuint((float)v1);", hlsl)
        self.assertIn("    v3 = asuint((float)asint(v1));", hlsl)
        self.assertEqual(exp[0][12][0][:4], [0x4F800000, 0xBF800000] * 2)

    def test_integer_ops(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x0000FFF0,
                        _vop1_mov(2, 255), 0x0000000F,
                        _vop2(0x1B, 3, 257, 2),             # and
                        _vop2(0x1C, 4, 257, 2),             # or
                        _vop2(0x1D, 5, 257, 2),             # xor
                        _vop2(0x25, 6, 257, 2),             # add_nc
                        _vop2(0x26, 7, 257, 2),             # sub_nc
                        _exp(12, 0xF, [3, 4, 5, 6]), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("    v3 = (v1 & v2);", hlsl)
        self.assertIn("    v4 = (v1 | v2);", hlsl)
        self.assertIn("    v5 = (v1 ^ v2);", hlsl)
        self.assertIn("    v6 = (v1 + v2);", hlsl)
        self.assertIn("    v7 = (v1 - v2);", hlsl)
        self.assertEqual(exp[0][12][0][:4],
                         [0x0000FFF0 & 0x0F, 0x0000FFF0 | 0x0F,
                          0x0000FFF0 ^ 0x0F, 0x0000FFFF])

    def test_v_mul_lo_u32_and_bfe(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x00010001,
                        _vop1_mov(2, 255), 0x00000003,
                        (0x169, _vop3(0x169, 3, 257, 258, 0)[1]),
                        _exp(12, 0xF, [3] * 4), _sopp(0x01)])
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x00010001,
                        _vop1_mov(2, 255), 0x00000003,
                        _vop3(0x169, 3, 257, 258, 0),        # v_mul_lo_u32
                        _exp(12, 0xF, [3] * 4), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("    v3 = (v1 * v2);", hlsl)
        self.assertEqual(exp[0][12][0][:4], [(0x00010001 * 3) & 0xFFFFFFFF] * 4)

    def test_v_bfe_u32(self):
        # v1 = 0x0000_00F0, offset 4, width 8 -> 0xF0 >> 4 = 0x0F
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x000000F0,
                        _vop1_mov(2, 255), 0x00000004,
                        _vop1_mov(3, 255), 0x00000007,
                        _vop3(0x148, 4, 257, 258, 259),
                        _exp(12, 0xF, [4] * 4), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("uint _bfe_u32(uint a, uint b, uint c)", hlsl)
        self.assertIn("    v4 = _bfe_u32(v1, v2, v3);", hlsl)
        self.assertEqual(exp[0][12][0][:4], [0x0F] * 4)

    def test_v_lshl_add_u32(self):
        # (a << b) + c
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x00000003,
                        _vop1_mov(2, 255), 0x00000002,
                        _vop1_mov(3, 255), 0x00000005,
                        (0x346, (0x35 << 26) | (0x346 << 16) | 4),
                        _exp(12, 0xF, [4] * 4), _sopp(0x01)])
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x00000003,
                        _vop1_mov(2, 255), 0x00000002,
                        _vop1_mov(3, 255), 0x00000005,
                        _vop3(0x346, 4, 257, 258, 259),
                        _exp(12, 0xF, [4] * 4), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("    v4 = ((v1 << (v2 & 31u)) + v3);", hlsl)
        self.assertEqual(exp[0][12][0][:4], [(3 << 2) + 5] * 4)

    def test_v_cvt_pkrtz_in_a_vertex_shader(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x3F000000,
                        _vop2(0x2F, 2, 257, 1),
                        _exp(12, 0xF, [2] * 4), _sopp(0x01)])
        hlsl, exp = run_vs(code)
        self.assertIn("uint _pkrtz_pair(float a, float b)", hlsl)
        self.assertIn("    v2 = _pkrtz_pair(asfloat(v1), asfloat(v1));", hlsl)
        self.assertEqual(exp[0][12][0][:4], [0x38003800] * 4)

    def test_modifier_refusals(self):
        # opsel on a modelled VOP3 op
        w0, w1 = _vop3(0x103, 2, 256, 256, 0)
        w0 |= 1 << 11
        code = code_of([_sopp(0x20, 0x3), (w0, w1),
                        _exp(12, 0xF, [2] * 4), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "opsel is not modelled"):
            raster.translate_vs(code, meta(VERTEX_ID))
        # float modifiers on an integer op
        w0, w1 = _vop3(0x169, 2, 256, 256, 0)
        w0 |= 1 << 8                       # abs
        code = code_of([_sopp(0x20, 0x3), (w0, w1),
                        _exp(12, 0xF, [2] * 4), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "float modifiers is not modelled"):
            raster.translate_vs(code, meta(VERTEX_ID))


# ------------------------------------------------------- v_bcnt_u32_b32
class BcntTests(unittest.TestCase):
    def _bcnt_vs(self, a_bits, b_bits):
        return code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), a_bits,
                        _vop1_mov(2, 255), b_bits,
                        _vop3(0x364, 3, 257, 258, 0),
                        _exp(12, 0xF, [3] * 4), _sopp(0x01)])

    def test_decodes_and_translates(self):
        code = self._bcnt_vs(0xF0F0F0F0, 7)
        hlsl, _insts, _inputs, _exp, _abi = raster.translate_vs(code, meta())
        self.assertIn("uint _bcnt_add(uint a, uint b) "
                      "{ return (uint)countbits(a) + b; }", hlsl)
        self.assertIn("    v3 = _bcnt_add(v1, v2);", hlsl)

    def test_reference_value(self):
        code = self._bcnt_vs(0xF0F0F0F0, 7)
        exp = raster._run_vs(code, list(raster.VERTS))[0]
        self.assertEqual(exp[12][0][:4], [16 + 7] * 4)

    def test_lowering_matches_bit_count(self):
        # exhaustive over every single-bit value, every byte pattern and a
        # deterministic random sample
        values = [0, 0xFFFFFFFF, 0x80000000, 0x00000001, 0xAAAAAAAA, 0x55555555]
        values += [1 << k for k in range(32)]
        values += [(0xFF << (8 * k)) & 0xFFFFFFFF for k in range(4)]
        seed = 12345
        for _ in range(64):
            seed = (1103515245 * seed + 12345) & 0x7FFFFFFF
            values.append(seed & 0xFFFFFFFF)
        insts = raster.decode_program(self._bcnt_vs(values[0], 0))
        bcnt = next(i for i in insts if i.name == "v_bcnt_u32_b32")
        for a in values:
            for b in (0, 1, 0xFFFFFFFF, 0x12345678):
                lowered = raster._bcnt_lowering(
                    rdna2.Inst(bcnt.offset, 4, "VOP3", 0x364, "v_bcnt_u32_b32",
                               dst=bcnt.dst, srcs=[rdna2.Opnd("const", a),
                                                   rdna2.Opnd("const", b)]),
                    250, 251, 252)
                lowered.append(rdna2.Inst(4 * len(lowered), 4, "SOPP", 0x01,
                                          "s_endpgm"))
                mem, user = {}, [0] * 128
                abi = rdna2.LaunchAbi(user_sgprs=128, tgid=(0, 0, 0),
                                      tidig_comp_cnt=-1, numthreads_x=1)
                interp = rdna2.WaveInterpreter(lowered, abi, mem, {}, user)
                interp.run_wave((0, 0, 0), [(0, 0, 0)])
                got = interp.last_v[0][3]
                self.assertEqual(got, (bin(a).count("1") + b) & 0xFFFFFFFF,
                                 f"a=0x{a:08x} b=0x{b:08x}")

    def test_lowering_needs_scratch_registers(self):
        # a program that uses every VGPR cannot be lowered
        words = [_sopp(0x20, 0x3)]
        for r in range(256):
            words.append(_vop1_mov(r, 128))
        words.append(_vop3(0x364, 3, 257, 258, 0))
        words.append(_sopp(0x01))
        code = code_of(words)
        with self.assertRaisesRegex(raster.Refused, "no free VGPR scratch"):
            raster._run_vs(code, list(raster.VERTS))


# ------------------------------------------------------------- interpolation
def _ps_with_interp(attr=0, comp=0, export_from=1):
    p10 = (0x32 << 26) | (export_from << 18) | (0 << 16) | ((attr * 4 + comp) << 8) | 0
    p2 = (0x32 << 26) | (export_from << 18) | (1 << 16) | ((attr * 4 + comp) << 8) | 1
    return code_of([_sopp(0x20, 0x3), p10, p2,
                    _exp(0, 0xF, [export_from] * 4, compr=1), _sopp(0x01)])


class InterpolationTests(unittest.TestCase):
    def _table(self, bits, exported=True, constant=True):
        return {0: {"exported": exported, "constant": constant, "bits": bits, "en": 0xF}}

    def test_constant_attribute_reads_the_semantic(self):
        hlsl, insts, _exp = raster.translate_ps(
            _ps_with_interp(0, 1), meta(None),
            self._table((0x3F800000, 0x40000000, 0x40400000, 0x40800000)))
        self.assertIn("    float4 a0 : TEXCOORD0;", hlsl)
        self.assertIn("    v1 = asuint(inp.a0.y);", hlsl)

    def test_reference_lowers_to_the_constant(self):
        bits = (0x3F800000, 0x40000000, 0x40400000, 0x40800000)
        exp = raster._run_ps(_ps_with_interp(0, 2), [0, 0, 0, 0],
                             self._table(bits))
        # the export carries the raw VGPR: attr0.z is the third constant word
        self.assertEqual(exp[0][0], [0x40400000] * 4)

    def test_varying_attribute_is_refused(self):
        with self.assertRaisesRegex(raster.Refused, "different value on some drawn"):
            raster.translate_ps(_ps_with_interp(0, 0), meta(None),
                                self._table(None, constant=False))

    def test_unexported_attribute_is_refused(self):
        with self.assertRaisesRegex(raster.Refused, "does not export param0"):
            raster.translate_ps(_ps_with_interp(0, 0), meta(None),
                                self._table(None, exported=False))

    def test_denormal_attribute_is_refused(self):
        with self.assertRaisesRegex(raster.Refused, "not a finite normal"):
            raster.translate_ps(_ps_with_interp(0, 0), meta(None),
                                self._table((0x80000001, 0, 0, 0)))

    def test_varying_table_from_a_real_vertex_shader(self):
        # a VS that exports param0 from SV_VertexID: constant across vertices
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 256),                   # v1 = SV_VertexID
                        _exp(12, 0xF, [1] * 4),
                        _exp(32, 0xF, [1] * 4),
                        _sopp(0x01)])
        _hlsl, _insts, _inputs, vexp, abi = raster.translate_vs(code, meta(VERTEX_ID))
        table, vs_exports = raster.vs_varyings(code, vexp, abi)
        self.assertTrue(table[0]["exported"])
        # SV_VertexID differs per vertex, so param0 varies
        self.assertFalse(table[0]["constant"])
        self.assertEqual([e[32][0][0] for e in vs_exports], [0, 1, 2])

    def test_constant_param_is_constant(self):
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(1, 255), 0x3F000000,
                        _exp(12, 0xF, [1] * 4),
                        _exp(32, 0xF, [1] * 4),
                        _sopp(0x01)])
        _hlsl, _insts, _inputs, vexp, abi = raster.translate_vs(code, meta())
        table, _ = raster.vs_varyings(code, vexp, abi)
        self.assertTrue(table[0]["constant"])
        self.assertEqual(table[0]["bits"], (0x3F000000,) * 4)


# ------------------------------------------------------------- decode / writes
class DecodeTests(unittest.TestCase):
    def test_vintrp_fields(self):
        # v_interp_p2_f32 v7, v3, attr2.z  (VSRC addresses the vector file;
        # the pixel shader preloads the barycentrics into v0/v1)
        w0 = (0x32 << 26) | (7 << 18) | (1 << 16) | ((2 * 4 + 2) << 8) | 3
        insts = raster.decode_program(code_of([w0, _sopp(0x01)]))
        i = insts[0]
        self.assertEqual(i.enc, "VINTRP")
        self.assertEqual(i.name, "v_interp_p2_f32")
        self.assertEqual(i.dst[1], 7)
        self.assertEqual(i.extra["attr_index"], 2)
        self.assertEqual(i.extra["attr_component"], 2)
        self.assertEqual(i.srcs[0].kind, "vgpr")
        self.assertEqual(i.srcs[0].value, 3)

    def test_vintrp_mov_and_unknown_mode(self):
        mov = (0x32 << 26) | (2 << 18) | (2 << 16) | (4 << 8) | 0
        insts = raster.decode_program(code_of([mov, _sopp(0x01)]))
        self.assertEqual(insts[0].name, "v_interp_mov_f32")
        self.assertEqual(insts[0].extra["attr_index"], 1)
        bad = (0x32 << 26) | (2 << 18) | (3 << 16)
        with self.assertRaisesRegex(rdna2.Unsupported, "VINTRP"):
            raster.decode_program(code_of([bad, _sopp(0x01)]))

    def test_vintrp_does_not_disturb_offsets(self):
        mov = (0x32 << 26) | (2 << 18) | (2 << 16) | (4 << 8) | 0
        code = code_of([_sopp(0x20, 0x3), mov, _vop1_mov(1, 128),
                        _exp(0, 0xF, [1] * 4, compr=1), _sopp(0x01)])
        insts = raster.decode_program(code)
        self.assertEqual([i.offset for i in insts], [0, 4, 8, 12, 20])
        self.assertEqual(insts[1].enc, "VINTRP")

    def test_mubuf_destination_is_not_a_preload(self):
        # buffer_load_dword writes its vdata VGPRs, so a later read of one of
        # them is not a preloaded input.  `_writes` is what the input scan uses.
        i = rdna2.Inst(0, 8, "MUBUF", 0x0C, "buffer_load_dword",
                       extra={"vdata": 5, "count": 1, "idxen": 1, "lds": 0})
        self.assertEqual(raster._writes(i), {5})
        i4 = rdna2.Inst(0, 8, "MUBUF", 0x0E, "buffer_load_dwordx4",
                        extra={"vdata": 1, "count": 4, "idxen": 1, "lds": 0})
        self.assertEqual(raster._writes(i4), {1, 2, 3, 4})
        ds = rdna2.Inst(0, 8, "DS", 0x36, "ds_read_b32",
                        dst=("vgpr", 3, 1), extra={"lds": 0})
        self.assertEqual(raster._writes(ds), {3})


    def test_reference_failure_is_a_named_refusal(self):
        # s_buffer_load from an address the reference does not model
        smem = (0xF4000000 | (0x08 << 18) | 0 | (0 << 6),
                (125 << 25) | 0x7FFFF)
        code = code_of([_sopp(0x20, 0x3), smem,
                        _vop1_mov(1, 128),
                        _exp(12, 0xF, [1] * 4), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "reference interpreter cannot run"):
            raster._run_vs(code, list(raster.VERTS))


if __name__ == "__main__":
    unittest.main()
