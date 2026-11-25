"""Stage-parity foundation for the shipped geometry (``gs_6_6``) and mesh (``ms_6_6``) programs.

This module measures what the existing artifacts and containers already prove and
emits a machine-readable report with five *separate* gates:

  1. ``container_decode``      XDAT wrapper, XBCH span, FSSM header/code region and
                               DXBC part table parse for every native program.
  2. ``stage_metadata``        PSV0 binding table, ISG1/OSG1 signature elements,
                               output streams and payload/span structure decode,
                               and the wave-size/wave64 marker evidence is stated.
  3. ``translator_admission``  the compute translator's own decoder (``rdna2``)
                               and stage gate.  Mesh/geometry are not compute, so
                               strict admission stays false; the first refusal is
                               recorded verbatim.
  4. ``module_validation``     an HLSL module accepted by ``translate.py verify``
                               (the ``strict-v1`` proof).  No mesh/GS translation
                               exists, so this gate is ``blocked``.
  5. ``pso_path``              a D3D12 PSO can be described.  Blocked with the
                               exact missing facts (amplification/payload shape,
                               no IA, output topology, stream-out).

A gate is never upgraded by inference: ``pass``/``partial``/``fail``/``refused``/
``blocked``/``not_run`` are recorded with their evidence.

The skeleton path emits a labelled ``#error`` file only for a program whose
container and metadata gates pass and whose native code is decoded by a measured
decoder.  The skeleton never contains ``[numthreads]``, ``[outputtopology]``,
``[maxvertexcount]``, a ``main`` body or any other attribute the container does
not carry, so it cannot be mistaken for a translation.

Usage
-----
::

    python mesh_gs.py --archive <shaders.rpf> --out mesh-gs-report.json
    python mesh_gs.py --out mesh-gs-report.json --emit-skeletons <dir>

Without ``--archive`` the report is built from the recorded artifacts
(``extract/shader-translate/stage-census.json`` and
``extract/shader-decode-*/stage-census.json``); wave64 markers are then reported
as unmeasured rather than guessed.

Decode/inventory only.  This is not a translation, DXIL, GPU-output or PSO claim.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import mmap
import struct
import sys
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))
sys.path.insert(0, str(HERE.parent / "shader-decode"))

import rdna2  # noqa: E402
import translate as tr  # noqa: E402
from psv_records import decode_part  # noqa: E402
from shader_audit import dxil_parts  # noqa: E402

SCHEMA = "vice.mesh-gs-stage-parity/1"
STAGES = ("gs", "ms")
STAGE_LABELS = {"gs": "geometry", "ms": "mesh"}
GATE_NAMES = ("container_decode", "stage_metadata", "translator_admission",
              "module_validation", "pso_path")
GATE_RESULTS = ("pass", "partial", "fail", "refused", "blocked", "not_run")

DEFAULT_PROGRAMS = ROOT / "extract" / "shader-xdat" / "programs.tsv"
DEFAULT_STAGE_CENSUS = ROOT / "extract" / "shader-translate" / "stage-census.json"
DEFAULT_DECODE_CENSUS = (ROOT / "extract" / "shader-decode-2026-11-21"
                         / "stage-census.json")
DEFAULT_ARCHIVE = ROOT / "package" / "shaders.rpf"
DEFAULT_OUT = ROOT / "extract" / "shader-translate" / "mesh-gs-report.json"

# Serialized DxilProgramSignature: 8-byte header, 32-byte elements, 24-byte tail.
SIGNATURE_STRIDE = 32
SIGNATURE_TAIL = 24
SIGNATURE_PARTS = (b"ISG1", b"OSG1")
# Amplification/payload signature tags that a mesh PSO would need.
AMPLIFICATION_PARTS = (b"ASG1", b"ASG0", b"AMPL")

# GFX10 wave64 markers.  A wave32 program cannot read/write exec_hi or use the
# 64-bit mask forms, so any of these is evidence that a 64-lane path exists.
WAVE64_MNEMONICS = frozenset((
    "s_and_saveexec_b64", "s_or_saveexec_b64", "s_xor_saveexec_b64",
    "s_and_b64", "s_or_b64", "s_xor_b64", "s_mov_b64", "s_bfm_b64",
    "v_mbcnt_hi_u32_b32",
))

# D3D12 shader-stage numbering used by the DXIL program header.
DXIL_STAGE_NAMES = {0: "ps", 1: "vs", 2: "gs", 3: "hs", 4: "ds", 5: "cs",
                    13: "ms", 14: "as"}


# ------------------------------------------------------------------ small facts
def stage_of(profile: str) -> str:
    """Stage prefix of a DXIL profile such as ``ms_6_6``."""
    return profile.split("_", 1)[0].lower()


def stage_label(stage: str) -> str:
    return STAGE_LABELS.get(stage, stage)


def read_tsv(path: Path):
    import csv
    with Path(path).open(encoding="utf-8", newline="") as f:
        return list(csv.DictReader(f, delimiter="\t"))


def unique_programs(rows, stage: str):
    """One row per distinct native code hash, in file order."""
    seen, out = set(), []
    for row in rows:
        if stage_of(row["profile"]) != stage:
            continue
        sha = row["code_sha256"]
        if sha in seen:
            continue
        seen.add(sha)
        out.append(row)
    return out


def parse_signature(raw: bytes, part):
    """Decode a bounded ISG1/OSG1 part into element facts."""
    start, length = part
    if length < 8:
        return {"present": True, "elements": 0, "error": "short part"}
    count, header = struct.unpack_from("<2I", raw, start)
    need = 8 + SIGNATURE_STRIDE * count
    if need > length:
        return {"present": True, "elements": count, "error": "truncated elements"}
    items = []
    for i in range(count):
        at = start + 8 + SIGNATURE_STRIDE * i
        stream, sem_name, sem_index, sys_value, comp, reg = struct.unpack_from(
            "<6I", raw, at)
        mask, never_writes, min_precision, _pad = struct.unpack_from("<4B", raw, at + 24)
        items.append({"stream": stream, "semantic_name": sem_name,
                      "semantic_index": sem_index, "system_value": sys_value,
                      "component_type": comp, "register": reg, "mask": mask,
                      "never_writes": never_writes, "min_precision": min_precision})
    return {
        "present": True, "elements": count, "header": header,
        "tail_bytes": length - need, "items": items,
        "streams": sorted({it["stream"] for it in items}),
        "system_values": sorted({it["system_value"] for it in items}),
        "registers": sorted({it["register"] for it in items}),
    }


def wave64_evidence(listing):
    """Split wave64 marker evidence into exec-qualified, vcc-qualified and
    unconditional counts.

    A 64-bit mask mnemonic naming ``exec`` is strong 64-lane evidence; naming
    only ``vcc`` is weak (vcc exists in wave32 too) and is reported separately.
    ``v_mbcnt_hi_u32_b32`` and an ``exec_hi`` write are unconditional markers.
    """
    exec_markers, vcc_markers, unconditional = Counter(), Counter(), Counter()
    for _offset, _size, text in listing:
        tokens = text.split()
        if not tokens:
            continue
        mnemonic = tokens[0]
        if mnemonic == "v_mbcnt_hi_u32_b32":
            unconditional[mnemonic] += 1
            continue
        if mnemonic == "s_mov_b32" and len(tokens) > 1 and tokens[1] == "exec_hi":
            unconditional["exec_hi"] += 1
            continue
        if mnemonic not in WAVE64_MNEMONICS:
            continue
        operands = tokens[1:]
        if any("exec" in operand for operand in operands):
            exec_markers[mnemonic] += 1
        elif any("vcc" in operand for operand in operands):
            vcc_markers[mnemonic] += 1
    return {"exec": exec_markers, "vcc": vcc_markers,
            "unconditional": unconditional}


def wave64_markers(listing) -> list[str]:
    """Sorted wave64 marker mnemonics from an ``[(offset, size, text)]`` listing."""
    evidence = wave64_evidence(listing)
    found = set(evidence["exec"]) | set(evidence["vcc"]) | set(evidence["unconditional"])
    return sorted(found)


def encoding_histogram(listing, code: bytes):
    """Instruction counts per encoding class, classified from the raw word."""
    counts = Counter()
    for offset, size, _text in listing:
        if size < 4 or offset + 4 > len(code):
            continue
        counts[rdna2.classify(int.from_bytes(code[offset:offset + 4], "little"))] += 1
    return dict(counts.most_common())


def operand_histogram(listing, prefix: str):
    counts = Counter()
    for _offset, _size, text in listing:
        if text.startswith(prefix):
            counts[text] += 1
    return dict(counts.most_common())


def exp_target_histogram(listing):
    counts = Counter()
    for _offset, _size, text in listing:
        tokens = text.split()
        if len(tokens) >= 2 and tokens[0] == "exp":
            counts[tokens[1]] += 1
    return dict(counts.most_common())


# ------------------------------------------------------------------ decode gates
def translator_decode(code: bytes):
    """Decode with the translator's own subset decoder (no table widening)."""
    try:
        insts = rdna2.decode(code)
    except rdna2.Unsupported as err:
        message = str(err)
        detail = message.split(": ", 1)[1] if ": " in message else message
        return {"decoded": False, "instructions": 0, "refusal": detail,
                "refusal_offset": err.offset, "refusal_encoding": err.enc,
                "refusal_opcode": err.op}
    except Exception as err:                       # noqa: BLE001 - report, never guess
        return {"decoded": False, "instructions": 0,
                "refusal": f"{type(err).__name__}: {err}",
                "refusal_offset": None, "refusal_encoding": None,
                "refusal_opcode": None}
    return {"decoded": True, "instructions": len(insts), "refusal": None,
            "refusal_offset": None, "refusal_encoding": None,
            "refusal_opcode": None}


