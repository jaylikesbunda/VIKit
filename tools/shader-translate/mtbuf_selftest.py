"""Build the MTBUF (tbuffer_load_format_*) unit shader.

Synthetic control, **not** a shipped program.  It decodes three shipped MTBUF
formats from a byte-address buffer and writes the result dwords out through a
buffer UAV:

  * 8_8_8_8_UNORM  (GFX10 format 56)
  * 2_10_10_10_UNORM (format 50)
  * 16_16_SNORM    (format 24)

The 7-bit format field is the GFX10 unified format at instruction bits [25:19]
(checked against LLVM 17's `format:[BUF_FMT_*]` output for all 54 shipped
MTBUF programs).  The GPU/interpreter differential covers decode, DST_SEL and
the byte-granular address merge.  The mutated build changes one format field.
"""
from __future__ import annotations

import hashlib
import json
import struct
from pathlib import Path

FMT_8_8_8_8_UNORM = 56
FMT_2_10_10_10_UNORM = 50
FMT_16_16_SNORM = 24


def mtbuf_load(op, fmt, vdata, vaddr, srsrc_reg, offset=0):
    w0 = (0x3A << 26) | ((fmt & 0x7F) << 19) | ((op & 7) << 16) | (1 << 12) | (offset & 0xFFF)
    w1 = ((vaddr & 0xFF) | ((vdata & 0xFF) << 8) |
          (((srsrc_reg // 4) & 0x1F) << 16) | (0x80 << 24))
    return struct.pack("<II", w0, w1)


def mubuf_store(op, vdata, vaddr, srsrc_reg, offset=0):
    w0 = (0xE0000000 | (op << 18) | (1 << 12) | (offset & 0xFFF))
    w1 = ((vaddr & 0xFF) | ((vdata & 0xFF) << 8) |
          (((srsrc_reg // 4) & 0x1F) << 16) | (0x80 << 24))
    return struct.pack("<II", w0, w1)


def v_lshlrev(dst, shift, src):
    w0 = (0x1A << 25) | (dst << 17) | (src << 9) | (128 + shift)
    return struct.pack("<I", w0)


def v_mov_lit(dst, lit):
    return struct.pack("<II", 0x7E0002FF | (dst << 17), lit)


def build(mutate=False):
    f2 = FMT_8_8_8_8_UNORM if mutate else FMT_2_10_10_10_UNORM
    code = b"".join([
        struct.pack("<I", 0xBE810380),                 # s_mov_b32 s1, 0
        struct.pack("<II", 0xF4080100, 0xFA000000),    # s_load_dwordx4 s[4:7], s[0:1], null
        struct.pack("<II", 0xF4080200, 0xFA000010),    # s[8:11], s[0:1], 0x10
        v_lshlrev(11, 6, 0),                           # v11 = lane * 64
        mtbuf_load(3, FMT_8_8_8_8_UNORM, 0, 11, 4),    # xyzw, r data
        mtbuf_load(2, f2, 4, 11, 4),                   # xyz, 2:10:10:10
        mtbuf_load(1, FMT_16_16_SNORM, 8, 11, 4),      # xy, 16_16 snorm
        v_mov_lit(7, 0),
        mubuf_store(0x1E, 0, 11, 8, 0),                # store x4 at +0
        mubuf_store(0x1F, 4, 11, 8, 16),               # store x3 at +16
        mubuf_store(0x1D, 8, 11, 8, 32),               # store x2 at +32
        struct.pack("<I", 0xBF810000),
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
    write(root / "mtbuf_selftest", build(False), "mtbuf_selftest_synthetic",
          "MTBUF typed-buffer unit control, not a shipped shader")
    write(root / "mtbuf_selftest_mut", build(True), "mtbuf_selftest_mut_synthetic",
          "MTBUF unit control with format 2_10_10_10 -> 8_8_8_8 mutation")
    print(root / "mtbuf_selftest")
    print(root / "mtbuf_selftest_mut")


if __name__ == "__main__":
    main()
