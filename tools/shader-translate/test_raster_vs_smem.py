"""Synthetic controls for the raster VS `s_load_dwordx4` / CBV path.

These are authored RDNA2 bytes, not shipped programs and never counted as one.
They pin the two rules `raster.translate_vs` now shares with the PS path:

  * `s_load_dwordx4` with a user-data V# (SMEM op 0x02) is a *descriptor*
    fetch, so it is elided and must never become a C0v read.
  * `s_buffer_load_dwordx4` (SMEM op 0x0A) is the data read and maps to
    `C0v[imm >> 4]`, exactly as the shipped PS does.

The interpreter agreement check compares the HLSL's implied values with the
wave interpreter reading the same seeded memory, so the C0v index/component
mapping is not just text.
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


def _sopp(op, simm16=0):
    return 0xBF800000 | (op << 16) | simm16


def _sop1_mov(dst, src):
    # s_mov_b32 sdst, ssrc (SOP1 0x17D, opcode 0x03)
    return 0xBE800000 | (0x03 << 8) | (dst << 16) | src


def _smem(op, sbase, sdst, cnt, imm=0, soff=125):
    w0 = 0xF4000000 | (op << 18) | ((sbase // 2) & 0x3F) | (sdst << 6)
    w1 = ((soff & 0x7F) << 25) | (imm & 0x1FFFFF)
    return w0, w1


def _vop1_mov(vdst, ssrc):
    # v_mov_b32_e32 vdst, ssrc (VOP1 0x3F<<25, opcode 0x01)
    return 0x7E000000 | (0x01 << 9) | (vdst << 17) | ssrc


def _exp(target, en, vsrcs, compr=0, done=1):
    w0 = (0x3E << 26) | (en & 0xF) | ((target & 0x3F) << 4)
    w0 |= (compr << 10) | (done << 11)
    w1 = vsrcs[0] | (vsrcs[1] << 8) | (vsrcs[2] << 16) | (vsrcs[3] << 24)
    return w0, w1


def build(cbv_load_op=0x0A, include_vfetch=True, with_param=False):
    """s_inst_prefetch; [s_load_dwordx4]; s_buffer_load_dwordx4; 4x v_mov; exp.

    `with_param` adds `exp param0` so the VS output signature carries
    TEXCOORD0, which the raster PS input signature expects (a D3D12 PSO needs
    the PS inputs to be a subset of the VS outputs).
    """
    words = [_sopp(0x20, 0x3)]                       # s_inst_prefetch 0x3
    words.append(_sop1_mov(9, 0))                    # s_mov_b32 s9, s0 (=0)
    if include_vfetch:
        words.extend(_smem(0x02, 8, 0, 4))           # s_load_dwordx4 s[0:3], s[8:9]
    words.extend(_smem(cbv_load_op, 0, 0, 4))        # s_buffer_load_dwordx4 s[0:3], s[0:3]
    words.append(_sopp(0x0C, 0x70))                  # s_waitcnt lgkmcnt(0)
    for v in range(4):
        words.append(_vop1_mov(v, v))                # v_mov_b32_e32 vN, sN
    words.extend(_exp(12, 0xF, [0, 1, 2, 3]))        # exp pos0 v0,v1,v2,v3 done
    if with_param:
        words.extend(_exp(32, 0xF, [0, 1, 2, 3]))    # exp param0 v0,v1,v2,v3 done
    words.append(_sopp(0x01))                        # s_endpgm
    return b"".join(struct.pack("<I", w) for w in words)


def meta(cbv=True):
    m = {"name": "synthetic-vs-smem", "payload_offset": "0x0",
         "code_sha256": "0" * 64, "psv0_bindings": []}
    if cbv:
        m["cbv"] = {"reg": 3, "space": 1}
    return m


COLOR = [0x3F800000, 0x3F000000, 0x00000000, 0xBF800000]   # 1.0, 0.5, 0.0, -1.0
CB_BASE = 0x400000
VSHARP = 0x1000


class VsSmemTests(unittest.TestCase):
    def test_decode_names(self):
        names = [i.name for i in rdna2.decode(build())]
        self.assertEqual(names, ["s_inst_prefetch", "s_mov_b32", "s_load_dwordx4",
                                 "s_buffer_load_dwordx4", "s_waitcnt",
                                 "v_mov_b32_e32", "v_mov_b32_e32",
                                 "v_mov_b32_e32", "v_mov_b32_e32",
                                 "exp", "s_endpgm"])

    def test_hlsl_maps_descriptor_fetch_to_comment_and_buffer_load_to_cbv(self):
        hlsl, insts, inputs, exports, abi = raster.translate_vs(build(), meta())
        self.assertEqual(inputs, [])          # nothing preloaded is read
        self.assertEqual(abi["mode"], raster.ABI_NONE)
        self.assertIn(12, exports)
        self.assertIn("// CBV from PSV0: b3 space1.", hlsl)
        self.assertIn("cbuffer C0Block : register(b3, space1)", hlsl)
        self.assertIn("s_load_dwordx4 s[0:3], s[8:9], null (V# pointer fetch, bound as a CBV)", hlsl)
        for k, comp in enumerate("xyzw"):
            self.assertIn(f"    s{k} = C0v[0].{comp};", hlsl)
        # the descriptor fetch must not turn into a C0v read of its own
        self.assertEqual(hlsl.count("C0v[0]"), 4)
        # the export is snapshotted where the shipped exp reads the VGPRs
        exp_off = next(i.offset for i in insts if i.enc == "EXP")
        self.assertIn(f"float4 _e12_{exp_off:x} = float4(asfloat(v0), asfloat(v1), "
                      "asfloat(v2), asfloat(v3));", hlsl)
        self.assertIn(f"o.pos = _e12_{exp_off:x};", hlsl)

    def test_interpreter_matches_hlsl_operands(self):
        code = build()
        hlsl, insts, _, _, _ = raster.translate_vs(code, meta())
        abi = rdna2.LaunchAbi(user_sgprs=10, tgid=(0, 0, 0), tidig_comp_cnt=0, numthreads_x=1)
        mem, user = {}, [0] * 10
        for i, b in enumerate(COLOR):
            mem[CB_BASE + 4 * i] = b
        user[8] = VSHARP
        for k, v in enumerate([CB_BASE, 0, 4096, 0]):
            mem[VSHARP + 4 * k] = v
        interp = rdna2.WaveInterpreter(insts, abi, mem, {}, user)
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
        vals, en, _ = interp.exports[12]
        self.assertEqual(vals[:4], COLOR)
        self.assertEqual(en, 0xF)
        # the same four dwords the HLSL names through C0v[0].xyzw
        for k, comp in enumerate("xyzw"):
            self.assertIn(f"s{k} = C0v[0].{comp};", hlsl)
        self.assertEqual(interp.exports[12][0][:4], [mem[CB_BASE + 4 * k] for k in range(4)])

    def test_refused_without_cbv_binding(self):
        with self.assertRaisesRegex(raster.Refused, "no CBV binding"):
            raster.translate_vs(build(), meta(cbv=False))

    def test_wider_cbv_load_spans_uint4s(self):
        # s_buffer_load_dwordx8 (SMEM op 0x0B) is two uint4 accesses, not a refusal
        hlsl, _, _, _, _ = raster.translate_vs(build(cbv_load_op=0x0B), meta())
        for k in range(8):
            dword = k
            self.assertIn(f"    s{k} = C0v[{dword >> 2}].{'xyzw'[dword & 3]};", hlsl)

    def test_scalar_load_x8_is_a_descriptor_fetch(self):
        # s_load_dwordx8 (SMEM op 0x03) names two V# descriptors; it is elided
        # exactly like s_load_dwordx4 and must never become a C0v read.
        hlsl, _, _, _, _ = raster.translate_vs(build(cbv_load_op=0x03), meta())
        self.assertIn("s_load_dwordx8 s[0:7], s[0:1], null (V# pointer fetch, "
                      "bound as a CBV)", hlsl)
        self.assertNotIn("C0v", hlsl)

    def test_refused_cbv_load_without_descriptor_fetch(self):
        # a buffer load whose base quad never came from a V# fetch is refused
        with self.assertRaisesRegex(raster.Refused, "is not a fetched V# descriptor"):
            raster.translate_vs(build(include_vfetch=False), meta())

    def test_unaligned_but_dword_aligned_cbv_load(self):
        # imm=4 is a dword-aligned read of C0v[0].y..C0v[1].x
        code = bytearray(build())
        ins = next(i for i in rdna2.decode(code) if i.name == "s_buffer_load_dwordx4")
        w1 = struct.unpack_from("<I", code, ins.offset + 4)[0] | 0x4
        struct.pack_into("<I", code, ins.offset + 4, w1)
        hlsl, _, _, _, _ = raster.translate_vs(bytes(code), meta())
        for k, comp in enumerate(("y", "z", "w")):
            self.assertIn(f"    s{k} = C0v[0].{comp};", hlsl)
        self.assertIn("    s3 = C0v[1].x;", hlsl)

    def test_refused_cbv_load_not_dword_aligned(self):
        code = bytearray(build())
        ins = next(i for i in rdna2.decode(code) if i.name == "s_buffer_load_dwordx4")
        w1 = struct.unpack_from("<I", code, ins.offset + 4)[0] | 0x2
        struct.pack_into("<I", code, ins.offset + 4, w1)
        with self.assertRaisesRegex(raster.Refused, "not 4-byte aligned"):
            raster.translate_vs(bytes(code), meta())

    def test_refused_position_export_missing(self):
        # a VS that exports only parameters cannot produce a position
        code = bytearray(build())
        inst = next(i for i in rdna2.decode(code) if i.enc == "EXP")
        struct.pack_into("<I", code, inst.offset, (0x3E << 26) | 0xF | (32 << 4) | (1 << 11))
        with self.assertRaisesRegex(raster.Refused, "does not export pos0"):
            raster.translate_vs(bytes(code), meta())

    def test_refused_position_export_narrow(self):
        code = bytearray(build())
        inst = next(i for i in rdna2.decode(code) if i.enc == "EXP")
        struct.pack_into("<I", code, inst.offset, (0x3E << 26) | 0x7 | (12 << 4) | (1 << 11))
        with self.assertRaisesRegex(raster.Refused, "narrower than 4 components"):
            raster.translate_vs(bytes(code), meta())


class CoverageReferenceTests(unittest.TestCase):
    """The reference fill rule: degenerate geometry covers nothing."""

    def test_degenerate_zero_coverage(self):
        self.assertEqual(raster._coverage([(0.0, 0.0, 0.0, 0.0)] * 3, 64, 64), set())

    def test_behind_eye_zero_coverage(self):
        self.assertEqual(raster._coverage([(-1.0, -1.0, 0.0, -1.0),
                                           (3.0, -1.0, 0.0, 1.0),
                                           (-1.0, 3.0, 0.0, 1.0)], 64, 64), set())

    def test_fullscreen_triangle_covers_everything(self):
        cov = raster._coverage([(-1.0, -1.0, 0.0, 1.0), (3.0, -1.0, 0.0, 1.0),
                                (-1.0, 3.0, 0.0, 1.0)], 64, 64)
        self.assertEqual(len(cov), 64 * 64)

    def test_half_screen_triangle_is_partial(self):
        cov = raster._coverage([(-1.0, -1.0, 0.0, 1.0), (0.0, -1.0, 0.0, 1.0),
                                (-1.0, 1.0, 0.0, 1.0)], 64, 64)
        self.assertTrue(0 < len(cov) < 64 * 64)
        self.assertNotIn((63, 0), cov)


if __name__ == "__main__":
    unittest.main()