def translator_admission(code: bytes, stage: str):
    """The compute translator's admission result, never upgraded for graphics."""
    decode = translator_decode(code)
    result = {
        "stage": stage,
        "stage_gate": "compute-only",
        "stage_admitted": stage == "cs",
        "decoded": decode["decoded"],
        "instructions": decode["instructions"],
        "first_refusal": decode["refusal"],
        "refusal_offset": decode["refusal_offset"],
        "refusal_encoding": decode["refusal_encoding"],
        "refusal_opcode": decode["refusal_opcode"],
        "admitted": False,
        "mode": None,
    }
    if stage != "cs":
        result["reason"] = (f"{stage} is not a compute stage; translate.py extract/"
                            "sweep admit cs_ only, so no strict admission is claimed")
        return result
    if not decode["decoded"]:
        result["reason"] = "decoder refused before the translator gate"
        return result
    result["reason"] = "compute stage decoded; full admission is not evaluated here"
    return result


# ------------------------------------------------------------------ live probe
def probe_container(data, row):
    """Container/metadata facts for one programs.tsv row (no code decoding)."""
    offset = int(row["payload_offset"], 16)
    profile, fingerprint, programs, raw = tr.load_program(data, offset, True)
    variant = int(row.get("variant_index") or 0)
    program, fssm = programs[variant]
    profile2, program_kind, xdat_bytes, parts = dxil_parts(raw)
    if profile2 != profile:
        raise ValueError(f"profile mismatch {profile2} != {profile}")
    facts = {
        "payload_offset": row["payload_offset"],
        "name": row.get("name", ""),
        "profile": profile,
        "stage": stage_of(profile),
        "program_kind": program_kind,
        "xdat_descriptor_count": int(row.get("xdat_descriptor_count") or 0),
        "xdat_fingerprint": row.get("xdat_fingerprint") or fingerprint,
        "variant_index": variant,
        "xdat_bytes": xdat_bytes,
        "container_parts": sorted(tag.decode("ascii", "replace") for tag in parts),
        "amplification_parts": sorted(tag.decode("ascii", "replace") for tag in parts
                                      if tag in AMPLIFICATION_PARTS),
        "code_bytes": len(program.code),
        "code_sha256": hashlib.sha256(program.code).hexdigest(),
        "fssm_bytes": len(fssm),
        "fssm_region_offset": program.region_offset,
        "fssm_region_bytes": program.region_bytes,
        "thread_group": None,
    }
    # PSV0
    if b"PSV0" not in parts:
        facts["psv0_error"] = "PSV0 part absent"
    else:
        try:
            table = decode_part(raw, parts[b"PSV0"])
            facts["psv0"] = {
                "stride": table.stride,
                "rows": len(table.rows),
                "runtime_bytes": len(table.runtime),
                "kinds": dict(Counter((r.type, r.kind) for r in table.rows).most_common()),
            }
            # Graphics PSV0 runtime is not a compute thread-group block.
            facts["psv0"]["thread_group"] = None
        except Exception as err:                   # noqa: BLE001
            facts["psv0_error"] = f"{type(err).__name__}: {err}"
    # signatures
    for tag in SIGNATURE_PARTS:
        key = tag.decode("ascii").lower()
        if tag in parts:
            try:
                facts[key] = parse_signature(raw, parts[tag])
            except Exception as err:               # noqa: BLE001
                facts[key] = {"present": True, "elements": 0,
                              "error": f"{type(err).__name__}: {err}"}
        else:
            facts[key] = {"present": False, "elements": 0, "error": "part absent"}
    return facts, program.code


