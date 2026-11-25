"""Compare our decoder's text against LLVM 17.

The first-pass sample in extract/shader-xdat/disassembly.json is tried first;
programs outside that sample fall back to the full gfx1013 corpus.
"""
import json
import sys
from pathlib import Path

root = Path(__file__).resolve().parents[2]
listing = {}
for p in json.loads((root / "extract/shader-xdat/disassembly.json").read_text(encoding="utf-8"))["programs"]:
    if p.get("listing"):
        listing[(p["payload_offset"], p["code_sha256"])] = p["listing"]
CORPUS = root / "extract/shader-translate" / "cs-corpus-gfx1013.jsonl"


def from_corpus(sha):
    if not CORPUS.exists():
        return None
    key = sha.encode()
    with CORPUS.open("rb") as f:
        for line in f:
            if key not in line:
                continue
            p = json.loads(line)
            if p["sha"] != sha:
                continue
            return [f"{o:06x}  {hx:24}  {t}" for o, hx, t in p["listing"]]
    return None


fail = 0
for d in sys.argv[1:]:
    d = Path(d)
    meta = json.loads((d / "meta.json").read_text(encoding="utf-8"))
    ref = listing.get((meta["payload_offset"], meta["code_sha256"]))
    if ref is None:
        ref = from_corpus(meta["code_sha256"])
    ours = (d / "disasm.txt").read_text(encoding="utf-8").splitlines()
    if ref is None:
        print(f"{d.name}: no LLVM listing"); fail += 1; continue
    norm = lambda s: " ".join(s.split())
    diff = [(a, b) for a, b in zip(ref, ours) if norm(a) != norm(b)]
    ok = not diff and len(ref) == len(ours)
    print(f"{d.name}: {len(ours)} instructions, LLVM agreement {'EXACT' if ok else 'DIFF'}")
    for a, b in diff:
        print("  llvm:", a, "\n  ours:", b)
    fail += not ok
sys.exit(1 if fail else 0)
