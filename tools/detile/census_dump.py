"""Dump every ETPF texture descriptor across the shipped TTDB shards.

Read-only. Uses tools/ttpf (the public parser) for the container; it never
re-implements RDS5/ETPF parsing and never writes to the package.

Output columns (TSV):
    shard, ordinal, key0, key1, width, height, span, nrec, desc0..desc3,
    rec_sizes (hex, comma separated), tags (hex, comma separated),
    first_entry, end_entry
"""
from __future__ import annotations

import argparse
import glob
import os
import sys

sys.path.insert(0, os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "ttpf"))

from ttpftool.core import TTPF  # noqa: E402
from ttpftool.logical import LogicalIndex  # noqa: E402
from ttpftool.texture_index import iter_textures  # noqa: E402

COLUMNS = [
    "shard", "ordinal", "key0", "key1", "width", "height", "span", "nrec",
    "desc0", "desc1", "desc2", "desc3", "rec_sizes", "tags",
    "first_entry", "end_entry",
]


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("package", help="extracted package directory")
    p.add_argument("output")
    a = p.parse_args()
    files = sorted(glob.glob(os.path.join(a.package, "data", "ttdb", "**", "*.ttpf"),
                             recursive=True))
    if not files:
        print("no ttdb .ttpf found", file=sys.stderr)
        return 2
    with open(a.output, "w", encoding="utf-8", newline="") as out:
        out.write("\t".join(COLUMNS) + "\n")
        total = 0
        for path in files:
            rel = os.path.relpath(path, a.package).replace("\\", "/")
            with TTPF(path) as table:
                logical = LogicalIndex(table)
                page_of = {off: i for i, off in enumerate(logical.offsets, 1)}
                n = 0
                for tex in iter_textures(table, logical):
                    sizes = []
                    tags = []
                    # The texture owns entries [first_entry, end_entry): the
                    # next descriptor's start is the end marker.
                    for entry_index in range(tex.first_entry, tex.end_entry):
                        sizes.append(logical.offsets[entry_index]
                                     - logical.offsets[entry_index - 1])
                        tags.append(table.entries[entry_index - 1].tag)
                    span = (logical.offsets[tex.end_entry - 1]
                            - logical.offsets[tex.first_entry - 1])
                    w = tex.width
                    h = tex.height
                    row = [rel, str(tex.ordinal), f"0x{tex.key[0]:08x}", f"0x{tex.key[1]:08x}",
                           str(w), str(h), str(span), str(len(sizes)),
                           *(f"0x{x:08x}" for x in tex.words),
                           ",".join(str(x) for x in sizes),
                           ",".join(f"0x{t:02x}" for t in tags),
                           str(tex.first_entry), str(tex.end_entry)]
                    out.write("\t".join(row) + "\n")
                    n += 1
            total += n
            print(f"{rel}: {n} textures", file=sys.stderr)
        print(f"total: {total} textures", file=sys.stderr)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