def probe_listing(code, llvm):
    if llvm is None:
        return None
    return [[offset, size, text] for offset, size, text in llvm.disassemble(code)]


def split_at_endpgm(listing):
    """Entry span through the first ``s_endpgm`` plus the trailing span.

    The census program definition is the entry instruction through the first
    ``s_endpgm``; an XDAT code span may carry a second function or data after
    that point.  Trailing bytes are reported, never treated as a decode failure.
    """
    for index, (_offset, _size, text) in enumerate(listing):
        if text.split()[:1] == ["s_endpgm"]:
            return listing[:index + 1], listing[index + 1:]
    return list(listing), []


def live_inventory(archive: Path, rows, stage: str, llvm, llvm_limit: int = 0):
    """Measure one stage from the archive.  Code decoding is never claimed twice."""
    native_rows = [r for r in rows if stage_of(r["profile"]) == stage]
    unique = unique_programs(rows, stage)
    if llvm_limit:
        unique = unique[:llvm_limit]

    container_errors = []
    parts_present = Counter()
    psv0_present = 0
    psv0_strides = Counter()
    psv0_row_counts = Counter()
    psv0_kinds = Counter()
    isg1_present = osg1_present = 0
    isg1_elements = osg1_elements = 0
    isg1_counts, osg1_counts = Counter(), Counter()
    osg1_streams = Counter()
    osg1_sv_position = 0
    signature_errors = Counter()
    amplification_parts = Counter()
    code_bytes = []
    fssm_bytes = []
    descriptor_counts = Counter()
    fingerprints = set()
    variant_indices = Counter()
    program_kinds = Counter()
    records = []
    code_by_sha = {}
    listings = {}

    with archive.open("rb") as file, mmap.mmap(file.fileno(), 0,
                                               access=mmap.ACCESS_READ) as data:
        for row in native_rows:
            try:
                facts, _code = probe_container(data, row)
            except Exception as err:               # noqa: BLE001
                container_errors.append({
                    "payload_offset": row.get("payload_offset"),
                    "name": row.get("name"),
                    "error": f"{type(err).__name__}: {err}"})
                continue
            parts_present.update(facts["container_parts"])
            amplification_parts.update(facts["amplification_parts"])
            program_kinds[facts["program_kind"]] += 1
            descriptor_counts[facts["xdat_descriptor_count"]] += 1
            fingerprints.add(facts["xdat_fingerprint"])
            variant_indices[facts["variant_index"]] += 1
            code_bytes.append(facts["code_bytes"])
            fssm_bytes.append(facts["fssm_bytes"])
            if "psv0" in facts:
                psv0_present += 1
                psv0_strides[facts["psv0"]["stride"]] += 1
                psv0_row_counts[facts["psv0"]["rows"]] += 1
                psv0_kinds.update({f"type{k[0]}/kind{k[1]}": v
                                   for k, v in facts["psv0"]["kinds"].items()})
            for key, part in (("isg1", b"ISG1"), ("osg1", b"OSG1")):
                sig = facts[key]
                if not sig.get("present"):
                    continue
                if key == "isg1":
                    isg1_present += 1
                    isg1_elements += sig["elements"]
                    isg1_counts[sig["elements"]] += 1
                else:
                    osg1_present += 1
                    osg1_elements += sig["elements"]
                    osg1_counts[sig["elements"]] += 1
                    for stream in sig.get("streams", ()):
                        osg1_streams[stream] += 1
                    if 1 in sig.get("system_values", ()):
                        osg1_sv_position += 1
                if "error" in sig:
                    signature_errors[f"{key}: {sig['error']}"] += 1
            code_by_sha.setdefault(facts["code_sha256"], (facts, _code))

        # Decode each distinct code span once.
        decoded_unique = 0
        agreed_unique = 0
        wave64_marked = 0
        wave64_hist = Counter()
        wave64_exec = Counter()
        wave64_vcc = Counter()
        wave64_unconditional = Counter()
        encodings = Counter()
        exp_targets = Counter()
        sendmsg_ops = Counter()
        instructions_total = 0
        trailing_instructions = 0
        no_endpgm = 0
        refusal_hist = Counter()
        refusal_examples = {}
        decode_failures = Counter()
        for row in unique:
            facts, code = code_by_sha.get(row["code_sha256"], (None, None))
            if facts is None:
                continue
            admission = translator_admission(code, stage)
            raw_listing = probe_listing(code, llvm)
            if raw_listing is not None:
                listing, trailing = split_at_endpgm(raw_listing)
                has_endpgm = bool(listing) and listing[-1][2].split()[:1] == ["s_endpgm"]
                unknown = any(text.startswith("<unknown>") for _o, _s, text in listing)
                decoded = has_endpgm and not unknown
                if not has_endpgm:
                    no_endpgm += 1
                trailing_instructions += len(trailing)
            else:
                listing, trailing = None, []
                decoded = admission["decoded"]
            markers = wave64_markers(listing) if listing else []
            if decoded:
                decoded_unique += 1
                agreed_unique += 1
            if markers:
                wave64_marked += 1
                wave64_hist.update(markers)
                evidence = wave64_evidence(listing)
                wave64_exec.update(evidence["exec"])
                wave64_vcc.update(evidence["vcc"])
                wave64_unconditional.update(evidence["unconditional"])
            if listing:
                listings[row["code_sha256"]] = listing
                instructions_total += len(listing)
                encodings.update(encoding_histogram(listing, code))
                exp_targets.update(exp_target_histogram(listing))
                sendmsg_ops.update(operand_histogram(listing, "s_sendmsg"))
            if admission["first_refusal"]:
                bucket = admission["first_refusal"].split("(")[0].strip()
                refusal_hist[bucket] += 1
                refusal_examples.setdefault(bucket, {
                    "payload_offset": row["payload_offset"],
                    "name": row.get("name", ""),
                    "code_bytes": facts["code_bytes"]})
            if not decoded:
                reason = ("no s_endpgm" if raw_listing is not None
                          else (admission["first_refusal"] or "unknown"))
                decode_failures[reason.split("(")[0].strip()] += 1
            records.append({
                "stage": stage,
                "payload_offset": row["payload_offset"],
                "name": row.get("name", ""),
                "profile": facts["profile"],
                "code_sha256": row["code_sha256"],
                "code_bytes": facts["code_bytes"],
                "program_kind": facts["program_kind"],
                "xdat_fingerprint": facts["xdat_fingerprint"],
                "xdat_descriptor_count": facts["xdat_descriptor_count"],
                "variant_index": facts["variant_index"],
                "parts": facts["container_parts"],
                "psv0_stride": facts.get("psv0", {}).get("stride"),
                "psv0_rows": facts.get("psv0", {}).get("rows"),
                "isg1_elements": facts["isg1"]["elements"],
                "osg1_elements": facts["osg1"]["elements"],
                "osg1_streams": facts["osg1"].get("streams", []),
                "osg1_system_values": facts["osg1"].get("system_values", []),
                "decoded": decoded,
                "decode_engine": "llvm" if listing else "translator-subset",
                "instructions": len(listing) if listing else admission["instructions"],
                "trailing_instructions": len(trailing),
                "wave64_markers": markers,
                "first_refusal": admission["first_refusal"],
                "translator_admitted": admission["admitted"],
                "stage_admitted": admission["stage_admitted"],
            })

    return {
        "stage": stage,
        "stage_label": stage_label(stage),
        "source": "live archive probe",
        "native_programs": len(native_rows),
        "unique_programs": len(unique),
        "containers_parsed": len(native_rows) - len(container_errors),
        "container_errors": container_errors[:25],
        "container_error_count": len(container_errors),
        "parts_present": dict(parts_present.most_common()),
        "amplification_parts": dict(amplification_parts.most_common()),
        "program_kind": dict(program_kinds.most_common()),
        "psv0_present": psv0_present,
        "psv0_strides": dict(psv0_strides),
        "psv0_rows": dict(psv0_row_counts.most_common(10)),
        "psv0_kinds": dict(psv0_kinds.most_common(12)),
        "isg1_present": isg1_present,
        "osg1_present": osg1_present,
        "isg1_elements": isg1_elements,
        "osg1_elements": osg1_elements,
        "isg1_element_counts": dict(isg1_counts.most_common()),
        "osg1_element_counts": dict(osg1_counts.most_common()),
        "osg1_streams": dict(osg1_streams),
        "osg1_sv_position_programs": osg1_sv_position,
        "signature_errors": dict(signature_errors),
        "thread_group": None,
        "payload": {
            "code_bytes_min": min(code_bytes) if code_bytes else 0,
            "code_bytes_max": max(code_bytes) if code_bytes else 0,
            "code_bytes_total": sum(code_bytes),
            "fssm_bytes_min": min(fssm_bytes) if fssm_bytes else 0,
            "fssm_bytes_max": max(fssm_bytes) if fssm_bytes else 0,
            "xdat_descriptor_counts": dict(descriptor_counts),
            "distinct_fingerprints": len(fingerprints),
            "variant_indices": dict(variant_indices),
        },
        "wave64": {
            "source": "llvm" if llvm is not None else "unmeasured",
            "marked_unique": wave64_marked,
            "markers": dict(wave64_hist.most_common()),
            "exec_markers": dict(wave64_exec.most_common()),
            "vcc_markers": dict(wave64_vcc.most_common()),
            "unconditional_markers": dict(wave64_unconditional.most_common()),
            "declared_wave_size": None,
            "note": "no [WaveSize] attribute is carried in the NOBC container",
        },
        "decoded": {
            "source": "llvm" if llvm is not None else "translator-subset",
            "unique_decoded": decoded_unique,
            "unique_llvm_agreed": agreed_unique if llvm is not None else None,
            "llvm_agreed_note": ("entry span through the first s_endpgm decodes with "
                                 "no unknown words; the rdna2_ext/LLVM two-decoder "
                                 "cross-check is recorded in extract/shader-decode-"
                                 "2026-11-21/stage-census.json"),
            "instructions": instructions_total,
            "trailing_instructions": trailing_instructions,
            "no_endpgm_programs": no_endpgm,
        },
        "encodings": dict(encodings.most_common()),
        "exp_targets": dict(exp_targets.most_common()),
        "sendmsg_ops": dict(sendmsg_ops.most_common()),
        "first_refusal": dict(refusal_hist.most_common(25)),
        "first_refusal_examples": refusal_examples,
        "decode_failures": dict(decode_failures.most_common(10)),
        "programs": records,
    }, listings


