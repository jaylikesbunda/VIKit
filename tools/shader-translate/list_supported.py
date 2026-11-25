"""List corpus programs the self-authored decoder accepts, with their mnemonics.

    python list_supported.py <corpus.jsonl> [--image-store] [--one-binding]

Uses the actual decoder on the stored bytes (the same acceptance rule as
translate.py sweep), so the list stays honest as tables change.
"""
from __future__ import annotations

import argparse
import csv
import json
import re
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
import rdna2  # noqa: E402

SUFFIX = re.compile(r"_(e32|e64|sdwa|dpp)$")


def norm(m):
    while True:
        n = SUFFIX.sub("", m)
        if n == m:
            return n
        m = n


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("corpus")
    ap.add_argument("--image-store", action="store_true")
    ap.add_argument("--one-binding", action="store_true")
    a = ap.parse_args()

    binds = {}
    with (ROOT / "extract" / "shader-audit" / "bindings.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            binds.setdefault(r["payload_offset"], []).append(r)

    rows = []
    with open(a.corpus, encoding="utf-8") as f:
        for line in f:
            p = json.loads(line)
            code = b"".join(bytes.fromhex(hx) for _, hx, _ in p["listing"])
            try:
                insts = rdna2.decode(code)
            except rdna2.Unsupported:
                continue
            names = sorted({norm(i.name) for i in insts})
            if a.image_store and "image_store" not in names:
                continue
            bl = binds.get(p["offset"], [])
            if a.one_binding and len(bl) != 1:
                continue
            rows.append({"offset": p["offset"], "name": p["name"], "insts": len(insts),
                         "mnemonics": names, "bindings": len(bl),
                         "binding_types": ",".join(f"{b['type']}/{b['kind']}" for b in bl)})
    rows.sort(key=lambda r: (len(r["mnemonics"]), r["insts"]))
    print(f"{len(rows)} accepted programs")
    for r in rows:
        print(f"{len(r['mnemonics']):3d} {r['insts']:4d} b{r['bindings']} {r['offset']:>10} "
              f"{r['name'][:72]}")
        print("     " + ", ".join(r["mnemonics"]))


if __name__ == "__main__":
    main()
