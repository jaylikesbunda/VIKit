"""Compare two LLVM AMDGPU targets on the shipped corpus (run in WSL).

    python3 target_compare.py <corpus.jsonl> <sample-n> <cpu-a> <cpu-b> [features]

Reports, over reachable instructions only:
  * unknown words per target,
  * for words both targets decode, how often the text agrees, and which
    (mnemonic_a -> mnemonic_b) pairs account for the differences,
  * what target B calls every word target A rejects.

The point is to decide whether a target is a faithful *superset* decoder
rather than one that merely decodes everything by accident.
"""
import json
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "shader-audit"))
sys.path.insert(0, str(HERE))
from xdat_disassemble import Disassembler  # noqa: E402
from reach import reachable  # noqa: E402

corpus, n = sys.argv[1], int(sys.argv[2])
cpu_a, cpu_b = sys.argv[3], sys.argv[4]
features = sys.argv[5] if len(sys.argv) > 5 else "+wavefrontsize32"

codes = []
for i, line in enumerate(open(corpus, encoding="utf-8")):
    if i % max(1, 2559 // n) == 0:
        p = json.loads(line)
        codes.append((p["name"], b"".join(bytes.fromhex(hx) for _, hx, _ in p["listing"])))

da = Disassembler(Path("/usr/lib/libLLVM-17.so"), cpu_a, features)
db = Disassembler(Path("/usr/lib/libLLVM-17.so"), cpu_b, features)


def reach(d, code):
    info = d.inspect(code, include_listing=True)
    L = [[int(l[:6], 16), l[8:32].strip(), l[34:].strip()] for l in info["listing"]]
    r, _ = reachable(L)
    return {o: t for o, _, t in r}


def norm(t):
    return " ".join(t.split())


tot_a = tot_b = 0
unk_a = unk_b = 0
common = agree = 0
name_pairs = Counter()
diff_examples = Counter()
a_rejected = Counter()
a_rejected_example = {}
prog_fully = [0, 0]
for name, code in codes:
    ra, rb = reach(da, code), reach(db, code)
    ua = [o for o, t in ra.items() if t == "<unknown>"]
    ub = [o for o, t in rb.items() if t == "<unknown>"]
    tot_a += len(ra)
    tot_b += len(rb)
    unk_a += len(ua)
    unk_b += len(ub)
    prog_fully[0] += not ua
    prog_fully[1] += not ub
    for o in ra:
        if ra[o] == "<unknown>":
            t = rb.get(o, "<missing>")
            key = (ra[o], norm(t).split()[0] if t != "<unknown>" else "<unknown>")
            a_rejected[key] += 1
            a_rejected_example.setdefault(key, (name, hex(o), t))
        elif o in rb:
            common += 1
            if norm(ra[o]) == norm(rb[o]):
                agree += 1
            else:
                ka = norm(ra[o]).split()[0]
                kb = norm(rb[o]).split()[0]
                name_pairs[(ka, kb)] += 1
                diff_examples.setdefault((ka, kb), (name, hex(o), ra[o], rb[o]))

da.close()
db.close()
print(f"sample: {len(codes)} programs")
print(f"{cpu_a}: reachable {tot_a}, unknown {unk_a}, fully decoded {prog_fully[0]}/{len(codes)}")
print(f"{cpu_b}: reachable {tot_b}, unknown {unk_b}, fully decoded {prog_fully[1]}/{len(codes)}")
print(f"words both decode: {common}, identical text {agree} ({100.0 * agree / max(1, common):.3f}%)")
print(f"\n{cpu_a}-rejected words as seen by {cpu_b}:")
for (_, nb), c in a_rejected.most_common(40):
    name, off, text = a_rejected_example[(("<unknown>", nb))]
    print(f"  {c:6d}  {nb:24s} e.g. {name} {off}  {text}")
print(f"\ntext differences where both decode (top 40):")
for (ka, kb), c in name_pairs.most_common(40):
    name, off, ta, tb = diff_examples[(ka, kb)]
    print(f"  {c:6d}  {ka} -> {kb}   e.g. {name} {off}\n            a: {ta}\n            b: {tb}")