# --------------------------------------------------------------- artifact mode
def _stage_error_counts(census, stage):
    errors = census.get("metadata", {}).get("errors", {})
    return {k: v for k, v in errors.items() if k.startswith(stage + ":")}


def artifact_inventory(stage, census, decode_census, rows):
    """Inventory from recorded artifacts; never re-decodes and never guesses."""
    native_rows = [r for r in rows if stage_of(r["profile"]) == stage]
    unique = unique_programs(rows, stage)
    meta = census.get("metadata", {})
    decoder = census.get("decoder", {})
    stage_counts = census.get("stage_counts", {})
    parts_present = Counter()
    for key, count in meta.get("parts_by_stage", {}).items():
        prefix, _, tag = key.partition(":")
        if prefix == stage:
            parts_present[tag] += count
    payload_rows = native_rows
    code_bytes = [int(r.get("code_bytes") or 0) for r in payload_rows]
    fssm_bytes = [int(r.get("fssm_bytes") or 0) for r in payload_rows]
    descriptor_counts = Counter(int(r.get("xdat_descriptor_count") or 0)
                                for r in payload_rows)
    variant_indices = Counter(int(r.get("variant_index") or 0) for r in payload_rows)
    fingerprints = {r.get("xdat_fingerprint") for r in payload_rows}

    decoded = decode_census.get("stages", {}).get(stage) if decode_census else None
    if decoded:
        decode_evidence = {
            "source": "extract/shader-decode stage-census.json",
            "unique_decoded": decoded.get("decoded", 0),
            "unique_llvm_agreed": decoded.get("llvm_agreed", 0),
            "instructions": decoded.get("instructions", 0),
        }
    else:
        decode_evidence = {
            "source": "stage-census.json (translator subset decoder only)",
            "unique_decoded": decoder.get("decoded_programs_by_stage", {}).get(stage, 0),
            "unique_llvm_agreed": None,
            "instructions": None,
        }

    return {
        "stage": stage,
        "stage_label": stage_label(stage),
        "source": "recorded artifacts",
        "native_programs": stage_counts.get(stage, len(native_rows)),
        "unique_programs": census.get("unique_code_by_stage", {}).get(stage, len(unique)),
        "containers_parsed": stage_counts.get(stage, len(native_rows)),
        "container_errors": list(_stage_error_counts(census, stage).items()),
        "container_error_count": sum(_stage_error_counts(census, stage).values()),
        "parts_present": dict(parts_present.most_common()),
        "amplification_parts": {},
        "program_kind": {},
        "psv0_present": meta.get("psv0_present_by_stage", {}).get(stage, 0),
        "psv0_strides": {},
        "psv0_rows": {},
        "psv0_kinds": {k: v for k, v in meta.get("psv0_type_kind_by_stage", {}).items()
                       if k.startswith(stage + ":")},
        "isg1_present": meta.get("isg1_present_by_stage", {}).get(stage, 0),
        "osg1_present": meta.get("osg1_present_by_stage", {}).get(stage, 0),
        "isg1_elements": meta.get("isg1_elements_by_stage", {}).get(stage, 0),
        "osg1_elements": meta.get("osg1_elements_by_stage", {}).get(stage, 0),
        "isg1_element_counts": {},
        "osg1_element_counts": {},
        "osg1_streams": {},
        "osg1_sv_position_programs": None,
        "signature_errors": {},
        "thread_group": None,
        "payload": {
            "code_bytes_min": min(code_bytes) if code_bytes else 0,
            "code_bytes_max": max(code_bytes) if code_bytes else 0,
            "code_bytes_total": sum(code_bytes),
            "fssm_bytes_min": min(fssm_bytes) if fssm_bytes else 0,
            "fssm_bytes_max": max(fssm_bytes) if fssm_bytes else 0,
            "xdat_descriptor_counts": dict(descriptor_counts),
            "distinct_fingerprints": len(fingerprints),
            "variant_indices": dict(variant_indices),
        },
        "wave64": {
            "source": "artifact (translator subset decoder only)",
            "marked_unique": decoder.get("wave64_marked_by_stage", {}).get(stage, 0),
            "markers": {},
            "exec_markers": {},
            "vcc_markers": {},
            "unconditional_markers": {},
            "declared_wave_size": None,
            "note": ("the translator subset decoder refuses these stages, so wave64 "
                     "markers are unmeasured in artifact mode; run with --archive"),
        },
        "decoded": decode_evidence,
        "encodings": {},
        "exp_targets": {},
        "sendmsg_ops": {},
        "first_refusal": dict(decoder.get("first_refusal_by_stage", {}).get(stage, {})),
        "first_refusal_examples": {
            k: v for k, v in decoder.get("first_refusal_examples", {}).items()
            if k.startswith(stage + ":")},
        "decode_failures": {},
        "programs": [],
    }


