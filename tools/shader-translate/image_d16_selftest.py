"""Build an image_load d16 unit shader (16-bit float source, packed results).

Synthetic control, **not** a shipped program.  The source view is
R16G16B16A16_FLOAT and `image_load ... d16` must pack components 0/1 and 2/3
into two VGPRs; the packed dwords are written to a buffer UAV.  The values are
exact in f16, so the proof is 0 ULP (the d16 merge is a bit operation).

The interpreter obtains the numeric class from the declared T# format code
(71 = 16_16_16_16_FLOAT, public GFX10 enum); the runtime T# is otherwise opaque.
"""
from __future__ import annotations

import hashlib
import json
import struct
from pathlib import Path

FMT_16_16_16_16_FLOAT = 71


def smem_load(op, dst, sbase, imm):
    w0 = (0x3D << 26) | (op << 18) | (dst << 6) | (sbase // 2)
    w1 = (125 << 25) | (imm & 0x1FFFF)
    return struct.pack("<II", w0, w1)


def mimg_load_d16(vdata, srsrc, dmask=0xF, unorm=0):
    w0 = ((0x3C << 26) | (0 << 18) | (1 << 3) |
          ((dmask & 0xF) << 8) | ((unorm & 1) << 12))
    w1 = ((vdata & 0xFF) << 8) | (((srsrc // 4) & 0x1F) << 16) | (1 << 31)
    return struct.pack("<II", w0, w1)


def mubuf_store_x2(vdata, vaddr, srsrc, offset=0):
    w0 = (0xE0000000 | (0x1D << 18) | (1 << 12) | (offset & 0xFFF))
    w1 = ((vaddr & 0xFF) | ((vdata & 0xFF) << 8) |
          (((srsrc // 4) & 0x1F) << 16) | (0x80 << 24))
    return struct.pack("<II", w0, w1)


def v_lshlrev(dst, shift, src):
    return struct.pack("<I", (0x1A << 25) | (dst << 17) | (src << 9) | (128 + shift))


def v_lshl_add(dst, a, b, c):
    w0 = (0x35 << 26) | (0x346 << 16) | (dst & 0xFF)
    w1 = ((a & 0x1FF) | ((b & 0x1FF) << 9) | ((c & 0x1FF) << 18))
    return struct.pack("<II", w0, w1)


def build(swap=False):
    code = b"".join([
        struct.pack("<I", 0xBE810380),                 # s_mov_b32 s1, 0
        smem_load(0x3, 4, 0, 0),                       # T# source (8 dwords)
        smem_load(0x2, 16, 0, 0x20),                   # V# destination
        mimg_load_d16(2, 4),                           # v2/v3 <- packed texel
        v_lshlrev(6, 6, 1),                            # v6 = y * 64
        v_lshl_add(6, 0x100, 131, 0x106),              # v6 += v0 * 8
        mubuf_store_x2(2, 6, 16),                      # store the two dwords
        struct.pack("<I", 0xBF810000),
    ])
    return code


def write(out: Path, code: bytes, name: str, note: str):
    out.mkdir(parents=True, exist_ok=True)
    fssm = bytearray(0x200)
    fssm[0x138:0x13C] = (2 | (1 << 11)).to_bytes(4, "little")   # user_sgprs=1, 2D TIDs
    fssm[0x13C:0x140] = (8).to_bytes(4, "little")
    (out / "code.bin").write_bytes(code)
    (out / "fssm.bin").write_bytes(fssm)
    meta = {
        "payload_offset": "0x0", "name": name, "profile": "cs_6_6",
        "code_sha256": hashlib.sha256(code).hexdigest(), "code_bytes": len(code),
        "psv0_thread_group": [8, 8, 1], "psv0_bindings": [], "fssm_rsrc2": "0x802",
        "image_view": "half", "image_format": FMT_16_16_16_16_FLOAT,
        "launch_abi": {"user_sgprs": 1, "tgid_enable": [0, 0, 0],
                       "tidig_comp_cnt": 1, "numthreads_x": 8},
        "synthetic": True, "note": note,
    }
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def main():
    root = Path(__file__).resolve().parents[2] / "extract" / "shader-translate"
    write(root / "image_d16_selftest", build(False),
          "image_d16_selftest_synthetic",
          "image_load d16 unit control, not a shipped shader")
    print(root / "image_d16_selftest")


if __name__ == "__main__":
    main()
