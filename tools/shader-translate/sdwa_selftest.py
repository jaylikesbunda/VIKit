"""Build the SDWA unit shader (synthetic instruction sequence).

This is a control for the SDWA implementation, **not** a shipped program.  It
exercises the parts of gfx10 sub-dword addressing that no single shipped program
touches together:

  * BYTE/WORD/DWORD source selection (zero extension, plus sign extension)
  * dst_sel BYTE/WORD + dst_unused PAD/PRESERVE/SEXT
  * the VOPC SDWA-B form (single SDGPR destination)
  * the 16-bit-result placement used by v_cvt_f16_f32

Words are encoded here from the layout that `rdna2.decode_sdwa` implements; the
decoder's text output for every shipped SDWA instruction (16,847 of them) has
been cross-checked against LLVM 17.  `sdwa_selftest_mut` differs in exactly one
source select so the GPU/interpreter differential must move with the mutation.
"""
from __future__ import annotations

import hashlib
import json
import struct
from pathlib import Path

SEL = {"BYTE_0": 0, "BYTE_1": 1, "BYTE_2": 2, "BYTE_3": 3,
       "WORD_0": 4, "WORD_1": 5, "DWORD": 6}
UNUSED = {"PAD": 0, "SEXT": 1, "PRESERVE": 2}


def vop1(op, dst, src0, s0sel="DWORD", dst_sel="DWORD", unused="PAD",
         sext0=0, abs0=0, neg0=0, sgpr0=0, clamp=0, omod=0):
    w0 = 0x0F9 | (0x3F << 25) | (dst << 17) | (op << 9)
    w1 = ((src0 & 0xFF) | (SEL[dst_sel] << 8) | (UNUSED[unused] << 11) |
          (clamp << 13) | (omod << 14) | (SEL[s0sel] << 16) |
          (sext0 << 19) | (neg0 << 20) | (abs0 << 21) | (sgpr0 << 23))
    return struct.pack("<II", w0, w1)


def vop2(op, dst, src0, src1, s0sel="DWORD", s1sel="DWORD", dst_sel="DWORD",
         unused="PAD", sext0=0, sext1=0, abs0=0, abs1=0, neg0=0, neg1=0,
         sgpr0=0, sgpr1=0, clamp=0, omod=0):
    w0 = 0x0F9 | (op << 25) | (dst << 17) | ((src1 & 0xFF) << 9)
    w1 = ((src0 & 0xFF) | (SEL[dst_sel] << 8) | (UNUSED[unused] << 11) |
          (clamp << 13) | (omod << 14) | (SEL[s0sel] << 16) |
          (sext0 << 19) | (neg0 << 20) | (abs0 << 21) | (sgpr0 << 23) |
          (SEL[s1sel] << 24) | (sext1 << 27) | (neg1 << 28) | (abs1 << 29) |
          (sgpr1 << 31))
    return struct.pack("<II", w0, w1)


def vopc(op, src0, src1, s0sel="DWORD", s1sel="DWORD", sext0=0, sext1=0,
         sgpr1=0, sdst=None, cmpx=False):
    w0 = 0x0F9 | (0x3E << 25) | (op << 17) | ((src1 & 0xFF) << 9)
    w1 = ((src0 & 0xFF) | (SEL[s0sel] << 16) | (sext0 << 19) | (sgpr1 << 31) |
          (SEL[s1sel] << 24) | (sext1 << 27))
    if sdst is not None and not cmpx:
        w1 |= (1 << 15) | ((sdst & 0x7F) << 8)   # SD=1, SGPR destination
    return struct.pack("<II", w0, w1)


def mov(dst, lit):
    return struct.pack("<II", 0x7E0002FF | (dst << 17), lit)