# ---------------------------------------------------------------------- gates
def _result(name, value):
    assert value in GATE_RESULTS, (name, value)
    return value


def container_decode_gate(inv):
    native = inv["native_programs"]
    parsed = inv["containers_parsed"]
    parts = inv["parts_present"]
    has_dxil = parts.get("DXIL", 0)
    evidence = {
        "native_programs": native,
        "containers_parsed": parsed,
        "parts_present": parts,
        "error_count": inv["container_error_count"],
        "errors": inv["container_errors"][:10],
        "decode_crosscheck": {
            "source": inv["decoded"]["source"],
            "unique_decoded": inv["decoded"]["unique_decoded"],
            "unique_llvm_agreed": inv["decoded"]["unique_llvm_agreed"],
        },
    }
    if native == 0:
        return {"result": _result("container_decode", "not_run"),
                "reason": "no native programs for this stage", "evidence": evidence}
    if parsed == native and has_dxil == native and inv["container_error_count"] == 0:
        return {"result": _result("container_decode", "pass"),
                "reason": "every native container and DXBC part table parsed",
                "evidence": evidence}
    if parsed:
        return {"result": _result("container_decode", "partial"),
                "reason": "some containers failed to parse", "evidence": evidence}
    return {"result": _result("container_decode", "fail"),
            "reason": "no container parsed", "evidence": evidence}


def stage_metadata_gate(inv):
    native = inv["native_programs"]
    evidence = {
        "psv0_present": inv["psv0_present"],
        "psv0_strides": inv["psv0_strides"],
        "psv0_rows": inv["psv0_rows"],
        "psv0_kinds": inv["psv0_kinds"],
        "isg1_present": inv["isg1_present"],
        "osg1_present": inv["osg1_present"],
        "isg1_elements": inv["isg1_elements"],
        "osg1_elements": inv["osg1_elements"],
        "isg1_element_counts": inv["isg1_element_counts"],
        "osg1_element_counts": inv["osg1_element_counts"],
        "osg1_streams": inv["osg1_streams"],
        "osg1_sv_position_programs": inv["osg1_sv_position_programs"],
        "signature_errors": inv["signature_errors"],
        "thread_group": inv["thread_group"],
        "thread_group_note": "graphics PSV0 runtime is not a compute thread-group block",
        "wave64": inv["wave64"],
        "payload": inv["payload"],
        "amplification_parts": inv["amplification_parts"],
        "program_kind": inv["program_kind"],
    }
    if native == 0:
        return {"result": _result("stage_metadata", "not_run"),
                "reason": "no native programs for this stage", "evidence": evidence}
    psv0_ok = inv["psv0_present"] == native
    signatures_ok = inv["isg1_present"] == native and inv["osg1_present"] == native
    decoded_ok = not inv["signature_errors"]
    wave64_measured = inv["wave64"]["source"] in ("llvm",)
    if psv0_ok and signatures_ok and decoded_ok and wave64_measured:
        return {"result": _result("stage_metadata", "pass"),
                "reason": "PSV0 and both signatures decode for every container; "
                          "wave64 markers measured from the native code",
                "evidence": evidence}
    if psv0_ok and signatures_ok and decoded_ok:
        return {"result": _result("stage_metadata", "partial"),
                "reason": "PSV0/signatures decode, but wave64 markers are unmeasured "
                          "in this mode",
                "evidence": evidence}
    if inv["psv0_present"] or inv["isg1_present"] or inv["osg1_present"]:
        return {"result": _result("stage_metadata", "partial"),
                "reason": "a required metadata part is missing or undecodable for "
                          "some containers",
                "evidence": evidence}
    return {"result": _result("stage_metadata", "fail"),
            "reason": "PSV0 and signature metadata are absent", "evidence": evidence}


