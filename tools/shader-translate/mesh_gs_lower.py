"""Real GS/MS stage lowering where the container proves it, exact named refusal otherwise.

`mesh_gs.py` inventories the shipped ``gs_6_6`` (geometry) and ``ms_6_6``
(mesh) containers and records five admission gates.  This module is the next
step: it decodes the *stage semantics* of each program and either lowers it to
a D3D12 HLSL module or refuses it by name.  A refusal is a first-class result
with a stable code, not a stub: nothing here is counted as a translation
unless a complete declaration set and a lowered body are both present.

What is decoded (measured, from the native instruction stream)

geometry (``gs_6_6``, stream-out only)
    ``s_sendmsg sendmsg(MSG_GS, GS_OP_EMIT/GS_OP_CUT)`` and
    ``sendmsg(MSG_GS_DONE, GS_OP_NOP)``: count, order and offset of every
    emit/cut/done, and whether any ``exp`` exists.  The GSVS ring layout is
    *proven* from the LDS writes that precede each ``GS_OP_EMIT``: the
    ``v_mad_u32_u24`` ring address multiplier gives the per-lane byte stride,
    the number of emits gives the vertices per lane, and the per-emit
    ``ds_write2_b32`` dword offsets must map one-to-one onto the masked
    components of a 4-dword slot per OSG1 element.  The GS input layout is
    proven the same way from the ``ds_read*`` offsets against the packed ISG1
    component order.

mesh (``ms_6_6``, RDNA2 NGG)
    ``s_sendmsg sendmsg(MSG_GS_ALLOC_REQ)`` (the NGG wave allocation, not a
    D3D12 ``DispatchMesh``) followed by ``exp prim`` (primitive connectivity)
    and ``exp pos0..3`` / ``exp param0..N`` (vertex attributes), then
    ``s_endpgm``.  The null-position export (``exp pos0 off, off, off, off``)
    is decoded separately from a real position export.  The relation between
    ``exp paramN`` targets and OSG1 output registers is measured but is *not*
    proven, because no container record declares it.

What is missing (and why the shipped programs are refused)

* ``gs_6_6``: ``[outputtopology]``, ``[maxvertexcount]``, the input primitive
  topology and the stream-output declaration are D3D12 PSO/DXIL facts.  The
  containers carry no DXIL bitcode (``xdat_nobc``), no ``SODecl`` part and no
  topology record, so a GS cannot be emitted without inventing them.  The
  proven ring layout is recorded as evidence, not turned into an invented
  declaration.
* ``ms_6_6``: ``[numthreads]`` (the original thread-group shape), the output
  topology, the maximum vertex/primitive counts and the ``exp paramN`` to
  output-register assignment are not in the container.  RDNA2 NGG is the
  pre-mesh hardware lowering, so a D3D12 mesh shader can only represent it
  after those facts are supplied.
* Both: the native body itself is not lowered by the compute translator
  (``translate.py``/``rdna2`` refuse the first unmodelled graphics opcode), so
  a body must be supplied explicitly before a module is called a translation.

Usage
-----
::

    python mesh_gs_lower.py --archive <shaders.rpf> --out mesh-gs-lowering.json
    python mesh_gs_lower.py --archive <shaders.rpf> --declarations decl.json \\
        --bodies body.json --emit-hlsl <dir> --dxc <dxc.exe>

``--declarations`` is a JSON file of externally proven D3D12 facts keyed by
``code_sha256`` (or ``"*"``)::

    {"gs": {"<sha>": {"input_primitive": "triangle",
                      "output_topology": "triangle",
                      "max_vertex_count": 3,
                      "stream_output": [{"semantic": "SV_Position",
                                         "semantic_index": 0,
                                         "component_count": 4,
                                         "start_component": 0,
                                         "offset": 0,
                                         "output_slot": 0,
                                         "buffer_slot": 0}]}},
     "ms": {"<sha>": {"numthreads": [64, 1, 1],
                      "output_topology": "triangle",
                      "max_vertices": 128, "max_primitives": 128}}}

``--bodies`` is a JSON file of lowered HLSL bodies with the same keying.  With
both files present the module emits and (when ``--dxc`` resolves) validates a
real module.  Without them every shipped program is refused by name and the
report says exactly which fact is missing.

Decode/lowering only.  A refusal is not a failure of the container; a
translation is not a DXIL proof unless ``validated`` is true for that module.
"""
from __future__ import annotations

import argparse
import hashlib
import json
import mmap
import os
import re
import struct
import subprocess
import sys
import tempfile
from collections import Counter
from datetime import datetime, timezone
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))
sys.path.insert(0, str(HERE.parent / "shader-decode"))

import mesh_gs  # noqa: E402
import ngg_ms  # noqa: E402
import translate as tr  # noqa: E402
from shader_audit import dxil_parts  # noqa: E402

SCHEMA = "vice.mesh-gs-lowering/1"
STAGES = ("gs", "ms")
STAGE_LABELS = {"gs": "geometry", "ms": "mesh"}

DEFAULT_PROGRAMS = mesh_gs.DEFAULT_PROGRAMS
DEFAULT_ARCHIVE = mesh_gs.DEFAULT_ARCHIVE
DEFAULT_OUT = ROOT / "extract" / "shader-translate" / "mesh-gs-lowering.json"

# Serialized DxilProgramSignature: 8-byte header, 32-byte elements.
SIGNATURE_STRIDE = mesh_gs.SIGNATURE_STRIDE

# D3D12 declaration values that this module accepts.  Anything else is refused.
GS_INPUT_PRIMITIVES = {"point": 1, "line": 2, "triangle": 3,
                       "lineadj": 4, "triangleadj": 6}
GS_OUTPUT_TOPOLOGIES = ("point", "line", "triangle")
MS_OUTPUT_TOPOLOGIES = ("point", "line", "triangle")
GS_DECLARATION_KEYS = ("input_primitive", "output_topology", "max_vertex_count",
                       "stream_output")
MS_DECLARATION_KEYS = ("numthreads", "output_topology", "max_vertices",
                       "max_primitives")
# The native fallback additionally needs the per-dispatch counts, which the
# native program reads from a draw-args buffer (runtime metadata).
MS_NGG_KEYS = MS_DECLARATION_KEYS + ngg_ms.RUNTIME_KEYS

GS_DECLARATION_CODES = {
    "input_primitive": "gs.input_topology_unresolved",
    "output_topology": "gs.output_topology_unresolved",
    "max_vertex_count": "gs.max_vertex_count_unresolved",
    "stream_output": "gs.stream_output_declaration_unresolved",
}
MS_DECLARATION_CODES = {
    "vertex_count": "ms.ngg_runtime_metadata_missing",
    "primitive_count": "ms.ngg_runtime_metadata_missing",
    "numthreads": "ms.launch_shape_unresolved",
    "output_topology": "ms.output_topology_unresolved",
    "max_vertices": "ms.max_output_counts_unresolved",
    "max_primitives": "ms.max_output_counts_unresolved",
}

# gfx10 SOPP sendmsg field decode (message = simm16[3:0], op = simm16[5:4]).
SENDMSG_MESSAGES = {1: "MSG_INTERRUPT", 2: "MSG_GS", 3: "MSG_GS_DONE",
                    4: "MSG_SAVEWAVE", 5: "MSG_STALL_WAVE_GEN",
                    6: "MSG_HALT_WAVES", 7: "MSG_ORDERED_PS_DONE",
                    8: "MSG_EARLY_PRIM_DEALLOC", 9: "MSG_GS_ALLOC_REQ",
                    10: "MSG_GET_DOORBELL", 11: "MSG_GET_DDID",
                    15: "MSG_SYSMSG"}
GS_OPS = {0: "GS_OP_NOP", 1: "GS_OP_CUT", 2: "GS_OP_EMIT",
          3: "GS_OP_EMIT_CUT"}

# EXP target field decode (gfx10): <8 MRT, 8 MRTZ, 9 NULL, 12-15 POS0-3,
# 20 PRIM, 32-63 PARAM0-31.
EXP_POS = {12: 0, 13: 1, 14: 2, 15: 3}
EXP_PRIM = 20
EXP_MRTZ = 8
EXP_NULL = 9

# D3D12/DXIL system-value numbers used by the serialized signatures.
SYSTEM_VALUES = {
    0: None, 1: "SV_Position", 2: "SV_ClipDistance", 3: "SV_CullDistance",
    4: "SV_RenderTargetArrayIndex", 5: "SV_ViewportArrayIndex",
    6: "SV_VertexID", 7: "SV_PrimitiveID", 8: "SV_InstanceID",
    9: "SV_IsFrontFace", 10: "SV_SampleIndex", 11: "SV_FinalQuadEdgeTessFactor",
    12: "SV_FinalQuadInsideTessFactor", 13: "SV_FinalTriEdgeTessFactor",
    14: "SV_FinalTriInsideTessFactor", 15: "SV_DomainLocation",
    16: "SV_TessFactor", 17: "SV_InsideTessFactor", 18: "SV_Target",
    19: "SV_Depth", 20: "SV_DepthGreaterEqual", 21: "SV_DepthLessEqual",
    22: "SV_Coverage", 23: "SV_InnerCoverage", 24: "SV_StencilRef",
    25: "SV_Barycentrics", 26: "SV_ShadingRate", 27: "SV_CullPrimitive",
}
POSITION_SV = 1
CLIP_CULL_SV = (2, 3)

