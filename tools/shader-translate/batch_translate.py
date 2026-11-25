"""Run the full translator over every unique shipped compute program.

    python batch_translate.py <archive> <programs.tsv> [--out out.json]

Unlike `translate.py sweep` (which only decodes), this exercises resolution,
resource mapping and HLSL emission. It reports accepted programs and the first
refusal reason per rejected program, so the next decoder/translator work is
driven by shipped-file evidence.
"""
from __future__ import annotations

import argparse
import csv
import json
import mmap
import re
import sys
from collections import Counter
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))
import rdna2  # noqa: E402
import translate as tr  # noqa: E402
import xdat_audit as xa  # noqa: E402


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("archive")
    ap.add_argument("programs")
    ap.add_argument("--out", default=str(ROOT / "extract" / "shader-translate" / "translator-coverage.json"))
    ap.add_argument("--corpus", default=str(ROOT / "extract" / "shader-translate" / "cs-corpus-gfx1013.jsonl"))
    a = ap.parse_args()

    # Index the corpus by line offset so lenient programs can be parsed lazily.
    corpus_index = {}
    with open(a.corpus, "rb") as f:
        pos = 0
        for line in f:
            m = re.search(rb'"sha": "([0-9a-f]{64})"', line)
            if m:
                corpus_index[m.group(1).decode()] = pos
            pos += len(line)

    def listing_for(sha):
        with open(a.corpus, "rb") as f:
            f.seek(corpus_index[sha])
            return json.loads(f.readline())["listing"]

    audit = ROOT / "extract" / "shader-audit"
    shaders = {}
    with (audit / "shaders.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            shaders[r["payload_offset"]] = r
    binds = {}
    with (audit / "bindings.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            binds.setdefault(r["payload_offset"], []).append(r)

    rows, seen = [], set()
    with open(a.programs, encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            if not r["profile"].startswith("cs_") or r["code_sha256"] in seen:
                continue
            seen.add(r["code_sha256"])
            rows.append(r)

    accepted, reasons, errors = [], Counter(), Counter()
    modes, lenient_errors = Counter(), Counter()
    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for n, r in enumerate(rows, 1):
            if n % 200 == 0:
                print(f"  {n}/{len(rows)}  accepted {len(accepted)}", file=sys.stderr)
            off = int(r["payload_offset"], 16)
            try:
                profile, _, progs, raw = tr.load_program(data, off, True)
                p, fssm = progs[int(r["variant_index"])]
                binds_psv, tgv = None, None
                try:
                    binds_psv, tgv = tr.psv_meta(raw, profile, r["payload_offset"])
                except tr.UnresolvedPsvLayout:
                    raise
                except Exception:
                    pass
                sh = shaders.get(r["payload_offset"], {})
                tg = tgv or ([int(x) for x in sh["thread_group"].split(",")]
                             if sh.get("thread_group") else [1, 1, 1])
                b = binds_psv if binds_psv is not None else binds.get(r["payload_offset"], [])
                meta = {
                    "name": r["name"], "payload_offset": r["payload_offset"],
                    "code_sha256": r["code_sha256"], "psv0_thread_group": tg,
                    "psv0_bindings": b,
                    "fssm_rsrc2": f"{int.from_bytes(fssm[rdna2.FSSM_RSRC2_OFFSET:rdna2.FSSM_RSRC2_OFFSET+4], 'little'):#x}",
                }
                abi = rdna2.launch_abi(fssm)
                mode = "strict"
                try:
                    hlsl, insts, resources, loads = tr._translate_strict(meta, p.code, abi)
                except Exception as e:
                    key = r["code_sha256"]
                    if key not in corpus_index:
                        raise
                    lenient_errors[f"{type(e).__name__}: {e}"] += 1
                    hlsl, insts, resources, loads = tr._skeleton(meta, e, listing_for(key))
                    mode = "lenient"
                modes[mode] += 1
                accepted.append({
                    "offset": r["payload_offset"], "name": r["name"], "mode": mode,
                    "instructions": len(insts), "resources": [
                        {"role": x["role"], "reg": x["reg"], "space": x["space"],
                         "table": (f"sampler s{x['reg']}" if x["role"] == "sampler"
                                   else f"s{x['key'][0]}+{x['key'][1]:#x}")}
                        for x in resources],
                })
            except rdna2.Unsupported as e:
                reasons[f"unsupported {e.enc} 0x{e.op:x}"] += 1
            except tr.Refused as e:
                msg = str(e).split(";")[0]
                reasons[f"refused: {msg}"] += 1
            except Exception as e:  # never let one program abort the census
                errors[f"{type(e).__name__}: {e}"] += 1

    rep = {
        "unique_compute_programs": len(rows),
        "strict_translations": modes["strict"],
        "placeholders_not_translations": modes["lenient"],
        "strict": modes["strict"],
        "lenient": modes["lenient"],
        "accepted_programs": accepted,
        "strict_first_refusals": reasons.most_common(),
        "lenient_reasons": lenient_errors.most_common(30),
        "errors": errors.most_common(),
    }
    Path(a.out).write_text(json.dumps(rep, indent=1) + "\n", encoding="utf-8")
    print(f"strict translations: {modes['strict']}/{len(rows)}; "
          f"placeholders (not translations, not runnable): {modes['lenient']} -> {a.out}")
    for k, v in reasons.most_common(15):
        print(f"  {v:5d}  {k}")
    for k, v in errors.most_common(5):
        print(f"  ERR {v:4d}  {k}")
    for k, v in lenient_errors.most_common(10):
        print(f"  LEN {v:4d}  {k}")


if __name__ == "__main__":
    main()
