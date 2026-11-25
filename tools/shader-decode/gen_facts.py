"""Generate gfx1013 decode facts from LLVM 17's own disassembler.

    python gen_facts.py [--distro efbison] [--out facts-gfx1013.json]

Facts produced (all read out of ``llvm-mc`` text, no hand-guessed tables):

  * ``flat``   - opcode field -> base mnemonic for flat/global/scratch segments
  * ``exp``    - EXP target field -> LLVM export target name
  * ``vintrp`` - (op, attr, chan) -> LLVM interpolation slot text
  * ``sendmsg``- SOPP simm16 -> LLVM ``sendmsg(...)`` text (all 1,024 forms)

The synthetic words are only decode probes; they are not shader binaries and
are not stored.
"""
from __future__ import annotations

import argparse
import json
import struct
import subprocess
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
SEP = struct.pack("<I", 0xBF800000)          # s_nop 0


def wsl_path(p: Path) -> str:
    s = Path(p).resolve().as_posix()
    if len(s) > 2 and s[1] == ":":
        s = "/mnt/" + s[0].lower() + s[2:]
    return s


def run(words, distro, llvm_mc):
    """words: list of 4-byte or 8-byte byte strings -> list of instruction-text lists."""
    blob = b"".join(w + SEP for w in words)
    tmp = HERE / "_probe.hex"
    tmp.write_text(" ".join(f"0x{b:02x}" for b in blob) + "\n", encoding="ascii")
    cmd = ["wsl", "-d", distro, "-e", "sh", "-c",
           f"tr -d '\\r' < '{wsl_path(tmp)}' | {llvm_mc} --disassemble "
           f"--triple=amdgcn --mcpu=gfx1013 2>/dev/null"]
    out = subprocess.run(cmd, capture_output=True, text=True).stdout
    tmp.unlink()
    chunks, cur = [], []
    for line in out.splitlines():
        t = line.strip()
        if not t or t == ".text":
            continue
        if t == "s_nop 0":
            chunks.append(cur)
            cur = []
        else:
            cur.append(t)
    if cur:
        chunks.append(cur)
    if len(chunks) != len(words):
        raise RuntimeError(f"probe alignment: {len(chunks)} chunks for {len(words)} words")
    return chunks


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--distro", default="efbison")
    ap.add_argument("--llvm-mc", default="/usr/lib/llvm17/bin/llvm-mc")
    ap.add_argument("--out", default=str(HERE / "facts-gfx1013.json"))
    a = ap.parse_args()

    # ---- FLAT / GLOBAL / SCRATCH: encode class 0x37, op at [24:18],
    # segment flag bits 14 (scratch) / 15 (global).  Word1 carries vaddr=1,
    # vdata=0, saddr=125 (null) which is the canonical flat form.
    words, keys = [], []
    for seg, flag in (("flat", 0), ("global", 0x8000), ("scratch", 0x4000)):
        for op in range(128):
            w0 = 0xDC000000 | (op << 18) | flag
            words.append(struct.pack("<II", w0, 0x007D0001))
            keys.append(("flat", seg, op))
    chunks = run(words, a.distro, a.llvm_mc)
    flat = {}
    for (_, seg, op), texts in zip(keys, chunks):
        for t in texts:
            m = t.split()[0]
            if m.startswith(seg + "_"):
                flat[f"{seg}:0x{op:x}"] = m

    # ---- EXP target names (en=0xf so all four sources print)
    words, keys = [], []
    for target in range(64):
        w0 = 0xF8000000 | (target << 4) | 0xF
        words.append(struct.pack("<II", w0, 0x03020100))
        keys.append(target)
    chunks = run(words, a.distro, a.llvm_mc)
    exp = {}
    for target, texts in zip(keys, chunks):
        if texts:
            t = texts[0].split()
            if t and t[0] == "exp":
                exp[str(target)] = t[1]

    # ---- VINTRP (op, attr, chan); for the mov form also the p-slot selector
    words, keys = [], []
    for op in (0, 1, 2):
        for attr in range(32):
            for chan in range(4):
                w0 = 0xC8000000 | (op << 16) | (attr << 10) | (chan << 8) | 1
                words.append(struct.pack("<I", w0))
                keys.append((op, attr, chan))
    for vsrc in range(8):
        w0 = 0xC8000000 | (2 << 16) | (0 << 10) | (0 << 8) | vsrc
        words.append(struct.pack("<I", w0))
        keys.append((3, vsrc, 0))
    chunks = run(words, a.distro, a.llvm_mc)
    vintrp = {}
    params = {}
    for (op, attr, chan), texts in zip(keys, chunks):
        if not texts:
            continue
        t = texts[0].split()
        if op == 3:
            if len(t) >= 3:
                params[str(attr)] = t[2].rstrip(",")   # vD, pN, attrM.c
        elif len(t) >= 2:
            vintrp[f"{op}:{attr}:{chan}"] = t[-1]

    # ---- SOPP s_sendmsg, every 10-bit payload
    words, keys = [], []
    for simm in range(1 << 10):
        w0 = 0xBF900000 | simm
        words.append(struct.pack("<I", w0))
        keys.append(simm)
    chunks = run(words, a.distro, a.llvm_mc)
    sendmsg = {}
    for simm, texts in zip(keys, chunks):
        if texts and texts[0].startswith("s_sendmsg "):
            sendmsg[str(simm)] = texts[0][len("s_sendmsg "):]

    facts = {"source": "llvm-mc 17.0.6 --triple=amdgcn --mcpu=gfx1013",
             "flat": flat, "exp": exp, "vintrp": vintrp, "vintrp_param": params,
             "sendmsg": sendmsg}
    Path(a.out).write_text(json.dumps(facts, indent=1) + "\n", encoding="utf-8")
    print(json.dumps({k: len(v) for k, v in facts.items() if isinstance(v, dict)}, indent=1))


if __name__ == "__main__":
    main()