# DxilProgramSigCompType -> HLSL scalar type.
COMPONENT_TYPES = {1: "uint", 2: "int", 3: "float", 4: "uint", 5: "int",
                   6: "half", 7: "uint64_t", 8: "int64_t", 9: "double"}
VECTOR_WIDTHS = {1: "", 2: "2", 3: "3", 4: "4"}

# DS offset units, taken from the local reference interpreter
# (rdna2.py: ds_write2_b32 offsets are 4-byte units, single forms are bytes).
DS_WRITE2_NAMES = {"ds_write2_b32": 4, "ds_write2st64_b32": 256}
# Single-form DS offsets are byte offsets; the 2-form offsets are 4-byte units.
DS_WRITE_SINGLE = {"ds_write_b32": (1, 1), "ds_write_b64": (2, 1),
                   "ds_write_b96": (3, 1), "ds_write_b128": (4, 1)}


# --------------------------------------------------------------------- helpers
def stage_of(profile: str) -> str:
    return profile.split("_", 1)[0].lower()


def stage_label(stage: str) -> str:
    return STAGE_LABELS.get(stage, stage)


def _ref(code: str, detail: str, gate: str = "lowering") -> dict:
    return {"code": code, "gate": gate, "detail": detail}


def _decoder():
    """The local full-corpus decoder.

    Importing ``rdna2_ext`` *replaces* ``rdna2``'s opcode tables with the wider
    ``opcodes`` tables (it is a superset).  It never edits the files.  The
    translator's subset admission is unaffected for this corpus (the first
    refusal is identical for every sampled GS/MS program), but callers must not
    assume the subset tables stay unmodified in-process.
    """
    import rdna2_ext
    return rdna2_ext


def decode_code(code: bytes):
    """Full decode of one native code span, or a structured refusal."""
    dec = _decoder()
    try:
        insts = dec.decode(code)
    except dec.Unsupported as err:
        return {"decoded": False, "instructions": [], "count": 0,
                "refusal": str(err), "refusal_offset": err.offset}
    except Exception as err:                       # noqa: BLE001 - never guess
        return {"decoded": False, "instructions": [], "count": 0,
                "refusal": f"{type(err).__name__}: {err}", "refusal_offset": None}
    return {"decoded": True, "instructions": insts, "count": len(insts),
            "refusal": None, "refusal_offset": None}


def split_at_endpgm(insts):
    """Entry span through the first ``s_endpgm`` plus the trailing span."""
    for index, inst in enumerate(insts):
        if inst.name == "s_endpgm":
            return insts[:index + 1], insts[index + 1:]
    return list(insts), []


# ------------------------------------------------------------------- signatures
def _part_string(raw: bytes, part, offset: int):
    start, length = part
    if not offset or offset >= length:
        return None
    at = start + offset
    end = raw.find(b"\0", at, start + length)
    if end < 0:
        return None
    try:
        text = raw[at:end].decode("ascii")
    except UnicodeDecodeError:
        return None
    return text or None


def signature(raw: bytes, part):
    """ISG1/OSG1 decode with resolved semantic names (adds ``semantic``)."""
    facts = mesh_gs.parse_signature(raw, part)
    for item in facts.get("items", ()):
        item["semantic"] = _part_string(raw, part, item["semantic_name"])
        item["hlsl_semantic"] = (SYSTEM_VALUES.get(item["system_value"])
                                 if item["system_value"] else None)
        item["components"] = bin(item["mask"]).count("1")
    facts["named"] = sum(1 for item in facts.get("items", ()) if item["semantic"])
    return facts


def probe_container(data, row):
    """Container/signature facts for one programs.tsv row (one inflation)."""
    offset = int(row["payload_offset"], 16)
    profile, fingerprint, programs, raw = tr.load_program(data, offset, True)
    variant = int(row.get("variant_index") or 0)
    program, _fssm = programs[variant]
    profile2, program_kind, xdat_bytes, parts = dxil_parts(raw)
    if profile2 != profile:
        raise ValueError(f"profile mismatch {profile2} != {profile}")
    code = program.code
    sha = hashlib.sha256(code).hexdigest()
    facts = {
        "payload_offset": row["payload_offset"],
        "name": row.get("name", ""),
        "profile": profile,
        "stage": stage_of(profile),
        "program_kind": program_kind,
        "xdat_fingerprint": row.get("xdat_fingerprint") or fingerprint,
        "variant_index": variant,
        "xdat_bytes": xdat_bytes,
        "container_parts": sorted(tag.decode("ascii", "replace")
                                  for tag in parts),
        "code": code,
        "code_bytes": len(code),
        "code_sha256": sha,
        "row_code_sha256": row.get("code_sha256"),
        "sha_matches_row": (not row.get("code_sha256")
                            or row["code_sha256"] == sha),
    }
    for tag, key in ((b"ISG1", "isg1"), (b"OSG1", "osg1")):
        if tag in parts:
            try:
                facts[key] = signature(raw, parts[tag])
            except Exception as err:               # noqa: BLE001
                facts[key] = {"present": True, "elements": 0, "items": [],
                              "error": f"{type(err).__name__}: {err}"}
        else:
            facts[key] = {"present": False, "elements": 0, "items": [],
                          "error": "part absent"}
    return facts


# ------------------------------------------------------------------ GS decode
def sendmsg_ops(insts):
    """Decode every ``s_sendmsg`` into (offset, message, op, stream, text)."""
    out = []
    for inst in insts:
        if inst.name != "s_sendmsg":
            continue
        simm = inst.extra.get("simm16")
        if simm is None:
            out.append({"offset": inst.offset, "message": None, "op": None,
                        "stream": None, "text": inst.text(),
                        "decoded": False})
            continue
        message = simm & 0xF
        op = (simm >> 4) & 0x3
        stream = (simm >> 8) & 0x3
        out.append({
            "offset": inst.offset,
            "message": SENDMSG_MESSAGES.get(message, f"MSG_{message}"),
            "op": GS_OPS.get(op, f"GS_OP_{op}") if message in (2, 3) else None,
            "stream": stream,
            "text": inst.text(),
            "decoded": True,
        })
    return out


def exp_ops(insts):
    """Decode every ``exp`` into target/name/enable-mask/done facts."""
    out = []
    for inst in insts:
        if inst.name != "exp":
            continue
        target = inst.extra.get("target")
        enabled = inst.extra.get("en", 0)
        out.append({
            "offset": inst.offset,
            "target": target,
            "target_name": exp_target_name(target),
            "enabled": [bool((enabled >> i) & 1) for i in range(4)],
            "null": enabled == 0,
            "done": bool(inst.extra.get("done")),
            "compr": bool(inst.extra.get("compr")),
            "text": inst.text(),
        })
    return out


def exp_target_name(target):
    if target is None:
        return None
    if target < 8:
        return f"mrt{target}"
    if target == EXP_MRTZ:
        return "mrtz"
    if target == EXP_NULL:
        return "null"
    if target in EXP_POS:
        return f"pos{EXP_POS[target]}"
    if target == EXP_PRIM:
        return "prim"
    if 32 <= target < 64:
        return f"param{target - 32}"
    return f"target{target}"


def _is_backward_branch(inst):
    if not inst.name.startswith("s_branch") and not inst.name.startswith("s_cbranch"):
        return False
    for src in inst.srcs:
        if src.kind in ("const", "literal", "imm") and src.value & 0x80000000:
            return True
    return False


def gs_control(insts):
    """The decoded MSG_GS emit/cut/done structure of one GS program."""
    ops = sendmsg_ops(insts)
    exps = exp_ops(insts)
    emits = [op for op in ops if op["message"] == "MSG_GS"
             and op["op"] == "GS_OP_EMIT"]
    cuts = [op for op in ops if op["message"] == "MSG_GS"
            and op["op"] == "GS_OP_CUT"]
    emit_cuts = [op for op in ops if op["message"] == "MSG_GS"
                 and op["op"] == "GS_OP_EMIT_CUT"]
    dones = [op for op in ops if op["message"] == "MSG_GS_DONE"]
    other = [op for op in ops
             if op not in emits and op not in cuts and op not in emit_cuts
             and op not in dones]
    branches = [inst for inst in insts
                if inst.name.startswith("s_branch")
                or inst.name.startswith("s_cbranch")]
    backward = [inst for inst in branches if _is_backward_branch(inst)]
    first_emit = emits[0]["offset"] if emits else None
    last_cut = cuts[-1]["offset"] if cuts else None
    # A straight-line emit region cannot emit more vertices than it has EMITs.
    region_branches = [inst for inst in branches
                       if first_emit is not None and inst.offset >= first_emit
                       and (last_cut is None or inst.offset <= last_cut)]
    return {
        "sendmsg": ops,
        "emit": len(emits),
        "cut": len(cuts),
        "emit_cut": len(emit_cuts),
        "done": len(dones),
        "other_sendmsg": [op["text"] for op in other],
        "emit_offsets": [op["offset"] for op in emits],
        "cut_offsets": [op["offset"] for op in cuts],
        "done_offsets": [op["offset"] for op in dones],
        "exp": len(exps),
        "exp_targets": dict(Counter(op["target_name"] for op in exps).most_common()),
        "endpgm": sum(1 for inst in insts if inst.name == "s_endpgm"),
        "branches": len(branches),
        "backward_branches": len(backward),
        "emit_region_branches": len(region_branches),
        "present": bool(emits),
        "stream_out_only": bool(emits) and not exps,
        "emitted_vertices": (len(emits) + len(emit_cuts)
                             if not region_branches else None),
        "emitted_vertices_proven": not region_branches and bool(emits),
    }


