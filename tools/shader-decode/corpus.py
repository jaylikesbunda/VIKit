"""Build the unique-program corpus used by the gfx1013 decode census.

    python corpus.py <archive> <programs.tsv> <outdir>

The package archive is opened read-only.  Programs are deduplicated by
``code_sha256``; each unique native instruction span is written once as
``<outdir>/corpus/<sha>.bin`` and indexed in ``<outdir>/corpus/index.jsonl``.

This module only *extracts* what the existing index already names; it never
executes retail code.  It is shared by the decoder cross-check and the census.
"""
from __future__ import annotations

import csv
import hashlib
import json
import mmap
import sys
from collections import OrderedDict
from pathlib import Path

HERE = Path(__file__).resolve().parent
TOOLS = HERE.parent
sys.path.insert(0, str(TOOLS / "shader-translate"))
sys.path.insert(0, str(TOOLS / "shader-audit"))

import translate as tr  # noqa: E402


def build(archive: Path, programs: Path, outdir: Path, limit: int = 0):
    outdir = Path(outdir)
    corpus = outdir / "corpus"
    corpus.mkdir(parents=True, exist_ok=True)
    rows = list(csv.DictReader(programs.open(encoding="utf-8", newline=""), delimiter="\t"))
    if limit:
        rows = rows[:limit]
    unique = OrderedDict()
    native = 0
    mismatched = 0
    with archive.open("rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for n, r in enumerate(rows, 1):
            if n % 2000 == 0:
                print(f"  {n}/{len(rows)}", file=sys.stderr)
            stage = r["profile"].split("_")[0]
            native += 1
            off = int(r["payload_offset"], 16)
            profile, fp, progs, _raw = tr.load_program(data, off, True)
            prog, _fssm = progs[int(r["variant_index"])]
            sha = hashlib.sha256(prog.code).hexdigest()
            if sha != r["code_sha256"]:
                mismatched += 1
                continue
            rec = unique.get(sha)
            if rec is None:
                rec = {"sha": sha, "stage": stage, "bytes": len(prog.code),
                       "profile": profile, "offsets": [], "names": []}
                unique[sha] = rec
                (corpus / f"{sha}.bin").write_bytes(prog.code)
            if len(rec["offsets"]) < 4:
                rec["offsets"].append(r["payload_offset"])
                rec["names"].append(r["name"])
    with (corpus / "index.jsonl").open("w", encoding="utf-8", newline="\n") as f:
        for rec in unique.values():
            f.write(json.dumps(rec) + "\n")
    summary = {"native_programs": native, "unique_programs": len(unique),
               "unique_bytes": sum(r["bytes"] for r in unique.values()),
               "hash_mismatches": mismatched}
    (outdir / "corpus" / "summary.json").write_text(json.dumps(summary, indent=2) + "\n",
                                                    encoding="utf-8")
    print(json.dumps(summary, indent=2))
    return summary


def load_index(outdir: Path):
    rows = []
    with (Path(outdir) / "corpus" / "index.jsonl").open(encoding="utf-8") as f:
        for line in f:
            rows.append(json.loads(line))
    return rows


if __name__ == "__main__":
    if len(sys.argv) < 4:
        raise SystemExit(__doc__)
    lim = int(sys.argv[4]) if len(sys.argv) > 4 else 0
    build(Path(sys.argv[1]), Path(sys.argv[2]), Path(sys.argv[3]), lim)