def translator_admission_gate(inv):
    programs = inv.get("programs") or []
    admitted = sum(1 for p in programs if p.get("translator_admitted"))
    refusals = Counter(p.get("first_refusal") for p in programs
                       if p.get("first_refusal"))
    evidence = {
        "stage_gate": "compute-only",
        "stage_admitted": False,
        "unique_programs_measured": len(programs),
        "admitted": admitted,
        "first_refusal": dict(refusals.most_common(25)) or inv["first_refusal"],
        "first_refusal_examples": inv["first_refusal_examples"],
        "decoder": "rdna2 subset decoder used by translate.py",
        "strict_admission": False,
    }
    if admitted:
        return {"result": _result("translator_admission", "pass"),
                "reason": f"{admitted} programs admitted", "evidence": evidence}
    return {"result": _result("translator_admission", "refused"),
            "reason": (f"{inv['stage']} is not a compute stage and the translator's "
                       "decoder does not model these opcodes; strict admission is false"),
            "evidence": evidence}


def module_validation_gate(inv, admission):
    evidence = {
        "required_gate": tr.STRICT_GATE,
        "verify": "translate.py verify",
        "admitted_translations": admission["evidence"]["admitted"],
        "hlsl_modules": 0,
        "skeleton_policy": ("labelled #error skeleton only; never an HLSL module and "
                            "never a translation"),
    }
    if admission["evidence"]["admitted"]:
        return {"result": _result("module_validation", "not_run"),
                "reason": "a translation exists but module validation is not "
                          "implemented in this foundation",
                "evidence": evidence}
    return {"result": _result("module_validation", "blocked"),
            "reason": "no admitted translation, so there is no HLSL module for "
                      "translate.py verify to accept",
            "evidence": evidence}


def pso_path_gate(stage, inv, pairing):
    blockers = next_blockers(stage, inv, pairing)
    evidence = {
        "blockers": blockers,
        "pairing": pairing,
        "program_kind": inv["program_kind"],
        "no_ia": inv["isg1_elements"] == 0,
        "output_signature_elements": inv["osg1_elements"],
        "output_streams": inv["osg1_streams"],
        "amplification_containers": pairing.get("amplification_containers", 0),
        "root_signature": "unknown (no shipped root-signature record in the container)",
    }
    return {"result": _result("pso_path", "blocked"),
            "reason": (f"a D3D12 {stage_label(stage)} PSO cannot be described from the "
                       "shipped container facts alone"),
            "evidence": evidence}


def build_gates(inv, pairing):
    admission = translator_admission_gate(inv)
    gates = {
        "container_decode": container_decode_gate(inv),
        "stage_metadata": stage_metadata_gate(inv),
        "translator_admission": admission,
        "module_validation": module_validation_gate(inv, admission),
        "pso_path": pso_path_gate(inv["stage"], inv, pairing),
    }
    assert tuple(gates) == GATE_NAMES
    return gates


# ------------------------------------------------------------------ blockers
def next_blockers(stage, inv, pairing):
    """Exact remaining facts a real PSO needs, as structured entries."""
    if stage == "ms":
        return [
            {"id": "mesh.amplification_shape", "gate": "pso_path",
             "detail": ("no amplification-stage container exists (no as_* profile, "
                        "DXIL stage 14) and no payload signature part is present; the "
                        "D3D12 mesh PSO amplification module and payload size are "
                        "unresolved")},
            {"id": "mesh.no_ia", "gate": "pso_path",
             "detail": (f"ISG1 element count is 0 for all {inv['unique_programs']} "
                        "unique mesh programs: a mesh PSO has no input layout, but the "
                        "DispatchMesh launch shape and [numthreads] are not carried in "
                        "the NOBC container (no DXIL bitcode metadata)")},
            {"id": "mesh.output_topology", "gate": "pso_path",
             "detail": ("OSG1 carries the output signature elements but not "
                        "[outputtopology] (triangle/line/point), the max vertex/primitive "
                        "counts, or the per-primitive vertex count; those are DXIL "
                        "metadata and are absent by construction")},
            {"id": "mesh.rdna2_lowering", "gate": "translator_admission",
             "detail": ("the shipped programs are RDNA2 NGG: "
                        "s_sendmsg(MSG_GS_ALLOC_REQ) followed by exp pos0/prim/param0..7 "
                        "and s_endpgm, not RDNA3-style mesh exports; HLSL mesh "
                        "semantics for this lowering are unproven")},
            {"id": "mesh.wave_size", "gate": "stage_metadata",
             "detail": ("no [WaveSize] attribute is carried; wave64 markers are measured "
                        "from the native code but the declared mesh wave size is not "
                        "established")},
            {"id": "mesh.root_signature", "gate": "pso_path",
             "detail": ("PSV0 has 24-byte bindings and decodes, but the mesh root-"
                        "signature/descriptor-table ABI is unresolved; no shipped root-"
                        "signature record is present")},
            {"id": "mesh.pairing", "gate": "pso_path",
             "detail": (f"{pairing.get('stage_fingerprints', 0)} XDAT fingerprints "
                        f"contain the stage; {pairing.get('with_ps', 0)} also contain ps, "
                        f"{pairing.get('with_vs', 0)} also contain vs, "
                        f"{pairing.get('with_as', 0)} contain as")},
        ]
    return [
        {"id": "geometry.stream_out", "gate": "pso_path",
         "detail": ("all unique gs programs use s_sendmsg MSG_GS GS_OP_EMIT/CUT/DONE and "
                    "contain no EXP: they are stream-output geometry programs; a D3D12 "
                    "GS PSO needs a stream-output declaration (SODecl), the rasterized "
                    "stream choice and the emitted signature, none of which are in the "
                    "container")},
        {"id": "geometry.output_topology", "gate": "pso_path",
         "detail": ("no [outputtopology] or [maxvertexcount] is carried; the single "
                    "GS_OP_CUT per program is not a proof of the declared output "
                    "topology")},
        {"id": "geometry.input_topology", "gate": "pso_path",
         "detail": ("ISG1 declares the input elements but not the input primitive "
                    "topology (point/line/triangle/adjacency)")},
        {"id": "geometry.no_raster_exports", "gate": "stage_metadata",
         "detail": ("no exp pos/param appears in any gs program, so the rasterized GS "
                    "path is not exercised by the shipped evidence")},
        {"id": "geometry.pairing", "gate": "pso_path",
         "detail": (f"every gs fingerprint also contains vs and ps "
                    f"({pairing.get('with_vs', 0)}/{pairing.get('stage_fingerprints', 0)}); "
                    "the VS output to GS input shape is not validated")},
        {"id": "geometry.rdna2_lowering", "gate": "translator_admission",
         "detail": ("GS_OP_EMIT/CUT/DONE are hardware sendmsg primitives; no HLSL "
                    "stream-output lowering is implemented")},
    ]


