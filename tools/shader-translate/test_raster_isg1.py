"""Raster breadth rules: the ISG1 input ABI, the new opcodes and refusals.

Every test here pins one rule `raster.translate_vs` / `raster.translate_ps`
depends on, or one *named* refusal.  The authored instruction words are not
shipped programs: they exist to exercise a single rule with a known value, and
the interpreter agreement checks compare the HLSL's implied operand order with
the wave interpreter reading the same words.

Rules covered
  * ISG1 input ABI: SV_VertexID / SV_InstanceID / vertex attributes at
    ``4 * Register``, and the refusal for a preloaded VGPR the signature does
    not describe (no valid position export).
  * the export snapshot (the shipped code reuses an export VGPR afterwards).
  * ``v_sub_f32_e32`` and ``v_mul_hi_u32``.
  * CBV reads at any 4-byte-aligned offset and any width up to the buffer.
  * the synthetic POSITION binding used only by the labelled positive control.
  * the named refusals for v_sin/v_cos/v_fma_mixlo_f16/v_bcnt_u32_b32.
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


def _sop1_mov(dst, src):
    return 0xBE800000 | (0x03 << 8) | (dst << 16) | src


def _smem(op, sbase, sdst, imm=0, soff=125):
    w0 = 0xF4000000 | (op << 18) | ((sbase // 2) & 0x3F) | (sdst << 6)
    w1 = ((soff & 0x7F) << 25) | (imm & 0x1FFFFF)
    return w0, w1


def _vop1_mov(dst, src):
    return 0x7E000000 | (0x01 << 9) | (dst << 17) | src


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


def isg1(*elements):
    """An ISG1 signature dict in the shape raster.parse_isg1 returns."""
    els = []
    for sv, comp, row, mask in elements:
        els.append({"stream": 0, "semantic_name": 40, "semantic_index": 0,
                    "system_value": sv, "component_type": comp, "register": row,
                    "mask": mask, "never_writes": 0, "min_precision": 0})
    return {"present": True, "elements": els, "count": len(els)}


def meta(sig=None, cbv=None):
    m = {"name": "authored", "payload_offset": "0x0", "code_sha256": "0" * 64,
         "psv0_bindings": []}
    if sig is not None:
        m["isg1"] = sig
    if cbv:
        m["cbv"] = cbv
    return m


def written_pos0():
    """s_inst_prefetch; v_mov v0, 1.0; exp pos0 v0 x4; s_endpgm (no preloads)."""
    return code_of([_sopp(0x20, 0x3), _vop1_mov(0, 255), 0x3F800000,
                    _exp(12, 0xF, [0] * 4), _sopp(0x01)])


def attribute_vs():
    """Authored VS: pos0 = (v0, v1, v2, 1.0) from a vertex attribute at v0..v2.

    Paired with an ISG1 signature of one float3 element in row 0, this is the
    `isg1_vertex_stream` path: the runner's `--input-layout` vertex stream must
    match the reference preload.  Authored bytes, never counted as a shipped
    program.
    """
    return code_of([_sopp(0x20, 0x3),
                    _vop1_mov(3, 255), 0x3F800000,          # v3 = 1.0
                    _exp(12, 0xF, [0, 1, 2, 3]),            # pos0
                    _exp(32, 0xF, [0, 1, 2, 3]),            # param0
                    _sopp(0x01)])


def attribute_isg1():
    return isg1((0, 3, 0, 7))


def exp_only_pos0(vsrc=0):
    """s_inst_prefetch; exp pos0 v<vsrc> x4; s_endpgm.

    Nothing writes v<vsrc>, so it is a *preloaded* read and the ABI has to
    describe it.
    """
    return code_of([_sopp(0x20, 0x3), _exp(12, 0xF, [vsrc] * 4), _sopp(0x01)])


# ------------------------------------------------------------------ the ABI
class InputAbiTests(unittest.TestCase):
    def test_sv_vertex_id(self):
        abi = raster.resolve_input_abi(meta(isg1((6, 1, 0, 1))), [0])
        self.assertEqual(abi["mode"], raster.ABI_VERTEX_ID)
        self.assertEqual(abi["draw"], "vertexid")
        self.assertEqual(abi["vertex_id"], [0])
        self.assertEqual(abi["preload"], [{"vgpr": 0, "kind": "vertex_id"}])
        self.assertEqual(abi["input_layout"], [])

    def test_vertex_id_register_is_four_times_the_row(self):
        abi = raster.resolve_input_abi(meta(isg1((6, 1, 3, 1))), [12])
        self.assertEqual(abi["vertex_id"], [12])

    def test_sv_instance_id(self):
        abi = raster.resolve_input_abi(meta(isg1((6, 1, 0, 1), (8, 1, 1, 1))), [0, 4])
        self.assertEqual(abi["mode"], raster.ABI_VERTEX_ID)
        self.assertEqual(abi["instance_id"], [4])
        self.assertEqual(abi["preload"][1], {"vgpr": 4, "kind": "instance_id"})
        self.assertEqual(raster.abi_preload(abi, 2), {0: 2, 4: 0})

    def test_vertex_attributes_cover_more_than_four_vgprs(self):
        sig = isg1((0, 3, 0, 7), (0, 3, 1, 15), (0, 3, 2, 3))
        inputs = list(range(0, 3)) + list(range(4, 8)) + [8, 9]
        abi = raster.resolve_input_abi(meta(sig), inputs)
        self.assertEqual(abi["mode"], raster.ABI_STREAM)
        self.assertEqual(abi["draw"], "layout")
        self.assertEqual([e["format"] for e in abi["input_layout"]],
                         ["R32G32B32_FLOAT", "R32G32B32A32_FLOAT", "R32G32_FLOAT"])
        self.assertEqual([e["offset"] for e in abi["input_layout"]], [0, 12, 28])
        self.assertEqual(abi["vertex_stride"], 36)
        self.assertEqual(len(abi["preload"]), 9)
        self.assertEqual(abi["preload"][3],
                         {"vgpr": 4, "kind": "attribute", "element": 1,
                          "component": 0, "component_type": "float"})

    def test_attribute_and_vertex_id_together(self):
        abi = raster.resolve_input_abi(meta(isg1((0, 3, 0, 7), (6, 1, 1, 1))), [0, 4])
        self.assertEqual(abi["mode"], raster.ABI_STREAM)
        self.assertEqual(abi["vertex_id"], [4])
        self.assertEqual(abi["vertex_stride"], 12)

    def test_refused_undescribed_preloaded_vgpr(self):
        with self.assertRaisesRegex(raster.Refused, r"reads preloaded v4 which the ISG1"):
            raster.resolve_input_abi(meta(isg1((6, 1, 0, 1))), [0, 4])

    def test_refused_without_isg1(self):
        with self.assertRaisesRegex(raster.Refused, "no ISG1 input signature"):
            raster.resolve_input_abi(meta(None), [0])

    def test_no_inputs_and_no_isg1(self):
        abi = raster.resolve_input_abi(meta(None), [])
        self.assertEqual(abi["mode"], raster.ABI_NONE)
        self.assertEqual(abi["draw"], "none")

    def test_refused_unsupported_system_value(self):
        with self.assertRaisesRegex(raster.Refused, "system value 1 is not modelled"):
            raster.resolve_input_abi(meta(isg1((1, 3, 0, 15))), [0])

    def test_refused_non_contiguous_mask(self):
        with self.assertRaisesRegex(raster.Refused, "non-contiguous mask"):
            raster.resolve_input_abi(meta(isg1((0, 3, 0, 5))), [0])

    def test_refused_vertex_id_shape(self):
        with self.assertRaisesRegex(raster.Refused, "SV_VertexID must be one uint"):
            raster.resolve_input_abi(meta(isg1((6, 3, 0, 1))), [0])

    def test_synthetic_binding(self):
        abi = raster.resolve_input_abi(meta(None), [4, 5, 6], mode="synthetic")
        self.assertEqual(abi["mode"], raster.ABI_SYNTHETIC)
        self.assertEqual(abi["draw"], "position")
        self.assertEqual([p["component"] for p in abi["preload"]], [0, 1, 2])
        self.assertEqual(abi["input_layout"][0]["format"], "R32G32B32_FLOAT")

    def test_synthetic_binding_is_capped(self):
        with self.assertRaisesRegex(raster.Refused, "at most 4 preloaded VGPRs"):
            raster.resolve_input_abi(meta(None), [0, 1, 2, 3, 4], mode="synthetic")

    def test_preload_values(self):
        # a float attribute is the synthetic stream word, a uint one is the index
        sig = isg1((0, 3, 0, 7), (0, 1, 1, 1))
        abi = raster.resolve_input_abi(meta(sig), [0, 1, 2, 4])
        self.assertEqual(raster.abi_preload(abi, 0)[0], rdna2.f2u(-1.0))
        self.assertEqual(raster.abi_preload(abi, 1)[0], rdna2.f2u(3.0))
        self.assertEqual(raster.abi_preload(abi, 1)[1], rdna2.f2u(-1.0))
        self.assertEqual(raster.abi_preload(abi, 2)[0], rdna2.f2u(-1.0))
        self.assertEqual(raster.abi_preload(abi, 2)[1], rdna2.f2u(3.0))
        self.assertEqual(raster.abi_preload(abi, 2)[4], 2)

    def test_layout_spec_round_trip(self):
        sig = isg1((0, 3, 0, 7), (0, 3, 1, 3))
        abi = raster.resolve_input_abi(meta(sig), [0, 1, 2, 4, 5])
        spec = ";".join(f"{el['semantic']}{el['index']}:{el['format']}:{el['offset']}"
                        for el in abi["input_layout"])
        self.assertEqual(spec, "TEXCOORD00:R32G32B32_FLOAT:0;TEXCOORD10:R32G32_FLOAT:12")


# ------------------------------------------------------------------ HLSL ABI
class HlslAbiTests(unittest.TestCase):
    def test_vertex_id_hlsl(self):
        hlsl, _, inputs, _, abi = raster.translate_vs(
            exp_only_pos0(0), meta(isg1((6, 1, 0, 1))))
        self.assertEqual(inputs, [0])
        self.assertEqual(abi["mode"], raster.ABI_VERTEX_ID)
        self.assertIn("uint vid0 : SV_VertexID;", hlsl)
        self.assertIn("    v0 = inp.vid0;", hlsl)
        self.assertIn("VSOut main(VSIn inp)", hlsl)

    def test_no_input_hlsl_has_no_parameter(self):
        hlsl, _, inputs, _, abi = raster.translate_vs(written_pos0(), meta(None))
        self.assertEqual(inputs, [])
        self.assertEqual(abi["mode"], raster.ABI_NONE)
        self.assertIn("VSOut main()", hlsl)
        self.assertNotIn("struct VSIn", hlsl)

    def test_synthetic_hlsl(self):
        hlsl, _, _, _, abi = raster.translate_vs(exp_only_pos0(4), meta(None),
                                                abi_mode="synthetic")
        self.assertEqual(abi["mode"], raster.ABI_SYNTHETIC)
        self.assertIn("struct VSIn { float4 POSITION : POSITION; };", hlsl)
        self.assertIn("    v4 = asuint(inp.POSITION.x);", hlsl)

    def test_attribute_hlsl(self):
        sig = isg1((0, 3, 0, 7), (0, 1, 1, 1))
        hlsl, _, _, _, abi = raster.translate_vs(exp_only_pos0(4), meta(sig))
        self.assertEqual(abi["mode"], raster.ABI_STREAM)
        self.assertIn("float3 attr0 : TEXCOORD0;", hlsl)
        self.assertIn("uint attr1 : TEXCOORD1;", hlsl)
        self.assertIn("    v0 = asuint(inp.attr0.x);", hlsl)
        self.assertIn("    v4 = inp.attr1.x;", hlsl)

    def test_export_snapshot_precedes_reuse(self):
        # the shipped shape: exp pos0 from v2, then v2 is zeroed for param0
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(2, 255), 0x3F000000,          # v2 = 0.5
                        _exp(12, 0xF, [2, 2, 2, 2]),
                        _vop1_mov(2, 128),                      # v2 = 0 (inline const)
                        _exp(32, 0xF, [2, 2, 2, 2]),
                        _sopp(0x01)])
        hlsl, insts, _, exports, _ = raster.translate_vs(code, meta(None))
        exp_pos = next(i.offset for i in insts if i.enc == "EXP")
        snap = f"float4 _e12_{exp_pos:x} = float4(asfloat(v2), asfloat(v2), " \
               "asfloat(v2), asfloat(v2));"
        self.assertIn(snap, hlsl)
        self.assertLess(hlsl.index(snap), hlsl.index("    v2 = 0x00000000u;"))
        self.assertIn(f"o.pos = _e12_{exp_pos:x};", hlsl)
        # the reference (native code) exports the value at the exp, not after
        exp = raster._run_vs(code, list(raster.VERTS))[0]
        self.assertEqual(exp[12][0][:4], [0x3F000000] * 4)
        self.assertEqual(exp[32][0][:4], [0] * 4)


# ------------------------------------------------------------------ opcodes
class OpcodeRuleTests(unittest.TestCase):
    def test_v_sub_f32_e32_operand_order(self):
        # v0 = 0.25; v1 = 1.0 - v0  (src0 is the encoded 9-bit field)
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(0, 255), 0x3E800000,
                        _vop2(0x04, 1, 255, 0), 0x3F800000,
                        _exp(12, 0xF, [1, 1, 1, 1]),
                        _sopp(0x01)])
        hlsl, insts, _, _, _ = raster.translate_vs(code, meta(None))
        self.assertIn("    v1 = asuint(asfloat(0x3f800000u) - asfloat(v0));", hlsl)
        exp = raster._run_vs(code, list(raster.VERTS))[0]
        self.assertEqual(exp[12][0][:4], [0x3F400000] * 4)      # 0.75

    def test_v_mul_hi_u32(self):
        # 0x30000 * 0x30000 = 0x9_0000_0000, so the high word is 9
        code = code_of([_sopp(0x20, 0x3),
                        _vop1_mov(0, 255), 0x00030000,
                        _vop1_mov(1, 255), 0x00030000,
                        _vop3(0x16A, 2, 256, 257, 0),
                        _exp(12, 0xF, [2, 2, 2, 2]),
                        _sopp(0x01)])
        hlsl, insts, _, _, _ = raster.translate_vs(code, meta(None))
        self.assertIn("uint _mul_hi_u32(uint a, uint b)", hlsl)
        self.assertIn("    v2 = _mul_hi_u32(v0, v1);", hlsl)
        exp = raster._run_vs(code, list(raster.VERTS))[0]
        self.assertEqual(exp[12][0][:4], [9] * 4)

    def test_cbv_reads_any_dword_aligned_offset(self):
        self.assertEqual(raster._cbv_reads(0, 4, "VS"),
                         ["C0v[0].x", "C0v[0].y", "C0v[0].z", "C0v[0].w"])
        self.assertEqual(raster._cbv_reads(4, 2, "VS"), ["C0v[0].y", "C0v[0].z"])
        self.assertEqual(raster._cbv_reads(0x10, 2, "PS"), ["C0v[1].x", "C0v[1].y"])

    def test_cbv_reads_wide(self):
        reads = raster._cbv_reads(0, 16, "VS")
        self.assertEqual(len(reads), 16)
        self.assertEqual(reads[0], "C0v[0].x")
        self.assertEqual(reads[15], "C0v[3].w")

    def test_cbv_read_refusals(self):
        with self.assertRaisesRegex(raster.Refused, "not 4-byte aligned"):
            raster._cbv_reads(2, 4, "VS")
        with self.assertRaisesRegex(raster.Refused, "is negative"):
            raster._cbv_reads(-4, 4, "VS")
        with self.assertRaisesRegex(raster.Refused, "runs past the 1024-dword CBV"):
            raster._cbv_reads(4096 - 8, 4, "VS")

    def test_ps_cbv_load_uses_the_same_mapping(self):
        code = code_of([_sopp(0x20, 0x3),
                        _smem(0x0A, 0, 0, imm=0x10),
                        _vop1_mov(2, 0), _vop1_mov(3, 1),
                        _exp(0, 0xF, [2, 2, 3, 3], compr=1),
                        _sopp(0x01)])
        hlsl, _, _ = raster.translate_ps(code, meta(None, cbv={"reg": 5, "space": 1}))
        self.assertIn("cbuffer C0Block : register(b5, space1)", hlsl)
        for k, comp in enumerate("xyzw"):
            self.assertIn(f"    s{k} = C0v[1].{comp};", hlsl)

    def test_ps_refused_cbv_without_binding(self):
        code = code_of([_sopp(0x20, 0x3),
                        _smem(0x0A, 0, 0),
                        _vop1_mov(2, 0), _vop1_mov(3, 1),
                        _exp(0, 0xF, [2, 2, 3, 3], compr=1),
                        _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "PSV0 declares no CBV binding"):
            raster.translate_ps(code, meta(None))


# ------------------------------------------------------------------ refusals
class NamedRefusalTests(unittest.TestCase):
    def test_named_unmodelled_table(self):
        self.assertIn("v_sin_f32_e32", raster._unmodelled("VOP1", 0x35))
        self.assertIn("v_cos_f32_e32", raster._unmodelled("VOP1", 0x36))
        self.assertIn("v_fma_mixlo_f16", raster._unmodelled("VOP3P", 0x21))
        self.assertIn("v_mac_f32_e64", raster._unmodelled("VOP3", 0x11F))
        self.assertIn("VINTRP", raster._unmodelled("VINTRP", 3))
        self.assertEqual(raster._unmodelled("VOP9", 0x7), "VOP9 0x07 is not modelled")

    def test_refused_v_sin(self):
        w0 = (0x3F << 25) | (0x35 << 9) | (1 << 17) | 256
        code = code_of([_sopp(0x20, 0x3), w0, _exp(12, 0xF, [1] * 4), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "v_sin_f32_e32"):
            raster.translate_vs(code, meta(isg1((6, 1, 0, 1))))

    def test_refused_v_fma_mixlo_f16(self):
        # The shared decoder now names VOP3P 0x21 (so the census can see it);
        # the refusal therefore comes from the HLSL rule layer, which still
        # names the instruction.  All three sources are inline constants so the
        # pre-read scan does not stop the analysis first.
        w0 = (0x33 << 26) | (0x21 << 16) | 1
        w1 = 128 | (128 << 9) | (128 << 18)
        code = code_of([_sopp(0x20, 0x3), (w0, w1), _exp(12, 0xF, [1] * 4), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "v_fma_mixlo_f16"):
            raster.translate_vs(code, meta(isg1((6, 1, 0, 1))))

    def test_refused_undecodable_encoding_is_named(self):
        code = code_of([_sopp(0x20, 0x3), _vop2(0x29, 1, 256, 0),
                        _exp(12, 0xF, [1] * 4), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "VOP2 0x29 is not modelled"):
            raster.translate_vs(code, meta(None))

    def test_refused_interp_without_a_vertex_export(self):
        # v_interp_p10_f32 v1, s0, attr0.x ; v_interp_p2_f32 v1, s1, attr0.x
        p10 = (0x32 << 26) | (1 << 18) | (0 << 16) | (0 << 8) | 0
        p2 = (0x32 << 26) | (1 << 18) | (1 << 16) | (0 << 8) | 1
        code = code_of([_sopp(0x20, 0x3), p10, p2,
                        _exp(0, 0xF, [1, 1, 1, 1], compr=1), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "no vertex-stage export table"):
            raster.translate_ps(code, meta(None))

    def test_refused_p10_result_exported_before_its_p2(self):
        p10 = (0x32 << 26) | (1 << 18) | (0 << 16) | (0 << 8) | 0
        code = code_of([_sopp(0x20, 0x3), p10,
                        _exp(0, 0xF, [1, 1, 1, 1], compr=1), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "exported before its"):
            raster.translate_ps(code, meta(None))

    def test_refused_p2_without_a_p10(self):
        p2 = (0x32 << 26) | (1 << 18) | (1 << 16) | (0 << 8) | 1
        code = code_of([_sopp(0x20, 0x3), p2,
                        _exp(0, 0xF, [1, 1, 1, 1], compr=1), _sopp(0x01)])
        with self.assertRaisesRegex(raster.Refused, "without a matching p10"):
            raster.translate_ps(code, meta(None))




# --------------------------------------------------------- reference bindings
class ReferenceBindingTests(unittest.TestCase):
    def test_cbv_seed_matches_the_runner(self):
        colour = [0x3F800000, 0x3F000000, 0x00000000, 0xBF800000]
        seed = raster._cbv_seed(colour)
        self.assertEqual(seed[:4], colour)
        self.assertEqual(seed[4], 5)          # d3d12_raster.cpp writes dword i as i+1
        self.assertEqual(len(seed), raster.CBV_DWORDS)

    def test_vsharp_user_word_follows_the_code(self):
        # s_mov_b32 s2, s9; s_load_dwordx4 s[0:3], s[2:3], null
        code = code_of([_sopp(0x20, 0x3), _sop1_mov(2, 9), _sop1_mov(3, 128),
                        _smem(0x02, 2, 0), _sopp(0x01)])
        insts = rdna2.decode(code)
        self.assertEqual(raster._vsharp_user_words(insts), {9})

    def test_vsharp_user_word_direct_base(self):
        # s_load_dwordx4 s[0:3], s[8:9], null: s8/s9 are user words, so the low
        # word is the descriptor base the runner's single CBV stands in for.
        code = code_of([_sopp(0x20, 0x3), _smem(0x02, 8, 0), _sopp(0x01)])
        self.assertEqual(raster._vsharp_user_words(rdna2.decode(code)), {8})

    def test_vsharp_user_word_written_base_is_not_seeded(self):
        # the base is written by the program, so it is not user data
        code = code_of([_sopp(0x20, 0x3), _sop1_mov(8, 128), _sop1_mov(9, 0),
                        _smem(0x02, 8, 0), _sopp(0x01)])
        self.assertEqual(raster._vsharp_user_words(rdna2.decode(code)), set())


    def test_load_abi_absent(self):
        import tempfile
        with tempfile.TemporaryDirectory() as d:
            self.assertIsNone(raster.load_abi(Path(d)))


if __name__ == "__main__":
    unittest.main()
