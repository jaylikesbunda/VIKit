"""Print one program's listing from a corpus by payload offset.

    python corpus_show.py <corpus.jsonl> <offset> [--all]

Default prints only reachable instructions; --all prints the raw listing.
"""
import json
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
from reach import reachable  # noqa: E402

corpus, want = sys.argv[1], sys.argv[2].lower()
show_all = "--all" in sys.argv
for line in open(corpus, encoding="utf-8"):
    if want not in line:
        continue
    p = json.loads(line)
    if p["offset"].lower() != want:
        continue
    print(f"{p['name']}  {p['offset']}  {p['bytes']} bytes  cpu={p.get('cpu')}")
    r, flags = reachable(p["listing"])
    rows = p["listing"] if show_all else r
    for o, hx, t in rows:
        print(f"{o:06x}  {hx:24}  {t}")
    if flags:
        print("indirect control:", ", ".join(sorted(flags)))
    break
else:
    raise SystemExit(f"{want} not in {corpus}")
