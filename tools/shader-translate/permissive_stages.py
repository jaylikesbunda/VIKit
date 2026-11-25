"""All-stage permissive (UNVERIFIED) emitter for the shipped shader containers.

    python permissive_stages.py --archive <shaders.rpf> --programs <programs.tsv> \
        --out-dir <new-local-output> [--stages vs,ps,cs,gs,ms] [--report report.json]

This is a **separate, deliberately unverified tier**.  It consumes the decoded
container metadata (DXBC part table, ISG1/OSG1/PSG1 signatures, PSV0 bindings,
the FSSM launch header) and emits a *compilable*, clearly labelled permissive
HLSL module for every stage in ``vs, ps, cs, gs, ms``.

Two admission classes are reported separately and are never mixed:

``decoded``
    The native instruction stream decodes end-to-end with ``rdna2.decode``.
    The module lists the decoded instructions as audit comments.  This is the
    same "full decode" rule the existing compute permissive tier uses.

``container-only``
    The container and its signatures parse, but the native instruction stream
    does **not** decode end-to-end (every shipped GS and MS program is in this
    class).  The module is a minimal compilable skeleton that carries the
    container facts, the exact decoder refusal, and explicit missing-metadata
    comments.  It is **not** a translation and is never counted as decoded.

Stage facts are used only where the container proves them:

* VS / PS / GS: input and output parameters come from ISG1 / OSG1.
* CS: ``[numthreads(x, y, z)]`` comes from PSV0.
* GS: the input primitive topology, output topology, ``maxvertexcount`` and
  stream-out declaration are **not** in the container.  The skeleton therefore
  uses conservative generic attributes (``point`` / ``[maxvertexcount(1)]``)
  and marks every one of them UNVERIFIED.
* MS: ``numthreads``, output topology, amplification payload and dispatch shape
  are **not** in the container.  The skeleton uses ``[numthreads(1, 1, 1)]``
  and ``[outputtopology("point")]`` and marks them UNVERIFIED.

Nothing here is a strict translation.  Every artifact carries the permissive
markers, ``gate: permissive-stage-v1`` / ``mode: permissive-stage``, and
``strict_admission: false``.  ``translate.py verify``, ``d3d12_run``, the PSO
preflight and every strict census refuse the gate/mode/marker.  No
``resources.json`` or ``binding.txt`` is written, so no artifact is runnable.

No external-translator/GPL code, generated data, prose or tables are used or copied.  The
only inputs are this repository's own decoder, container parser, signature
parser and the archive named on the command line.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import mmap
import os
import re
import subprocess
import sys
import tempfile
from collections import Counter, defaultdict
from concurrent.futures import ThreadPoolExecutor, as_completed
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import mesh_gs  # noqa: E402  (in-repo ISG1/OSG1 parser)
import rdna2  # noqa: E402
import translate as tr  # noqa: E402  (in-repo container/PSV0/proof helpers)
from shader_audit import dxil_parts  # noqa: E402

SCHEMA = "vice.permissive-all-stage/1"
STAGES = ("vs", "ps", "cs", "gs", "ms")
STAGE_LABELS = {"vs": "vertex", "ps": "pixel", "cs": "compute",
                "gs": "geometry", "ms": "mesh"}
STAGE_PROFILES = {"vs": "vs_6_6", "ps": "ps_6_6", "cs": "cs_6_6",
                  "gs": "gs_6_6", "ms": "ms_6_6"}

# A distinct gate from the compute-only ``permissive-v1`` tier.  The legacy
# permissive marker and the literal "PERMISSIVE UNVERIFIED" text are also
# emitted so every existing strict refusal path catches these artifacts.
STAGE_GATE = "permissive-stage-v1"
STAGE_MODE = "permissive-stage"
STAGE_MARKER = "// VICE_PERMISSIVE_STAGE_V1"
LEGACY_MARKER = tr.PERMISSIVE_MARKER

PERMISSIVE_CLASSES = ("decoded", "container-only")

# D3D_REGISTER_COMPONENT_* values used by the DXIL signature part.
COMPONENT_TYPE = {1: "uint", 2: "int", 3: "float"}

# D3D_NAME_* system values that can be named in HLSL.
# value -> (HLSL semantic stem, fixed scalar type or None, fixed width or None)
SYSTEM_SEMANTICS = {
    1: ("SV_Position", "float", 4),
    2: ("SV_ClipDistance", "float", None),
    3: ("SV_CullDistance", "float", None),
    4: ("SV_RenderTargetArrayIndex", "uint", 1),
    5: ("SV_ViewportArrayIndex", "uint", 1),
    6: ("SV_VertexID", "uint", 1),
    7: ("SV_PrimitiveID", "uint", 1),
    8: ("SV_InstanceID", "uint", 1),
    9: ("SV_IsFrontFace", "bool", 1),
    10: ("SV_SampleIndex", "uint", 1),
    11: ("SV_TessFactor", "float", None),
    12: ("SV_InsideTessFactor", "float", None),
    13: ("SV_TessFactor", "float", None),
    14: ("SV_InsideTessFactor", "float", None),
    15: ("SV_TessFactor", "float", None),
    16: ("SV_TessFactor", "float", None),
    64: ("SV_Target", None, None),
    65: ("SV_Depth", "float", 1),
    66: ("SV_SampleCoverage", "uint", 1),
}

# System values that HLSL accepts for a given stage and direction.  A container
# element outside this set is demoted to a user semantic (with a note) so the
# permissive stub still compiles instead of failing the whole module.
STAGE_SYSTEM_VALUES = {
    "vs": {"in": {6, 8}, "out": {1, 2, 3, 4, 5}},
    "ps": {"in": {1, 2, 3, 4, 5, 7, 9, 10}, "out": {64, 65, 66}},
    "gs": {"in": {1, 2, 3, 4, 5, 7}, "out": {1, 2, 3, 4, 5}},
    "ms": {"in": set(), "out": {1, 2, 3, 4, 5}},
}

# Metadata that is absent from an ``xdat_nobc`` container by construction.
STATIC_MISSING = {
    "vs": ("input primitive topology (draw state, not in container)",
           "vertex/index count (draw state, not in container)",
           "root signature / descriptor-table ABI",
           "declared wave size (no DXIL bitcode in container)"),
    "ps": ("primitive topology (draw state, not in container)",
           "depth/stencil and blend state",
           "root signature / descriptor-table ABI",
           "declared wave size (no DXIL bitcode in container)"),
    "cs": ("root signature / descriptor-table ABI",
           "declared wave size (no DXIL bitcode in container)"),
    "gs": ("input primitive topology (point/line/triangle/adjacency)",
           "output topology (triangle/line/point)",
           "maxvertexcount",
           "stream-out declaration (SODecl) and rasterized-stream choice",
           "root signature / descriptor-table ABI",
           "declared wave size (no DXIL bitcode in container)"),
    "ms": ("numthreads / launch shape",
           "output topology (triangle/line/point)",
           "max vertices and max primitives",
           "amplification-stage payload shape (no as_* container, no payload part)",
           "DispatchMesh launch shape",
           "root signature / descriptor-table ABI",
           "declared wave size (no DXIL bitcode in container)"),
}

CONSERVATIVE_ATTRIBUTES = {
    "gs": ('[maxvertexcount(1)]', 'point', 'PointStream',
           'the container carries no maxvertexcount, input topology or '
           'output topology; point/1 is a compilable fallback'),
    "ms": ('[numthreads(1, 1, 1)]', '[outputtopology("point")]',
           'SetMeshOutputCounts(1, 0)',
           'the container carries no numthreads or output topology; '
           '1x1x1 point is a compilable fallback'),
}


# ------------------------------------------------------------------ small facts
def stage_of(profile: str) -> str:
    """Stage prefix of a DXIL profile such as ``ms_6_6`` (lower case)."""
    return (profile or "").split("_", 1)[0].lower()


def _mask_count(mask: int) -> int:
    """Number of components addressed by a DXIL signature mask (1..4)."""
    count = bin(int(mask or 0) & 0xF).count("1")
    return max(1, min(4, count))


def _vector_type(base: str, count: int) -> str:
    return base if count == 1 else f"{base}{count}"


def _normalise_element(item: dict) -> dict:
    return {
        "semantic_hash": int(item.get("semantic_name", 0) or 0),
        "semantic_index": int(item.get("semantic_index", 0) or 0),
        "system_value": int(item.get("system_value", 0) or 0),
        "component_type": int(item.get("component_type", 0) or 0),
        "register": int(item.get("register", 0) or 0),
        "mask": int(item.get("mask", 0) or 0),
        "stream": int(item.get("stream", 0) or 0),
        "min_precision": int(item.get("min_precision", 0) or 0),
    }


def element_type(element: dict) -> tuple[str | None, str, int]:
    """Return ``(system_semantic, scalar_type, component_count)``."""
    sv = element.get("system_value") or 0
    count = _mask_count(element.get("mask") or 0)
    if sv in SYSTEM_SEMANTICS:
        name, base, fixed = SYSTEM_SEMANTICS[sv]
        if base is not None:
            return name, base, fixed or count
        return name, COMPONENT_TYPE.get(element.get("component_type"), "float"), count
    return None, COMPONENT_TYPE.get(element.get("component_type"), "float"), count


def semantic_string(element: dict, system_name: str | None, used: set) -> str:
    """A unique, valid HLSL semantic for one signature element.

    System values use their real ``SV_*`` spelling.  A user semantic is named
    from the exact 32-bit semantic hash the container stores plus its semantic
    index; the actual name string is not in the container, so it is not
    guessed.  A collision inside one struct gets a numeric suffix so the module
    still compiles.
    """
    if system_name:
        if system_name in ("SV_Target", "SV_ClipDistance", "SV_CullDistance",
                           "SV_TessFactor", "SV_InsideTessFactor"):
            sem = f"{system_name}{element.get('semantic_index', 0)}"
        else:
            sem = system_name
    else:
        sem = (f"VICE_S{element.get('semantic_hash', 0):08x}_"
               f"{element.get('semantic_index', 0)}")
    if sem in used:
        n = 1
        while f"{sem}_D{n}" in used:
            n += 1
        sem = f"{sem}_D{n}"
    used.add(sem)
    return sem


def signature_fields(sig, io: str, stage: str) -> tuple[list[dict], list[str]]:
    """Turn an ISG1/OSG1 parse into HLSL struct fields plus notes."""
    fields, notes = [], []
    if not sig or not sig.get("items"):
        return fields, notes
    direction = "in" if io == "ISG1" else "out"
    allowed = STAGE_SYSTEM_VALUES.get(stage, {}).get(direction, set())
    used_names, used_sems = set(), set()
    used_targets = {int(raw.get("semantic_index", 0) or 0)
                    for raw in sig["items"]
                    if int(raw.get("system_value", 0) or 0) == 64}
    next_target = 0
    for i, raw in enumerate(sig["items"]):
        element = _normalise_element(raw)
        system_name, base, count = element_type(element)
        if element["system_value"] and element["system_value"] not in allowed:
            notes.append(
                f"system_value {element['system_value']} is not a valid {stage} "
                f"{direction} HLSL system semantic; "
                + ("emitted as an SV_Target (pixel outputs cannot use user "
                   "semantics)" if stage == "ps" and direction == "out"
                   else "declared as a user semantic"))
            system_name = None
            base = COMPONENT_TYPE.get(element["component_type"], "float")
            count = _mask_count(element["mask"])
        if stage == "ps" and direction == "out" and system_name is None:
            while next_target in used_targets:
                next_target += 1
            used_targets.add(next_target)
            element = dict(element)
            element["semantic_index"] = next_target
            system_name = "SV_Target"
        sem = semantic_string(element, system_name, used_sems)
        name = f"v{element['register']:02d}_{element['semantic_hash']:08x}_{i}"
        while name in used_names:
            name += "_"
        used_names.add(name)
        if element["system_value"] and system_name is None and \
                element["system_value"] not in SYSTEM_SEMANTICS:
            notes.append(
                f"system_value {element['system_value']} has no modelled HLSL "
                f"system semantic; declared as user semantic {sem}")
        if element["min_precision"]:
            notes.append(f"element {i} declares min_precision "
                         f"{element['min_precision']} (not modelled)")
        if element["stream"]:
            notes.append(f"element {i} declares stream {element['stream']}; the "
                         f"stub emits a single stream (stream 0) only")
        fields.append({
            "name": name,
            "type": _vector_type(base, count),
            "semantic": sem,
            "comment": (f"{io}[{i}] system_value={element['system_value']} "
                        f"component_type={element['component_type']} "
                        f"mask=0x{element['mask']:x} register={element['register']} "
                        f"stream={element['stream']}"),
            "element": element,
        })
    return fields, notes


def _declaration_lines(struct_name: str, fields: list[dict]) -> list[str]:
    lines = [f"struct {struct_name}", "{"]
    for f in fields:
        lines.append(f"    {f['type']:<8} {f['name']} : {f['semantic']};"
                     f"   // {f['comment']}")
    lines.append("};")
    return lines


def _fallback_field(name: str, type_name: str, semantic: str) -> dict:
    return {"name": name, "type": type_name, "semantic": semantic,
            "comment": "fallback element; the container does not declare it",
            "element": {}}


# ------------------------------------------------------------------ module text
def _identity_lines(facts: dict, info: dict) -> list[str]:
    stage = facts["stage"]
    lines = [
        LEGACY_MARKER,
        STAGE_MARKER,
        f"// PERMISSIVE UNVERIFIED ALL-STAGE MODULE "
        f"(gate {STAGE_GATE}, mode {STAGE_MODE})",
        f"// schema: {SCHEMA}",
        f"// stage: {STAGE_LABELS.get(stage, stage)} ({facts.get('profile')})",
        f"// program: {facts.get('name')}",
        f"// payload_offset: {facts.get('payload_offset')}",
        f"// code_sha256: {facts.get('code_sha256')}",
        f"// permissive_class: {info['permissive_class']}",
        "// This module is NOT a translation and makes NO semantic-equivalence claim.",
        "// It is a labelled structural stub emitted only so a compiler can parse and",
        "// validate stage signature/ABI shape. It must never be executed, run, used to",
        "// create a PSO, or counted as a strict admission. translate.py verify,",
        "// d3d12_run, the PSO preflight and every strict census refuse this gate/mode.",
    ]
    parts = facts.get("parts") or []
    if parts:
        lines.append(f"// container_parts: {', '.join(parts)}")
    if facts.get("program_kind"):
        lines.append(f"// program_kind: {facts['program_kind']}")
    if facts.get("psv0_error"):
        lines.append(f"// PSV0 NOTE: {facts['psv0_error']}")
    if facts.get("abi_error"):
        lines.append(f"// FSSM NOTE: {facts['abi_error']}")
    if facts.get("signature_shape"):
        lines.append(f"// signature_shape: {facts['signature_shape']}")
    if facts.get("member_count"):
        lines.append(f"// programs_in_shape: {facts['member_count']} "
                     f"(this file is the representative skeleton for the shape)")
    isg, osg = facts.get("isg1"), facts.get("osg1")
    lines.append(f"// ISG1 elements: {0 if not isg else isg.get('elements', 0)}")
    lines.append(f"// OSG1 elements: {0 if not osg else osg.get('elements', 0)}")
    lines.append(f"// PSV0 binding rows: {len(facts.get('psv0_bindings') or [])}")
    tg = facts.get("thread_group")
    lines.append(f"// thread_group: {','.join(map(str, tg)) + ' (PSV0)' if tg else 'unresolved'}")
    if facts.get("decoded"):
        lines.append(f"// native_decode: decoded ({facts.get('instruction_count', 0)} instructions)")
    else:
        lines.append(f"// native_decode: REFUSED: {facts.get('refusal') or 'not attempted'}")
    for gap in info["missing_metadata"]:
        lines.append(f"// MISSING METADATA: {gap}")
    for note in info.get("signature_notes") or []:
        lines.append(f"// SIGNATURE NOTE: {note}")
    for line in info.get("conservative_comments") or []:
        lines.append(f"// CONSERVATIVE ATTRIBUTE: {line}")
    lines.append("// No resource binding is declared: descriptor provenance is not")
    lines.append("// proven for this module, and no resources.json/binding.txt is written.")
    return lines


def _body_lines(facts: dict, listing_limit: int) -> list[str]:
    lines = []
    if facts.get("decoded"):
        listing = facts.get("listing") or []
        lines.append("    // STUB BODY: does not reproduce the shipped program.")
        lines.append(f"    // Decoded native instructions (audit only; "
                     f"{len(listing)} of {facts.get('instruction_count', len(listing))}):")
        for offset, _size, text in listing[:listing_limit]:
            lines.append(f"    // +0x{offset:04x}  {text}")
        omitted = len(listing) - listing_limit
        if omitted > 0:
            lines.append(f"    // ... {omitted} more instructions omitted (bounded listing)")
    else:
        lines.append("    // STUB BODY: container-only skeleton; the native instruction")
        lines.append("    // stream was not decoded, so no instruction listing is claimed.")
        lines.append(f"    // decoder refusal: {facts.get('refusal')}")
    lines.append("    // end stub; no semantic equivalence is claimed")
    return lines


def _build_vs(facts: dict, listing_limit: int) -> tuple[str, dict]:
    in_fields, in_notes = signature_fields(facts.get("isg1"), "ISG1", facts["stage"])
    out_fields, out_notes = signature_fields(facts.get("osg1"), "OSG1", facts["stage"])
    missing = list(STATIC_MISSING["vs"])
    if not in_fields:
        missing.append("ISG1 input signature is absent; entry point takes no input")
    if not out_fields:
        out_fields = [_fallback_field("position", "float4", "SV_Position")]
        missing.append("OSG1 output signature is absent; SV_Position-only fallback emitted")
    info = {"permissive_class": _admission_class(facts),
            "missing_metadata": missing,
            "signature_notes": in_notes + out_notes,
            "conservative_comments": []}
    lines = _identity_lines(facts, info)
    lines.append("")
    if in_fields:
        lines += _declaration_lines("VICE_VSInput", in_fields)
        lines.append("")
    lines += _declaration_lines("VICE_VSOutput", out_fields)
    lines += ["", "VICE_VSOutput main(" + ("VICE_VSInput input" if in_fields else "") + ")",
              "{",
              "    VICE_VSOutput output = (VICE_VSOutput)0;"]
    lines += _body_lines(facts, listing_limit)
    lines += ["    return output;", "}", ""]
    return "\n".join(lines), info


def _build_ps(facts: dict, listing_limit: int) -> tuple[str, dict]:
    in_fields, in_notes = signature_fields(facts.get("isg1"), "ISG1", facts["stage"])
    out_fields, out_notes = signature_fields(facts.get("osg1"), "OSG1", facts["stage"])
    missing = list(STATIC_MISSING["ps"])
    if not in_fields:
        missing.append("ISG1 input signature is absent; entry point takes no input")
    if not out_fields:
        out_fields = [_fallback_field("color", "float4", "SV_Target0")]
        missing.append("OSG1 output signature is absent; SV_Target0 fallback emitted")
    info = {"permissive_class": _admission_class(facts),
            "missing_metadata": missing,
            "signature_notes": in_notes + out_notes,
            "conservative_comments": []}
    lines = _identity_lines(facts, info)
    lines.append("")
    if in_fields:
        lines += _declaration_lines("VICE_PSInput", in_fields)
        lines.append("")
    lines += _declaration_lines("VICE_PSOutput", out_fields)
    lines += ["", "VICE_PSOutput main(" + ("VICE_PSInput input" if in_fields else "") + ")",
              "{",
              "    VICE_PSOutput output = (VICE_PSOutput)0;"]
    lines += _body_lines(facts, listing_limit)
    lines += ["    return output;", "}", ""]
    return "\n".join(lines), info


def _build_cs(facts: dict, listing_limit: int) -> tuple[str, dict]:
    tg = facts.get("thread_group")
    missing = list(STATIC_MISSING["cs"])
    conservative = []
    if not tg:
        tg = [1, 1, 1]
        missing.append("PSV0 thread group is absent; [numthreads(1, 1, 1)] fallback emitted")
        conservative.append("[numthreads(1, 1, 1)] is a fallback because PSV0 did not "
                            "declare a thread group")
    tg = [max(1, min(1024, int(x))) for x in tg[:3]]
    while len(tg) < 3:
        tg.append(1)
    if tg[0] * tg[1] * tg[2] > 1024:
        tg = [1, 1, 1]
        conservative.append("[numthreads] product exceeded 1024; 1x1x1 fallback emitted")
    info = {"permissive_class": _admission_class(facts),
            "missing_metadata": missing,
            "signature_notes": [],
            "conservative_comments": conservative}
    lines = _identity_lines(facts, info)
    lines += ["", f"[numthreads({tg[0]}, {tg[1]}, {tg[2]})]",
              "void main(uint3 gid : SV_GroupID, uint3 tid : SV_GroupThreadID)",
              "{"]
    lines += _body_lines(facts, listing_limit)
    lines += ["}", ""]
    return "\n".join(lines), info


def _build_gs(facts: dict, listing_limit: int) -> tuple[str, dict]:
    in_fields, in_notes = signature_fields(facts.get("isg1"), "ISG1", facts["stage"])
    out_fields, out_notes = signature_fields(facts.get("osg1"), "OSG1", facts["stage"])
    missing = list(STATIC_MISSING["gs"])
    conservative = [CONSERVATIVE_ATTRIBUTES["gs"][3]]
    if not in_fields:
        in_fields = [_fallback_field("position", "float4", "SV_Position")]
        missing.append("ISG1 input signature is absent; point/SV_Position fallback emitted")
    if not out_fields:
        out_fields = [_fallback_field("position", "float4", "SV_Position")]
        missing.append("OSG1 output signature is absent; SV_Position-only fallback emitted")
    if not any(f["element"].get("system_value") == 1 for f in out_fields):
        missing.append("OSG1 does not declare SV_Position; rasterization output shape "
                       "is UNVERIFIED")
    info = {"permissive_class": _admission_class(facts),
            "missing_metadata": missing,
            "signature_notes": in_notes + out_notes,
            "conservative_comments": conservative}
    lines = _identity_lines(facts, info)
    lines.append("")
    lines += _declaration_lines("VICE_GSInput", in_fields)
    lines.append("")
    lines += _declaration_lines("VICE_GSOutput", out_fields)
    lines += ["", "[maxvertexcount(1)]",
              "void main(point VICE_GSInput input[1], inout PointStream<VICE_GSOutput> stream)",
              "{",
              "    VICE_GSOutput output = (VICE_GSOutput)0;"]
    lines += _body_lines(facts, listing_limit)
    lines += ["    stream.Append(output);", "}", ""]
    return "\n".join(lines), info


def _build_ms(facts: dict, listing_limit: int) -> tuple[str, dict]:
    out_fields, out_notes = signature_fields(facts.get("osg1"), "OSG1", facts["stage"])
    missing = list(STATIC_MISSING["ms"])
    conservative = [CONSERVATIVE_ATTRIBUTES["ms"][3]]
    if not out_fields:
        out_fields = [_fallback_field("position", "float4", "SV_Position")]
        missing.append("OSG1 output signature is absent; SV_Position-only fallback emitted")
    if not any(f["element"].get("system_value") == 1 for f in out_fields):
        missing.append("OSG1 does not declare SV_Position; mesh output shape is UNVERIFIED")
    info = {"permissive_class": _admission_class(facts),
            "missing_metadata": missing,
            "signature_notes": out_notes,
            "conservative_comments": conservative}
    lines = _identity_lines(facts, info)
    lines.append("")
    lines += _declaration_lines("VICE_MSOutput", out_fields)
    lines += ["", "struct VICE_MSPrimitive", "{", "};", "",
              "[numthreads(1, 1, 1)]", '[outputtopology("point")]',
              "void main(out vertices VICE_MSOutput vertices[1],",
              "          out indices uint3 indices[1],",
              "          out primitives VICE_MSPrimitive primitives[1],",
              "          in uint3 dtid : SV_DispatchThreadID)",
              "{",
              "    SetMeshOutputCounts(1, 0);",
              "    vertices[0] = (VICE_MSOutput)0;"]
    lines += _body_lines(facts, listing_limit)
    lines += ["}", ""]
    return "\n".join(lines), info


BUILDERS = {"vs": _build_vs, "ps": _build_ps, "cs": _build_cs,
            "gs": _build_gs, "ms": _build_ms}


def _admission_class(facts: dict) -> str:
    cls = "decoded" if facts.get("decoded") else "container-only"
    assert cls in PERMISSIVE_CLASSES
    return cls


def build_module(stage: str, facts: dict, *, listing_limit: int = 128):
    """Build one permissive module.  Returns ``(hlsl, info)``.

    ``facts`` is the dict produced by :func:`collect_facts` (or a synthetic
    equivalent in tests).  Raises ``ValueError`` for an unknown stage or a
    container that could not be parsed.
    """
    if stage not in BUILDERS:
        raise ValueError(f"stage {stage!r} is not one of {STAGES}")
    if not facts.get("container_ok", False):
        raise ValueError(f"container was not parsed: {facts.get('container_error')}")
    facts = dict(facts)
    facts["stage"] = stage
    hlsl, info = BUILDERS[stage](facts, listing_limit)
    info["stage"] = stage
    info["profile"] = STAGE_PROFILES[stage]
    info["decoded"] = bool(facts.get("decoded"))
    info["semantic_equivalence"] = False
    info["strict_admission"] = False
    info["unverified"] = True
    return hlsl, info


# ------------------------------------------------------------------ facts from corpus
def _listing(insts, limit: int):
    out = []
    for ins in insts[:limit] if limit else insts:
        out.append((ins.offset, ins.size, ins.text()))
    return out


def collect_facts(data, row: dict, *, listing_limit: int = 128) -> dict:
    """Read one container row and return the facts the emitter consumes."""
    stage = stage_of(row.get("profile"))
    facts = {
        "name": row.get("name"),
        "payload_offset": row.get("payload_offset"),
        "code_sha256": row.get("code_sha256"),
        "profile": row.get("profile"),
        "stage": stage,
        "container_ok": False,
        "container_error": None,
        "program_kind": None,
        "parts": [],
        "isg1": None,
        "osg1": None,
        "psg1": None,
        "psv0_bindings": [],
        "thread_group": None,
        "abi": None,
        "decoded": False,
        "instruction_count": 0,
        "refusal": None,
        "listing": [],
    }
    try:
        offset = int(row["payload_offset"], 0)
        profile, _fingerprint, programs, raw = tr.load_program(data, offset, True)
        program, fssm = programs[int(row.get("variant_index") or 0)]
        _profile, kind, _xdat, parts = dxil_parts(raw)
        facts["profile"] = profile
        facts["program_kind"] = kind
        facts["parts"] = sorted(t.decode("ascii", "replace") for t in parts)
        for tag, key in ((b"ISG1", "isg1"), (b"OSG1", "osg1"), (b"PSG1", "psg1")):
            if tag in parts:
                facts[key] = mesh_gs.parse_signature(raw, parts[tag])
        if b"PSV0" in parts:
            try:
                binds, tg = tr.psv_meta(raw, profile, row.get("payload_offset"))
                facts["psv0_bindings"] = binds
                facts["thread_group"] = tg
            except Exception as exc:      # UnresolvedPsvLayout and peers
                facts["psv0_bindings"] = []
                facts["thread_group"] = None
                facts["psv0_error"] = f"{type(exc).__name__}: {exc}"
        try:
            abi = rdna2.launch_abi(fssm)
            facts["abi"] = {"user_sgprs": abi.user_sgprs, "tgid": abi.tgid,
                            "tidig_comp_cnt": abi.tidig_comp_cnt,
                            "numthreads_x": abi.numthreads_x}
        except Exception as exc:
            facts["abi_error"] = f"{type(exc).__name__}: {exc}"
        digest = hashlib.sha256(program.code).hexdigest()
        if row.get("code_sha256") and digest != row["code_sha256"]:
            raise ValueError(f"code hash {digest} differs from programs.tsv "
                             f"{row['code_sha256']}")
        facts["code_sha256"] = digest
        facts["container_ok"] = True
        try:
            insts = rdna2.decode(program.code)
        except rdna2.Unsupported as exc:
            facts["refusal"] = str(exc)
        except Exception as exc:
            facts["refusal"] = f"{type(exc).__name__}: {exc}"
        else:
            facts["decoded"] = True
            facts["instruction_count"] = len(insts)
            facts["listing"] = _listing(insts, listing_limit)
    except Exception as exc:
        facts["container_error"] = f"{type(exc).__name__}: {exc}"
    return facts


def signature_shape(facts: dict) -> str:
    """A hash of the container facts that determine a container-only module.

    The exact decoder refusal is deliberately excluded: it is reported as a
    blocker, but the compilable skeleton shape depends on the stage signatures,
    thread group and admission class, not on which opcode stopped the decoder.
    """
    shape = {
        "stage": facts.get("stage"),
        "class": _admission_class(facts),
        "isg1": (facts.get("isg1") or {}).get("items"),
        "osg1": (facts.get("osg1") or {}).get("items"),
        "psg1": (facts.get("psg1") or {}).get("items"),
        "thread_group": facts.get("thread_group"),
    }
    return hashlib.sha256(json.dumps(shape, sort_keys=True).encode()).hexdigest()[:16]


# ------------------------------------------------------------------ validation
NUMTHREADS_RE = re.compile(r"(?m)^\[numthreads\((\d+),\s*(\d+),\s*(\d+)\)\]$")


def _strip_comments(text: str) -> str:
    return "\n".join(line.split("//", 1)[0] for line in text.splitlines())


def structural_validate(hlsl: str, stage: str) -> tuple[bool, str]:
    """Stage-aware structural check used when DXC is unavailable.

    This is not a compiler.  It proves the artifact carries both permissive
    markers, has the stage's entry-point shape, contains no ``#error`` or
    ``LENIENT`` placeholder, declares no resource binding, and has balanced
    braces.  It records the exact reason on failure.
    """
    problems = []
    lines = hlsl.splitlines()
    if LEGACY_MARKER not in lines:
        problems.append("missing legacy permissive marker")
    if STAGE_MARKER not in lines:
        problems.append("missing all-stage permissive marker")
    if "#error" in hlsl:
        problems.append("contains #error")
    if "LENIENT" in hlsl:
        problems.append("contains LENIENT placeholder text")
    if "register(" in hlsl:
        problems.append("declares a resource binding (permissive stage modules must not)")
    code = _strip_comments(hlsl)
    if code.count("{") != code.count("}"):
        problems.append("unbalanced braces")
    entry = {
        "vs": r"(?m)^VICE_VSOutput main\(",
        "ps": r"(?m)^VICE_PSOutput main\(",
        "cs": r"(?m)^void main\(uint3 gid : SV_GroupID",
        "gs": r"(?m)^void main\(point VICE_GSInput input\[1\]",
        "ms": r"(?m)^void main\(out vertices VICE_MSOutput",
    }.get(stage)
    if entry is None:
        problems.append(f"unknown stage {stage!r}")
    elif not re.search(entry, hlsl):
        problems.append(f"missing {stage} entry point shape")
    if stage in ("cs", "ms"):
        match = NUMTHREADS_RE.search(hlsl)
        if not match:
            problems.append("missing or malformed [numthreads(x, y, z)]")
        else:
            dims = [int(x) for x in match.groups()]
            if any(d < 1 for d in dims) or dims[0] * dims[1] * dims[2] > 1024:
                problems.append(f"invalid numthreads dimensions {dims}")
    if stage == "gs":
        if "[maxvertexcount(" not in hlsl:
            problems.append("missing [maxvertexcount(...)]")
        if "inout PointStream<" not in hlsl:
            problems.append("missing PointStream output")
        if "MISSING METADATA:" not in hlsl:
            problems.append("missing explicit missing-metadata comments")
    if stage == "ms":
        if "[outputtopology(" not in hlsl:
            problems.append("missing [outputtopology(...)]")
        if "SetMeshOutputCounts(" not in hlsl:
            problems.append("missing SetMeshOutputCounts")
        if "MISSING METADATA:" not in hlsl:
            problems.append("missing explicit missing-metadata comments")
    return (not problems), ("structural checks passed" if not problems
                            else "; ".join(problems))


def validate_module(hlsl: str, stage: str, dxc_path=None, *,
                    profile: str | None = None) -> dict:
    """Validate one permissive stage module; never a strict admission."""
    profile = profile or STAGE_PROFILES.get(stage)
    record = {
        "schema": SCHEMA,
        "gate": STAGE_GATE,
        "mode": STAGE_MODE,
        "stage": stage,
        "profile": profile,
        "validated": False,
        "tool": None,
        "tool_path": None,
        "detail": None,
        "semantic_equivalence": False,
        "strict_admission": False,
        "unverified": True,
    }
    ok, detail = structural_validate(hlsl, stage)
    if not ok:
        record["tool"] = "structural"
        record["detail"] = detail
        return record
    dxc = tr.find_dxc(dxc_path)
    if dxc is None:
        record["tool"] = "structural"
        record["validated"] = True
        record["detail"] = "dxc not found; " + detail
        return record
    record["tool"] = "dxc"
    record["tool_path"] = str(dxc)
    with tempfile.TemporaryDirectory(prefix="vice-permissive-stage-") as td:
        src = Path(td) / "out.hlsl"
        cso = Path(td) / "out.cso"
        src.write_text(hlsl, encoding="utf-8")
        try:
            proc = subprocess.run(
                [str(dxc), "-nologo", "-T", profile, "-E", "main",
                 "-Fo", str(cso), str(src)],
                capture_output=True, text=True, encoding="utf-8",
                errors="replace", timeout=120)
        except (OSError, subprocess.SubprocessError) as exc:
            record["detail"] = f"dxc invocation failed: {exc}"
            return record
        output = (proc.stdout + proc.stderr).strip().splitlines()
        if proc.returncode == 0 and cso.is_file() and cso.stat().st_size > 0:
            record["validated"] = True
            record["detail"] = "dxc exit 0"
        else:
            tail = output[-1] if output else f"exit {proc.returncode}"
            record["detail"] = f"dxc exit {proc.returncode}: {tail}"
    return record


def _validate_texts(jobs, dxc_path, workers: int) -> dict:
    """Validate unique module texts, optionally in parallel.

    ``jobs`` is ``[(key, hlsl, stage)]``.  Returns ``key -> validation record``.
    Duplicate keys are collapsed, so a shared module text is compiled once.
    """
    unique = {}
    for key, hlsl, stage in jobs:
        unique.setdefault(key, (hlsl, stage))
    results = {}
    if workers <= 1 or len(unique) <= 1:
        for key, (hlsl, stage) in unique.items():
            results[key] = validate_module(hlsl, stage, dxc_path)
        return results
    with ThreadPoolExecutor(max_workers=workers) as pool:
        futures = {pool.submit(validate_module, hlsl, stage, dxc_path): key
                   for key, (hlsl, stage) in unique.items()}
        for future in as_completed(futures):
            results[futures[future]] = future.result()
    return results


# ------------------------------------------------------------------ artifacts
def _safe_component(text) -> str:
    return re.sub(r"[^A-Za-z0-9_.-]+", "_", str(text)).strip("_")[:96] or "program"


def proof_record(facts: dict, info: dict, hlsl: str) -> dict:
    """The proof object written next to a permissive stage module."""
    return {
        "schema": SCHEMA,
        "gate": STAGE_GATE,
        "mode": STAGE_MODE,
        "stage": facts.get("stage"),
        "stage_label": STAGE_LABELS.get(facts.get("stage")),
        "profile": facts.get("profile"),
        "permissive_class": info.get("permissive_class"),
        "signature_shape": facts.get("signature_shape"),
        "programs_in_shape": facts.get("member_count"),
        "program": facts.get("name"),
        "payload_offset": facts.get("payload_offset"),
        "code_sha256": facts.get("code_sha256"),
        "hlsl_sha256": hashlib.sha256(hlsl.encode("utf-8")).hexdigest(),
        "decoded": bool(facts.get("decoded")),
        "instruction_count": facts.get("instruction_count", 0),
        "refusal": facts.get("refusal"),
        "missing_metadata": info.get("missing_metadata") or [],
        "conservative_attributes": info.get("conservative_comments") or [],
        "semantic_equivalence": False,
        "strict_admission": False,
        "unverified": True,
        "permissive": True,
    }


def write_artifact(directory: Path, facts: dict, hlsl: str, info: dict,
                   validation: dict | None = None) -> dict:
    """Write out.hlsl / translation.json / permissive.json (never runnable)."""
    directory.mkdir(parents=True, exist_ok=True)
    proof = proof_record(facts, info, hlsl)
    (directory / "out.hlsl").write_text(hlsl, encoding="utf-8")
    (directory / "translation.json").write_text(
        json.dumps(proof, indent=2) + "\n", encoding="utf-8")
    (directory / "permissive.json").write_text(json.dumps({
        "schema": SCHEMA, "gate": STAGE_GATE, "mode": STAGE_MODE,
        "stage": facts.get("stage"), "unverified": True,
        "permissive_class": info.get("permissive_class"),
        "semantic_equivalence": False, "strict_admission": False,
        "missing_metadata": info.get("missing_metadata") or [],
        "reason": info.get("reason"),
    }, indent=2) + "\n", encoding="utf-8")
    paths = {"dir": str(directory), "hlsl": str(directory / "out.hlsl"),
             "translation": str(directory / "translation.json"),
             "permissive": str(directory / "permissive.json")}
    if validation is not None:
        (directory / "permissive-validation.json").write_text(
            json.dumps(validation, indent=2) + "\n", encoding="utf-8")
        paths["validation"] = str(directory / "permissive-validation.json")
    return paths


# ------------------------------------------------------------------ corpus run
def _first_refusal_bucket(facts: dict) -> str:
    refusal = facts.get("refusal")
    if not refusal:
        return "none"
    match = re.search(r"(?:unsupported at \+0x[0-9a-f]+: )?(\w+) op 0x([0-9a-f]+)", refusal)
    if match:
        return f"{match.group(1)} op 0x{match.group(2)}"
    return refusal.split(": ", 1)[0]


def run_corpus(archive: str, programs: str, out_dir: Path, *,
               stages=STAGES, limit: int = 0, skeleton_limit: int = 0,
               listing_limit: int = 128, dxc_path=None, do_validate: bool = True,
               dxc_limit: int = 0, emit: bool = True, workers: int = 1) -> dict:
    """Measure every stage, emit bounded artifacts and validate them.

    ``limit`` bounds native programs per stage (0 = all unique code spans).
    ``skeleton_limit`` bounds container-only representative artifacts per stage
    (0 = every unique signature shape).  ``dxc_limit`` bounds DXC validations
    per stage (0 = every unique module text).
    """
    rows = []
    with Path(programs).open(encoding="utf-8", newline="") as f:
        rows = list(csv.DictReader(f, delimiter="\t"))

    unique = {stage: [] for stage in stages}
    native_counts = Counter()
    seen = {stage: set() for stage in stages}
    for row in rows:
        stage = stage_of(row.get("profile"))
        if stage not in stages:
            continue
        native_counts[stage] += 1
        sha = row.get("code_sha256")
        if sha in seen[stage]:
            continue
        seen[stage].add(sha)
        unique[stage].append(row)

    report = {
        "schema": SCHEMA,
        "kind": "all-stage permissive (UNVERIFIED) measurement; not a translation claim",
        "archive": str(archive),
        "programs_tsv": str(programs),
        "stages": list(stages),
        "dxc": None,
        "strict_admissions": 0,
        "permissive_are_strict": False,
        "permissive_semantic_equivalence": False,
        "per_stage": {},
        "artifacts": {},
        "validation": {"enabled": bool(do_validate), "tool": None},
    }
    if do_validate:
        found = tr.find_dxc(dxc_path)
        report["validation"]["tool"] = str(found) if found else "structural"
        report["dxc"] = str(found) if found else None
    else:
        found = None
    report["validation"]["workers"] = max(1, int(workers))

    with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for stage in stages:
            stage_rows = unique[stage][:limit] if limit else unique[stage]
            entry = {
                "stage": stage,
                "stage_label": STAGE_LABELS[stage],
                "profile": STAGE_PROFILES[stage],
                "native_programs": native_counts[stage],
                "unique_code_spans": len(unique[stage]),
                "examined_code_spans": len(stage_rows),
                "containers_parsed": 0,
                "container_errors": 0,
                "decoded": 0,
                "decode_refused": 0,
                "permissive_decoded_modules": 0,
                "permissive_decoded_validated_structural": 0,
                "permissive_decoded_validated_dxc": 0,
                "container_only_spans": 0,
                "container_only_signature_groups": 0,
                "container_only_skeletons_emitted": 0,
                "container_only_validated_structural": 0,
                "container_only_validated_dxc": 0,
                "container_only_spans_represented": 0,
                "strict_admissions": 0,
                "first_decode_refusal": {},
                "container_error_examples": {},
                "missing_metadata": {},
                "structural_failures": [],
                "dxc_failures": [],
            }
            missing = Counter()
            refusals = Counter()
            container_errors = Counter()
            shapes = defaultdict(list)      # shape -> [facts]
            decoded_facts = []
            for row in stage_rows:
                facts = collect_facts(data, row, listing_limit=listing_limit)
                if not facts["container_ok"]:
                    entry["container_errors"] += 1
                    container_errors[facts["container_error"]] += 1
                    continue
                entry["containers_parsed"] += 1
                if facts["decoded"]:
                    entry["decoded"] += 1
                    decoded_facts.append(facts)
                else:
                    entry["decode_refused"] += 1
                    refusals[_first_refusal_bucket(facts)] += 1
                    entry["container_only_spans"] += 1
                    shapes[signature_shape(facts)].append(facts)

            entry["first_decode_refusal"] = dict(refusals.most_common(20))
            entry["container_error_examples"] = dict(
                (k, v) for k, v in container_errors.most_common(10))

            stage_dir = Path(out_dir) / stage
            decoded_modules = []          # (facts, hlsl, info)
            shape_modules = []            # (shape, members, facts, hlsl, info)

            # --- build decoded modules: one per unique code span
            for facts in decoded_facts:
                try:
                    hlsl, info = build_module(stage, facts, listing_limit=listing_limit)
                except ValueError as exc:
                    entry["structural_failures"].append(
                        {"program": facts.get("name"), "detail": str(exc)})
                    continue
                decoded_modules.append((facts, hlsl, info))
                entry["permissive_decoded_modules"] += 1
                for gap in info["missing_metadata"]:
                    missing[gap] += 1

            # --- build container-only skeletons: one per unique signature shape
            shape_items = sorted(shapes.items())
            for index, (shape, members) in enumerate(shape_items):
                if skeleton_limit and index >= skeleton_limit:
                    break
                facts = dict(members[0])
                facts["member_count"] = len(members)
                facts["signature_shape"] = shape
                try:
                    hlsl, info = build_module(stage, facts, listing_limit=listing_limit)
                except ValueError as exc:
                    entry["structural_failures"].append(
                        {"shape": shape, "detail": str(exc)})
                    continue
                shape_modules.append((shape, members, facts, hlsl, info))
                entry["container_only_skeletons_emitted"] += 1
                entry["container_only_spans_represented"] += len(members)
                for gap in info["missing_metadata"]:
                    missing[gap] += len(members)
            entry["container_only_signature_groups"] = len(shape_items)

            # --- validate unique module texts (parallel when requested)
            validation_by_key = {}
            if do_validate:
                jobs = []
                seen_decoded = set()
                for facts, hlsl, info in decoded_modules:
                    key = hashlib.sha256(hlsl.encode()).hexdigest()
                    if key in seen_decoded:
                        continue
                    if dxc_limit and len(seen_decoded) >= dxc_limit:
                        break
                    seen_decoded.add(key)
                    jobs.append((key, hlsl, stage))
                for index, (shape, members, facts, hlsl, info) in enumerate(shape_modules):
                    if dxc_limit and index >= dxc_limit:
                        break
                    jobs.append((shape, hlsl, stage))
                validation_by_key = _validate_texts(jobs, found, workers)

            for facts, hlsl, info in decoded_modules:
                validation = validation_by_key.get(
                    hashlib.sha256(hlsl.encode()).hexdigest())
                ok, detail = structural_validate(hlsl, stage)
                if ok:
                    entry["permissive_decoded_validated_structural"] += 1
                else:
                    entry["structural_failures"].append(
                        {"program": facts.get("name"), "detail": detail})
                if validation and validation.get("validated"):
                    if validation.get("tool") == "dxc":
                        entry["permissive_decoded_validated_dxc"] += 1
                elif validation:
                    entry["dxc_failures"].append(
                        {"program": facts.get("name"), "detail": validation.get("detail")})
                if emit:
                    directory = stage_dir / "decoded" / (
                        f"{_safe_component(facts.get('name'))}_"
                        f"{_safe_component(facts.get('payload_offset'))}")
                    paths = write_artifact(directory, facts, hlsl, info, validation)
                    if len(report["artifacts"].get(stage, [])) < 8 or \
                            (validation and not validation.get("validated")):
                        report["artifacts"].setdefault(stage, []).append(paths)

            for index, (shape, members, facts, hlsl, info) in enumerate(shape_modules):
                validation = validation_by_key.get(shape)
                ok, detail = structural_validate(hlsl, stage)
                if ok:
                    entry["container_only_validated_structural"] += 1
                else:
                    entry["structural_failures"].append(
                        {"shape": shape, "detail": detail})
                if validation and validation.get("validated"):
                    if validation.get("tool") == "dxc":
                        entry["container_only_validated_dxc"] += 1
                elif validation:
                    entry["dxc_failures"].append(
                        {"shape": shape, "detail": validation.get("detail")})
                if emit:
                    directory = stage_dir / "container-only" / f"shape-{shape}"
                    paths = write_artifact(directory, facts, hlsl, info, validation)
                    if len(report["artifacts"].get(stage, [])) < 12 or \
                            (validation and not validation.get("validated")):
                        report["artifacts"].setdefault(stage, []).append(paths)
            entry["missing_metadata"] = dict(missing.most_common())
            report["per_stage"][stage] = entry

    totals = {
        "native_programs": sum(e["native_programs"] for e in report["per_stage"].values()),
        "unique_code_spans": sum(e["unique_code_spans"] for e in report["per_stage"].values()),
        "containers_parsed": sum(e["containers_parsed"] for e in report["per_stage"].values()),
        "decoded": sum(e["decoded"] for e in report["per_stage"].values()),
        "permissive_decoded_modules": sum(
            e["permissive_decoded_modules"] for e in report["per_stage"].values()),
        "permissive_decoded_validated_structural": sum(
            e["permissive_decoded_validated_structural"]
            for e in report["per_stage"].values()),
        "permissive_decoded_validated_dxc": sum(
            e["permissive_decoded_validated_dxc"] for e in report["per_stage"].values()),
        "container_only_spans": sum(
            e["container_only_spans"] for e in report["per_stage"].values()),
        "container_only_signature_groups": sum(
            e["container_only_signature_groups"] for e in report["per_stage"].values()),
        "container_only_skeletons_emitted": sum(
            e["container_only_skeletons_emitted"] for e in report["per_stage"].values()),
        "container_only_validated_structural": sum(
            e["container_only_validated_structural"]
            for e in report["per_stage"].values()),
        "container_only_validated_dxc": sum(
            e["container_only_validated_dxc"] for e in report["per_stage"].values()),
        "container_only_spans_represented": sum(
            e["container_only_spans_represented"]
            for e in report["per_stage"].values()),
        "permissive_artifacts": sum(
            e["permissive_decoded_modules"] + e["container_only_skeletons_emitted"]
            for e in report["per_stage"].values()),
        "unique_spans_covered": sum(
            e["permissive_decoded_modules"] + e["container_only_spans_represented"]
            for e in report["per_stage"].values()),
        "strict_admissions": 0,
    }
    report["totals"] = totals
    report["note"] = (
        "permissive_decoded_* counts only programs whose native instruction stream "
        "decodes end-to-end. container-only_* counts compilable skeletons whose "
        "container/signatures parse but whose native stream does not decode; it is "
        "never a translation. strict_admissions is zero by construction. "
        f"permissive_artifacts={totals['permissive_artifacts']} is decoded modules "
        f"plus container-only representative skeletons; unique_spans_covered="
        f"{totals['unique_spans_covered']} is decoded spans plus the spans "
        f"represented by those skeletons. Neither number is a translation count.")
    return report


def write_markdown(path: Path, report: dict) -> None:
    lines = [
        "# All-stage permissive (UNVERIFIED) measurement",
        "",
        "Generated by `permissive_stages.py`.  This is a permissive-tier",
        "measurement, not a translation, DXIL validation or GPU-output claim.",
        "`strict_admissions` is zero by construction.",
        "",
        "| stage | native | unique | parsed | decoded | permissive decoded | "
        "decoded validated (dxc) | container-only spans | signature groups | "
        "skeletons validated (dxc) |",
        "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |",
    ]
    for stage in report["stages"]:
        e = report["per_stage"][stage]
        lines.append(
            f"| {e['stage_label']} (`{e['profile']}`) | {e['native_programs']} | "
            f"{e['unique_code_spans']} | {e['containers_parsed']} | {e['decoded']} | "
            f"{e['permissive_decoded_modules']} | "
            f"{e['permissive_decoded_validated_dxc']} | "
            f"{e['container_only_spans']} | {e['container_only_signature_groups']} | "
            f"{e['container_only_validated_dxc']} |")
    t = report["totals"]
    lines += [
        f"| **total** | {t['native_programs']} | {t['unique_code_spans']} | "
        f"{t['containers_parsed']} | {t['decoded']} | "
        f"{t['permissive_decoded_modules']} | "
        f"{t['permissive_decoded_validated_dxc']} | "
        f"{t['container_only_spans']} | {t['container_only_signature_groups']} | "
        f"{t['container_only_validated_dxc']} |",
        "",
        f"Permissive artifacts written: **{t.get('permissive_artifacts', 0)}** "
        f"({t.get('permissive_decoded_modules', 0)} decoded modules + "
        f"{t.get('container_only_skeletons_emitted', 0)} container-only representative "
        f"skeletons). Unique code spans covered: **{t.get('unique_spans_covered', 0)}** "
        f"of {t.get('unique_code_spans', 0)}. `strict_admissions` is **0**.",
        "",
        "A container-only skeleton represents every program in its signature shape;",
        "it is a compilable labelled stub, not a translation. The native program",
        "instances are not 'translated' by this table.",
        "",
        "## Per-stage blockers",
        "",
    ]
    for stage in report["stages"]:
        e = report["per_stage"][stage]
        lines.append(f"### {e['stage_label']} (`{e['profile']}`)")
        lines.append("")
        if e["first_decode_refusal"]:
            lines.append("First decoder refusal (unique code spans):")
            for key, count in e["first_decode_refusal"].items():
                lines.append(f"- `{key}`: {count}")
        else:
            lines.append("No decoder refusal among the examined code spans.")
        if e["container_error_examples"]:
            lines.append("Container parse errors:")
            for key, count in e["container_error_examples"].items():
                lines.append(f"- `{key}`: {count}")
        if e["structural_failures"]:
            lines.append("Structural failures:")
            for item in e["structural_failures"][:10]:
                lines.append(f"- `{item}`")
        if e["dxc_failures"]:
            lines.append("DXC failures:")
            for item in e["dxc_failures"][:10]:
                lines.append(f"- `{item}`")
        lines.append("Missing metadata (programs represented):")
        for key, count in list(e["missing_metadata"].items())[:12]:
            lines.append(f"- {key}: {count}")
        lines.append("")
    lines += [
        "## Not claimed",
        "",
        "- No permissive module is a strict translation or semantically equivalent.",
        "- No GPU output, DXIL semantics or PSO admission is proven.",
        "- Container-only skeletons use conservative fallback topology/launch",
        "  attributes because the container does not carry them.",
        "",
    ]
    path.write_text("\n".join(lines), encoding="utf-8")


# ------------------------------------------------------------------ CLI
def _parse_stages(text: str):
    chosen = [s.strip().lower() for s in text.split(",") if s.strip()]
    unknown = [s for s in chosen if s not in STAGES]
    if unknown:
        raise argparse.ArgumentTypeError(f"unknown stages {unknown}; choose from {STAGES}")
    return tuple(chosen)


def main(argv=None) -> int:
    p = argparse.ArgumentParser(description=__doc__,
                                formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("--archive", required=True,
                   help="shaders.rpf (read-only)")
    p.add_argument("--programs", required=True,
                   help="programs.tsv from extract/shader-xdat")
    p.add_argument("--out-dir", type=Path, required=True,
                   help="new local output directory")
    p.add_argument("--stages", type=_parse_stages, default=STAGES,
                   help="comma-separated subset of vs,ps,cs,gs,ms (default all)")
    p.add_argument("--limit", type=int, default=0,
                   help="native programs examined per stage (0 = all unique code)")
    p.add_argument("--skeleton-limit", type=int, default=0,
                   help="container-only representative artifacts per stage "
                        "(0 = every unique signature shape)")
    p.add_argument("--listing-limit", type=int, default=128,
                   help="decoded instruction comments per module (default 128)")
    p.add_argument("--dxc", default=None, help="explicit dxc path")
    p.add_argument("--no-validate", action="store_true",
                   help="skip DXC/structural validation")
    p.add_argument("--dxc-limit", type=int, default=0,
                   help="DXC validations per stage (0 = all unique module texts)")
    p.add_argument("--jobs", type=int, default=min(8, os.cpu_count() or 1),
                   help="parallel DXC validations (default min(8, CPU count))")
    p.add_argument("--no-emit", action="store_true",
                   help="measure only; write no artifact directories")
    p.add_argument("--report", type=Path, default=None,
                   help="report JSON path (default <out-dir>/permissive-stages.json)")
    p.add_argument("--markdown", type=Path, default=None,
                   help="report markdown path (default <out-dir>/PERMISSIVE-STAGES.md)")
    a = p.parse_args(argv)

    report = run_corpus(
        a.archive, a.programs, a.out_dir, stages=a.stages, limit=a.limit,
        skeleton_limit=a.skeleton_limit, listing_limit=a.listing_limit,
        dxc_path=a.dxc, do_validate=not a.no_validate, dxc_limit=a.dxc_limit,
        emit=not a.no_emit, workers=a.jobs)
    report_path = a.report or (a.out_dir / "permissive-stages.json")
    report_path.parent.mkdir(parents=True, exist_ok=True)
    report_path.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    markdown_path = a.markdown or (a.out_dir / "PERMISSIVE-STAGES.md")
    write_markdown(markdown_path, report)

    for stage in report["stages"]:
        e = report["per_stage"][stage]
        print(f"{stage}: native={e['native_programs']} unique={e['unique_code_spans']} "
              f"parsed={e['containers_parsed']} decoded={e['decoded']} "
              f"permissive-decoded={e['permissive_decoded_modules']} "
              f"(dxc {e['permissive_decoded_validated_dxc']}) "
              f"container-only={e['container_only_spans']} "
              f"shapes={e['container_only_signature_groups']} "
              f"(dxc {e['container_only_validated_dxc']})")
    print(f"strict_admissions={report['totals']['strict_admissions']} "
          f"-> {report_path}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
