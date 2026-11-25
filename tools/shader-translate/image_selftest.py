"""Build typed 2D image_load/image_store unit shaders (uint/sint/float views).

Synthetic controls, **not** shipped programs.  Each shader loads one texel and
writes it to the same coordinate of a second image.  The proof harness binds
R32G32B32A32_UINT / _SINT / _FLOAT resources and emits the matching HLSL view,
which is the contract the translator needs for typed images whose T# lives in
a runtime descriptor table.

The mutated build swaps the x/y coordinates, so the GPU/interpreter differential
must move with it.  Image *format* conversion (unorm/snorm/16-bit packing) is a
separate model; these controls cover the numeric view class only.
"""
from __future__ import annotations

import hashlib
import json
import struct
from pathlib import Path


def smem_load_x8(dst, sbase, imm):
    w0 = (0x3D << 26) | (0x3 << 18) | (dst << 6) | (sbase // 2)
    w1 = (125 << 25) | (imm & 0x1FFFF)
    return struct.pack("<II", w0, w1)


def mimg_load(vdata, coord, srsrc, dmask=0xF, unorm=1):
    w0 = ((0x3C << 26) | (0 << 18) | (0 << 1) | (1 << 3) |
          ((dmask & 0xF) << 8) | ((unorm & 1) << 12))
    w1 = ((vdata & 0xFF) << 8) | (((srsrc // 4) & 0x1F) << 16)
    return struct.pack("<II", w0, w1)


def mimg_store(vdata, srsrc, vaddr=0, dmask=0xF, unorm=1):
    w0 = ((0x3C << 26) | (8 << 18) | (0 << 1) | (1 << 3) |
          ((dmask & 0xF) << 8) | ((unorm & 1) << 12))
    w1 = ((vaddr & 0xFF) | ((vdata & 0xFF) << 8) |
          (((srsrc // 4) & 0x1F) << 16))
    return struct.pack("<II", w0, w1)


def v_mov(dst, src):
    return struct.pack("<I", (0x3F << 25) | (0x01 << 9) | (dst << 17) | (src & 0x1FF))


def build(swap=False):
    add = (struct.pack("<I", (0x25 << 25) | (6 << 17) | (129)) +
           v_mov(7, 0x101)) if swap else b""
    store_addr = 6 if swap else 0
    code = b"".join([
        struct.pack("<I", 0xBE810380),                 # s_mov_b32 s1, 0
        smem_load_x8(4, 0, 0),                         # T# for the source (8 dwords)
        smem_load_x8(16, 0, 0x20),                     # T# for the destination
        mimg_load(2, 0, 4),                            # v[2:5] <- source
        add,                                           # mutation: x+1
        mimg_store(2, 16, store_addr),                 # v[2:5] -> dest
        struct.pack("<I", 0xBF810000),
    ])
    return code


def write(out: Path, code: bytes, name: str, view: str, note: str):
    out.mkdir(parents=True, exist_ok=True)
    fssm = bytearray(0x200)
    fssm[0x138:0x13C] = (2 | (1 << 11)).to_bytes(4, "little")   # user_sgprs=1, 2D TIDs
    fssm[0x13C:0x140] = (8).to_bytes(4, "little")   # numthreads.x=8
    (out / "code.bin").write_bytes(code)
    (out / "fssm.bin").write_bytes(fssm)
    meta = {
        "payload_offset": "0x0", "name": name, "profile": "cs_6_6",
        "code_sha256": hashlib.sha256(code).hexdigest(), "code_bytes": len(code),
        "psv0_thread_group": [8, 8, 1], "psv0_bindings": [], "fssm_rsrc2": "0x802",
        "image_view": view,
        "launch_abi": {"user_sgprs": 1, "tgid_enable": [0, 0, 0],
                       "tidig_comp_cnt": 1, "numthreads_x": 8},
        "synthetic": True, "note": note,
    }
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def main():
    root = Path(__file__).resolve().parents[2] / "extract" / "shader-translate"
    for view in ("uint", "sint", "float"):
        write(root / f"image_{view}_selftest", build(False),
              f"image_{view}_selftest_synthetic", view,
              f"typed image load/store ({view} view), not a shipped shader")
        write(root / f"image_{view}_selftest_mut", build(True),
              f"image_{view}_selftest_mut_synthetic", view,
              f"typed image load/store ({view} view), coordinate mutation control")
    print("built image_{uint,sint,float}_selftest")


if __name__ == "__main__":
    main()
