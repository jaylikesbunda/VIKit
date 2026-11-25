"""Conservative whole-program blocker census using archived LLVM boundaries.

Full census (one checkpoint entry per program, both tiers):

    python blocker_census.py <shaders.rpf> <programs.tsv> \\
        --llvm-jsonl <cs-corpus-gfx1013.jsonl> --out-dir <dir> --jobs 10

Targeted iteration after a decoder/translator change:

    python blocker_census.py ... --out-dir <dir> --jobs 10 --reuse \\
        --only-family "decode VOP1" \\
        --compare-baseline <previous>/census-strict.json

``--only-family``/``--only-blockers`` read a previous census (``--prior-census``,
or OUT_DIR/census-strict.json, or the checkpoint JSONL) and analyse only the
programs that carried a matching blocker, so the affected subset is measured
first.  ``--reuse`` keeps completed programs while every tool source and
program input hash is unchanged; a source change rotates the old data aside as
``*.stale-<hash>`` instead of silently mixing stale results.  ``--jobs`` runs
the per-program analysis in spawned workers and still writes results in program
order, so output and checkpoints are identical to a serial run.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import csv
from collections import Counter, defaultdict
from dataclasses import replace
from functools import lru_cache
import hashlib
import json
import mmap
import multiprocessing
import os
from pathlib import Path
import re
import sys
import time

import census_diff
import rdna2
import translate as tr

ROOT = Path(__file__).resolve().parents[2]
END = bytes.fromhex("000081bf")

# Modules whose contents decide a per-program result.  A checkpoint may only be
# reused when every one of these hashes is unchanged; anything else (including
# the decoder and the translator) invalidates the stored analysis.
TOOL_SOURCES = (
    "blocker_census.py",
    "rdna2.py",
    "translate.py",
    "gfx10_formats.py",
    "permissive_stages.py",
    "mesh_gs.py",
    "mesh_gs_lower.py",
    "raster.py",
    "raster_gate.py",
)
TOOL_NAMES = frozenset(TOOL_SOURCES)


def decode_key(raw, enc, op, err, detail):
    if err.enc == "operand":
        return f"decode operand 0x{err.op:x}"
    key = f"decode {enc} 0x{op:x}"
    if enc == "MIMG" and len(raw) >= 8:
        w0, w1 = int.from_bytes(raw[:4], "little"), int.from_bytes(raw[4:8], "little")
        flags = [name for name, bit in (("glc", 13), ("r128", 15), ("tfe", 16),
                                         ("lwe", 17), ("slc", 25), ("dlc", 7))
                 if w0 & (1 << bit)]
        return (f"{key} dim={(w0 >> 3) & 7} nsa={(w0 >> 1) & 3} "
                f"unorm={(w0 >> 12) & 1} a16={(w1 >> 30) & 1} d16={(w1 >> 31) & 1} "
                f"flags={','.join(flags) if flags else '-'} dmask={'nonzero' if (w0 >> 8) & 15 else '0'}")
    return key if not detail else f"{key} {detail}"


@lru_cache(maxsize=150000)
def probe(raw: bytes, approx: bool):
    w0 = int.from_bytes(raw[:4], "little")
    enc = rdna2.classify(w0)
    op = rdna2._opnum(enc, w0)
    try:
        insts = rdna2.decode(raw + END, approx_trig=approx)
    except rdna2.Unsupported as err:
        if err.offset != 0:
            return ("incomplete", f"decoder stopped beyond LLVM instruction: {err}", None)
        detail = str(err).partition(f"{err.enc} op 0x{err.op:x}")[2].strip()
        key = decode_key(raw, enc, op, err, detail)
        if err.enc == "operand":
            detail = f"{enc} 0x{op:x}: {detail}"
        return ("blocker", key, detail or "opcode not modelled")
    except Exception as err:
        return ("incomplete", f"decoder exception: {type(err).__name__}: {err}", None)
    if not insts or insts[0].size != len(raw):
        actual = insts[0].size if insts else 0
        return ("incomplete", f"decoder length {actual} != LLVM length {len(raw)}", None)
    return ("ok", insts[0], None)


def add_blocker(blockers, key, detail, offset):
    entry = blockers.setdefault(key, {"count": 0, "forms": {}, "offsets": []})
    entry["count"] += 1
    forms = entry["forms"]
    forms[detail] = forms.get(detail, 0) + 1
    if len(entry["offsets"]) < 8:
        entry["offsets"].append(offset)


def gate_key(msg):
    for fragment, key in (
        ("buffer load base", "descriptor buffer load base not one V#"),
        ("buffer base", "descriptor buffer base not one V#"),
        ("is not one whole 8-dword fetch", "descriptor image is not one T#"),
        ("sampler descriptor s[", "descriptor sampler S# is not constant"),
        ("sampler descriptor:", "descriptor sampler subset"),
        ("descriptor-table layout is ambiguous", "descriptor assignment ambiguous"),
        ("descriptor roles/classes cannot be matched", "descriptor roles/classes cannot match"),
        ("has 0 candidates", "descriptor has no PSV0 candidate"),
        ("cannot be mapped statically", "descriptor dynamic soffset"),
        ("not a 32-bit user-data pointer", "descriptor base is not a user pointer"),
        ("1D image load requires an explicit numeric image view", "descriptor 1D explicit image view"),
    ):
        if fragment in msg:
            return key
    return "descriptor " + re.sub(r"\+0x[0-9a-fA-F]+", "+<offset>", msg)


def resource_neutral_unknown(raw):
    w0 = int.from_bytes(raw[:4], "little")
    enc = rdna2.classify(w0)
    op = rdna2._opnum(enc, w0)
    if enc == "VOP1" and op in rdna2.APPROX_TRIG_VOP1:
        return True
    if enc == "VOP3" and op in rdna2.VOP3:
        name = rdna2.VOP3[op]
        return not name.startswith("v_cmp") and name != "v_readlane_b32"
    return False


def static_lowering_gates(insts, blockers):
    if not tr.uses_wave(insts):
        return
    for ins in insts:
        if ins.enc not in ("VOP1", "VOP2", "VOP3", "VOPC", "VOP3P"):
            continue
        e, n = ins.extra, ins.name
        msg = None
        if n == "v_nop":
            continue
        if e.get("sdwa") and e.get("core") in tr._SDWA_F16_ARITH:
            msg = f"{e['core']}_sdwa: 16-bit SDWA arithmetic/compare not modelled"
        elif n == "v_readfirstlane_b32":
            continue
        elif n.startswith("v_cmp"):
            if "_f16" in n:
                msg = f"{n}: 16-bit float compare not modelled"
            elif n != "v_cmp_class_f32_e64" and "_f32" in n and (e.get("omod") or e.get("clamp")):
                msg = "compare with omod/clamp"
            elif "_i32" in n and not tr._nomods(e):
                msg = "integer compare with float modifiers"
            elif not any(x in n for x in ("_f32", "_i32", "_i16", "_u16")) and not tr._nomods(e):
                msg = "integer compare with float modifiers"
        elif not tr._nomods(e) and n not in tr.FLOAT_MOD_OK:
            msg = f"modifiers on {n} not modelled"
        if msg:
            add_blocker(blockers, "lowering " + msg, msg, ins.offset)


def shadow_resource_gates(meta, abi, stream, blockers):
    """Collect per-use gates only while all their provenance inputs are known."""
    unknown = object()
    default = None
    prov = {i: ("user", i) for i in range(abi.user_sgprs)}
    for axis in range(3):
        reg = abi.tgid_sgpr(axis)
        if reg is not None:
            prov[reg] = ("tgid", axis)

    def get(reg):
        return prov.get(reg, default)

    def clear_all():
        nonlocal default
        prov.clear()
        default = unknown

    def clear_dest(ins):
        if ins.dst:
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = unknown

    def failed(msg, offset):
        add_blocker(blockers, gate_key(msg), msg, offset)

    for off, raw, ins in stream:
        if ins is None:
            w0 = int.from_bytes(raw[:4], "little")
            enc, op = rdna2.classify(w0), rdna2._opnum(rdna2.classify(w0), w0)
            if enc in ("MIMG", "MUBUF", "MTBUF", "DS"):
                continue
            if enc == "VOP1" and op in rdna2.APPROX_TRIG_VOP1:
                continue
            if resource_neutral_unknown(raw):
                continue
            if enc == "SOP1" and op in (0x14, 0x47):
                prov[(w0 >> 16) & 0x7F] = unknown
                continue
            clear_all()
            continue

        e, n = ins.extra, ins.name
        if n == "s_mov_b32":
            src = ins.srcs[0]
            p = get(src.value) if src.kind == "sgpr" else None
            if p is unknown:
                prov[ins.dst[1]] = unknown
            elif p and p[0] in ("user", "desc", "bufdesc"):
                prov[ins.dst[1]] = p
            elif p and p[0] == "const":
                prov[ins.dst[1]] = p
            elif src.kind in ("const", "literal"):
                prov[ins.dst[1]] = ("const", src.value)
            else:
                prov[ins.dst[1]] = ("val",)
        elif ins.enc == "SMEM":
            sb = e["sbase"]
            if e.get("buffer"):
                ps = [get(sb + k) for k in range(4)]
                if any(p is unknown for p in ps):
                    clear_dest(ins)
                elif not all(p and p[0] == "bufdesc" for p in ps) or len({p[1] for p in ps}) != 1:
                    failed(f"+0x{off:04x}: buffer load base s[{sb}:{sb+3}] is not one V#", off)
                    clear_dest(ins)
            elif ins.op in (0x2, 0x3):
                lo, hi = get(sb), get(sb + 1)
                soff = get(e["soffset"]) if e.get("soffset") is not None else None
                if lo is unknown or hi is unknown or soff is unknown:
                    clear_dest(ins)
                elif not (lo and lo[0] == "user" and hi == ("const", 0)):
                    failed(f"+0x{off:04x}: load base s[{sb}:{sb+1}] is {lo},{hi}, "
                           "not a 32-bit user-data pointer", off)
                    clear_dest(ins)
                elif e.get("soffset") is not None and not (soff and soff[0] == "const"):
                    failed(f"+0x{off:04x}: dynamic soffset s{e['soffset']} cannot be mapped statically", off)
                    clear_dest(ins)
                else:
                    delta = soff[1] if e.get("soffset") is not None else 0
                    key = (lo[1], e["imm"] + delta)
                    kind = "desc" if ins.op == 0x3 else "bufdesc"
                    for k in range(ins.dst[2]):
                        prov[ins.dst[1] + k] = (kind, key, e["imm"] + delta + 4 * k)
            else:
                failed(f"+0x{off:04x}: scalar SMEM load not modelled", off)
                clear_dest(ins)
        elif ins.enc in ("MUBUF", "MTBUF"):
            sb = e["srsrc"]
            ps = [get(sb + k) for k in range(4)]
            if not any(p is unknown for p in ps):
                if not all(p and p[0] == "bufdesc" for p in ps) or len({p[1] for p in ps}) != 1:
                    failed(f"+0x{off:04x}: buffer base s[{sb}:{sb+3}] is not one V#", off)
        elif ins.enc == "MIMG":
            sb = e["srsrc"]
            ps = [get(sb + k) for k in range(8)]
            if not any(p is unknown for p in ps):
                if (not all(p and p[0] == "desc" for p in ps) or len({p[1] for p in ps}) != 1
                        or [p[2] for p in ps] != [ps[0][2] + 4 * k for k in range(8)]):
                    failed(f"+0x{off:04x}: image descriptor s[{sb}:{sb+7}] "
                           "is not one whole 8-dword fetch", off)
            if n.startswith("image_sample") or n == "image_gather4_lz":
                ss = [get(e["ssamp"] + k) for k in range(4)]
                if any(p is unknown for p in ss):
                    continue
                if not all(p and p[0] == "const" for p in ss):
                    failed(f"+0x{off:04x}: sampler descriptor s[{e['ssamp']}:{e['ssamp']+3}] "
                           "is not constant; runtime S# provenance is not modelled", off)
                else:
                    smp = [b for b in meta["psv0_bindings"] if tr._binding_class(b) == "sampler"]
                    if len(smp) != 1:
                        failed(f"a sampler descriptor is used, but PSV0 has {len(smp)} "
                               "sampler bindings; runtime layout needed", off)
                    else:
                        try:
                            rdna2.decode_sampler_descriptor([p[1] for p in ss])
                        except ValueError as err:
                            failed(f"sampler descriptor: {err}", off)
        elif ins.enc == "SOPK":
            if n == "s_setreg_imm32_b32":
                continue
            reads = ([get(ins.dst[1])] if n in ("s_addk_i32", "s_mulk_i32") else [])
            if any(p is unknown for p in reads):
                for k in range(ins.dst[2]):
                    prov[ins.dst[1] + k] = unknown
                continue
            folded = tr.fold_scalar_const(ins, prov)
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = (("const", folded) if (folded is not None and k == 0)
                                        else ("val",))
        elif ins.enc in ("SOP1", "SOP2"):
            if any(s.kind == "sgpr" and get(s.value) is unknown for s in ins.srcs):
                for k in range(ins.dst[2]):
                    prov[ins.dst[1] + k] = unknown
                continue
            folded = tr.fold_scalar_const(ins, prov)
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = (("const", folded) if (folded is not None and k == 0)
                                        else ("val",))
        elif ins.enc == "VOP3" and ins.dst and ins.dst[0] == "sgpr":
            for k in range(ins.dst[2]):
                prov[ins.dst[1] + k] = ("val",)
        elif ins.enc == "VOP1" and n == "v_readfirstlane_b32":
            prov[ins.dst[1]] = ("val",)


def analyse(meta, code, abi, listing, unknown, approx, metadata_errors=()):
    blockers = {}
    incomplete = set()
    insts, stream = [], []
    next_off = 0
    terminated = False
    unknown = set(unknown)
    for off, hx, text in listing:
        try:
            raw = bytes.fromhex(hx)
        except ValueError:
            incomplete.add("invalid LLVM instruction bytes")
            break
        if off != next_off or len(raw) < 4 or len(raw) % 4 or code[off:off + len(raw)] != raw:
            incomplete.add("LLVM boundary or bytes do not match native code")
            break
        next_off = off + len(raw)
        if off in unknown or not text or text.startswith((".long", ".word", ".byte")):
            incomplete.add("LLVM could not decode an instruction")
            stream.append((off, raw, None))
            continue
        kind, item, detail = probe(raw, approx)
        if kind == "blocker":
            add_blocker(blockers, item, detail, off)
            stream.append((off, raw, None))
        elif kind == "incomplete":
            incomplete.add(item)
            stream.append((off, raw, None))
        else:
            ins = replace(item, offset=off, extra=dict(item.extra))
            insts.append(ins)
            stream.append((off, raw, ins))
        if text.split()[0] == "s_endpgm":
            terminated = True
            break
    if not terminated:
        incomplete.add("no verified LLVM s_endpgm")

    decode_incomplete = bool(blockers or incomplete)
    for ins in insts:
        if ins.enc == "DS" and ins.name in tr.UNVERIFIED_LDS_OPS:
            add_blocker(blockers, f"lds {ins.name}", "unverified LDS pair/atomic semantics", ins.offset)
    static_lowering_gates(insts, blockers)
    if decode_incomplete:
        incomplete.add("unsupported or unverified instruction prevents complete descriptor and lowering analysis")
        incomplete.update(metadata_errors)
        if stream and not metadata_errors:
            try:
                shadow_resource_gates(meta, abi, stream, blockers)
            except Exception as err:
                incomplete.add(f"descriptor shadow exception: {type(err).__name__}: {err}")
            if all(ins is not None or resource_neutral_unknown(raw) for _, raw, ins in stream):
                try:
                    tr.map_resources(meta, insts, abi)
                except tr.Refused as err:
                    msg = str(err)
                    key = gate_key(msg)
                    if key not in blockers:
                        add_blocker(blockers, key, msg, None)
                except Exception as err:
                    incomplete.add(f"descriptor analysis exception: {type(err).__name__}: {err}")
        return blockers, sorted(incomplete), None

    if metadata_errors:
        incomplete.update(metadata_errors)
        return blockers, sorted(incomplete), None

    try:
        resources = tr.map_resources(meta, insts, abi)
    except tr.Refused as err:
        msg = str(err)
        add_blocker(blockers, gate_key(msg), msg, None)
        incomplete.add("descriptor gate stopped subsequent binding and lowering analysis")
    except Exception as err:
        incomplete.add(f"descriptor analysis exception: {type(err).__name__}: {err}")
    else:
        try:
            if tr.uses_wave(insts):
                tr.translate_wave(meta, code, abi, insts, resources)
            else:
                tr.translate(meta, code, abi, approx_trig=approx)
        except (tr.Refused, rdna2.Unsupported) as err:
            msg = str(err)
            if "lowering " + msg not in blockers:
                add_blocker(blockers, "lowering " + msg, msg, None)
            incomplete.add("lowering gate stopped subsequent lowering analysis")
        except Exception as err:
            incomplete.add(f"lowering analysis exception: {type(err).__name__}: {err}")
    try:
        _, full, _, _ = tr.translate(meta, code, abi, approx_trig=approx)
    except rdna2.Unsupported as err:
        admitted = None
        incomplete.add(f"full-stream decoder disagrees with isolated probes: {err.enc} 0x{err.op:x}")
    except tr.Refused as err:
        admitted = None
        if not blockers:
            msg = str(err)
            add_blocker(blockers, "translation " + msg, msg, None)
            incomplete.add("translator refused after standalone gate analysis")
    except Exception as err:
        admitted = None
        incomplete.add(f"translation exception: {type(err).__name__}: {err}")
    else:
        admitted = tr.TRIG_MODE if any(i.name in tr.TRIG_OPS for i in full) else "strict"
        if blockers or incomplete:
            incomplete.add("analysis disagrees with successful translation")
    return blockers, sorted(incomplete), admitted


def read_audit():
    audit = ROOT / "extract/shader-audit"
    with (audit / "shaders.tsv").open(encoding="utf-8", newline="") as f:
        shaders = {r["payload_offset"]: r for r in csv.DictReader(f, delimiter="\t")}
    binds = defaultdict(list)
    with (audit / "bindings.tsv").open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            binds[r["payload_offset"]].append(r)
    return shaders, binds


def read_rows(path, limit):
    rows, seen = {}, set()
    with path.open(encoding="utf-8", newline="") as f:
        for r in csv.DictReader(f, delimiter="\t"):
            if not r["profile"].startswith("cs_") or r["code_sha256"] in seen:
                continue
            seen.add(r["code_sha256"])
            rows[r["code_sha256"]] = r
            if limit and len(rows) == limit:
                break
    return rows


DECODE_INCOMPLETE_EXACT = frozenset((
    "invalid LLVM instruction bytes",
    "LLVM boundary or bytes do not match native code",
    "LLVM could not decode an instruction",
    "no verified LLVM s_endpgm",
    "unsupported or unverified instruction prevents complete descriptor and lowering analysis",
))
DECODE_INCOMPLETE_PREFIXES = (
    "decoder ", "full-stream decoder", "program extraction/analysis exception",
    "LLVM corpus listing missing",
)


def permissive_admitted(blockers, incomplete):
    """True when the native program decodes end-to-end.

    This is the separate permissive tier: it ignores semantic gates (descriptor
    role/class ambiguity, dynamic table offsets, unmodelled lowering) but still
    requires every instruction to decode and every LLVM boundary to match.
    A decode blocker or decode-related incomplete reason means the program is
    not permissively admittable either, so the tier can never hide a decoder
    gap behind an "UNVERIFIED" label.
    """
    if any(key.startswith("decode ") for key in blockers):
        return False
    return not any(reason in DECODE_INCOMPLETE_EXACT
                   or reason.startswith(DECODE_INCOMPLETE_PREFIXES)
                   for reason in incomplete)


def record_gate(admitted, permissive):
    if admitted == "strict":
        return "strict"
    if admitted == tr.TRIG_MODE:
        return "experimental-trig"
    return "permissive" if permissive else "none"


def strict_regression(current, baseline):
    """Compare strict admissions against a baseline census document."""
    old = int(baseline.get("strict_admissions", 0))
    now = int(current.get("strict_admissions", 0))
    return {"baseline": old, "current": now, "delta": now - old, "decreased": now < old}


def _safe_component(text):
    return re.sub(r"[^A-Za-z0-9_.-]+", "_", str(text)).strip("_")[:96] or "program"


def emit_permissive(meta, code, abi, out_root, dxc_path=None, *, approx_trig=False):
    """Emit one permissive artifact and validate it separately.

    The artifact keeps the permissive marker in ``out.hlsl`` and the
    ``gate=permissive-v1`` / ``mode=permissive`` proof in ``translation.json``.
    The validation record is written to its own ``permissive-validation.json``
    and never asserts semantic equivalence or a strict admission.
    """
    try:
        hlsl, _insts, resources, _ = tr.translate(meta, code, abi,
                                                  permissive=True,
                                                  approx_trig=approx_trig)
    except Exception as err:  # a decode failure stays refused, never permissive
        return {"emitted": False, "validated": False,
                "error": f"{type(err).__name__}: {err}"}
    if tr.PERMISSIVE_MARKER not in hlsl.splitlines():
        return {"emitted": False, "validated": False,
                "error": "strict translation succeeded; no permissive artifact"}
    reason = next((ln.split("unproven: ", 1)[1] for ln in hlsl.splitlines()
                   if "strict semantic gate unproven: " in ln), None)
    proof = tr.proof_record(meta, tr.PERMISSIVE_MODE, hlsl, reason)
    name = _safe_component(meta.get("name"))
    offset = _safe_component(meta.get("payload_offset") or "0")
    directory = Path(out_root) / f"{name}_{offset}"
    directory.mkdir(parents=True, exist_ok=True)
    hlsl_path = directory / "out.hlsl"
    proof_path = directory / "translation.json"
    marker_path = directory / "permissive.json"
    validation_path = directory / "permissive-validation.json"
    hlsl_path.write_text(hlsl, encoding="utf-8")
    proof_path.write_text(json.dumps(proof, indent=2) + "\n", encoding="utf-8")
    marker_path.write_text(json.dumps({
        "gate": tr.PERMISSIVE_GATE, "mode": tr.PERMISSIVE_MODE, "unverified": True,
        "semantic_equivalence": False, "reason": reason,
        "declared_resources": [
            {"name": r["name"], "role": r["role"], "cls": r["cls"],
             "reg": r["reg"], "space": r["space"], "kind": r["kind"]}
            for r in resources],
    }, indent=2) + "\n", encoding="utf-8")
    record = tr.validate_permissive(hlsl, proof, dxc_path)
    record.update({"emitted": True, "reason": reason,
                   "dir": str(directory), "hlsl": str(hlsl_path),
                   "translation": str(proof_path), "marker": str(marker_path),
                   "validation": str(validation_path)})
    validation_path.write_text(json.dumps(record, indent=2) + "\n", encoding="utf-8")
    return record


def report(records, mode, selection=None):
    incomplete = Counter(reason for r in records for reason in r["incomplete_reasons"])
    blockers = Counter(key for r in records for key in r["blockers"])
    strict = sum(r["admission"] == "strict" for r in records)
    experimental = sum(r["admission"] == tr.TRIG_MODE for r in records)
    permissive_total = sum(bool(r.get("permissive")) for r in records)
    permissive_only = sum(bool(r.get("permissive"))
                          and r["admission"] not in ("strict", tr.TRIG_MODE)
                          for r in records)
    perm_only_records = [r for r in records if r.get("permissive")
                         and r["admission"] not in ("strict", tr.TRIG_MODE)]
    validated = [r for r in perm_only_records
                 if (r.get("permissive_validation") or {}).get("validated")]
    failed = [r for r in perm_only_records
              if r.get("permissive_validation")
              and not r["permissive_validation"].get("validated")]
    gates = Counter(r.get("gate", "none") for r in records)
    doc = {"mode": mode, "programs": len(records),
           "strict_admissions": strict,
           "experimental_admissions": experimental,
           "permissive_admissions": permissive_only,
           "permissive_total_decodable": permissive_total,
           "permissive_validated": len(validated),
           "permissive_validation_failed": len(failed),
           "permissive_not_validated": (permissive_only - len(validated) - len(failed)),
           "permissive_validated_files": [
               {"program": r.get("name"), "offset": r.get("offset"),
                "dir": r["permissive_validation"].get("dir"),
                "hlsl": r["permissive_validation"].get("hlsl"),
                "translation": r["permissive_validation"].get("translation"),
                "validation": r["permissive_validation"].get("validation")}
               for r in validated],
           "gate_counts": dict(gates.most_common()),
           "analysis_incomplete": sum(bool(r["incomplete_reasons"]) for r in records),
           "incomplete_reasons": dict(incomplete.most_common()),
           "blocker_program_counts": dict(blockers.most_common()), "records": records}
    if selection is not None:
        doc["selection"] = selection
    return doc


def file_hash(path):
    digest = hashlib.sha256()
    with path.open("rb") as f:
        for chunk in iter(lambda: f.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def census_identity(args):
    here = Path(__file__).resolve().parent
    files = [here / name for name in TOOL_SOURCES]
    files += [args.programs.resolve(), ROOT / "extract/shader-audit/shaders.tsv",
              ROOT / "extract/shader-audit/bindings.tsv"]
    sources = {str(p): file_hash(p) for p in files}
    def stat(path):
        path = path.resolve()
        info = path.stat()
        return {"path": str(path), "size": info.st_size, "mtime_ns": info.st_mtime_ns}
    return {"schema": 1, "sources": sources, "archive": stat(args.archive),
            "llvm": stat(args.llvm_jsonl), "limit": args.limit,
            "selection": {"families": list(getattr(args, "families", []) or []),
                          "blockers": list(getattr(args, "blockers", []) or [])},
            "permissive_validation": {
                "enabled": bool(getattr(args, "validate_permissive", False)),
                "tool": getattr(args, "dxc_resolved", None)}}


def split_identity(identity):
    """Split a census identity into (tool hashes, input hashes).

    Tool hashes change the per-program result; input hashes change the corpus.
    ``limit`` and ``selection`` only decide which programs are examined and are
    therefore not part of either group.  Validation settings are treated as an
    input because they decide whether a record carries a validation result.
    """
    sources = identity.get("sources")
    if not isinstance(sources, dict):
        return None, None
    tools, inputs = {}, {}
    for path, digest in sources.items():
        (tools if Path(path).name in TOOL_NAMES else inputs)[path] = digest
    for key in ("archive", "llvm"):
        if key in identity:
            inputs[key] = identity[key]
    if "permissive_validation" in identity:
        inputs["permissive_validation"] = identity["permissive_validation"]
    return tools, inputs


def reusable_identity(existing, current):
    """True when only run settings differ (sources and inputs are identical)."""
    old_tools, old_inputs = split_identity(existing)
    new_tools, new_inputs = split_identity(current)
    if old_tools is None or new_tools is None:
        return False
    return old_tools == new_tools and old_inputs == new_inputs


def identity_changes(existing, current):
    """Human-readable list of source/input files that changed."""
    old_tools, old_inputs = split_identity(existing)
    new_tools, new_inputs = split_identity(current)
    changes = []
    if old_tools is None or new_tools is None:
        return ["checkpoint identity has no source hashes"]
    for label, old, new in (("tool", old_tools, new_tools), ("input", old_inputs, new_inputs)):
        for path in sorted(set(old) | set(new)):
            if old.get(path) != new.get(path):
                name = ("validation settings" if path == "permissive_validation"
                        else Path(path).name)
                changes.append(f"{label} {name} changed")
    return changes or ["run settings changed"]


class Checkpoint:
    """One durable JSONL entry per program, containing both tiers.

    ``reuse`` reuses completed entries whenever the tool sources and program
    inputs (including validation settings) are unchanged, even if ``--limit`` or
    ``--only-family`` differ.  When sources or inputs changed the old data is
    rotated aside (``*.stale-<hash>``) and a fresh checkpoint is started, so a
    stale analysis can never be mistaken for a current one.
    """
    def __init__(self, directory, identity, rows, reuse=False):
        directory.mkdir(parents=True, exist_ok=True)
        manifest = directory / "manifest.json"
        self.path = directory / "checkpoints.jsonl"
        if manifest.exists():
            existing = json.loads(manifest.read_text(encoding="utf-8"))
            if existing == identity:
                pass
            elif reuse and reusable_identity(existing, identity):
                print("reusing checkpoint: sources and inputs unchanged "
                      "(run settings differ)", file=sys.stderr, flush=True)
            elif reuse:
                changes = identity_changes(existing, identity)
                self._rotate(directory, existing, changes)
            else:
                raise ValueError("checkpoint identity differs from current inputs; "
                                 "use --reuse to reuse matching sources/inputs or a "
                                 "fresh directory")
        if not manifest.exists():
            if self.path.exists():
                raise ValueError("checkpoint data exists without its identity manifest")
            with manifest.open("x", encoding="utf-8", newline="\n") as f:
                json.dump(identity, f, indent=2)
                f.write("\n")
                f.flush()
                os.fsync(f.fileno())
        self.rows = rows
        self.reuse = reuse
        self.completed = {}
        ignored = 0
        if self.path.exists():
            with self.path.open("r+b") as f:
                while True:
                    start = f.tell()
                    line = f.readline()
                    if not line:
                        break
                    if not line.endswith(b"\n"):
                        f.truncate(start)
                        f.flush()
                        os.fsync(f.fileno())
                        print("discarded incomplete final checkpoint line", file=sys.stderr)
                        break
                    try:
                        item = json.loads(line)
                    except (ValueError, UnicodeDecodeError) as err:
                        raise ValueError(f"corrupt checkpoint line at byte {start}") from err
                    if item.get("sha256") not in self.rows:
                        if reuse:
                            # A run setting (e.g. --limit) narrowed this run;
                            # the extra records stay on disk for a later run.
                            ignored += 1
                            continue
                        raise ValueError(
                            f"unknown or duplicate checkpoint ID: {item.get('sha256')}")
                    self._validate(item)
                    self.completed[item["sha256"]] = item
        if ignored:
            print(f"ignored {ignored} checkpoint records outside this run's programs",
                  file=sys.stderr, flush=True)
        self.writer = self.path.open("ab")

    @staticmethod
    def _rotate(directory, existing, changes):
        digest = hashlib.sha256(
            json.dumps(existing, sort_keys=True).encode("utf-8")).hexdigest()[:12]
        for source, target_name in (
                (directory / "checkpoints.jsonl", f"checkpoints.stale-{digest}.jsonl"),
                (directory / "manifest.json", f"manifest.stale-{digest}.json")):
            if source.exists():
                target = directory / target_name
                if target.exists():
                    target.unlink()
                os.replace(source, target)
        print("invalidated checkpoint: " + "; ".join(changes)
              + f"; previous data kept as *.stale-{digest}", file=sys.stderr, flush=True)

    def _validate(self, item):
        sha = item.get("sha256")
        if sha not in self.rows or sha in self.completed:
            raise ValueError(f"unknown or duplicate checkpoint ID: {sha}")
        for mode in ("strict", "experimental"):
            rec = item.get(mode)
            if (not isinstance(rec, dict) or rec.get("sha256") != sha
                    or rec.get("offset") != self.rows[sha]["payload_offset"]
                    or not isinstance(rec.get("blockers"), dict)
                    or not isinstance(rec.get("incomplete_reasons"), list)
                    or "admission" not in rec):
                raise ValueError(f"invalid {mode} checkpoint record for {sha}")

    def append(self, item):
        self._validate(item)
        self.writer.write((json.dumps(item, separators=(",", ":")) + "\n").encode("utf-8"))
        self.writer.flush()
        os.fsync(self.writer.fileno())
        self.completed[item["sha256"]] = item

    def close(self):
        self.writer.close()


def blocker_family(key):
    """Coarse family of a blocker key, for ``--only-family``.

    ``decode VOP1 0x35`` -> ``decode VOP1``; ``decode operand 0xe9`` ->
    ``decode operand``; ``descriptor ...`` -> ``descriptor``;
    ``lowering ...`` -> ``lowering``; ``lds ds_write2_b32`` -> ``lds``.
    """
    parts = key.split()
    if not parts:
        return key
    if parts[0] == "decode" and len(parts) > 1:
        return " ".join(parts[:2])
    if parts[0] == "lds":
        return "lds"
    return parts[0]


def family_match(key, wanted):
    """True for an exact blocker key or a token-boundary family prefix."""
    return key == wanted or key.startswith(wanted + " ")


def load_prior_records(path):
    """Load ``{sha256: {"blockers": set(keys)}}`` from a census doc or JSONL.

    For a checkpoint JSONL both tiers are unioned: a decoder change affects
    either mode, so a family filter must select the union of affected programs.
    """
    path = Path(path)
    prior = {}
    if path.suffix == ".jsonl":
        with path.open(encoding="utf-8") as f:
            for line in f:
                line = line.strip()
                if not line:
                    continue
                item = json.loads(line)
                sha = item.get("sha256")
                if not sha:
                    continue
                keys = set()
                for mode in ("strict", "experimental"):
                    keys.update(((item.get(mode) or {}).get("blockers") or {}))
                prior.setdefault(sha, set()).update(keys)
    else:
        doc = json.loads(path.read_text(encoding="utf-8"))
        for rec in doc.get("records") or []:
            sha = rec.get("sha256")
            if not sha:
                continue
            prior.setdefault(sha, set()).update(rec.get("blockers") or {})
    return {sha: {"blockers": keys} for sha, keys in prior.items()}


def select_programs(rows, prior, families=(), blockers=()):
    """Programs (in ``rows`` order) whose prior census has a matching blocker.

    With no filters every program is selected.  With filters but no prior data
    every program is selected as well (the caller warns): that is the explicit
    full-scan fallback, never a silent empty run.
    """
    families = [f for f in families if f]
    blockers = [b for b in blockers if b]
    if not families and not blockers:
        return list(rows)
    if prior is None:
        return list(rows)
    selected = []
    for sha in rows:
        keys = (prior.get(sha) or {}).get("blockers")
        if not keys:
            continue
        if families and not any(family_match(key, wanted)
                                for wanted in families for key in keys):
            continue
        if blockers and not any(family_match(key, wanted)
                                for wanted in blockers for key in keys):
            continue
        selected.append(sha)
    return selected


_WORKER = {}


def _init_worker(archive, options):
    """Open this process's own archive mapping and audit tables."""
    handle = open(archive, "rb")
    _WORKER["handle"] = handle
    _WORKER["data"] = mmap.mmap(handle.fileno(), 0, access=mmap.ACCESS_READ)
    shaders, binds = read_audit()
    _WORKER["shaders"] = shaders
    _WORKER["binds"] = binds
    _WORKER["options"] = options


