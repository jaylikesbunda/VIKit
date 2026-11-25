"""Build paired LDS and contended atomic controls, including a two-wave barrier."""
import argparse
import hashlib
import json
from pathlib import Path
import struct

import ds_swizzle_selftest as ops


def word(x):
    return struct.pack("<I", x)


def ds(op, addr, data0=0, data1=0, dst=0, offset0=0, offset1=0):
    return struct.pack("<II", (0x36 << 26) | (op << 18) | offset0 | (offset1 << 8),
                       addr | (data0 << 8) | (data1 << 16) | (dst << 24))


def add(dst, constant, src):
    return word((0x25 << 25) | (dst << 17) | (src << 9) | (128 + constant))


def mov_v(dst, src):
    return word(0x7E000200 | (dst << 17) | (256 + src))


def build(st64=False, mutate=False):
    return b"".join([
        word(0xBE810380),                           # s1 = 0
        struct.pack("<II", 0xF4080100, 0xFA000000),  # fetch output V#
        ops.v_lshlrev(8, 4, 0),                    # output byte address
        ops.v_lshlrev(1, 9 if st64 else 4, 0),    # private LDS region
        add(2, 1, 0),
        add(3, 2, 0),
        ds(0x0F if st64 else 0x0E, 1, 2, 3,
           offset0=0 if st64 else 1, offset1=1 if st64 else 2),
        mov_v(4, 1),
        ds(0x37, 4, dst=4, offset0=0 if st64 else 1, offset1=64 if st64 else 2),
        ops.mov(7, 0x7FF0),
        ops.mov(6, 0),
        word(0xBE88037E),                           # save exec_lo
        word(0x7DA40080),                           # cmpx lane/thread id == 0
        ds(0x0D, 7, 6),                           # one lane initializes shared sum
        word(0xBEFE0308),                           # restore exec_lo
        word(0xBF8A0000),                           # group barrier
        ds(0x00, 7, 3 if mutate else 2),           # all 64 lanes contend
        word(0xBF8A0000),
        ds(0x36, 7, dst=6),
        ops.mubuf_store_x4_offen(4, 8, 4),
        word(0xBF810000),
    ])


def write(out, code, name):
    out.mkdir(parents=True, exist_ok=False)
    fssm = bytearray(0x200)
    rsrc2 = (64 << 15) | 2
    fssm[0x138:0x13C] = rsrc2.to_bytes(4, "little")
    fssm[0x13C:0x140] = (64).to_bytes(4, "little")
    (out / "code.bin").write_bytes(code)
    (out / "fssm.bin").write_bytes(fssm)
    meta = {"payload_offset": "0x0", "name": name, "profile": "cs_6_6",
            "code_sha256": hashlib.sha256(code).hexdigest(), "code_bytes": len(code),
            "psv0_thread_group": [64, 1, 1], "psv0_bindings": [], "fssm_rsrc2": f"{rsrc2:#x}",
            "launch_abi": {"user_sgprs": 1, "tgid_enable": [0, 0, 0],
                           "tidig_comp_cnt": 0, "numthreads_x": 64}, "synthetic": True}
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")


def main():
    p = argparse.ArgumentParser()
    p.add_argument("--out", type=Path, required=True)
    args = p.parse_args()
    for name, st64, mutate in (("lds_pair", False, False), ("lds_pair_mut", False, True),
                               ("lds_pair_st64", True, False)):
        write(args.out / name, build(st64, mutate), name)
        print(args.out / name)


if __name__ == "__main__":
    main()
