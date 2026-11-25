"""Author 2D packed-NSA image load, store and sample controls."""
import argparse
import hashlib
import json
import struct
from pathlib import Path


def u32(word):
    return struct.pack("<I", word)


def smem_load_x8(dst, imm):
    return struct.pack("<II", (0x3D << 26) | (3 << 18) | (dst << 6),
                       (125 << 25) | imm)


def mimg(op, data, addresses, srsrc, *, sampler=0, dmask=15, unorm=False):
    w0 = ((0x3C << 26) | (op << 18) | (1 << 3) | (1 << 1) |
          (dmask << 8) | (int(unorm) << 12))
    w1 = addresses[0] | (data << 8) | ((srsrc // 4) << 16) | ((sampler // 4) << 21)
    packed = sum(v << (8 * i) for i, v in enumerate(addresses[1:]))
    return struct.pack("<III", w0, w1, packed)


def mov(dst, src):
    return u32((0x3F << 25) | (1 << 9) | (dst << 17) | src)


def sample_coordinates(dst, src):
    # float(dst) = (float(src) + 0.5) * 0.125
    return (u32((0x3F << 25) | (6 << 9) | (dst << 17) | (0x100 + src)) +
            u32((3 << 25) | (dst << 17) | (dst << 9) | 240) +
            u32((7 << 25) | (dst << 17) | (dst << 9) | 255) + u32(0x3E000000))


def build(sample, swap=False):
    code = [
        u32(0xBE810380), smem_load_x8(4, 0), smem_load_x8(16, 0x20)
    ]
    if sample:
        code += [
            u32(0xB0180092),  # s_movk_i32 s24, 0x92
            u32(0xBE9903FF), u32(0x00C00000),
            u32(0xBE9A03FF), u32(0x14500000),
            u32(0xBE9B0380),
            sample_coordinates(7, 0),
            sample_coordinates(8, 1),
            mov(22, 128),
            mimg(0x24, 10, [8, 7, 22] if swap else [7, 8, 22], 4, sampler=24),
        ]
    else:
        code += [mimg(0, 10, [1, 0] if swap else [0, 1], 4, unorm=True)]
    code += [mimg(8, 10, [0, 1], 16, unorm=True), u32(0xBF810000)]
    return b"".join(code)


def write(out, sample, swap):
    name = "image_nsa_" + ("sample" if sample else "load") + ("_mut" if swap else "")
    dest = out / name
    dest.mkdir(parents=True, exist_ok=False)
    code = build(sample, swap)
    fssm = bytearray(0x200)
    fssm[0x138:0x13C] = (2 | (1 << 11)).to_bytes(4, "little")
    fssm[0x13C:0x140] = (8).to_bytes(4, "little")
    bindings = [
        {"type": 3, "space": 1, "low": 267, "high": 267, "kind": 2},
        {"type": 6, "space": 1, "low": 19, "high": 19, "kind": 2},
    ]
    if sample:
        bindings.append({"type": 1, "space": 1, "low": 3, "high": 3, "kind": 14})
    meta = {"payload_offset": "0x0", "name": name + "_synthetic", "profile": "cs_6_6",
            "code_sha256": hashlib.sha256(code).hexdigest(), "code_bytes": len(code),
            "psv0_thread_group": [8, 8, 1], "psv0_bindings": bindings,
            "fssm_rsrc2": "0x802", "synthetic": True}
    (dest / "code.bin").write_bytes(code)
    (dest / "fssm.bin").write_bytes(fssm)
    (dest / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    for sample in (False, True):
        for swap in (False, True):
            write(args.out, sample, swap)


if __name__ == "__main__":
    main()