def _close_worker():
    data = _WORKER.pop("data", None)
    if data is not None:
        data.close()
    handle = _WORKER.pop("handle", None)
    if handle is not None:
        handle.close()


def _error_pair(task, err):
    sha, row, _llvm = task
    reason = f"program extraction/analysis exception: {type(err).__name__}: {err}"
    rec = {"offset": row["payload_offset"], "name": row["name"], "sha256": sha,
           "blockers": {}, "incomplete_reasons": [reason], "admission": None,
           "permissive": False, "gate": "none"}
    return {"sha256": sha, "strict": dict(rec), "experimental": dict(rec)}


def _analyse_task(task):
    """Analyse one program; the only per-program work done in a worker."""
    sha, row, llvm = task
    data = _WORKER["data"]
    shaders = _WORKER["shaders"]
    binds = _WORKER["binds"]
    options = _WORKER["options"]
    base = {"offset": row["payload_offset"], "name": row["name"], "sha256": sha}
    pair = {"sha256": sha}
    try:
        profile, _, programs, raw = tr.load_program(data, int(row["payload_offset"], 16), True)
        program, fssm = programs[int(row["variant_index"])]
        code = program.code
        if hashlib.sha256(code).hexdigest() != sha or llvm["bytes"] != len(code):
            raise ValueError("native code does not match corpus hash/size")
        sh = shaders.get(row["payload_offset"], {})
        metadata_errors = []
        try:
            b, tg = tr.psv_meta(raw, profile, row["payload_offset"])
        except tr.UnresolvedPsvLayout:
            raise
        except Exception:
            b, tg = None, None
        if b is None:
            audit_bindings = binds.get(row["payload_offset"], [])
            if (not sh or not sh.get("resource_bindings", "").isdigit()
                    or int(sh["resource_bindings"]) != len(audit_bindings)):
                metadata_errors.append("PSV0 unavailable and audited binding list is incomplete")
            b = audit_bindings
        if not tg:
            if sh.get("thread_group"):
                tg = [int(x) for x in sh["thread_group"].split(",")]
            else:
                metadata_errors.append("PSV0 and audit thread-group evidence unavailable")
                tg = None
        meta = {"name": row["name"], "payload_offset": row["payload_offset"],
                "code_sha256": sha, "psv0_thread_group": tg,
                "psv0_bindings": b,
                "fssm_rsrc2": f"{int.from_bytes(fssm[0x138:0x13c], 'little'):#x}"}
        abi = rdna2.launch_abi(fssm)
        if llvm.get("cpu") != "gfx1013" or "+wavefrontsize32" not in llvm.get("features", ""):
            raise ValueError("LLVM listing is not gfx1013 wave32")
        for mode, approx in (("strict", False), ("experimental", True)):
            blocks, reasons, admitted = analyse(meta, code, abi, llvm["listing"],
                                               llvm["unknown"], approx, metadata_errors)
            perm = permissive_admitted(blocks, reasons)
            pair[mode] = {**base, "blockers": blocks,
                          "incomplete_reasons": reasons, "admission": admitted,
                          "permissive": perm, "gate": record_gate(admitted, perm)}
        if options.get("validate_permissive"):
            validation = None
            for mode, approx in (("strict", False), ("experimental", True)):
                if (pair.get(mode, {}).get("permissive")
                        and pair[mode]["admission"] is None):
                    if validation is None:
                        validation = emit_permissive(
                            meta, code, abi, Path(options["out_dir"]) / "permissive",
                            options.get("dxc"), approx_trig=approx)
                    pair[mode]["permissive_validation"] = validation
    except Exception as err:
        reason = f"program extraction/analysis exception: {type(err).__name__}: {err}"
        for mode in ("strict", "experimental"):
            if mode not in pair:
                pair[mode] = {**base, "blockers": {}, "incomplete_reasons": [reason],
                              "admission": None, "permissive": False, "gate": "none"}
    return pair


