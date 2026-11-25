"""First-refusal histogram of the current rdna2 decoder over the unique corpus."""
from __future__ import annotations

import json
import sys
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "shader-translate"))
import rdna2  # noqa: E402

outdir = Path(sys.argv[1] if len(sys.argv) > 1 else
              HERE.parents[1] / "extract" / "shader-decode-2026-11-21")
rows = [json.loads(x) for x in (outdir / "corpus" / "index.jsonl").open(encoding="utf-8")]
by_stage = defaultdict(Counter)
example = {}
decoded = Counter()
for r in rows:
    code = (outdir / "corpus" / f"{r['sha']}.bin").read_bytes()
    try:
        rdna2.decode(code)
        decoded[r["stage"]] += 1
    except rdna2.Unsupported as e:
        why = str(e)
        bucket = why.split(": ", 1)[1] if ": " in why else why
        bucket = bucket.split("(")[0].strip()
        by_stage[r["stage"]][bucket] += 1
        example.setdefault((r["stage"], bucket), r["sha"])
    except Exception as e:
        by_stage[r["stage"]][f"{type(e).__name__}: {e}"] += 1
tot = Counter(r["stage"] for r in rows)
print(json.dumps({"unique_by_stage": tot, "decoded": decoded}, indent=1))
for s in ("vs", "ps", "cs", "gs", "ms"):
    print(f"\n{s}: {tot[s]} unique, decoded {decoded[s]}")
    for k, v in by_stage[s].most_common(30):
        print(f"  {v:6d}  {k}   [{example[(s, k)][:12]}]")
