"""Regenerate texboot_native_patterns.h from tools/detile/gfx10_patterns.json.

The JSON is itself generated from AMD AddrLib's MIT-licensed
``gfx10SwizzlePattern.h`` (see tools/detile/gen_patterns.py).  This script only
re-encodes that public table for the small C model in texboot_native.cpp; it
does not re-derive the addressing.

Each address bit inside a tile is one term, either ``X<n>`` or ``Y<n>`` (the
GFX10 standard-swizzle tables are bit permutations, so a term list of length
one is what the public table contains for every supported mode/bytes-per-pixel).

Usage:
    python gen_patterns.py [--json ../detile/gfx10_patterns.json] [--out texboot_native_patterns.h]
"""
from __future__ import annotations

import argparse
import json
import os

MODES = ["SW_256_S", "SW_256_D", "SW_4K_S", "SW_4K_D", "SW_64K_S", "SW_64K_D"]
BPES = [1, 2, 4, 8, 16]


def code(term: str) -> int:
    channel, index = term[0].lower(), int(term[1:])
    if channel == "x":
        return index
    if channel == "y":
        return 8 + index
    raise SystemExit(f"unexpected term {term!r}")


def main() -> int:
    here = os.path.dirname(os.path.abspath(__file__))
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--json", default=os.path.join(here, "..", "..", "detile",
                                                  "gfx10_patterns.json"))
    p.add_argument("--out", default=os.path.join(here, "texboot_native_patterns.h"))
    a = p.parse_args()
    data = json.load(open(a.json, encoding="utf-8"))

    lines = [
        "/* texboot_native_patterns.h -- GENERATED, do not edit.",
        " *",
        " * Source: tools/detile/gfx10_patterns.json, generated from AMD AddrLib's",
        " * MIT-licensed gfx10SwizzlePattern.h (GPUOpen / Mesa).  Regenerate with",
        " * tools/texture-boot/native/gen_patterns.py.",
        " *",
        " * Each entry is the in-tile address-bit equation: one term per bit,",
        " * 0..7 = X<term>, 8..15 = Y<term-8>.  A 0xFF term means 'bit unused'.",
        " */",
        "#ifndef TEXBOOT_NATIVE_PATTERNS_H",
        "#define TEXBOOT_NATIVE_PATTERNS_H",
        "",
        "#include <stdint.h>",
        "",
        "typedef struct tb_pattern {",
        "    uint16_t tile_width;",
        "    uint16_t tile_height;",
        "    uint8_t  bits[16];      /* one term per in-tile address bit */",
        "    uint8_t  bit_count;",
        "} tb_pattern;",
        "",
    ]
    for mode in MODES:
        lines.append(f"/* {mode} */")
        lines.append(f"static const tb_pattern tb_pattern_{mode}[] = {{")
        for bpe in BPES:
            entry = data["modes"][mode][str(bpe)]
            terms = [code(t) for t in entry["bits"]]
            if len(terms) > 16:
                raise SystemExit(f"{mode}/{bpe}: {len(terms)} bits")
            padded = terms + [0xFF] * (16 - len(terms))
            bits = ", ".join(str(v) for v in padded)
            lines.append(f"    {{ {entry['tile_width']}u, {entry['tile_height']}u, "
                         f"{{ {bits} }}, {len(terms)}u }},  /* {bpe} bpe */")
        lines.append("};")
        lines.append("")
    lines.append("#endif /* TEXBOOT_NATIVE_PATTERNS_H */")
    with open(a.out, "w", encoding="utf-8", newline="\n") as f:
        f.write("\n".join(lines) + "\n")
    print(f"wrote {a.out}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