def _ds_base(inst):
    """The LDS base vGPR index of a DS instruction, or None.

    The local decoder keeps DS operands in ``extra`` (``vaddr``/``vdata0``/
    ``vdata1``) rather than in ``srcs``; GDS forms are not LDS and are refused.
    """
    if inst.extra.get("gds"):
        return None
    value = inst.extra.get("vaddr")
    return value if isinstance(value, int) else None


def _ds_write_dwords(inst):
    """LDS dword offsets written by one ``ds_write*`` instruction, or None.

    ``None`` means "this write form is not proven here" and makes the ring
    layout unproven rather than guessed.
    """
    name = inst.name
    if name in DS_WRITE2_NAMES:
        unit = DS_WRITE2_NAMES[name]
        o0 = inst.extra.get("offset0")
        o1 = inst.extra.get("offset1")
        if o0 is None or o1 is None:
            return None
        return [(o0 * unit) // 4, (o1 * unit) // 4]
    if name in DS_WRITE_SINGLE:
        words, unit = DS_WRITE_SINGLE[name]
        offset = inst.extra.get("offset")
        if offset is None:
            return None
        base = (offset * unit) // 4
        return [base + k for k in range(words)]
    return None


def gs_ring_layout(insts, osg1):
    """Prove the GSVS stream-out ring layout from the writes before each EMIT.

    Returns ``{"proven": bool, "reason": str|None, ...evidence}``.  The layout
    is only proven when a single ring address register is written with a
    known per-lane immediate stride, the stride divides evenly by the number of
    emits, the per-vertex record is exactly four dwords per OSG1 element, and
    every masked component is written exactly once in its own slot.
    """
    elements = osg1.get("items") or []
    evidence = {
        "elements": len(elements),
        "per_vertex_dwords": None,
        "ring_lane_stride_bytes": None,
        "emit_groups": [],
        "slots": [],
    }
    if not elements:
        return {"proven": False, "reason": "no OSG1 elements", **evidence}

    # Split the instruction stream into the segment that precedes each EMIT.
    groups, current = [], []
    for inst in insts:
        if inst.name == "s_sendmsg":
            simm = inst.extra.get("simm16")
            if simm is not None and (simm & 0xF) == 2 and ((simm >> 4) & 3) in (2, 3):
                groups.append(current)
                current = []
                continue
        current.append(inst)
    if not groups:
        return {"proven": False, "reason": "no GS_OP_EMIT in the program",
                **evidence}

    bases = Counter()
    for group in groups:
        for inst in group:
            if inst.name.startswith("ds_write"):
                base = _ds_base(inst)
                if base is not None:
                    bases[base] += 1
    if not bases:
        return {"proven": False, "reason": "no LDS writes before GS_OP_EMIT",
                **evidence}
    if len(bases) > 1:
        return {"proven": False,
                "reason": (f"{len(bases)} distinct LDS base registers before "
                           f"GS_OP_EMIT: {sorted(bases)}"),
                **evidence}
    ring = next(iter(bases))

    # The ring address must be a per-lane immediate stride: v_mad_u32_u24.
    stride = None
    for inst in insts:
        if inst.name != "v_mad_u32_u24" or not inst.dst:
            continue
        if inst.dst[1] != ring or inst.dst[2] != 1:
            continue
        for src in inst.srcs:
            if src.kind in ("const", "literal", "imm"):
                stride = src.value
                break
        if stride is not None:
            break
    if stride is None:
        return {"proven": False,
                "reason": ("no v_mad_u32_u24 with an immediate multiplier "
                           "defines the ring address register"),
                **evidence}
    evidence["ring_lane_stride_bytes"] = stride
    emits = len(groups)
    if emits == 0 or stride % (emits * 4):
        return {"proven": False,
                "reason": (f"lane stride {stride} bytes is not {emits} whole "
                           "per-vertex records"),
                **evidence}
    per_vertex = stride // emits
    evidence["per_vertex_dwords"] = per_vertex // 4
    if per_vertex // 4 != 4 * len(elements):
        return {"proven": False,
                "reason": (f"per-vertex record is {per_vertex // 4} dwords but "
                           f"4 dwords x {len(elements)} OSG1 elements is "
                           f"{4 * len(elements)}"),
                **evidence}

    slots = []
    for index, item in enumerate(elements):
        mask = item["mask"]
        slots.append({
            "index": index,
            "semantic": item.get("semantic"),
            "semantic_index": item["semantic_index"],
            "system_value": item["system_value"],
            "component_type": item["component_type"],
            "register": item["register"],
            "mask": mask,
            "components": bin(mask).count("1"),
            "slot_dwords": 4 * index,
            "contiguous_low_mask": mask == (1 << bin(mask).count("1")) - 1,
        })
    evidence["slots"] = slots
    if not all(slot["contiguous_low_mask"] for slot in slots):
        return {"proven": False,
                "reason": ("an OSG1 element mask is not contiguous from "
                           "component 0, so a D3D12 stream-output start "
                           "component would have to be invented"),
                **evidence}

    expected = {}
    for slot in slots:
        for comp in range(slot["components"]):
            expected[slot["slot_dwords"] + comp] = (slot["index"], comp)
    written_any = set()
    for group_index, group in enumerate(groups):
        written = set()
        for inst in group:
            if not inst.name.startswith("ds_write"):
                continue
            base = _ds_base(inst)
            if base != ring:
                return {"proven": False,
                        "reason": (f"emit group {group_index} writes through a "
                                   f"different LDS base (v{base}) than v{ring}"),
                        **evidence}
            dwords = _ds_write_dwords(inst)
            if dwords is None:
                return {"proven": False,
                        "reason": (f"{inst.name} at +0x{inst.offset:04x} is not "
                                   "a proven LDS write form for the ring layout"),
                        **evidence}
            written.update(dwords)
        base_dword = group_index * (per_vertex // 4)
        local = set()
        for dword in written:
            if dword < base_dword or dword >= base_dword + per_vertex // 4:
                return {"proven": False,
                        "reason": (f"emit {group_index} writes dword {dword} "
                                   f"outside its {per_vertex // 4}-dword "
                                   "record"),
                        **evidence}
            local.add(dword - base_dword)
        missing = sorted(set(expected) - local)
        extra = sorted(local - set(expected))
        if missing or extra:
            return {"proven": False,
                    "reason": (f"emit {group_index} dwords do not match the "
                               f"masked OSG1 slots (missing {missing}, extra "
                               f"{extra})"),
                    **evidence}
        written_any.add(group_index)
        evidence["emit_groups"].append({
            "index": group_index,
            "dwords": sorted(local),
            "writes": sum(1 for inst in group if inst.name.startswith("ds_write")),
        })
    evidence["proven_dwords"] = sorted(expected)
    return {"proven": True, "reason": None, **evidence}


def gs_input_reads(insts, isg1):
    """Decode the LDS input reads against the packed ISG1 component order."""
    elements = isg1.get("items") or []
    packed = []
    offset = 0
    for item in elements:
        for comp in range(bin(item["mask"]).count("1")):
            packed.append((offset + comp, item.get("semantic"),
                           item["semantic_index"], item["system_value"], comp))
        offset += bin(item["mask"]).count("1")
    read_dwords = Counter()
    base_registers = set()
    for inst in insts:
        if not inst.name.startswith("ds_read"):
            continue
        base = _ds_base(inst)
        if base is None:
            continue
        if inst.name in ("ds_read2_b32", "ds_read2st64_b32"):
            unit = 4 if inst.name == "ds_read2_b32" else 256
            for key in ("offset0", "offset1"):
                value = inst.extra.get(key)
                if value is not None:
                    read_dwords[(value * unit) // 4] += 1
        else:
            value = inst.extra.get("offset")
            if value is not None:
                read_dwords[value // 4] += 1
        base_registers.add(base)
    covered = sorted(dword for dword in read_dwords if dword < offset)
    unresolved = sorted(dword for dword in read_dwords if dword >= offset)
    return {
        "packed_dwords": offset,
        "read_dwords": dict(sorted(read_dwords.items())),
        "read_dwords_in_record": covered,
        "read_dwords_outside_record": unresolved,
        "components_read": len(covered),
        "components_declared": offset,
        "all_reads_in_record": not unresolved,
        "layout_resolved": bool(elements) and not unresolved,
        "packed_order": [
            {"dword": dword, "semantic": semantic, "semantic_index": index,
             "system_value": sv, "component": comp}
            for dword, semantic, index, sv, comp in packed],
        "base_register_count": len(base_registers),
    }


# ------------------------------------------------------------------ MS decode
def ngg_control(insts):
    """The decoded RDNA2 NGG (MS_GS_ALLOC_REQ + exp prim/pos/param) shape."""
    ops = sendmsg_ops(insts)
    exps = exp_ops(insts)
    alloc = [op for op in ops if op["message"] == "MSG_GS_ALLOC_REQ"]
    prim = [op for op in exps if op["target"] == EXP_PRIM]
    positions = Counter(op["target_name"] for op in exps
                        if op["target"] in EXP_POS)
    params = Counter(int(op["target_name"][5:]) for op in exps
                     if op["target_name"].startswith("param"))
    null_positions = [op for op in exps if op["target"] in EXP_POS and op["null"]]
    real_positions = [op for op in exps if op["target"] in EXP_POS
                      and not op["null"]]
    null_prims = [op for op in prim if op["null"]]
    return {
        "sendmsg": ops,
        "alloc_req": len(alloc),
        "alloc_offsets": [op["offset"] for op in alloc],
        "exp": len(exps),
        "prim": len(prim),
        "prim_null": len(null_prims),
        "prim_targets": [op["offset"] for op in prim],
        "positions": dict(positions.most_common()),
        "params": dict(sorted(params.items())),
        "param_targets": sorted(params),
        "param_max": max(params) if params else None,
        "null_positions": len(null_positions),
        "real_positions": len(real_positions),
        "exp_after_alloc": all(op["offset"] > alloc[0]["offset"]
                               for op in exps) if alloc and exps else None,
        "endpgm": sum(1 for inst in insts if inst.name == "s_endpgm"),
        "present": bool(alloc),
        "ngg_shape": bool(alloc) and bool(prim),
    }


def ngg_output_shape(osg1, ngg):
    """Measure the NGG output shape against the OSG1 elements.

    The container does not declare which ``exp paramN`` target carries which
    OSG1 element, so only the *count* relation is measured.  ``mapping_proven``
    is therefore always false: a mesh lowering needs that assignment.
    """
    elements = osg1.get("items") or []
    position_registers = sorted({item["register"] for item in elements
                                 if item["system_value"] == POSITION_SV})
    clip_registers = sorted({item["register"] for item in elements
                             if item["system_value"] in CLIP_CULL_SV})
    non_position = sorted({item["register"] for item in elements
                           if item["system_value"] not in (POSITION_SV,)})
    param_targets = ngg.get("param_targets") or []
    count_consistent = sorted(param_targets) == list(range(len(non_position)))
    pos_targets = sorted(name for name in (ngg.get("positions") or {}))
    return {
        "elements": len(elements),
        "position_registers": position_registers,
        "clip_cull_registers": clip_registers,
        "non_position_registers": non_position,
        "param_targets": param_targets,
        "param_count": len(param_targets),
        "position_targets": pos_targets,
        "param_count_matches_registers": count_consistent,
        "clip_targets_match": (bool(clip_registers) == ("pos1" in pos_targets)),
        "mapping_proven": False,
        "mapping_note": ("no container record declares the exp paramN to OSG1 "
                         "element/register assignment; only the target count is "
                         "measured"),
    }


# ------------------------------------------------------------- HLSL scaffolding
def _ident(text: str, index: int, used: set) -> str:
    base = re.sub(r"[^0-9A-Za-z_]", "", (text or "attr").lower()) or "attr"
    if base.startswith("sv_"):
        base = base[3:]
    base = base.rstrip("0123456789") or "attr"
    name = f"{base}{index}" if index else base
    while name in used:
        name += "_"
    used.add(name)
    return name


def _hlsl_type(component_type: int, components: int, code_prefix: str):
    scalar = COMPONENT_TYPES.get(component_type)
    if scalar is None:
        return None, _ref(f"{code_prefix}.unsupported_component_type",
                          f"signature component type {component_type} is not "
                          "mapped to an HLSL type")
    width = VECTOR_WIDTHS.get(components)
    if width is None:
        return None, _ref(f"{code_prefix}.unsupported_component_count",
                          f"{components} components is not an HLSL vector width")
    return f"{scalar}{width}", None


def _struct(name: str, items, code_prefix: str):
    """Build ``struct name { ... };`` from signature elements."""
    used, lines, refusals = set(), [], []
    for index, item in enumerate(items):
        semantic = item.get("hlsl_semantic") or item.get("semantic") or "ATTR"
        member = _ident(semantic, item["semantic_index"], used)
        htype, refusal = _hlsl_type(item["component_type"], item["components"],
                                    code_prefix)
        if refusal:
            refusals.append(refusal)
            continue
        hlsl_semantic = (item.get("hlsl_semantic")
                         or f"{semantic.upper()}{item['semantic_index']}")
        lines.append(f"    {htype} {member} : {hlsl_semantic};")
    return f"struct {name}\n{{\n" + "\n".join(lines) + "\n};", refusals


def _dxc_validate(dxc, hlsl: str, profile: str):
    """Compile one module with dxc; returns a validation record."""
    if not dxc:
        return {"validated": False, "tool": None,
                "detail": "no dxc supplied; module was not compiled"}
    argv = [str(dxc), "-nologo", "-T", profile, "-E", "main"]
    # Native 16-bit signature components need 16-bit types; dxc only allows
    # -enable-16bit-types from shader model 6.2 on.
    if "half" in hlsl:
        profile = {"gs_6_0": "gs_6_2", "ms_6_5": "ms_6_5"}.get(profile, profile)
        argv[3] = profile
        argv.append("-enable-16bit-types")
    with tempfile.TemporaryDirectory() as tmp:
        source = Path(tmp) / "module.hlsl"
        source.write_text(hlsl, encoding="utf-8")
        argv.append(str(source))
        try:
            proc = subprocess.run(argv, capture_output=True, text=True,
                                  encoding="utf-8", errors="replace", timeout=120)
        except Exception as err:                   # noqa: BLE001
            return {"validated": False, "tool": "dxc",
                    "detail": f"dxc invocation failed: {type(err).__name__}: {err}"}
    lines = (proc.stdout + proc.stderr).strip().splitlines()
    errors = [line for line in lines if "error:" in line]
    detail = errors[0] if errors else (lines[-1] if lines else "")
    if proc.returncode == 0:
        return {"validated": True, "tool": "dxc", "profile": profile,
                "detail": "dxc exit 0"}
    return {"validated": False, "tool": "dxc", "profile": profile,
            "detail": f"dxc exit {proc.returncode}: {detail}"}


# ---------------------------------------------------------------- GS lowering
def _check_stream_output(declaration, layout):
    """Compare a supplied SO declaration against the proven ring layout."""
    slots = layout.get("slots") or []
    if not isinstance(declaration, list):
        return None, _ref("gs.stream_output_declaration_unresolved",
                          "stream_output must be a list of entries")
    if len(declaration) != len(slots):
        return None, _ref(
            "gs.stream_output_declaration_mismatch",
            f"stream_output has {len(declaration)} entries but the proven "
            f"layout has {len(slots)} elements")
    stride = 4 * len(slots) * 4
    normalized = []
    for index, (entry, slot) in enumerate(zip(declaration, slots)):
        if not isinstance(entry, dict):
            return None, _ref("gs.stream_output_declaration_mismatch",
                              f"stream_output[{index}] is not an object")
        expected = {
            "semantic": slot["semantic"],
            "semantic_index": slot["semantic_index"],
            "component_count": slot["components"],
            "start_component": 0,
            "offset": slot["slot_dwords"] * 4,
            "output_slot": 0,
            "buffer_slot": 0,
        }
        for key, want in expected.items():
            if key in entry and entry[key] != want:
                return None, _ref(
                    "gs.stream_output_declaration_mismatch",
                    f"stream_output[{index}].{key} is {entry[key]!r} but the "
                    f"proven layout requires {want!r}")
        normalized.append({**expected, **{k: entry[k] for k in expected
                                          if k in entry}})
    return {"entries": normalized, "stride": stride}, None


def lower_geometry(evidence, declarations=None, body=None, dxc=None):
    """Lower one decoded stream-out geometry program, or refuse by name."""
    refusals = []
    control = evidence.get("control") or {}
    layout = evidence.get("stream_layout") or {}
    reads = evidence.get("input_reads") or {}
    osg1 = evidence.get("osg1") or {}
    isg1 = evidence.get("isg1") or {}

    if not evidence.get("decoded"):
        refusals.append(_ref("gs.code_not_decoded",
                             evidence.get("refusal") or "native code not decoded",
                             "translator_admission"))
    if not control.get("present"):
        refusals.append(_ref("gs.not_stream_out",
                             "no s_sendmsg sendmsg(MSG_GS, GS_OP_EMIT) in the "
                             "program; this is not a stream-out geometry program"))
    if not layout.get("proven"):
        refusals.append(_ref("gs.stream_layout_unproven",
                             layout.get("reason") or "ring layout not proven"))
    if not reads.get("layout_resolved"):
        refusals.append(_ref(
            "gs.input_layout_unresolved",
            f"ISG1 packed record is {reads.get('packed_dwords')} dwords but "
            f"reads touch dwords {reads.get('read_dwords_outside_record')} "
            "outside it"))

    declaration = dict(declarations or {})
    missing = [key for key in GS_DECLARATION_KEYS
               if declaration.get(key) in (None, [], "")]
    for key in missing:
        refusals.append(_ref(GS_DECLARATION_CODES[key],
                             _gs_missing_detail(key, evidence), "pso_path"))

    stream_output = None
    if "stream_output" not in missing:
        stream_output, refusal = _check_stream_output(
            declaration["stream_output"], layout)
        if refusal:
            refusals.append(refusal)
    if "input_primitive" not in missing:
        primitive = declaration["input_primitive"]
        if primitive not in GS_INPUT_PRIMITIVES:
            refusals.append(_ref("gs.input_topology_invalid",
                                 f"input_primitive {primitive!r} is not one of "
                                 f"{sorted(GS_INPUT_PRIMITIVES)}"))
        elif GS_INPUT_PRIMITIVES[primitive] < reads.get("base_register_count", 0):
            refusals.append(_ref(
                "gs.input_topology_too_small",
                f"{primitive} input supplies "
                f"{GS_INPUT_PRIMITIVES[primitive]} vertices but the program "
                f"addresses {reads.get('base_register_count')} input vertices"))
    if "output_topology" not in missing:
        topology = declaration["output_topology"]
        if topology not in GS_OUTPUT_TOPOLOGIES:
            refusals.append(_ref("gs.output_topology_invalid",
                                 f"output_topology {topology!r} is not one of "
                                 f"{list(GS_OUTPUT_TOPOLOGIES)}"))
    if "max_vertex_count" not in missing:
        count = declaration["max_vertex_count"]
        emitted = control.get("emitted_vertices")
        if not isinstance(count, int) or count < 1:
            refusals.append(_ref("gs.max_vertex_count_invalid",
                                 f"max_vertex_count {count!r} is not a positive "
                                 "integer"))
        elif emitted is not None and count < emitted:
            refusals.append(_ref(
                "gs.max_vertex_count_too_small",
                f"max_vertex_count {count} is below the {emitted} vertices the "
                "native program emits per invocation"))
    if body is None:
        refusals.append(_ref(
            "gs.body_not_lowered",
            "the native instruction body is not lowered by the compute "
            "translator; a lowered body must be supplied explicitly",
            "translator_admission"))

    if refusals:
        return {"status": "refused", "refusals": refusals,
                "missing_declarations": missing, "hlsl": None,
                "stream_output": stream_output, "validation": None,
                "documented_gaps": []}

    input_primitive = declaration["input_primitive"]
    input_count = GS_INPUT_PRIMITIVES[input_primitive]
    input_struct, refusals = _struct("GSInput", isg1.get("items") or [], "gs")
    if refusals:
        return {"status": "refused", "refusals": refusals,
                "missing_declarations": [], "hlsl": None,
                "stream_output": stream_output, "validation": None,
                "documented_gaps": []}
    output_struct, refusals = _struct("GSOutput", osg1.get("items") or [], "gs")
    if refusals:
        return {"status": "refused", "refusals": refusals,
                "missing_declarations": [], "hlsl": None,
                "stream_output": stream_output, "validation": None,
                "documented_gaps": []}

    topology = declaration["output_topology"]
    stream_type = {"point": "PointStream", "line": "LineStream",
                   "triangle": "TriangleStream"}[topology]
    lines = [
        "// GS module lowered from measured stage semantics "
        f"({SCHEMA}).",
        "// Every declaration below comes from the supplied, externally proven",
        "// record; nothing is inferred from the stage name.",
        "// native: " + (evidence.get("name") or "<unnamed>"),
        "// code_sha256: " + (evidence.get("code_sha256") or "<none>"),
        "// sendmsg: " + _sendmsg_summary(control),
        "// ring: " + _ring_summary(layout),
        "// body provenance: " + str((body or {}).get("source", "supplied")),
        input_struct,
        "",
        output_struct,
        "",
        f"[maxvertexcount({declaration['max_vertex_count']})]",
        f"void main({input_primitive} GSInput input[{input_count}],",
        f"          inout {stream_type}<GSOutput> stream)",
        "{",
        (body or {}).get("hlsl", "").rstrip(),
        "}",
        "",
    ]
    hlsl = "\n".join(lines)
    validation = _dxc_validate(dxc, hlsl, "gs_6_0")
    return {"status": "translated", "refusals": [], "missing_declarations": [],
            "hlsl": hlsl, "stream_output": stream_output,
            "validation": validation, "documented_gaps": []}


def _gs_missing_detail(key, evidence):
    control = evidence.get("control") or {}
    reads = evidence.get("input_reads") or {}
    layout = evidence.get("stream_layout") or {}
    if key == "input_primitive":
        return (f"the container carries no input primitive topology; the "
                f"program addresses {reads.get('base_register_count')} input "
                "vertex records")
    if key == "output_topology":
        return (f"no [outputtopology] is carried; the program emits "
                f"{control.get('emit')} vertices and {control.get('cut')} "
                "cut(s), which does not distinguish point/line/triangle")
    if key == "max_vertex_count":
        return ("no [maxvertexcount] attribute is carried (no DXIL bitcode); "
                f"the native program emits {control.get('emitted_vertices')} "
                "vertices per invocation")
    if key == "stream_output":
        return ("no SODecl part or stream-output record is carried; the proven "
                f"ring layout is {layout.get('per_vertex_dwords')} dwords per "
                "vertex but the D3D12 declaration is PSO state")
    return f"{key} is not carried in the container"


def _sendmsg_summary(control):
    parts = []
    for key, label in (("emit", "GS_OP_EMIT"), ("cut", "GS_OP_CUT"),
                       ("emit_cut", "GS_OP_EMIT_CUT"),
                       ("done", "MSG_GS_DONE")):
        if control.get(key):
            parts.append(f"{control[key]}x{label}")
    return ", ".join(parts) or "none"


def _ring_summary(layout):
    if not layout.get("proven"):
        return f"unproven ({layout.get('reason')})"
    slots = ", ".join(
        f"[{slot['slot_dwords']}..{slot['slot_dwords'] + slot['components'] - 1}]"
        f"={slot.get('semantic')}{slot['semantic_index']}"
        for slot in layout["slots"])
    return (f"proven {layout['per_vertex_dwords']} dwords/vertex "
            f"(lane stride {layout['ring_lane_stride_bytes']} bytes, "
            f"{len(layout['emit_groups'])} vertices): {slots}")


# ---------------------------------------------------------------- MS lowering
def lower_mesh(evidence, declarations=None, body=None, dxc=None,
               ngg_fallback=False):
    """Lower one decoded RDNA2 NGG program to a mesh shader, or refuse.

    With ``ngg_fallback`` and no supplied body, ``ngg_ms`` lowers the canonical
    NGG shape (alloc counts, exp prim indices, exp pos/param vertex exports)
    into a labelled ``ngg-shape-v1`` body.  That is a shape/PSO path: the
    per-lane arithmetic payload is not translated.
    """
    refusals = []
    control = evidence.get("control") or {}
    shape = evidence.get("output_shape") or {}
    osg1 = evidence.get("osg1") or {}

    # Facts that are missing but are body-level rather than module-shape-level:
    # a supplied body is the author's assertion of them, so they are reported
    # on every result instead of blocking the module.
    gaps = []
    if not shape.get("mapping_proven"):
        gaps.append({"code": "ms.export_mapping_unresolved",
                     "detail": shape.get("mapping_note") or
                     "exp paramN to OSG1 assignment is not declared"})
    gaps.append({"code": "ms.amplification_payload_absent",
                 "detail": ("no amplification container and no payload "
                            "signature part exist in this archive; a plain "
                            "mesh shader needs none, but a DispatchMesh/AS "
                            "pairing cannot be described")})

    if not evidence.get("decoded"):
        refusals.append(_ref("ms.code_not_decoded",
                             evidence.get("refusal") or "native code not decoded",
                             "translator_admission"))
    if not control.get("present"):
        refusals.append(_ref(
            "ms.not_ngg",
            "no s_sendmsg sendmsg(MSG_GS_ALLOC_REQ); this is not the RDNA2 "
            "NGG lowering"))
    if not control.get("prim"):
        refusals.append(_ref("ms.no_prim_export",
                             "no exp prim primitive export in the program"))

    declaration = dict(declarations or {})
    keys = MS_NGG_KEYS if (ngg_fallback and body is None) else MS_DECLARATION_KEYS
    missing = [key for key in keys
               if declaration.get(key) in (None, [], "")]
    for key in missing:
        refusals.append(_ref(MS_DECLARATION_CODES.get(
                                 key, "ms.ngg_runtime_metadata_missing"),
                             _ms_missing_detail(key, evidence), "pso_path"))

    if "numthreads" not in missing:
        threads = declaration["numthreads"]
        if (not isinstance(threads, (list, tuple)) or len(threads) != 3
                or not all(isinstance(v, int) and v > 0 for v in threads)):
            refusals.append(_ref("ms.launch_shape_invalid",
                                 f"numthreads {threads!r} is not three positive "
                                 "integers"))
        elif threads[0] * threads[1] * threads[2] > 128:
            refusals.append(_ref("ms.launch_shape_invalid",
                                 f"numthreads {list(threads)} exceeds the "
                                 "D3D12 mesh thread-group limit of 128"))
    if "output_topology" not in missing:
        topology = declaration["output_topology"]
        if topology not in MS_OUTPUT_TOPOLOGIES:
            refusals.append(_ref("ms.output_topology_invalid",
                                 f"output_topology {topology!r} is not one of "
                                 f"{list(MS_OUTPUT_TOPOLOGIES)}"))
    for key in ("max_vertices", "max_primitives"):
        if key in missing:
            continue
        value = declaration[key]
        if not isinstance(value, int) or value < 1:
            refusals.append(_ref("ms.max_output_counts_invalid",
                                 f"{key} {value!r} is not a positive integer"))
    if body is None and not ngg_fallback:
        refusals.append(_ref(
            "ms.body_not_lowered",
            "the native instruction body is not lowered by the compute "
            "translator; a supplied body or --ngg-fallback is required",
            "translator_admission"))

    if refusals:
        return {"status": "refused", "refusals": refusals,
                "missing_declarations": missing, "hlsl": None,
                "validation": None, "documented_gaps": gaps}

    output_struct, refusals = _struct("MSOutput", osg1.get("items") or [], "ms")
    if refusals:
        return {"status": "refused", "refusals": refusals,
                "missing_declarations": [], "hlsl": None, "validation": None,
                "documented_gaps": gaps}
    # The same identifier walk _struct uses, so the shape body addresses the
    # exact members the emitted struct declares.
    used, members = set(), []
    for item in osg1.get("items") or []:
        semantic = item.get("hlsl_semantic") or item.get("semantic") or "ATTR"
        member = _ident(semantic, item["semantic_index"], used)
        htype, _refusal = _hlsl_type(item["component_type"], item["components"],
                                     "ms")
        members.append((member, (htype or "uint")[:-1] if htype and htype[-1].isdigit()
                        else (htype or "uint"),
                        item["components"]))
    threads = declaration["numthreads"]
    topology = declaration["output_topology"]
    primitive_type = {"point": "uint1", "line": "uint2", "triangle": "uint3"}[
        topology]
    body_source = "supplied"
    body_hlsl = (body or {}).get("hlsl", "")
    shape_lowering = None
    status = "translated"
    if body is None:
        shape_lowering = ngg_ms.lower_ngg({**evidence, "_members": members},
                                          declaration)
        if shape_lowering["status"] != "shape":
            return {"status": "refused",
                    "refusals": shape_lowering["refusals"],
                    "missing_declarations": [],
                    "hlsl": None, "validation": None,
                    "documented_gaps": gaps + [{
                        "code": "ms.ngg_shape_refused",
                        "detail": "the canonical NGG shape could not be lowered"}],
                    "shape_lowering": shape_lowering}
        body_hlsl = shape_lowering["hlsl_body"]
        body_source = f"{ngg_ms.GATE}: native fallback (payload not lowered)"
        status = "shape"
    columns = shape_lowering["stage_columns"] if shape_lowering else 4 * max(
        1, len(osg1.get("items") or []))
    lines = [
        "// MS module lowered from measured RDNA2 NGG stage semantics "
        f"({SCHEMA}).",
        "// NGG (MSG_GS_ALLOC_REQ + exp prim/pos/param) is the pre-mesh",
        "// hardware lowering; the launch shape and topology below come from",
        "// the supplied, externally proven record, not from the container.",
        "// native: " + (evidence.get("name") or "<unnamed>"),
        "// code_sha256: " + (evidence.get("code_sha256") or "<none>"),
        "// ngg: " + _ngg_summary(control),
        "// body provenance: " + body_source,
    ]
    if shape_lowering:
        lines += [
            f"// {ngg_ms.MARKER} gate={ngg_ms.GATE} "
            f"semantic_equivalence=false",
            "// shape: " + (shape_lowering.get("summary") or ""),
            "// counts: runtime metadata vertex_count="
            f"{declaration.get('vertex_count')} primitive_count="
            f"{declaration.get('primitive_count')} (native m0 composition "
            "decoded, values not lowered)",
            "// 2x32 Wave64-on-32: one 64-thread group, two 32-lane halves,",
            "// groupshared ballot/readlane, no wave intrinsic.",
            "// UNRESOLVED PAYLOAD: "
            f"{shape_lowering['payload_unresolved']} of "
            f"{shape_lowering['payload_components']} exported components are "
            "not constant-folded and are written as 0.",
        ]
    lines += [
        output_struct,
        "",
        ngg_ms.prelude(columns) if shape_lowering else "",
        f"[numthreads({threads[0]}, {threads[1]}, {threads[2]})]",
        f"[outputtopology(\"{topology}\")]",
        "void main(uint3 gtid : SV_GroupThreadID,",
        f"          out vertices MSOutput verts[{declaration['max_vertices']}],",
        f"          out indices {primitive_type} prims"
        f"[{declaration['max_primitives']}])",
        "{",
        body_hlsl.rstrip(),
        "}",
        "",
    ]
    hlsl = "\n".join(lines)
    validation = _dxc_validate(dxc, hlsl, "ms_6_5")
    result = {"status": status, "refusals": [], "missing_declarations": [],
              "hlsl": hlsl, "validation": validation,
              "documented_gaps": gaps,
              "gate": ngg_ms.GATE if shape_lowering else "supplied-body",
              "semantic_equivalence": False if shape_lowering else None}
    if shape_lowering:
        result["shape_lowering"] = shape_lowering
    return result


def _ms_missing_detail(key, evidence):
    control = evidence.get("control") or {}
    if key == "numthreads":
        return ("MSG_GS_ALLOC_REQ requests an NGG wave; the original "
                "[numthreads] thread-group shape (and therefore "
                "SV_GroupThreadID) is not carried in the NOBC container")
    if key == "output_topology":
        return (f"no [outputtopology] is carried; {control.get('prim')} exp "
                "prim exports do not declare point/line/triangle")
    if key in ("max_vertices", "max_primitives"):
        return ("the NGG export counts are dynamic (loop bounds come from "
                "constant buffers); the D3D12 max vertex/primitive bounds are "
                "PSO state and are not carried in the container")
    if key == "vertex_count":
        return ("the native vertex count is computed from a draw-args buffer "
                "(s_buffer_load_dwordx2 -> s26/s8) and is not lowered; the "
                "shape fallback takes it as runtime metadata")
    if key == "primitive_count":
        return ("the native primitive count is computed from a draw-args buffer "
                "and is not lowered; the shape fallback takes it as runtime "
                "metadata")
    return f"{key} is not carried in the container"


def _ngg_summary(control):
    return (f"{control.get('alloc_req')}x MSG_GS_ALLOC_REQ, "
            f"{control.get('prim')}x exp prim, "
            f"pos {control.get('positions')}, "
            f"param targets {control.get('param_targets')}, "
            f"{control.get('null_positions')} null pos exports")


# ------------------------------------------------------------------- driver
def gs_evidence(facts, decoded):
    insts = decoded.get("instructions") or []
    control = gs_control(insts)
    return {
        "stage": "gs",
        "payload_offset": facts["payload_offset"],
        "name": facts["name"],
        "profile": facts["profile"],
        "code_sha256": facts["code_sha256"],
        "code_bytes": facts["code_bytes"],
        "container_parts": facts["container_parts"],
        "decoded": decoded["decoded"],
        "instructions": decoded["count"],
        "refusal": decoded.get("refusal"),
        "isg1": {"elements": facts["isg1"]["elements"],
                 "items": facts["isg1"].get("items") or []},
        "osg1": {"elements": facts["osg1"]["elements"],
                 "items": facts["osg1"].get("items") or []},
        "control": control,
        "stream_layout": gs_ring_layout(insts, facts["osg1"]),
        "input_reads": gs_input_reads(insts, facts["isg1"]),
        "wave64_markers": mesh_gs.wave64_markers(
            [[inst.offset, inst.size, inst.text()] for inst in insts]),
    }


def ms_evidence(facts, decoded):
    insts = decoded.get("instructions") or []
    control = ngg_control(insts)
    return {
        "stage": "ms",
        "payload_offset": facts["payload_offset"],
        "name": facts["name"],
        "profile": facts["profile"],
        "code_sha256": facts["code_sha256"],
        "code_bytes": facts["code_bytes"],
        "container_parts": facts["container_parts"],
        "decoded": decoded["decoded"],
        "instructions": decoded["count"],
        "refusal": decoded.get("refusal"),
        "isg1": {"elements": facts["isg1"]["elements"],
                 "items": facts["isg1"].get("items") or []},
        "osg1": {"elements": facts["osg1"]["elements"],
                 "items": facts["osg1"].get("items") or []},
        "control": control,
        "_instructions": insts,
        "output_shape": ngg_output_shape(facts["osg1"], control),
        "wave64_markers": mesh_gs.wave64_markers(
            [[inst.offset, inst.size, inst.text()] for inst in insts]),
    }


def load_declarations(path, stage):
    """External declaration records keyed by code_sha256 or ``"*"``."""
    if not path:
        return {}
    payload = json.loads(Path(path).read_text(encoding="utf-8"))
    stage_map = payload.get(stage) or {}
    if not isinstance(stage_map, dict):
        raise ValueError(f"declarations for {stage} must be an object")
    return stage_map


def load_bodies(path, stage):
    if not path:
        return {}
    payload = json.loads(Path(path).read_text(encoding="utf-8"))
    stage_map = payload.get(stage) or {}
    if not isinstance(stage_map, dict):
        raise ValueError(f"bodies for {stage} must be an object")
    return stage_map


def _body_for(bodies, sha):
    entry = bodies.get(sha, bodies.get("*"))
    if entry is None:
        return None
    if isinstance(entry, str):
        return {"hlsl": entry, "source": "external-authored"}
    if isinstance(entry, dict) and entry.get("hlsl"):
        return {"hlsl": entry["hlsl"],
                "source": entry.get("source", "external-authored")}
    return None


def _decl_for(declarations, sha):
    entry = declarations.get(sha, declarations.get("*"))
    return entry if isinstance(entry, dict) else None


def lower_stage(stage, evidence, declarations=None, bodies=None, dxc=None,
                ngg_fallback=False):
    sha = evidence["code_sha256"]
    declaration = _decl_for(declarations or {}, sha)
    body = _body_for(bodies or {}, sha)
    if stage == "gs":
        return lower_geometry(evidence, declaration, body, dxc)
    return lower_mesh(evidence, declaration, body, dxc, ngg_fallback)


def run_stage(stage, archive: Path, rows, limit: int = 0,
              declarations=None, bodies=None, dxc=None, ngg_fallback=False):
    """Measure and lower every unique program of one stage."""
    native_rows = [r for r in rows if stage_of(r["profile"]) == stage]
    unique = mesh_gs.unique_programs(rows, stage)
    if limit:
        unique = unique[:limit]
    records = []
    with archive.open("rb") as file, mmap.mmap(file.fileno(), 0,
                                               access=mmap.ACCESS_READ) as data:
        for row in unique:
            facts = probe_container(data, row)
            # `unique` is already deduplicated by code sha, so a cache would
            # never hit; decoding per row keeps the whole instruction corpus
            # out of memory on a 4,756-program stage.
            decoded = decode_code(facts["code"])
            evidence = (gs_evidence(facts, decoded) if stage == "gs"
                        else ms_evidence(facts, decoded))
            lowering = lower_stage(stage, evidence, declarations, bodies, dxc,
                                   ngg_fallback)
            records.append({
                "payload_offset": facts["payload_offset"],
                "name": facts["name"],
                "profile": facts["profile"],
                "code_sha256": facts["code_sha256"],
                "code_bytes": facts["code_bytes"],
                "sha_matches_row": facts["sha_matches_row"],
                "container_parts": facts["container_parts"],
                "decoded": evidence["decoded"],
                "instructions": evidence["instructions"],
                "isg1_elements": evidence["isg1"]["elements"],
                "osg1_elements": evidence["osg1"]["elements"],
                "wave64_markers": evidence["wave64_markers"],
                "stage_evidence": _compact_evidence(stage, evidence),
                "lowering": lowering,
            })
    return {
        "stage": stage,
        "stage_label": stage_label(stage),
        "native_programs": len(native_rows),
        "unique_programs": len(unique),
        "records": records,
    }, {"evidence": {r["code_sha256"]: r for r in records}}


def _compact_evidence(stage, evidence):
    """The report-facing evidence (full instruction text is not stored)."""
    control = dict(evidence["control"])
    control.pop("sendmsg", None)
    control.pop("other_sendmsg", None)
    entry = {"control": control,
             "isg1": evidence["isg1"],
             "osg1": evidence["osg1"]}
    if stage == "gs":
        entry["stream_layout"] = evidence["stream_layout"]
        entry["input_reads"] = evidence["input_reads"]
    else:
        entry["output_shape"] = evidence["output_shape"]
    return entry


def summarise(stage_data):
    stage, records = stage_data["stage"], stage_data["records"]
    refusal_codes = Counter()
    gap_codes = Counter()
    translated = validated = shape_lowered = shape_validated = 0
    payload_components = payload_resolved = m0_canonical = 0
    for record in records:
        lowering = record["lowering"]
        if lowering["status"] == "translated":
            translated += 1
            if (lowering.get("validation") or {}).get("validated"):
                validated += 1
        elif lowering["status"] == "shape":
            shape_lowered += 1
            if (lowering.get("validation") or {}).get("validated"):
                shape_validated += 1
        shape_info = lowering.get("shape_lowering") or {}
        if shape_info:
            payload_components += shape_info.get("payload_components") or 0
            payload_resolved += shape_info.get("payload_resolved") or 0
            if (shape_info.get("m0") or {}).get("canonical"):
                m0_canonical += 1
        # Count programs per code, not refusal entries per program: two
        # declaration keys (max_vertices/max_primitives) share one code.
        for code in {refusal["code"] for refusal in lowering["refusals"]}:
            refusal_codes[code] += 1
        for gap in lowering.get("documented_gaps") or ():
            gap_codes[gap["code"]] += 1
    summary = {
        "native_programs": stage_data["native_programs"],
        "unique_programs": stage_data["unique_programs"],
        "decoded": sum(1 for r in records if r["decoded"]),
        "translated": translated,
        "validated": validated,
        "shape_lowered": shape_lowered,
        "shape_validated": shape_validated,
        "shape_payload_components": payload_components,
        "shape_payload_resolved": payload_resolved,
        "ngg_m0_canonical": m0_canonical,
        "refused": sum(1 for r in records if r["lowering"]["status"] == "refused"),
        "refusal_codes": dict(refusal_codes.most_common()),
        "documented_gaps": dict(gap_codes.most_common()),
        "wave64_marked": sum(1 for r in records if r["wave64_markers"]),
        "sha_mismatch": sum(1 for r in records if not r["sha_matches_row"]),
    }
    if stage == "gs":
        summary.update({
            "stream_out_only": sum(
                1 for r in records
                if r["stage_evidence"]["control"].get("stream_out_only")),
            "stream_layout_proven": sum(
                1 for r in records
                if r["stage_evidence"]["stream_layout"].get("proven")),
            "emitted_vertices": dict(Counter(
                r["stage_evidence"]["control"].get("emitted_vertices")
                for r in records).most_common()),
            "ring_lane_stride_bytes": dict(Counter(
                r["stage_evidence"]["stream_layout"].get(
                    "ring_lane_stride_bytes") for r in records).most_common()),
            "per_vertex_dwords": dict(Counter(
                r["stage_evidence"]["stream_layout"].get("per_vertex_dwords")
                for r in records).most_common()),
            "input_read_dwords": dict(Counter(
                ",".join(str(dword) for dword in
                         sorted(r["stage_evidence"]["input_reads"]["read_dwords"]))
                for r in records).most_common()),
            "osg1_element_counts": dict(Counter(
                r["osg1_elements"] for r in records).most_common()),
            "isg1_element_counts": dict(Counter(
                r["isg1_elements"] for r in records).most_common()),
            "sendmsg": _gs_sendmsg_hist(records),
        })
    else:
        summary.update({
            "ngg_shape": sum(
                1 for r in records
                if r["stage_evidence"]["control"].get("ngg_shape")),
            "alloc_req": dict(Counter(
                r["stage_evidence"]["control"].get("alloc_req")
                for r in records).most_common()),
            "prim_exports": dict(Counter(
                r["stage_evidence"]["control"].get("prim")
                for r in records).most_common()),
            "position_targets": dict(Counter(
                ",".join(sorted(r["stage_evidence"]["control"].get("positions")
                                or {}))
                for r in records).most_common(10)),
            "param_target_max": dict(Counter(
                r["stage_evidence"]["control"].get("param_max")
                for r in records).most_common(10)),
            "null_position_exports": dict(Counter(
                r["stage_evidence"]["control"].get("null_positions")
                for r in records).most_common(10)),
            "osg1_element_counts": dict(Counter(
                r["osg1_elements"] for r in records).most_common(10)),
            "mapping_count_consistent": sum(
                1 for r in records
                if r["stage_evidence"]["output_shape"].get(
                    "param_count_matches_registers")),
            "mapping_proven": sum(
                1 for r in records
                if r["stage_evidence"]["output_shape"].get("mapping_proven")),
        })
    return summary


def _gs_sendmsg_hist(records):
    counts = Counter()
    for record in records:
        control = record["stage_evidence"]["control"]
        for key, label in (("emit", "MSG_GS/GS_OP_EMIT"),
                           ("cut", "MSG_GS/GS_OP_CUT"),
                           ("emit_cut", "MSG_GS/GS_OP_EMIT_CUT"),
                           ("done", "MSG_GS_DONE/GS_OP_NOP")):
            if control.get(key):
                counts[label] += control[key]
    return dict(counts.most_common())


def build_report(stage_data, sources, dxc=None):
    stages, summary = {}, {}
    totals = {"decoded": 0, "translated": 0, "validated": 0,
              "shape_lowered": 0, "shape_validated": 0, "refused": 0}
    for stage, data in stage_data.items():
        stage_summary = summarise(data)
        stages[stage] = {
            "stage_label": stage_label(stage),
            "native_programs": data["native_programs"],
            "unique_programs": data["unique_programs"],
            "summary": stage_summary,
            "programs": data["records"],
        }
        summary[stage] = stage_summary
        for key in totals:
            totals[key] += stage_summary[key]
    return {
        "schema": SCHEMA,
        "kind": ("GS/MS stage lowering attempt: real modules only where every "
                 "declaration and the body are supplied, exact named refusal "
                 "otherwise; a refusal is not a translation"),
        "generated_utc": datetime.now(timezone.utc).isoformat(timespec="seconds"),
        "sources": sources,
        "dxc": str(dxc) if dxc else None,
        "summary": {"totals": totals, "stages": summary},
        "stages": stages,
        "refusal_code_meaning": REFUSAL_MEANINGS,
        "not_claimed": [
            "no shipped GS or MS program is translated by this run",
            "no DXIL module is produced or validated unless 'validated' is true",
            "no GPU output is compared",
            "no PSO is created or cached by this report",
            "the proven ring layout is evidence, not an invented SO declaration",
            "a 'shape' module is not a semantic translation: the NGG counts "
            "are runtime metadata and the arithmetic payload is not lowered",
        ],
    }


REFUSAL_MEANINGS = {
    "gs.code_not_decoded": "the native code span does not decode end-to-end",
    "gs.not_stream_out": "no MSG_GS GS_OP_EMIT: not a stream-out geometry program",
    "gs.stream_layout_unproven": "the GSVS ring layout cannot be proven from the "
                                 "writes before each EMIT",
    "gs.input_layout_unresolved": "the ISG1 packed input record does not explain "
                                  "the LDS reads",
    "gs.input_topology_unresolved": "no input primitive topology in the container",
    "gs.output_topology_unresolved": "no [outputtopology] in the container",
    "gs.max_vertex_count_unresolved": "no [maxvertexcount] in the container",
    "gs.stream_output_declaration_unresolved": "no SODecl/stream-output record in "
                                               "the container",
    "gs.stream_output_declaration_mismatch": "a supplied stream-output declaration "
                                             "does not match the proven layout",
    "gs.input_topology_invalid": "a supplied input primitive is not a D3D12 value",
    "gs.input_topology_too_small": "a supplied input primitive supplies fewer "
                                   "vertices than the program addresses",
    "gs.output_topology_invalid": "a supplied output topology is not a D3D12 value",
    "gs.max_vertex_count_invalid": "a supplied maxvertexcount is not a positive "
                                   "integer",
    "gs.max_vertex_count_too_small": "a supplied maxvertexcount is below the "
                                     "emitted vertex count",
    "gs.body_not_lowered": "the native body is not lowered; no translation claim",
    "gs.unsupported_component_type": "a signature component type has no HLSL type",
    "gs.unsupported_component_count": "a signature element is not an HLSL width",
    "ms.code_not_decoded": "the native code span does not decode end-to-end",
    "ms.not_ngg": "no MSG_GS_ALLOC_REQ: not the RDNA2 NGG lowering",
    "ms.no_prim_export": "no exp prim primitive export",
    "ms.export_mapping_unresolved": "the exp paramN to OSG1 assignment is not "
                                    "declared by the container",
    "ms.amplification_payload_absent": "no amplification container or payload "
                                       "signature part exists in this archive",
    "ms.launch_shape_unresolved": "no [numthreads] thread-group shape in the "
                                  "container",
    "ms.output_topology_unresolved": "no [outputtopology] in the container",
    "ms.max_output_counts_unresolved": "no max vertex/primitive bounds in the "
                                       "container",
    "ms.launch_shape_invalid": "a supplied numthreads is not a valid mesh group",
    "ms.output_topology_invalid": "a supplied output topology is not a D3D12 value",
    "ms.max_output_counts_invalid": "a supplied max output count is not a positive "
                                    "integer",
    "ms.body_not_lowered": "the native body is not lowered; no translation claim",
    "ms.ngg_runtime_metadata_missing": "the per-dispatch vertex/primitive counts "
                                       "are runtime metadata, not in the container",
    "ms.ngg_m0_shape_unresolved": "m0 is not the canonical (prims << 12) | verts",
    "ms.ngg_position_export_missing": "no enabled exp pos0 export",
    "ms.ngg_multiple_prim_exports": "more than one non-marker exp prim word",
    "ms.ngg_export_register_unmapped": "an OSG1 element's export register has no "
                                       "exp param target",
    "ms.ngg_component_type": "an OSG1 element is not a 32-bit component type the "
                             "shape body can reinterpret",
    "ms.ngg_launch_shape_mismatch": "numthreads is not the 64-thread 2x32 wave",
    "ms.ngg_runtime_metadata_invalid": "runtime counts are negative or exceed the "
                                       "declared maxima",
    "ms.ngg_not_canonical": "the program does not carry the NGG alloc/prim shape",
    "ms.ngg_no_instructions": "the decoded instruction stream was not provided",
    "ms.unsupported_component_type": "a signature component type has no HLSL type",
    "ms.unsupported_component_count": "a signature element is not an HLSL width",
}


def write_markdown(path: Path, report):
    lines = ["# GS/MS stage lowering", "",
             f"Schema `{report['schema']}`. {report['kind']}.", "",
             "| stage | native | unique | decoded | translated | validated | "
             "shape | shape validated | refused |",
             "| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |"]
    for stage, row in report["summary"]["stages"].items():
        lines.append(
            f"| {stage} ({stage_label(stage)}) | {row['native_programs']} | "
            f"{row['unique_programs']} | {row['decoded']} | {row['translated']} | "
            f"{row['validated']} | {row['shape_lowered']} | "
            f"{row['shape_validated']} | {row['refused']} |")
    for stage, data in report["stages"].items():
        row = data["summary"]
        lines += ["", f"## {stage_label(stage)} (`{stage}`)", ""]
        if stage == "gs":
            lines += [
                f"- stream-out only: {row['stream_out_only']}/"
                f"{row['unique_programs']}",
                f"- stream layout proven: {row['stream_layout_proven']}/"
                f"{row['unique_programs']}",
                f"- emitted vertices per invocation: {row['emitted_vertices']}",
                f"- ring lane stride (bytes): {row['ring_lane_stride_bytes']}",
                f"- per-vertex record (dwords): {row['per_vertex_dwords']}",
                f"- OSG1 element counts: {row['osg1_element_counts']}",
                f"- ISG1 element counts: {row['isg1_element_counts']}",
                f"- decoded sendmsg ops: {row['sendmsg']}",
            ]
        else:
            lines += [
                f"- NGG shape (ALLOC_REQ + exp prim): {row['ngg_shape']}/"
                f"{row['unique_programs']}",
                f"- MSG_GS_ALLOC_REQ per program: {row['alloc_req']}",
                f"- exp prim per program: {row['prim_exports']}",
                f"- exp position targets: {row['position_targets']}",
                f"- highest exp param target: {row['param_target_max']}",
                f"- null-position exports: {row['null_position_exports']}",
                f"- OSG1 element counts: {row['osg1_element_counts']}",
                f"- param count matches output registers: "
                f"{row['mapping_count_consistent']}/{row['unique_programs']}",
                f"- exp-to-element mapping proven: {row['mapping_proven']}",
                f"- NGG shape lowered (runtime metadata, payload not lowered): "
                f"{row['shape_lowered']}/{row['unique_programs']} "
                f"({row['shape_validated']} DXC-validated)",
                f"- canonical m0 = (prims << 12) | verts decoded: "
                f"{row['ngg_m0_canonical']}",
                f"- export payload components constant-folded: "
                f"{row['shape_payload_resolved']}/"
                f"{row['shape_payload_components']}",
            ]
        lines += ["", "Refusal codes:", ""]
        if row["refusal_codes"]:
            for code, count in row["refusal_codes"].items():
                meaning = report["refusal_code_meaning"].get(code, "")
                lines.append(f"- `{code}` x{count}: {meaning}")
        else:
            lines.append("- none (every program lowered)")
        lines += ["", "Documented gaps (reported on every result, not "
                  "module-shape blockers when a body is supplied):", ""]
        if row["documented_gaps"]:
            for code, count in row["documented_gaps"].items():
                meaning = report["refusal_code_meaning"].get(code, "")
                lines.append(f"- `{code}` x{count}: {meaning}")
        else:
            lines.append("- none")
        lines.append("")
    lines += ["## Not claimed", ""]
    for item in report["not_claimed"]:
        lines.append(f"- {item}")
    lines.append("")
    path.write_text("\n".join(lines), encoding="utf-8")


def main(argv=None):
    parser = argparse.ArgumentParser(
        description=__doc__,
        formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--archive", type=Path, default=DEFAULT_ARCHIVE)
    parser.add_argument("--programs", type=Path, default=DEFAULT_PROGRAMS)
    parser.add_argument("--out", type=Path, default=DEFAULT_OUT)
    parser.add_argument("--markdown", type=Path, default=None)
    parser.add_argument("--limit", type=int, default=0,
                        help="max unique programs per stage (0 = all)")
    parser.add_argument("--declarations", type=Path, default=None,
                        help="JSON of externally proven D3D12 declarations")
    parser.add_argument("--bodies", type=Path, default=None,
                        help="JSON of lowered HLSL bodies keyed by code_sha256")
    parser.add_argument("--dxc", default=None, help="dxc path for validation")
    parser.add_argument("--ngg-fallback", action="store_true",
                        help="lower the canonical NGG shape when no body is "
                             "supplied (runtime metadata, payload not lowered)")
    parser.add_argument("--ngg-runtime", type=int, nargs=2, default=None,
                        metavar=("VERTS", "PRIMS"),
                        help="runtime vertex/primitive counts applied to every "
                             "ms program; --declarations must still supply "
                             "numthreads/topology/max counts (requires "
                             "--ngg-fallback)")
    parser.add_argument("--emit-hlsl", type=Path, default=None,
                        help="directory for translated modules")
    args = parser.parse_args(argv)

    if not args.archive.is_file():
        parser.error(f"--archive does not exist: {args.archive}")
    rows = mesh_gs.read_tsv(args.programs)
    dxc = args.dxc or tr.find_dxc(None)
    sources = {
        "programs": str(args.programs),
        "archive": str(args.archive),
        "declarations": str(args.declarations) if args.declarations else None,
        "bodies": str(args.bodies) if args.bodies else None,
    }
    for key in ("programs", "declarations", "bodies"):
        if sources[key] and Path(sources[key]).is_file():
            sources[key + "_sha256"] = hashlib.sha256(
                Path(sources[key]).read_bytes()).hexdigest()

    stage_data = {}
    for stage in STAGES:
        declarations = load_declarations(args.declarations, stage)
        bodies = load_bodies(args.bodies, stage)
        if args.ngg_fallback and args.ngg_runtime and stage == "ms":
            runtime = {"vertex_count": int(args.ngg_runtime[0]),
                       "primitive_count": int(args.ngg_runtime[1])}
            declarations = {**declarations,
                            "*": {**(declarations.get("*") or {}), **runtime}}
        data, _extra = run_stage(stage, args.archive, rows, args.limit,
                                 declarations, bodies, dxc, args.ngg_fallback)
        stage_data[stage] = data

    if args.emit_hlsl:
        args.emit_hlsl.mkdir(parents=True, exist_ok=True)
        for stage, data in stage_data.items():
            for index, record in enumerate(data["records"]):
                lowering = record["lowering"]
                if lowering["status"] not in ("translated", "shape"):
                    continue
                name = f"{stage}-{index:04d}-{record['code_sha256'][:8]}.hlsl"
                (args.emit_hlsl / name).write_text(lowering["hlsl"],
                                                   encoding="utf-8")

    report = build_report(stage_data, sources, dxc)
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