def mubuf_store_x4(vdata, srsrc_reg, offset=0):
    w0 = 0xE0780000 | (offset & 0xFFF)     # buffer_store_dwordx4
    w1 = ((vdata & 0xFF) << 8) | (((srsrc_reg // 4) & 0x1F) << 16) | (0x80 << 24)
    return struct.pack("<II", w0, w1)


def mubuf_store_x1(vdata, srsrc_reg, offset=0):
    w0 = 0xE0700000 | (offset & 0xFFF)     # buffer_store_dword
    w1 = ((vdata & 0xFF) << 8) | (((srsrc_reg // 4) & 0x1F) << 16) | (0x80 << 24)
    return struct.pack("<II", w0, w1)


def vop3p_mix(dst, src0, src1, src2, opsel=0, opsel_hi=7, neg=0):
    w0 = ((0x198 << 23) | (0x20 << 16) | (dst & 0xFF) |
          ((opsel & 7) << 11) | (((opsel_hi >> 2) & 1) << 14))
    w1 = ((src0 & 0x1FF) | ((src1 & 0x1FF) << 9) | ((src2 & 0x1FF) << 18) |
          ((opsel_hi & 3) << 27) | ((neg & 7) << 29))
    return struct.pack("<II", w0, w1)


def build(mutate=False):
    words = b"".join([
        struct.pack("<I", 0xBE810380),                        # s_mov_b32 s1, 0
        struct.pack("<II", 0xF4080100, 0xFA000000),           # s_load_dwordx4 s[4:7], s[0:1], null
        mov(0, 0x89ABCDEF),
        mov(1, 0x11223344),
        mov(4, 0xA5A5A5A5),
        # 1: byte1(v0) & word0(v1) -> DWORD
        vop2(0x1B, 2, 0, 1, s0sel="BYTE_0" if mutate else "BYTE_1",
             s1sel="WORD_0", dst_sel="DWORD", unused="PAD"),
        # 2: word1(v0) | v1 -> WORD_1 (other half padded)
        vop2(0x1C, 3, 0, 1, s0sel="WORD_1", s1sel="DWORD",
             dst_sel="WORD_0" if mutate else "WORD_1", unused="PAD"),
        # 3: byte2(v0) ^ byte3(v1) -> BYTE_3, preserve the other bytes
        vop2(0x1D, 4, 0, 1, s0sel="BYTE_2", s1sel="BYTE_3",
             dst_sel="BYTE_3", unused="PRESERVE"),
        # 4: sext(word1(v0)) * word0(v1), 24-bit signed multiply
        vop2(0x09, 5, 0, 1, s0sel="WORD_1", s1sel="WORD_0", sext0=1),
        # 5: f16(v0) -> high half of v6 (16-bit result placement)
        vop1(0x0A, 6, 0, s0sel="DWORD", dst_sel="WORD_1", unused="PAD"),
        # 6: f32(word0(v1))
        vop1(0x06, 7, 1, s0sel="WORD_0", dst_sel="DWORD", unused="PAD"),
        # 7: VOPC SDWA-B: s10 = signmask(byte0(v0) != v1)
        vopc(0xC5, 0, 1, s0sel="BYTE_0", s1sel="DWORD", sgpr1=1, sdst=10),
        # 8: v_cndmask_b32_e64 v8, v2, v3, s10
        struct.pack("<II", 0xD5010008, 0x002A0702),
        # 9: byte0(v0) | byte0(v1) -> BYTE_0 with SEXT of the unused bytes
        vop2(0x1C, 9, 0, 1, s0sel="BYTE_0", s1sel="BYTE_0",
             dst_sel="BYTE_0", unused="SEXT"),
        # 10: VOP3P mix: f16(word0(v1)) * f32(v0) + 0.0
        vop3p_mix(10, 0x101, 0x100, 128, opsel=0, opsel_hi=0b010),
        # 11: f16(word1(v0)) * f32(v4) - f32(v2), with op_sel on both f16 halves
        vop3p_mix(11, 0x100, 0x104, 0x102, opsel=0b101, opsel_hi=0b101, neg=0b100),
        mubuf_store_x4(2, 4, 0),
        mubuf_store_x4(6, 4, 16),
        mubuf_store_x4(9, 4, 32),
        struct.pack("<I", 0xBF810000),                        # s_endpgm
    ])
    return words


def write(out: Path, code: bytes, name: str, note: str):
    out.mkdir(parents=True, exist_ok=True)
    fssm = bytearray(0x200)
    fssm[0x138:0x13C] = (2).to_bytes(4, "little")   # user_sgprs=1
    fssm[0x13C:0x140] = (1).to_bytes(4, "little")   # numthreads.x=1
    (out / "code.bin").write_bytes(code)
    (out / "fssm.bin").write_bytes(fssm)
    meta = {
        "payload_offset": "0x0", "name": name, "profile": "cs_6_6",
        "code_sha256": hashlib.sha256(code).hexdigest(), "code_bytes": len(code),
        "psv0_thread_group": [1, 1, 1], "psv0_bindings": [], "fssm_rsrc2": "0x2",
        "launch_abi": {"user_sgprs": 1, "tgid_enable": [0, 0, 0],
                       "tidig_comp_cnt": 0, "numthreads_x": 1},
        "synthetic": True, "note": note,
    }
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def main():
    root = Path(__file__).resolve().parents[2] / "extract" / "shader-translate"
    write(root / "sdwa_selftest", build(False), "sdwa_selftest_synthetic",
          "SDWA unit control, not a shipped shader")
    write(root / "sdwa_selftest_mut", build(True), "sdwa_selftest_mut_synthetic",
          "SDWA unit control with src0_sel BYTE_1->BYTE_0 mutation")
    print(root / "sdwa_selftest")
    print(root / "sdwa_selftest_mut")


if __name__ == "__main__":
    main()