def run_ordered(tasks, jobs, worker, handle, *, initargs=(), initializer=None,
                on_exit=None, fallback=None):
    """Run ``tasks`` sequentially or in spawned workers, in task order.

    ``handle`` is called in the original task order for every ``jobs`` value,
    so checkpoint files and census reports are identical between a serial and a
    parallel run.  Workers only compute; the caller's ``handle`` owns all
    writes.  ``fallback(task, error)`` turns a crashed worker into a record
    instead of losing the program.
    """
    if not tasks:
        return
    if jobs <= 1:
        if initializer is not None:
            initializer(*initargs)
        try:
            for task in tasks:
                handle(worker(task))
        finally:
            if on_exit is not None:
                on_exit()
        return
    context = multiprocessing.get_context("spawn")
    buffered = {}
    flushed = 0
    with concurrent.futures.ProcessPoolExecutor(
            max_workers=jobs, mp_context=context,
            initializer=initializer, initargs=initargs) as pool:
        futures = {pool.submit(worker, task): index
                   for index, task in enumerate(tasks)}
        for future in concurrent.futures.as_completed(futures):
            index = futures[future]
            try:
                result = future.result()
            except Exception as err:  # a worker crash must not lose the record
                if fallback is None:
                    raise
                result = fallback(tasks[index], err)
            buffered[index] = result
            while flushed in buffered:
                handle(buffered.pop(flushed))
                flushed += 1
    while flushed in buffered:
        handle(buffered.pop(flushed))
        flushed += 1


