"""Build the FP-mode unit shader (synthetic instruction sequence).

This is a control for the MODE/FTZ implementation, **not** a shipped program:
  s_setreg MODE[3:2]=0
  v0 = 0x00000001 (the smallest f32 denormal)
  v1 = 1.0
  v2 = v0 * v1          -> 0 under FTZ, 0x00000001 if denormals are preserved
  buffer_store_dword v2
"""
from __future__ import annotations

import hashlib
import json
import struct
from pathlib import Path

WORDS = [
    0xba800881, 0x00000000,   # s_setreg_imm32_b32 hwreg(MODE,2,2), 0
    0xbe810380,               # s_mov_b32 s1, 0
    0xf4080100, 0xfa000000,   # s_load_dwordx4 s[4:7], s[0:1], null
    0x7e0002ff, 0x00000001,   # v_mov_b32_e32 v0, 0x00000001 (literal)
    0x7e0202f2,               # v_mov_b32_e32 v1, 1.0
    0x10040300,               # v_mul_f32_e32 v2, v0, v1
    0xe0700000, 0x80010200,   # buffer_store_dword v2, off, s[4:7], 0
    0xbf810000,               # s_endpgm
]
CODE = b"".join(struct.pack("<I", w) for w in WORDS)


def main():
    out = Path(__file__).resolve().parents[2] / "extract" / "shader-translate" / "fp_selftest"
    out.mkdir(parents=True, exist_ok=True)
    fssm = bytearray(0x200)
    # user_sgprs=1, no TGID, no TIDIG, numthreads.x=1
    fssm[0x138:0x13C] = (2).to_bytes(4, "little")
    fssm[0x13C:0x140] = (1).to_bytes(4, "little")
    (out / "code.bin").write_bytes(CODE)
    (out / "fssm.bin").write_bytes(fssm)
    meta = {
        "payload_offset": "0x0",
        "name": "fp_selftest_synthetic",
        "profile": "cs_6_6",
        "code_sha256": hashlib.sha256(CODE).hexdigest(),
        "code_bytes": len(CODE),
        "psv0_thread_group": [1, 1, 1],
        "psv0_bindings": [],
        "fssm_rsrc2": "0x2",
        "launch_abi": {"user_sgprs": 1, "tgid_enable": [0, 0, 0],
                       "tidig_comp_cnt": 0, "numthreads_x": 1},
        "synthetic": True,
        "note": "FP-mode control, not a shipped shader",
    }
    (out / "meta.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")

    # Control: the same code without the MODE write.  Denormals are preserved,
    # so the stored dword is 0x00000001 instead of 0.
    nomode = out.parent / "fp_selftest_nomode"
    nomode.mkdir(parents=True, exist_ok=True)
    code2 = CODE[8:]
    (nomode / "code.bin").write_bytes(code2)
    (nomode / "fssm.bin").write_bytes(fssm)
    meta2 = dict(meta)
    meta2.update({"name": "fp_selftest_nomode_synthetic",
                  "code_sha256": hashlib.sha256(code2).hexdigest(),
                  "code_bytes": len(code2),
                  "note": "FP-mode control without s_setreg; denormals preserved"})
    (nomode / "meta.json").write_text(json.dumps(meta2, indent=2) + "\n", encoding="utf-8")
    print(out)
    print(nomode)


if __name__ == "__main__":
    main()
