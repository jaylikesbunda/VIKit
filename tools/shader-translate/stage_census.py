"""All-stage inventory of the shipped shader containers.

    python stage_census.py <archive> <programs.tsv> [--out stage-census.json]

This is a DECODE/INVENTORY pass, not a translation claim.  It walks every
native program in every container (VS/PS/CS/GS/HS/DS/mesh), records:

  * stage and unique-code counts,
  * the first decoder refusal per stage (our gfx1013 decoder),
  * PSV0 thread-group/binding counts, ISG1/OSG1/PSG1 element counts and the
    registers/masks those signatures declare,
  * wave64 markers where the decoder reached a complete program.

The compute translator's own first-refusal histogram is read from
``target-rank.json`` (it is compute-only by construction; non-compute stages are
inventory rows, not translation claims).
"""
from __future__ import annotations

import argparse
import csv
import json
import mmap
import struct
import sys
from collections import Counter, defaultdict
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2  # noqa: E402
import translate as tr  # noqa: E402
from shader_audit import dxil_parts  # noqa: E402

STAGE_NAMES = {"vs": "vertex", "ps": "pixel", "cs": "compute", "gs": "geometry",
               "hs": "hull", "ds": "domain", "ms": "mesh"}


def signature_info(raw, part):
    start, length = part
    if length < 8:
        return {"elements": 0, "error": "short"}
    count, hdr = struct.unpack_from("<2I", raw, start)
    if 8 + 32 * count > length:
        return {"elements": count, "error": "truncated"}
    out = []
    for i in range(count):
        e = start + 8 + 32 * i
        name, sem, sysval, comp, reg = struct.unpack_from("<5I", raw, e)
        mask, rw, stream, minprec = struct.unpack_from("<4B", raw, e + 24)
        out.append({"semantic_index": sem, "system_value": sysval,
                    "component_type": comp, "register": reg,
                    "mask": mask, "rw_mask": rw, "stream": stream,
                    "min_precision": minprec})
    return {"elements": count, "hdr": hdr, "items": out}


