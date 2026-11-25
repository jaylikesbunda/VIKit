"""Author a bounded 1D SRV image load and 2D UAV output control."""
import argparse
import hashlib
import json
from pathlib import Path

from image_nsa_selftest import mimg, smem_load_x8, u32


def build(swap=False, oob=False):
    source = 2 if oob else (1 if swap else 0)
    # A scalar address in v0 or v1, nonzero dmask, unnormalized coordinates.
    load_w0 = (0x3C << 26) | (15 << 8) | (1 << 12)
    load_w1 = source | (10 << 8) | (1 << 16)
    return b"".join([
        u32(0xBE810380), smem_load_x8(4, 0), smem_load_x8(16, 0x20),
        u32((0x25 << 25) | (2 << 17) | 136) if oob else b"",
        u32(load_w0), u32(load_w1),
        mimg(8, 10, [0, 1], 16, unorm=True), u32(0xBF810000),
    ])


def write(out, swap, oob=False):
    name = "image_1d_load" + ("_oob" if oob else ("_mut" if swap else ""))
    dest = out / name
    dest.mkdir(parents=True, exist_ok=False)
    code = build(swap, oob)
    fssm = bytearray(0x200)
    fssm[0x138:0x13C] = (2 | (1 << 11)).to_bytes(4, "little")
    fssm[0x13C:0x140] = (8).to_bytes(4, "little")
    meta = {
        "payload_offset": "0x0", "name": name + "_synthetic", "profile": "cs_6_6",
        "code_sha256": hashlib.sha256(code).hexdigest(), "code_bytes": len(code),
        "psv0_thread_group": [8, 8, 1],
        "psv0_bindings": [
            {"type": 3, "space": 1, "low": 267, "high": 267, "kind": 1},
            {"type": 6, "space": 1, "low": 19, "high": 19, "kind": 2},
        ],
        "fssm_rsrc2": "0x802", "image_view": "float", "synthetic": True,
    }
    (dest / "code.bin").write_bytes(code)
    (dest / "fssm.bin").write_bytes(fssm)
    (dest / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--out", type=Path, required=True)
    args = parser.parse_args()
    for swap in (False, True):
        write(args.out, swap)
    write(args.out, False, True)


if __name__ == "__main__":
    main()