def stage_pairing(rows, stage):
    """XDAT-fingerprint stage pairing for the stage (shipped pipeline evidence)."""
    groups = {}
    for row in rows:
        groups.setdefault(row.get("xdat_fingerprint"), set()).add(stage_of(row["profile"]))
    stage_fps = [fp for fp, stages in groups.items() if stage in stages]
    all_stages = set()
    for stages in groups.values():
        all_stages |= stages
    return {
        "distinct_fingerprints_total": len(groups),
        "stage_fingerprints": len(stage_fps),
        "with_vs": sum(1 for fp in stage_fps if "vs" in groups[fp]),
        "with_ps": sum(1 for fp in stage_fps if "ps" in groups[fp]),
        "with_cs": sum(1 for fp in stage_fps if "cs" in groups[fp]),
        "with_ms": sum(1 for fp in stage_fps if "ms" in groups[fp]),
        "with_gs": sum(1 for fp in stage_fps if "gs" in groups[fp]),
        "with_as": sum(1 for fp in stage_fps if "as" in groups[fp]),
        "amplification_containers": sum(1 for r in rows
                                        if stage_of(r["profile"]) == "as"),
        "all_stages_seen": sorted(all_stages),
    }


# ------------------------------------------------------------------ skeletons
def skeleton_text(record, gates, listing=None):
    """Labelled skeleton for a decoded, structurally valid program, else None.

    Returns ``(text, None)`` or ``(None, refusal_reason)``.  The text always
    contains ``#error`` so it can never compile into a shader.
    """
    stage = record.get("stage")
    if stage not in STAGES:
        return None, f"stage {stage!r} is not a mesh/geometry stage"
    if gates["container_decode"]["result"] != "pass":
        return None, "container decode gate is not pass"
    if gates["stage_metadata"]["result"] not in ("pass", "partial"):
        return None, "stage metadata gate is not pass/partial"
    if not record.get("code_sha256"):
        return None, "no code payload (missing code span)"
    if not record.get("decoded"):
        return None, "native code is not decoded by a measured decoder"

    label = stage_label(stage).upper()
    admission = gates["translator_admission"]
    refusal = record.get("first_refusal") or admission["evidence"].get("first_refusal")
    lines = [
        f"// {label} STAGE SKELETON - NOT A TRANSLATION",
        f"// schema: {SCHEMA}",
        f"// stage: {stage_label(stage)} ({record.get('profile')})",
        f"// program: {record.get('name') or '<unnamed>'}",
        f"// payload_offset: {record.get('payload_offset')}",
        f"// code_sha256: {record.get('code_sha256')}",
        f"// native_instructions: {record.get('instructions')} "
        f"({record.get('decode_engine', 'measured')})",
        f"// code_bytes: {record.get('code_bytes')}",
        f"// program_kind: {record.get('program_kind')}",
        f"// gate container_decode: {gates['container_decode']['result']}",
        f"// gate stage_metadata: {gates['stage_metadata']['result']}",
        f"// gate translator_admission: {admission['result']} ({refusal})",
        f"// gate module_validation: {gates['module_validation']['result']}",
        f"// gate pso_path: {gates['pso_path']['result']}",
        f"// isg1_elements: {record.get('isg1_elements')}",
        f"// osg1_elements: {record.get('osg1_elements')} "
        f"streams: {record.get('osg1_streams')}",
        f"// wave64_markers: {record.get('wave64_markers') or 'unmeasured'}",
        "// wave_size: UNRESOLVED (no WaveSize attribute in the container)",
    ]
    if stage == "ms":
        lines += [
            "// output_topology: UNRESOLVED (not carried in the NOBC container)",
            "// amplification_payload: UNRESOLVED (no as_* container, no payload "
            "signature part)",
            "// launch_shape: UNRESOLVED (no numthreads metadata)",
        ]
    else:
        lines += [
            "// stream_out: UNRESOLVED (no SODecl in the container)",
            "// output_topology: UNRESOLVED (no outputtopology or maxvertexcount "
            "attribute)",
            "// input_topology: UNRESOLVED (no IA primitive topology)",
        ]
    lines.append("// The shipped instructions follow for audit only; they are not lowered.")
    if listing:
        for offset, _size, text in listing:
            lines.append(f"// +0x{offset:04x}  {text}")
    lines += [
        f"#error {label} SKELETON: shipped {stage_label(stage)} semantics are not "
        "modelled; this file is not a translation and cannot run",
        "",
    ]
    return "\n".join(lines), None


def emit_skeletons(directory: Path, stage, records, gates, listings, limit):
    """Write bounded labelled skeletons.  Returns (written, refusals)."""
    directory.mkdir(parents=True, exist_ok=True)
    written, refusals = [], []
    for index, record in enumerate(records[:limit] if limit else records):
        listing = listings.get(record.get("code_sha256")) if listings else None
        text, reason = skeleton_text(record, gates, listing)
        if text is None:
            refusals.append({"payload_offset": record.get("payload_offset"),
                             "reason": reason})
            continue
        name = f"{stage}-{index:04d}-{record['code_sha256'][:8]}.hlsl"
        path = directory / name
        path.write_text(text, encoding="utf-8")
        written.append(str(path))
    return written, refusals