def wave64_markers(insts):
    """Public GFX10 wave64 markers used by the existing docs/tooling."""
    markers = []
    for i in insts:
        if i.name in ("s_and_saveexec_b64", "s_or_saveexec_b64",
                      "s_xor_saveexec_b64", "s_and_b64", "s_or_b64",
                      "s_xor_b64", "s_mov_b64"):
            if i.dst and i.dst[0] == "special" and i.dst[1] in (106, 126):
                markers.append(i.name)
        if i.name == "v_mbcnt_hi_u32_b32":
            markers.append(i.name)
        if i.name == "s_mov_b32" and i.dst and i.dst[0] == "special" \
                and i.dst[1] == 127:      # exec_hi
            markers.append("exec_hi")
    return markers


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("archive")
    ap.add_argument("programs")
    ap.add_argument("--out", default=str(HERE.parents[1] / "extract" / "shader-translate"
                                        / "stage-census.json"))
    ap.add_argument("--limit", type=int, default=0)
    a = ap.parse_args()

    # thread-group fallback from the wrapper audit
    tg_by_offset = {}
    shaders_tsv = HERE.parents[1] / "extract" / "shader-audit" / "shaders.tsv"
    if shaders_tsv.exists():
        with shaders_tsv.open(encoding="utf-8", newline="") as f:
            for r in csv.DictReader(f, delimiter="\t"):
                if r.get("thread_group"):
                    tg_by_offset[r["payload_offset"]] = r["thread_group"]

    rows = []
    with open(a.programs, encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            rows.append(r)
    if a.limit:
        rows = rows[:a.limit]

    program_counts = Counter()
    unique_codes = defaultdict(set)
    profile_counts = Counter()
    decode_cache = {}      # (stage, code_sha) -> dict
    metadata = {
        "psv0_present": Counter(), "psv0_bindings": Counter(),
        "psv0_type_kind": Counter(), "thread_groups": Counter(),
        "isg1_present": Counter(), "osg1_present": Counter(),
        "psg1_present": Counter(), "isg1_elements": Counter(),
        "osg1_elements": Counter(), "input_registers": Counter(),
        "output_registers": Counter(), "input_masks": Counter(),
        "output_masks": Counter(), "parts": Counter(), "errors": Counter(),
    }
    first_refusal = defaultdict(Counter)
    refusal_example = {}
    translate_refusal = defaultdict(Counter)
    container_cache = {}

    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for n, r in enumerate(rows, 1):
            if n % 2000 == 0:
                print(f"  {n}/{len(rows)}", file=sys.stderr)
            profile = r["profile"]
            stage = profile.split("_")[0]
            program_counts[stage] += 1
            profile_counts[profile] += 1
            unique_codes[stage].add(r["code_sha256"])
            off = int(r["payload_offset"], 16)
            try:
                prof, _, progs, raw = tr.load_program(data, off, True)
                prog, fssm = progs[int(r["variant_index"])]
            except Exception as e:
                metadata["errors"][f"{stage}: extract {type(e).__name__}"] += 1
                continue
            try:
                p2, kind, xdat_bytes, parts = dxil_parts(raw)
                for tag in parts:
                    metadata["parts"][f"{stage}:{tag.decode('ascii', 'replace')}"] += 1
            except Exception as e:
                metadata["errors"][f"{stage}: container {type(e).__name__}"] += 1
                parts = {}

            # PSV0
            try:
                binds, tgv = tr.psv_meta(raw, prof, r["payload_offset"])
                metadata["psv0_present"][stage] += 1
                metadata["psv0_bindings"][stage] += len(binds)
                for b in binds:
                    metadata["psv0_type_kind"][f"{stage}:type{int(b['type'])}/kind{int(b['kind'])}"] += 1
                tg = tgv
            except Exception:
                tg = None
            if tg is None and r["payload_offset"] in tg_by_offset:
                try:
                    tg = [int(x) for x in tg_by_offset[r["payload_offset"]].split(",")]
                except ValueError:
                    tg = None
            if tg:
                metadata["thread_groups"][f"{stage}:{tg[0]}x{tg[1]}x{tg[2]}"] += 1

            # signatures
            for tag, key, ekey, rkey, mkey in (
                    (b"ISG1", "isg1_present", "isg1_elements", "input_registers", "input_masks"),
                    (b"OSG1", "osg1_present", "osg1_elements", "output_registers", "output_masks"),
                    (b"PSG1", "psg1_present", None, None, None)):
                if tag not in parts:
                    continue
                metadata[key][stage] += 1
                try:
                    info = signature_info(raw, parts[tag])
                except Exception as e:
                    metadata["errors"][f"{stage}: {tag.decode()} {type(e).__name__}"] += 1
                    continue
                if ekey:
                    metadata[ekey][stage] += info["elements"]
                    for it in info.get("items", []):
                        metadata[rkey][f"{stage}:reg{it['register']}"] += 1
                        metadata[mkey][f"{stage}:mask{it['mask']:#x}"] += 1

            # decode, deduplicated by stage+code hash
            ck = (stage, r["code_sha256"])
            if ck not in decode_cache:
                rec = {"decoded": False, "instructions": 0, "bytes": len(prog.code),
                       "refusal": None, "wave64": False, "wave64_markers": []}
                try:
                    insts = rdna2.decode(prog.code)
                    rec["decoded"] = True
                    rec["instructions"] = len(insts)
                    mk = wave64_markers(insts)
                    rec["wave64"] = bool(mk) or stage == "ms"
                    rec["wave64_markers"] = sorted(set(mk))
                except rdna2.Unsupported as e:
                    msg = str(e)
                    why = msg.split(": ", 1)[1] if ": " in msg else msg
                    rec["refusal"] = why
                except Exception as e:
                    rec["refusal"] = f"{type(e).__name__}: {e}"
                decode_cache[ck] = rec
            rec = decode_cache[ck]
            if not rec["decoded"]:
                reason = rec["refusal"]
                bucket = reason.split("(")[0].strip()
                first_refusal[stage][bucket] += 1
                refusal_example.setdefault((stage, bucket),
                                           (r["payload_offset"], r["name"], rec["bytes"] // 4))

    # compute translator first refusals from the existing rank file
    rank_path = HERE.parents[1] / "extract" / "shader-translate" / "target-rank.json"
    if rank_path.exists():
        rank = json.loads(rank_path.read_text(encoding="utf-8"))
        for rec in rank["records"]:
            if rec["stage"] != "strict":
                translate_refusal["cs"][rec["reason"]] += 1

    def top(counter, n=20):
        return counter.most_common(n)

    stage_counts = {s: program_counts.get(s, 0) for s in
                    ("vs", "ps", "cs", "gs", "hs", "ds", "ms")}
    unique_counts = {s: len(unique_codes.get(s, ())) for s in stage_counts}
    decoded_counts = {s: sum(1 for (st, _), rec in decode_cache.items()
                             if st == s and rec["decoded"]) for s in stage_counts}
    wave64_counts = {s: sum(1 for (st, _), rec in decode_cache.items()
                            if st == s and rec["wave64"]) for s in stage_counts}

    out = {
        "date": "2026-11-21",
        "kind": "decode/inventory only; not a translation claim",
        "archive": a.archive,
        "programs": len(rows),
        "stage_counts": stage_counts,
        "stage_names": STAGE_NAMES,
        "profile_counts": dict(profile_counts.most_common()),
        "unique_code_by_stage": unique_counts,
        "decoder": {
            "cpu": "gfx1013 subset",
            "decoded_programs_by_stage": decoded_counts,
            "wave64_marked_by_stage": wave64_counts,
            "first_refusal_by_stage": {s: dict(top(first_refusal[s], 25))
                                       for s in stage_counts if first_refusal[s]},
            "first_refusal_examples": {
                f"{s}: {b}": {"offset": v[0], "name": v[1], "words": v[2]}
                for (s, b), v in sorted(refusal_example.items())},
        },
        "translator": {
            "note": "the strict translator is compute-only; non-compute rows are "
                    "inventory, not translation refusals",
            "compute_first_refusal": dict(top(translate_refusal["cs"], 40)),
        },
        "metadata": {
            "psv0_present_by_stage": dict(metadata["psv0_present"]),
            "psv0_binding_rows_by_stage": dict(metadata["psv0_bindings"]),
            "psv0_type_kind_by_stage": dict(top(metadata["psv0_type_kind"], 40)),
            "thread_groups_by_stage": dict(top(metadata["thread_groups"], 40)),
            "isg1_present_by_stage": dict(metadata["isg1_present"]),
            "osg1_present_by_stage": dict(metadata["osg1_present"]),
            "psg1_present_by_stage": dict(metadata["psg1_present"]),
            "isg1_elements_by_stage": dict(metadata["isg1_elements"]),
            "osg1_elements_by_stage": dict(metadata["osg1_elements"]),
            "input_registers": dict(top(metadata["input_registers"], 30)),
            "output_registers": dict(top(metadata["output_registers"], 30)),
            "input_masks": dict(top(metadata["input_masks"], 30)),
            "output_masks": dict(top(metadata["output_masks"], 30)),
            "parts_by_stage": dict(top(metadata["parts"], 40)),
            "errors": dict(top(metadata["errors"], 20)),
        },
    }
    Path(a.out).write_text(json.dumps(out, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({
        "programs": len(rows), "stage_counts": stage_counts,
        "unique": unique_counts, "decoded": decoded_counts,
        "wave64": wave64_counts,
    }, indent=2))
    print(f"-> {a.out}")


if __name__ == "__main__":
    main()
