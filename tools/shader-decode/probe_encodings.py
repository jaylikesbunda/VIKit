"""Inventory (encoding, opcode) pairs in the shipped native shader corpus.

For every unique (stage, code_sha256) program, disassemble the native code with
LLVM MC (gfx1013) and classify each instruction word with the RDNA2 encoding
classifier.  This tells us exactly which opcodes we must decode, and gives the
LLVM mnemonic text for each, without guessing.

    python probe_encodings.py <archive> <programs.tsv> [--out report.json] [--limit N]
"""
from __future__ import annotations

import argparse
import collections
import csv
import json
import mmap
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-translate"))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2  # noqa: E402
from llvm_mc import LLVMDisassembler  # noqa: E402
from xdat_audit import TAG, parse_record  # noqa: E402


def load_container(data, offset: int):
    _, (profile, _, fingerprint, programs) = parse_record(data, offset - 16 - len(TAG))
    return profile, programs


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("archive")
    ap.add_argument("programs")
    ap.add_argument("--out", default=str(ROOT / "extract" / "shader-decode-2026-11-21"
                                        / "encoding-inventory.json"))
    ap.add_argument("--limit", type=int, default=0)
    a = ap.parse_args()

    rows = []
    with open(a.programs, encoding="utf-8", newline="") as f:
        rows = list(csv.DictReader(f, delimiter="\t"))
    if a.limit:
        rows = rows[:a.limit]

    seen = set()
    pairs = collections.defaultdict(collections.Counter)       # (enc, op) -> mnemonic
    samples = {}
    stages = collections.Counter()
    unknown = collections.Counter()
    trailing = collections.Counter()
    inst_count = collections.Counter()
    bad_classify = collections.Counter()
    total_instructions = 0
    total_bytes = 0
    loaded = {}

    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data, \
            LLVMDisassembler() as dis:
        for row in rows:
            stage = row["profile"].split("_")[0]
            sha = row["code_sha256"]
            if (stage, sha) in seen:
                continue
            seen.add((stage, sha))
            off = int(row["payload_offset"], 16)
            cache_key = (off, int(row["variant_index"]))
            if cache_key not in loaded:
                profile, programs = load_container(data, off)
                code = programs[int(row["variant_index"])].code
                loaded[cache_key] = code
            code = loaded[cache_key]
            stages[stage] += 1
            total_bytes += len(code)
            listing = dis.disassemble(code)
            # A native program ends at its first s_endpgm.  The XDAT code span
            # can carry a second trailing function (e.g. a VS copy shader) or
            # data after that point; it is not reachable from this entry.
            for pos, size, text in listing:
                if text.split()[0] == "s_endpgm":
                    listing = listing[:listing.index((pos, size, text)) + 1]
                    break
            for pos, size, text in listing:
                total_instructions += 1
                inst_count[stage] += 1
                w0 = int.from_bytes(code[pos:pos + 4], "little")
                enc = rdna2.classify(w0)
                op = rdna2._opnum(enc, w0)
                mnem = text.split()[0] if text else "<empty>"
                pairs[(enc, op)][mnem] += 1
                key = (enc, op)
                if key not in samples:
                    samples[key] = {"text": text, "stage": stage,
                                    "offset": row["payload_offset"],
                                    "name": row["name"],
                                    "pos": pos, "size": size,
                                    "words": code[pos:pos + size].hex()}
                if text == "<unknown>":
                    unknown[stage] += 1
            trailing[stage] += len(code) - (listing[-1][0] + listing[-1][1])
            if len(loaded) > 64:
                loaded.clear()

    out = {
        "archive": a.archive,
        "programs": sum(stages.values()),
        "stages": dict(stages),
        "total_instructions": total_instructions,
        "total_bytes": total_bytes,
        "unknown_by_stage": dict(unknown),
        "trailing_bytes_after_endpgm_by_stage": dict(trailing),
        "pairs": {
            f"{enc} 0x{op:x}": {
                "count": sum(c.values()),
                "mnemonics": dict(c.most_common()),
                "sample": samples[(enc, op)],
            }
            for (enc, op), c in sorted(pairs.items(), key=lambda kv: (kv[0][0], kv[0][1]))
        },
    }
    Path(a.out).parent.mkdir(parents=True, exist_ok=True)
    Path(a.out).write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({
        "programs": sum(stages.values()), "stages": dict(stages),
        "instructions": total_instructions, "bytes": total_bytes,
        "enc_op_pairs": len(pairs), "unknown": dict(unknown),
    }, indent=2))
    print(f"-> {a.out}")


if __name__ == "__main__":
    main()
