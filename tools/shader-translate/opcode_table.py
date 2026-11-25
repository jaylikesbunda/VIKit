"""Dump LLVM's gfx1013 opcode->mnemonic map per encoding class (run in WSL).

    python3 opcode_table.py [cpu] [out.json]

Each entry is built from a synthetic instruction word with zeroed operand
fields. That is enough to learn the name (and instruction width); it does not
claim the encoding is meaningful. Use it to ground decoder tables, not to
generate code.
"""
import ctypes
import json
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "shader-audit"))
from xdat_disassemble import Disassembler  # noqa: E402

cpu = sys.argv[1] if len(sys.argv) > 1 else "gfx1013"
out_path = sys.argv[2] if len(sys.argv) > 2 else None

# (encoding, bit position of opcode, width, fixed high bits) -- matches rdna2.classify
ENCODINGS = [
    ("SOPP", 16, 7, 0x17F << 23),
    ("SOP1", 8, 8, 0x17D << 23),
    ("SOPC", 16, 7, 0x17E << 23),
    ("SOPK", 23, 5, 0xB << 28),
    ("SOP2", 23, 7, 0x2 << 30),
    ("VOP1", 9, 8, 0x3F << 25),
    ("VOPC", 17, 8, 0x3E << 25),
    ("VOP2", 25, 6, 0),
    ("SMEM", 18, 8, 0x3D << 26),
    ("VOP3", 16, 10, 0x35 << 26),
    ("VOP3P", 16, 7, 0x33 << 26),
    ("MIMG", 18, 7, 0x3C << 26),
    ("DS", 18, 8, 0x36 << 26),
    ("MUBUF", 18, 7, 0x38 << 26),
    ("MTBUF", 16, 3, 0x3A << 26),
    ("FLAT", 18, 7, 0x37 << 26),
    ("VINTRP", 16, 2, 0x32 << 26),
]

d = Disassembler(Path("/usr/lib/libLLVM-17.so"), cpu, "+wavefrontsize32")
table = {}
for enc, shift, width, fixed in ENCODINGS:
    entries = {}
    for op in range(1 << width):
        w0 = fixed | (op << shift)
        # leave the second word zero; an 8-byte instruction still decodes its name
        code = w0.to_bytes(4, "little") + b"\0\0\0\0"
        text = d.inspect(code, include_listing=True)["listing"][0][34:].strip()
        if text != "<unknown>":
            entries[f"0x{op:x}"] = text.split()[0]
    table[enc] = entries
d.close()

for enc, _, _, _ in ENCODINGS:
    e = table[enc]
    print(f"\n{enc} ({len(e)} opcodes)")
    print("  " + "  ".join(f"{k}={v}" for k, v in list(e.items())[:40]))
    if len(e) > 40:
        print(f"  ... {len(e) - 40} more")

if out_path:
    Path(out_path).write_text(json.dumps({"cpu": cpu, "table": table}, indent=1) + "\n", encoding="utf-8")
    print(f"\nwrote {out_path}")