def _run_tasks(tasks, jobs, initargs, handle):
    """``run_ordered`` bound to the real per-program analysis worker."""
    run_ordered(tasks, jobs, _analyse_task, handle, initargs=initargs,
                initializer=_init_worker, on_exit=_close_worker,
                fallback=_error_pair)


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("archive", type=Path)
    p.add_argument("programs", type=Path)
    p.add_argument("--llvm-jsonl", type=Path, required=True)
    p.add_argument("--out-dir", type=Path, required=True)
    p.add_argument("--checkpoint-dir", type=Path,
                   help="durable per-program JSONL directory (default: OUT_DIR/full)")
    p.add_argument("--limit", type=int, default=0)
    p.add_argument("--jobs", type=int, default=1,
                   help="worker processes for the per-program analysis "
                        "(default 1; 0 or less uses every CPU)")
    p.add_argument("--only-family", action="append", default=None, metavar="KEY",
                   help="only analyse programs whose prior census has a blocker in "
                        "this family (e.g. 'decode VOP1', 'descriptor', 'lds'); "
                        "repeatable and comma-separated")
    p.add_argument("--only-blockers", default="", metavar="KEY[,KEY]",
                   help="only analyse programs whose prior census has one of these "
                        "blocker keys or key families")
    p.add_argument("--prior-census", type=Path,
                   help="census-*.json or checkpoints.jsonl that --only-family / "
                        "--only-blockers read; defaults to OUT_DIR/census-strict.json "
                        "then the checkpoint JSONL")
    p.add_argument("--reuse", "--resume", dest="reuse", action="store_true",
                   help="reuse completed programs while tool sources and program "
                        "inputs are unchanged; rotate stale data aside only when "
                        "they change")
    p.add_argument("--compare-baseline", type=Path,
                   help="previous census-strict.json; report strict/permissive deltas "
                        "and blocker movement, and fail if strict admissions decrease")
    p.add_argument("--compare-report", type=Path,
                   help="where to write the delta report "
                        "(default OUT_DIR/compare-baseline.json)")
    p.add_argument("--validate-permissive", action="store_true",
                   help="emit each permissive-only stub and validate it with dxc "
                        "(or the structural validator when dxc is absent); "
                        "records pass/fail separately")
    p.add_argument("--dxc", default=None,
                   help="path to dxc for --validate-permissive; default $DXC, PATH, SDK")
    args = p.parse_args()
    args.dxc_resolved = None
    dxc_path = None
    if args.validate_permissive:
        dxc = tr.find_dxc(args.dxc)
        args.dxc_resolved = str(dxc) if dxc else "structural"
        dxc_path = str(dxc) if dxc else None
    args.families = [part.strip()
                     for raw in (args.only_family or []) for part in raw.split(",")
                     if part.strip()]
    args.blockers = [part.strip() for part in args.only_blockers.split(",")
                     if part.strip()]
    jobs = args.jobs if args.jobs > 0 else (os.cpu_count() or 1)
    args.out_dir.mkdir(parents=True, exist_ok=True)
    rows = read_rows(args.programs, args.limit)

    checkpoint_dir = args.checkpoint_dir or args.out_dir / "full"
    prior = None
    prior_path = None
    if args.families or args.blockers:
        prior_path = args.prior_census
        if prior_path is None:
            for candidate in (args.out_dir / "census-strict.json",
                              checkpoint_dir / "checkpoints.jsonl"):
                if candidate.exists():
                    prior_path = candidate
                    break
        if prior_path is None:
            print("warning: --only-family/--only-blockers given without a prior "
                  "census; analysing every program", file=sys.stderr, flush=True)
        else:
            prior = load_prior_records(prior_path)
            print(f"prior census: {prior_path} ({len(prior)} programs)",
                  file=sys.stderr, flush=True)
    selected = select_programs(rows, prior, args.families, args.blockers)
    selection = {"families": args.families, "blockers": args.blockers,
                 "prior": str(prior_path) if prior_path else None,
                 "selected": len(selected), "available": len(rows)}
    if args.families or args.blockers:
        print(f"selected {len(selected)}/{len(rows)} programs", file=sys.stderr, flush=True)

    checkpoint = Checkpoint(checkpoint_dir, census_identity(args), rows,
                            reuse=args.reuse)
    reused = sum(sha in checkpoint.completed for sha in selected)
    print(f"resuming {reused}/{len(selected)} selected programs "
          f"({len(checkpoint.completed)}/{len(rows)} stored)",
          file=sys.stderr, flush=True)
    pending = [sha for sha in selected if sha not in checkpoint.completed]
    listings = {}
    remaining = set(pending)
    if remaining:
        with args.llvm_jsonl.open(encoding="utf-8") as lf:
            for line in lf:
                if not remaining:
                    break
                llvm = json.loads(line)
                sha = llvm["sha"]
                if sha in remaining:
                    listings[sha] = llvm
                    remaining.discard(sha)
    tasks = [(sha, rows[sha], listings[sha]) for sha in pending if sha in listings]
    missing = [sha for sha in pending if sha not in listings]

    started = time.perf_counter()
    handled = 0
    try:
        def handle(pair):
            nonlocal handled
            checkpoint.append(pair)
            handled += 1
            if handled % 100 == 0 or handled == len(tasks):
                print(f"{handled}/{len(tasks)}", file=sys.stderr, flush=True)

        options = {"validate_permissive": args.validate_permissive,
                   "dxc": dxc_path, "out_dir": str(args.out_dir)}
        _run_tasks(tasks, jobs, (str(args.archive), options), handle)
        for sha in missing:
            row = rows[sha]
            rec = {"offset": row["payload_offset"], "name": row["name"], "sha256": sha,
                   "blockers": {}, "incomplete_reasons": ["LLVM corpus listing missing"],
                   "admission": None, "permissive": False, "gate": "none"}
            checkpoint.append({"sha256": sha, "strict": rec, "experimental": dict(rec)})
        results = {mode: [checkpoint.completed[sha][mode] for sha in selected]
                   for mode in ("strict", "experimental")}
    finally:
        checkpoint.close()
    elapsed = time.perf_counter() - started
    print(f"analysed {len(tasks)} programs with {jobs} job(s) in {elapsed:.1f}s "
          f"({len(selected) - len(tasks)} reused)", file=sys.stderr, flush=True)

    docs = {}
    for mode, records in results.items():
        doc = report(records, mode, selection)
        docs[mode] = doc
        path = args.out_dir / f"census-{mode}.json"
        tmp = path.with_name(path.name + ".tmp")
        tmp.write_text(json.dumps(doc, indent=1) + "\n", encoding="utf-8")
        tmp.replace(path)
        print(f"{mode}: {doc['programs']} programs; strict {doc['strict_admissions']}; "
              f"experimental {doc['experimental_admissions']}; "
              f"permissive-only {doc['permissive_admissions']} "
              f"(decodable {doc['permissive_total_decodable']}, "
              f"validated {doc['permissive_validated']}, "
              f"validation-failed {doc['permissive_validation_failed']}); "
              f"incomplete {doc['analysis_incomplete']} -> {path}")
    if args.compare_baseline:
        baseline = json.loads(args.compare_baseline.read_text(encoding="utf-8"))
        current = docs["strict"]
        cmp = census_diff.compare_docs(baseline, current)
        out = args.compare_report or args.out_dir / "compare-baseline.json"
        tmp = out.with_name(out.name + ".tmp")
        tmp.write_text(json.dumps(cmp, indent=1) + "\n", encoding="utf-8")
        tmp.replace(out)
        for line in census_diff.format_compare(
                cmp, baseline_path=str(args.compare_baseline),
                current_path=str(args.out_dir / "census-strict.json")):
            print(line)
        print(f"delta report -> {out}")
        if cmp["tiers"]["strict"]["delta"] < 0:
            raise SystemExit(2)


if __name__ == "__main__":
    main()