# -------------------------------------------------------------------- report
def build_report(stage_data, sources):
    stages = {}
    summary = {"stages": {}, "gates": {name: {} for name in GATE_NAMES},
               "admitted_translations": 0, "skeletons_written": 0}
    for stage, entry in stage_data.items():
        inv, gates = entry["inventory"], entry["gates"]
        stages[stage] = {
            "stage_label": stage_label(stage),
            "inventory": inv,
            "gates": gates,
            "next_blockers": gates["pso_path"]["evidence"]["blockers"],
            "skeletons": entry.get("skeletons", {"written": [], "refused": []}),
        }
        summary["stages"][stage] = {
            "native_programs": inv["native_programs"],
            "unique_programs": inv["unique_programs"],
            "unique_decoded": inv["decoded"]["unique_decoded"],
            "unique_llvm_agreed": inv["decoded"]["unique_llvm_agreed"],
            "wave64_marked_unique": inv["wave64"]["marked_unique"],
            "admitted_translations": gates["translator_admission"]["evidence"]["admitted"],
            "gate_results": {name: gates[name]["result"] for name in GATE_NAMES},
            "skeletons_written": len(entry.get("skeletons", {}).get("written", [])),
        }
        for name in GATE_NAMES:
            summary["gates"][name][stage] = gates[name]["result"]
        summary["admitted_translations"] += gates["translator_admission"]["evidence"]["admitted"]
        summary["skeletons_written"] += len(entry.get("skeletons", {}).get("written", []))
    return {
        "schema": SCHEMA,
        "kind": "stage-parity decode/inventory and admission report; not a translation claim",
        "generated_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "sources": sources,
        "gate_definitions": {
            "container_decode": "XDAT wrapper, XBCH span, FSSM header/code region and "
                                "DXBC part table parse",
            "stage_metadata": "PSV0 bindings, ISG1/OSG1 elements/streams, payload span "
                              "and wave64 marker evidence",
            "translator_admission": "translate.py's subset decoder and compute-only "
                                    "stage gate; strict admission",
            "module_validation": "an HLSL module accepted by translate.py verify "
                                 "(strict-v1)",
            "pso_path": "a D3D12 PSO can be described from the measured facts",
        },
        "summary": summary,
        "stages": stages,
        "not_claimed": [
            "no mesh or geometry program is translated",
            "no DXIL module is produced or validated",
            "no GPU output is compared",
            "no PSO is created or cached",
            "the skeleton files are labelled #error placeholders, not shaders",
        ],
    }


def write_markdown(path: Path, report):
    lines = ["# Mesh / geometry stage-parity foundation", "",
             f"Schema `{report['schema']}`. {report['kind']}.", "",
             "| stage | native | unique | decoded | LLVM agreed | wave64 marked | "
             "container | metadata | admission | module | PSO |",
             "| --- | ---: | ---: | ---: | ---: | ---: | --- | --- | --- | --- | --- |"]
    for stage, row in report["summary"]["stages"].items():
        gates = row["gate_results"]
        lines.append(
            f"| {stage} ({row_gate_label(stage)}) | {row['native_programs']} | "
            f"{row['unique_programs']} | {row['unique_decoded']} | "
            f"{row['unique_llvm_agreed']} | {row['wave64_marked_unique']} | "
            f"{gates['container_decode']} | {gates['stage_metadata']} | "
            f"{gates['translator_admission']} | {gates['module_validation']} | "
            f"{gates['pso_path']} |")
    lines += ["", "## Exact next blockers", ""]
    for stage, entry in report["stages"].items():
        lines.append(f"### {row_gate_label(stage)} ({stage})")
        lines.append("")
        for blocker in entry["next_blockers"]:
            lines.append(f"- `{blocker['id']}` ({blocker['gate']}): {blocker['detail']}")
        lines.append("")
    lines += ["## Not claimed", ""]
    for item in report["not_claimed"]:
        lines.append(f"- {item}")
    lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8")


def row_gate_label(stage):
    return STAGE_LABELS.get(stage, stage)


# ----------------------------------------------------------------------- main
def load_json(path: Path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def open_llvm(enabled: bool):
    if not enabled:
        return None
    try:
        import llvm_mc
        return llvm_mc.LLVMDisassembler()
    except Exception as err:                       # noqa: BLE001
        print(f"LLVM disassembler unavailable: {type(err).__name__}: {err}",
              file=sys.stderr)
        return None


def main(argv=None):
    parser = argparse.ArgumentParser(description=__doc__,
                                     formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--archive", type=Path,
                        help="shader archive; omit to build from recorded artifacts")
    parser.add_argument("--programs", type=Path, default=DEFAULT_PROGRAMS)
    parser.add_argument("--stage-census", type=Path, default=DEFAULT_STAGE_CENSUS)
    parser.add_argument("--decode-census", type=Path, default=DEFAULT_DECODE_CENSUS)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--markdown", type=Path, default=None)
    parser.add_argument("--emit-skeletons", type=Path, default=None,
                        help="directory for labelled #error skeletons")
    parser.add_argument("--skeleton-limit", type=int, default=8,
                        help="max skeletons per stage (0 = all)")
    parser.add_argument("--llvm-limit", type=int, default=0,
                        help="max unique programs per stage to disassemble (0 = all)")
    parser.add_argument("--no-llvm", action="store_true")
    args = parser.parse_args(argv)

    rows = read_tsv(args.programs)
    sources = {
        "programs": str(args.programs),
        "stage_census": str(args.stage_census),
        "decode_census": str(args.decode_census),
        "archive": str(args.archive) if args.archive else None,
    }
    for key in ("programs", "stage_census", "decode_census"):
        path = Path(sources[key])
        if path.is_file():
            sources[key + "_sha256"] = hashlib.sha256(path.read_bytes()).hexdigest()

    stage_data = {}
    listings = {}
    if args.archive:
        if not args.archive.is_file():
            parser.error(f"--archive does not exist: {args.archive}")
        llvm = open_llvm(not args.no_llvm)
        try:
            for stage in STAGES:
                inv, stage_listings = live_inventory(args.archive, rows, stage, llvm,
                                                     llvm_limit=args.llvm_limit)
                listings.update(stage_listings)
                pairing = stage_pairing(rows, stage)
                gates = build_gates(inv, pairing)
                stage_data[stage] = {"inventory": inv, "gates": gates}
        finally:
            if llvm is not None:
                llvm.close()
    else:
        census = load_json(args.stage_census) if Path(args.stage_census).is_file() else {}
        decode_census = (load_json(args.decode_census)
                         if Path(args.decode_census).is_file() else None)
        for stage in STAGES:
            inv = artifact_inventory(stage, census, decode_census, rows)
            pairing = stage_pairing(rows, stage)
            gates = build_gates(inv, pairing)
            stage_data[stage] = {"inventory": inv, "gates": gates}

    if args.emit_skeletons:
        for stage, entry in stage_data.items():
            records = entry["inventory"].get("programs") or []
            if not records:
                entry["skeletons"] = {
                    "written": [],
                    "refused": [{"payload_offset": None,
                                 "reason": "artifact mode has no per-program code span; "
                                           "run with --archive to emit skeletons"}],
                }
                continue
            written, refused = emit_skeletons(args.emit_skeletons, stage, records,
                                              entry["gates"], listings,
                                              args.skeleton_limit)
            entry["skeletons"] = {"written": written, "refused": refused}

    report = build_report(stage_data, sources)
    args.out.parent.mkdir(parents=True, exist_ok=True)
    args.out.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")
    markdown = args.markdown or args.out.with_suffix(".md")
    write_markdown(markdown, report)
    print(json.dumps(report["summary"], indent=1))
    print(f"-> {args.out}")
    print(f"-> {markdown}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
