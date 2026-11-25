"""Generate the swizzle-pattern table from AMD's public gfx10SwizzlePattern.h.

The header is the MIT-licensed GFX10 table shipped in AMD's AddrLib
(GPUOpen / Mesa).  This script only *reads* a local copy and writes a small
JSON table with the address-bit equation for each (mode, bytes-per-element).
It does not execute any package code.

Usage:
    python gen_patterns.py <gfx10SwizzlePattern.h> <out.json>
"""
from __future__ import annotations

import argparse
import json
import re

# AddrLib Dim3d tables (gfx10addrlib.cpp), indexed by elemLog2 (1,2,4,8,16 bpe).
# The _D (depth/display) pattern uses the same tile dimensions as _S.
BLOCK_2D = {
    "SW_256_S": [(16, 16), (16, 8), (8, 8), (8, 4), (4, 4)],
    "SW_4K_S": [(64, 64), (64, 32), (32, 32), (32, 16), (16, 16)],
    "SW_64K_S": [(256, 256), (256, 128), (128, 128), (128, 64), (64, 64)],
    "SW_256_D": [(16, 16), (16, 8), (8, 8), (8, 4), (4, 4)],
    "SW_4K_D": [(64, 64), (64, 32), (32, 32), (32, 16), (16, 16)],
    "SW_64K_D": [(256, 256), (256, 128), (128, 128), (128, 64), (64, 64)],
}
TILE_LOG2 = {"SW_256_S": 8, "SW_4K_S": 12, "SW_64K_S": 16,
             "SW_256_D": 8, "SW_4K_D": 12, "SW_64K_D": 16}
BPE_TO_ELEMLOG2 = {1: 0, 2: 1, 4: 2, 8: 3, 16: 4}


def rows(text: str):
    return [(comment, [term.strip() for term in values.split(",") if term.strip()])
            for values, comment in re.findall(r"\{([^{}\n]+)\}\s*,\s*//\s*([^\n]+)", text)]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("header")
    p.add_argument("output")
    a = p.parse_args()
    text = open(a.header, encoding="utf-8").read()

    nibbles = {name: [row for _, row in rows(body)]
               for name, body in re.findall(
                   r"const UINT_64 GFX10_SW_PATTERN_NIBBLE(\d+)\[\]\[\d+\] =\s*\{(.*?)\n\};",
                   text, re.S)}
    if set(nibbles) != {"01", "2", "3", "4"}:
        raise SystemExit(f"unexpected nibble tables: {sorted(nibbles)}")

    out = {"source": "AMD AddrLib gfx10SwizzlePattern.h (MIT)",
           "tile_log2": TILE_LOG2, "modes": {}}
    for name, body in re.findall(
            r"const ADDR_SW_PATINFO (SW_[\w]*)\[\] =\s*\{(.*?)\n\};", text, re.S):
        mode = re.match(r"^(SW_256|SW_4K|SW_64K)_(S|D)_PATINFO$", name)
        if not mode:
            continue
        key = mode.group(1) + "_" + mode.group(2)
        mode_rows = rows(body)
        per_bpe = {}
        for bpe, elem_log2 in BPE_TO_ELEMLOG2.items():
            matches = []
            for desc, entry in mode_rows:
                if f"{bpe} bpe" not in desc or "xaa" in desc:
                    continue
                try:
                    equation = tuple(
                        term for part, index in zip(("01", "2", "3", "4"), entry[1:])
                        for term in nibbles[part][int(index)])
                except (IndexError, KeyError):
                    continue
                shift = elem_log2
                trimmed = equation[shift:TILE_LOG2[key]]
                if len(trimmed) != TILE_LOG2[key] - shift:
                    continue
                if trimmed not in matches:
                    matches.append(trimmed)
            if len(matches) != 1:
                raise SystemExit(f"{key} bpe {bpe}: {len(matches)} distinct equations")
            w, h = BLOCK_2D[key][elem_log2]
            if w * h * bpe != (1 << TILE_LOG2[key]):
                raise SystemExit(f"{key} bpe {bpe}: tile dims {w}x{h} do not fill the tile")
            per_bpe[str(bpe)] = {"tile_width": w, "tile_height": h,
                                 "bits": list(matches[0])}
        out["modes"][key] = per_bpe

    with open(a.output, "w", encoding="utf-8") as f:
        json.dump(out, f, indent=1)
        f.write("\n")
    print(f"wrote {a.output}")
    for mode, per_bpe in out["modes"].items():
        for bpe, data in per_bpe.items():
            print(f"{mode} {bpe:>2} bpe: {data['tile_width']}x{data['tile_height']} "
                  f"bits={data['bits']}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
