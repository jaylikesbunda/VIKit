"""Rank not-yet-translatable compute programs by the smallest next step.

    python target_rank.py <archive> <programs.tsv> [--out out.json] [--limit N]
                          [--jobs N] [--allow-approx-trig]

With --allow-approx-trig, HLSL admissions that actually use the experimental
trig lowering are reported separately from strict admissions.

For each unique compute program it records:
  * decode refusal (encoding/op) or, when the decoder accepts,
  * the first translator refusal,
  * the instruction count and whether the program uses FP mode, rcp/rsq, LDS,
    MUBUF or an image variant.

The output is sorted so the cheapest programs (fewest instructions) per
blocker come first.  It is a planning tool; it never emits a placeholder.

``--jobs N`` runs the per-program analysis in worker processes.  Results are
always recorded in program order, so the output is identical for any job count.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import csv
import json
import mmap
import multiprocessing
import os
import sys
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))
import rdna2  # noqa: E402
import translate as tr  # noqa: E402
import xdat_audit as xa  # noqa: E402


def read_audit():
    audit = ROOT / "extract" / "shader-audit"
    shaders = {}
    with (audit / "shaders.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            shaders[r["payload_offset"]] = r
    binds = {}
    with (audit / "bindings.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            binds.setdefault(r["payload_offset"], []).append(r)
    return shaders, binds


_WORKER = {}


def _init_worker(archive, approx_trig):
    handle = open(archive, "rb")
    _WORKER["handle"] = handle
    _WORKER["data"] = mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ)
    _WORKER["shaders"], _WORKER["binds"] = read_audit()
    _WORKER["approx_trig"] = approx_trig


def _close_worker():
    data = _WORKER.pop("data", None)
    if data is not None:
        data.close()
    handle = _WORKER.pop("handle", None)
    if handle is not None:
        handle.close()


def _rank_one(row):
    data = _WORKER["data"]
    shaders = _WORKER["shaders"]
    binds = _WORKER["binds"]
    approx = _WORKER["approx_trig"]
    try:
        off = int(row["payload_offset"], 16)
        profile, _, progs, raw = tr.load_program(data, off, True)
        p, fssm = progs[int(row["variant_index"])]
        b, tgv = None, None
        try:
            b, tgv = tr.psv_meta(raw, profile, row["payload_offset"])
        except tr.UnresolvedPsvLayout:
            raise
        except Exception:
            pass
        sh = shaders.get(row["payload_offset"], {})
        tg = tgv or ([int(x) for x in sh["thread_group"].split(",")]
                     if sh.get("thread_group") else [1, 1, 1])
        meta = {"name": row["name"], "payload_offset": row["payload_offset"],
                "code_sha256": row["code_sha256"], "psv0_thread_group": tg,
                "psv0_bindings": b if b is not None else binds.get(row["payload_offset"], []),
                "fssm_rsrc2": f"{int.from_bytes(fssm[rdna2.FSSM_RSRC2_OFFSET:rdna2.FSSM_RSRC2_OFFSET+4], 'little'):#x}"}
        abi = rdna2.launch_abi(fssm)
        try:
            insts = rdna2.decode(p.code, approx_trig=approx)
        except rdna2.Unsupported as e:
            return {"offset": row["payload_offset"], "name": row["name"],
                    "stage": "decode", "reason": f"{e.enc} 0x{e.op:x}",
                    "bytes": len(p.code), "instructions": len(p.code) // 4,
                    "fp_mode": False, "rcp": False, "lds": False,
                    "mubuf": False, "image": False}
        names = {i.name for i in insts}
        feat = {"fp_mode": "s_setreg_imm32_b32" in names,
                "rcp": any(x.startswith(("v_rcp", "v_rsq", "v_sqrt")) for x in names),
                "lds": any(x.startswith("ds_") for x in names),
                "mubuf": any(x.startswith("buffer_") for x in names),
                "image": any(x.startswith("image_") for x in names)}
        try:
            tr.translate(meta, p.code, abi, approx_trig=approx)
            stage, reason = "strict", ""
            if names & tr.TRIG_OPS:
                stage = tr.TRIG_MODE
        except (rdna2.Unsupported, tr.Refused) as e:
            stage, reason = "translate", str(e)
        except Exception as e:
            stage, reason = "error", f"{type(e).__name__}: {e}"
        rec = {"offset": row["payload_offset"], "name": row["name"], "stage": stage,
               "reason": reason, "bytes": len(p.code), "instructions": len(insts)}
        rec.update(feat)
        return rec
    except Exception as e:
        return {"offset": row["payload_offset"], "name": row["name"],
                "stage": "extract", "reason": f"{type(e).__name__}: {e}",
                "bytes": 0, "instructions": 0}


def _run_tasks(rows, jobs, initargs):
    """Rank programs, returning records in program order for any job count."""
    out = []
    if jobs <= 1:
        _init_worker(*initargs)
        try:
            for n, row in enumerate(rows, 1):
                if n % 250 == 0:
                    print(f"  {n}/{len(rows)}", file=sys.stderr)
                out.append(_rank_one(row))
        finally:
            _close_worker()
        return out
    context = multiprocessing.get_context("spawn")
    buffered = {}
    flushed = 0
    with concurrent.futures.ProcessPoolExecutor(
            max_workers=jobs, mp_context=context,
            initializer=_init_worker, initargs=initargs) as pool:
        futures = {pool.submit(_rank_one, row): index for index, row in enumerate(rows)}
        for future in concurrent.futures.as_completed(futures):
            index = futures[future]
            try:
                buffered[index] = future.result()
            except Exception as e:
                row = rows[index]
                buffered[index] = {
                    "offset": row["payload_offset"], "name": row["name"],
                    "stage": "extract", "reason": f"{type(e).__name__}: {e}",
                    "bytes": 0, "instructions": 0}
            while flushed in buffered:
                out.append(buffered.pop(flushed))
                flushed += 1
                if flushed % 250 == 0:
                    print(f"  {flushed}/{len(rows)}", file=sys.stderr)
    while flushed in buffered:
        out.append(buffered.pop(flushed))
        flushed += 1
    return out


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("archive")
    ap.add_argument("programs")
    ap.add_argument("--out", default=str(ROOT / "extract" / "shader-translate" / "target-rank.json"))
    ap.add_argument("--limit", type=int, default=0)
    ap.add_argument("--jobs", type=int, default=1,
                    help="worker processes (default 1; 0 or less uses every CPU)")
    ap.add_argument("--allow-approx-trig", action="store_true",
                    help="include opt-in trig HLSL admissions as a separate category")
    a = ap.parse_args()

    rows, seen = [], set()
    with open(a.programs, encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            if not r["profile"].startswith("cs_") or r["code_sha256"] in seen:
                continue
            seen.add(r["code_sha256"])
            rows.append(r)
    if a.limit:
        rows = rows[:a.limit]

    jobs = a.jobs if a.jobs > 0 else (os.cpu_count() or 1)
    out = _run_tasks(rows, jobs, (a.archive, a.allow_approx_trig))

    # Normalise reasons so opcode-only groups are visible.
    buckets = defaultdict(list)
    for rec in out:
        if rec["stage"] in ("strict", tr.TRIG_MODE):
            key = rec["stage"]
        elif rec["stage"] == "decode":
            key = f"decode {rec['reason']}"
        else:
            key = rec["reason"].split(":")[0]
            key = rec["reason"]
        buckets[key].append(rec)
    rep = {"programs": len(out), "strict": len(buckets.get("strict", [])),
           "experimental_trig": len(buckets.get(tr.TRIG_MODE, [])),
           "records": out,
           "buckets": {k: {"count": len(v),
                           "cheapest": sorted(v, key=lambda x: x["instructions"])[:8]}
                       for k, v in sorted(buckets.items(), key=lambda kv: -len(kv[1]))}}
    Path(a.out).write_text(json.dumps(rep, indent=1) + "\n", encoding="utf-8")
    print(f"{len(out)} programs; strict {rep['strict']}; "
          f"experimental trig {rep['experimental_trig']} -> {a.out}")
    for k, v in sorted(buckets.items(), key=lambda kv: -len(kv[1]))[:25]:
        print(f"  {len(v):5d}  {k[:110]}")


if __name__ == "__main__":
    main()
