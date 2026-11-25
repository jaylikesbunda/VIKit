"""Build the ds_swizzle_b32 unit shader (synthetic instruction sequence).

This is a control for the wave-lane swizzle implementation, **not** a shipped
program.  It exercises BITMASK_PERM and the SWAP symbolic encodings, which is
the surface the shipped cat-corpus uses:

  * SWAP,1 / SWAP,8 (bitmask xor masks 1 and 8)
  * BITMASK_PERM "pippi" (and=0x1f, or=0, xor=9)
  * QUAD_PERM (synthetic mutation only)

The mutated build differs in exactly one swizzle pattern, so the GPU/interpreter
differential must move with it.  The core encoding (bit 15 selects QUAD_PERM;
BITMASK has and/or/xor masks at bits 4:0/9:5/14:10) is the AMD public ISA /
LLVM Swizzle encoding; the decoder's text for every shipped swizzle has been
checked against LLVM 17's `offset:swizzle(...)` output.
"""
from __future__ import annotations

import hashlib
import json
import struct
from pathlib import Path


def ds_swizzle(vdst: int, vsrc: int, offset: int):
    w0 = (0x36 << 26) | (0x35 << 18) | (offset & 0xFFFF)
    w1 = (vdst & 0xFF) << 24 | (vsrc & 0xFF)
    return struct.pack("<II", w0, w1)


def mov(dst, lit):
    return struct.pack("<II", 0x7E0002FF | (dst << 17), lit)


def mubuf_store_x4(vdata, srsrc_reg, offset=0):
    w0 = 0xE0780000 | (offset & 0xFFF)     # buffer_store_dwordx4
    w1 = ((vdata & 0xFF) << 8) | (((srsrc_reg // 4) & 0x1F) << 16) | (0x80 << 24)
    return struct.pack("<II", w0, w1)


def bitmask(and_m, or_m, xor_m):
    return (and_m | (or_m << 5) | (xor_m << 10)) & 0x7FFF


def v_lshlrev(dst, shift, src):
    w0 = (0x1A << 25) | (dst << 17) | (src << 9) | (128 + shift)
    return struct.pack("<I", w0)


def mubuf_store_x4_offen(vdata, vaddr, srsrc_reg, offset=0):
    w0 = 0xE0780000 | (1 << 12) | (offset & 0xFFF)    # buffer_store_dwordx4 offen
    w1 = ((vaddr & 0xFF) | ((vdata & 0xFF) << 8) |
          (((srsrc_reg // 4) & 0x1F) << 16) | (0x80 << 24))
    return struct.pack("<II", w0, w1)


def build(mutate=False):
    swap1 = bitmask(0x1F, 0, 2 if mutate else 1)
    pippi = bitmask(0x1F, 0, 9)
    swap8 = bitmask(0x1F, 0, 8)
    code = b"".join([
        struct.pack("<I", 0xBE810380),                # s_mov_b32 s1, 0
        struct.pack("<II", 0xF4080100, 0xFA000000),   # s_load_dwordx4 s[4:7], s[0:1], null
        ds_swizzle(1, 0, swap1),                      # v1 = swizzle(lane)
        ds_swizzle(2, 0, pippi),                      # v2 = bitmask pippi
        ds_swizzle(3, 0, swap8),                      # v3 = lane ^ 8
        mov(4, 0),
        v_lshlrev(5, 4, 0),                           # v5 = lane * 16 (byte address)
        mubuf_store_x4_offen(1, 5, 4, 0),
        struct.pack("<I", 0xBF810000),                # s_endpgm
    ])
    return code


def write(out: Path, code: bytes, name: str, note: str):
    out.mkdir(parents=True, exist_ok=True)
    fssm = bytearray(0x200)
    fssm[0x138:0x13C] = (2).to_bytes(4, "little")   # user_sgprs=1
    fssm[0x13C:0x140] = (32).to_bytes(4, "little")  # numthreads.x=32
    (out / "code.bin").write_bytes(code)
    (out / "fssm.bin").write_bytes(fssm)
    meta = {
        "payload_offset": "0x0", "name": name, "profile": "cs_6_6",
        "code_sha256": hashlib.sha256(code).hexdigest(), "code_bytes": len(code),
        "psv0_thread_group": [32, 1, 1], "psv0_bindings": [], "fssm_rsrc2": "0x2",
        "launch_abi": {"user_sgprs": 1, "tgid_enable": [0, 0, 0],
                       "tidig_comp_cnt": 0, "numthreads_x": 32},
        "synthetic": True, "note": note,
    }
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def main():
    root = Path(__file__).resolve().parents[2] / "extract" / "shader-translate"
    write(root / "ds_swizzle_selftest", build(False),
          "ds_swizzle_selftest_synthetic",
          "ds_swizzle unit control, not a shipped shader")
    write(root / "ds_swizzle_selftest_mut", build(True),
          "ds_swizzle_selftest_mut_synthetic",
          "ds_swizzle unit control with SWAP,1 -> SWAP,2 mutation")
    print(root / "ds_swizzle_selftest")
    print(root / "ds_swizzle_selftest_mut")


if __name__ == "__main__":
    main()
