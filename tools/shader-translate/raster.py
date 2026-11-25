"""Minimal vertex/pixel path: translate shipped VS/PS pairs and rasterise them.

This is deliberately narrow.  It accepts the shipped `VS_Clear` / `PS_Clear`
family (and equivalents) using only:

  both: SOPP, s_mov_b32, s_load_dword{,x2,x4,x8} (V# descriptor fetches,
        elided), s_buffer_load_dword{,x2,x4,x8,x16} (CBV reads), exp, and the
        vector ALU subset in VOP_RULES (see `_vop_hlsl`): moves, shifts, and/or/
        xor, add/sub/mul/fma/fmac (incl. the legacy multiply rule), min/max,
        cvt_f32_u32/i32, cvt_f32_ubyte{0..3}, mul_hi/lo_u32, bfe_u32,
        lshl_add_u32, bcnt_u32_b32, cvt_pkrtz_f16_f32
  VS: s_swappc_b64 and the vector ALU subset
  PS: the same plus v_interp_{p10,p2,mov}_f32 when the interpolated attribute
      is *constant across the drawn vertices* (see "Interpolation" below)

Everything else is refused, and the refusal names the encoding and, where the
opcode is known, the instruction (see UNMODELLED_OPS).

Interpolation
-------------
`v_interp_p10_f32` / `v_interp_p2_f32` / `v_interp_mov_f32` read a fragment
attribute from the parameter cache.  The reference raster evaluates the PS
*once* per draw (uniform shading), so the only interpolation it can verify is
one whose result is the same at every pixel.  That is exactly the case when the
vertex stage exports the same 32-bit value for the attribute on every drawn
vertex: any correct interpolation of a constant field is that constant.  The
rule therefore requires, per interpolated attribute,

  * the VS exports that parameter (target ``32 + attr_index``, i.e. TEXCOORDn),
  * the exported component is identical for all three drawn vertices,
  * the value is a finite normal (exponent field 1..254): a denormal
    attribute is flushed to zero by the interpolator and the two devices
    disagree on the sign, so it cannot be verified (measured on RTX 3060 and
    WARP: 0x80000001 interpolates to 0x00000000 and 0x80000000 respectively,
    while every normal value reproduces bit-exactly).

The HLSL reads the value from the pixel-stage input semantic (the GPU
interpolates it); the reference lowers the instruction to a move of the
constant.  The gate's GPU==reference byte equality is what confirms the two
agree.

Vertex input ABI
----------------
The preloaded VGPRs a vertex shader reads are fed from the container's ISG1
input signature, not from a guess:

  * an element with ``SystemValue == 6`` is ``SV_VertexID``: one uint in the
    VGPR at ``4 * Register``, supplied by the input assembler;
  * an element with ``SystemValue == 0`` is a vertex attribute: ``popcount(Mask)``
    components in the VGPRs ``4 * Register ..``, supplied by the vertex stream.

A shader that reads a preloaded VGPR the signature does not describe is
refused: its position export would depend on undefined registers, so it cannot
produce a valid position export.  Any number of preloaded VGPRs is modelled as
long as the signature describes them (the old "at most 4" cap is gone).

``--abi synthetic`` keeps the older, explicitly *synthetic* POSITION binding
(the i-th preloaded VGPR read is fed POSITION component i) for authored
controls whose bytes carry no ISG1 part.

The HLSL is a real translation of the shipped exports; the test binds the
declared inputs (vertex stream and/or CBV) and the CPU reference runs the same
shipped instructions with the same inputs.

The `reference` command rasterises: it runs the shipped VS per vertex, derives
pixel coverage from the exported clip positions, runs the shipped PS once (the
modelled PS reads only its CBV, so shading is uniform), fills the covered
texels with the PS export and the rest with the `--color` clear value.  A
degenerate export such as `pos0 = (0,0,0,0)` covers zero texels, so the
reference image is the clear colour and the coverage count is 0.

Commands
  extract <archive> <vs_offset> <ps_offset> <outdir>
  translate <outdir> [--abi synthetic]
  reference <outdir> --width W --height H --color RRGGBBAA --out expected.bin
            [--receipt raster-receipt.json]
"""
from __future__ import annotations

import argparse
import contextlib
import json
import math
import mmap
import struct
import sys
from pathlib import Path

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))
import rdna2  # noqa: E402
import translate as tr  # noqa: E402
import xdat_audit as xa  # noqa: E402

GATE = tr.STRICT_GATE
SENTINEL = tr.SENTINEL

# The CBV the runner binds is 4096 bytes; the HLSL names it as 256 uint4s.
CBV_DWORDS = 1024


class Refused(Exception):
    pass


# --------------------------------------------------------------------- ISG1
# Serialized DxilProgramSignature: 8-byte header, 32-byte elements.
ISG1_STRIDE = 32
ISG1_MAX_ELEMENTS = 16
SV_VERTEX_ID = 6           # D3D_NAME.VERTEX_ID
SV_INSTANCE_ID = 8         # D3D_NAME.INSTANCE_ID
SV_POSITION = 1            # D3D_NAME.POSITION
COMPONENT_TYPES = {1: "uint", 2: "int", 3: "float"}
COMPONENT_FORMATS = {("float", 1): "R32_FLOAT",
                     ("float", 2): "R32G32_FLOAT",
                     ("float", 3): "R32G32B32_FLOAT",
                     ("float", 4): "R32G32B32A32_FLOAT",
                     ("uint", 1): "R32_UINT",
                     ("uint", 2): "R32G32_UINT",
                     ("uint", 3): "R32G32B32_UINT",
                     ("uint", 4): "R32G32B32A32_UINT",
                     ("int", 1): "R32_SINT",
                     ("int", 2): "R32G32_SINT",
                     ("int", 3): "R32G32B32_SINT",
                     ("int", 4): "R32G32B32A32_SINT"}
COMPONENT_BYTES = 4

# One synthetic vertex stream, shared by the CPU reference and the D3D12
# runner (`d3d12_raster.cpp`): vertex i, component k.  The default triangle is
# the fullscreen one; the runner writes exactly these words.
VERTEX_STREAM = ((-1.0, -1.0, 0.0, 1.0),
                 (3.0, -1.0, 0.0, 1.0),
                 (-1.0, 3.0, 0.0, 1.0))

ABI_SYNTHETIC = "synthetic_position"
ABI_NONE = "none"
ABI_VERTEX_ID = "isg1_vertex_id"
ABI_STREAM = "isg1_vertex_stream"
ABI_MODES = (ABI_SYNTHETIC, ABI_NONE, ABI_VERTEX_ID, ABI_STREAM)

# Opcodes the decoder knows but this emitter will not model.  Naming them here
# keeps the census refusal legible instead of a bare `VOP1 0x35`.
UNMODELLED_OPS = {
    ("VOP1", 0x35): ("v_sin_f32_e32",
                     "approximate sin has no bit-exact HLSL form and the reference "
                     "interpreter has no execution rule"),
    ("VOP1", 0x36): ("v_cos_f32_e32",
                     "approximate cos has no bit-exact HLSL form and the reference "
                     "interpreter has no execution rule"),
    ("VOP3P", 0x21): ("v_fma_mixlo_f16",
                      "packed-f16 mixed-precision FMA has no exact HLSL form and no "
                      "reference interpreter rule, so it cannot be verified"),
    ("VOP3", 0x11F): ("v_mac_f32_e64",
                      "legacy multiply-accumulate has no HLSL rule in this emitter"),
    ("VOP3", 0x1A1): ("v_trunc_f32_e64",
                      "trunc has no HLSL rule in this emitter"),
    ("VOP3", 0x2FF): ("v_lshlrev_b64",
                      "64-bit shift has no HLSL rule in this emitter"),
    ("VOP1", 0x3A): ("v_ffbl_b32_e32",
                     "find-first-set has no HLSL rule in this emitter"),
    ("VINTRP", 3): ("VINTRP interpolation mode 3",
                    "only p10/p2/mov modes are modelled"),
}


def _unmodelled(enc: str, op: int) -> str:
    known = UNMODELLED_OPS.get((enc, op))
    if known:
        return f"{known[0]} ({enc} 0x{op:02x}) is not modelled: {known[1]}"
    return f"{enc} 0x{op:02x} is not modelled"


# ------------------------------------------------------- decode extensions
# `rdna2.decode` refuses encodings it has no table entry for.  Two families are
# raster-local here; neither touches rdna2.py:
#
#   * VOP3 0x364 `v_bcnt_u32_b32`: the shared VOP3 table does not name it, so
#     the entry is installed for the duration of one decode and removed again.
#     The field layout is then the shared decoder's own VOP3 layout (2 sources).
#   * VINTRP: the shared decoder has no VINTRP branch at all.  Each VINTRP word
#     is replaced by a 4-byte `v_nop` for the duration of the decode, so every
#     instruction boundary and offset is unchanged, and the placeholder is
#     swapped back for the real instruction afterwards.  The field layout is
#     the public RDNA2 ISA's: op[17:16], vdst[24:18], attr[15:8], vsrc[7:0].
EXTRA_VOP3 = {0x364: "v_bcnt_u32_b32"}
VINTRP_OPS = {0: "v_interp_p10_f32", 1: "v_interp_p2_f32", 2: "v_interp_mov_f32"}
VINTRP_ATTR = 4          # the ATTR byte is 4 * attribute index + component
VOP_NOP_WORD = 0x7E000000


@contextlib.contextmanager
def _extra_opcode_tables():
    added = [op for op in EXTRA_VOP3 if op not in rdna2.VOP3]
    for op in added:
        rdna2.VOP3[op] = EXTRA_VOP3[op]
    try:
        yield
    finally:
        for op in added:
            rdna2.VOP3.pop(op, None)


def _vintrp_inst(offset: int, w0: int):
    """The VINTRP instruction a patched word carries, or None if unmodelled."""
    op = (w0 >> 16) & 3
    name = VINTRP_OPS.get(op)
    if name is None:
        return None
    vdst = (w0 >> 18) & 0x7F
    attr = (w0 >> 8) & 0xFF
    vsrc = w0 & 0xFF
    src = rdna2.Opnd("vgpr", vsrc - 256) if vsrc >= 256 else rdna2.Opnd("sgpr", vsrc)
    return rdna2.Inst(offset, 4, "VINTRP", op, name, dst=("vgpr", vdst, 1), srcs=[src],
                      extra={"attr": attr, "attr_index": attr // VINTRP_ATTR,
                             "attr_component": attr % VINTRP_ATTR, "vintrp": True})


def decode_program(code: bytes):
    """`rdna2.decode` plus the raster-local opcode extensions above.

    `approx_trig` is on so `v_sin`/`v_cos` decode and are then refused by name
    instead of as a bare encoding: the refusal is the useful output there.
    """
    with _extra_opcode_tables():
        try:
            return rdna2.decode(code, approx_trig=True)
        except rdna2.Unsupported as exc:
            if exc.enc != "VINTRP":
                raise
    buf = bytearray(code)
    sites = {}
    for _ in range(len(code) // 4 + 1):
        try:
            with _extra_opcode_tables():
                insts = rdna2.decode(bytes(buf), approx_trig=True)
            break
        except rdna2.Unsupported as exc:
            if exc.enc != "VINTRP":
                raise
            sites[exc.offset] = struct.unpack_from("<I", buf, exc.offset)[0]
            struct.pack_into("<I", buf, exc.offset, VOP_NOP_WORD)
    else:                                                # pragma: no cover
        raise rdna2.Unsupported(0, "VINTRP", 0, "(substitution loop)")
    out = []
    for i in insts:
        if i.offset not in sites:
            out.append(i)
            continue
        real = _vintrp_inst(i.offset, sites[i.offset])
        if real is None:
            raise rdna2.Unsupported(i.offset, "VINTRP", (sites[i.offset] >> 16) & 3)
        out.append(real)
    return out


def _writes(i):
    """VGPRs an instruction writes, including the multi-register forms whose
    destination the decoder keeps in `extra` rather than in `dst`."""
    out = set()
    if i.dst and i.dst[0] == "vgpr":
        out.update(range(i.dst[1], i.dst[1] + max(1, i.dst[2])))
    if i.enc in ("MUBUF", "MTBUF") and not i.extra.get("lds"):
        n = i.extra.get("count") or 1
        out.update(range(i.extra["vdata"], i.extra["vdata"] + n))
    if i.enc == "MIMG" and not i.name.startswith("image_store"):
        # one dword per enabled channel; gather4 returns four texels
        n = 4 if i.name == "image_gather4_lz" else bin(i.extra["dmask"]).count("1")
        out.update(range(i.extra["vdata"], i.extra["vdata"] + n))
    return out


# ------------------------------------------------ reference lowering
# The shared interpreter has no rule for a few instructions this emitter models.
# Instead of guessing, the reference runs an exactly-equivalent *lowering* built
# from instructions the interpreter does model.  Only straight-line programs are
# lowered (branch targets would move); anything else is refused.
REFERENCE_LOWERINGS = {"v_bcnt_u32_b32"}


def _scratch_vgprs(insts, count):
    used = set()
    for i in insts:
        used |= _writes(i)
        for o in i.srcs:
            if o.kind == "vgpr":
                used.add(o.value)
        if i.enc == "EXP":
            used.update(i.extra["vsrcs"])
    free = [r for r in range(255, -1, -1) if r not in used]
    if len(free) < count:
        raise Refused("the reference lowering has no free VGPR scratch register")
    return free[:count]


def _bcnt_lowering(i, s0, s1, s2):
    """`v_bcnt_u32_b32 dst, a, b` = popcount(a) + b, as SWAR popcount + add.

    Every step is a 32-bit integer instruction the interpreter models, and the
    sequence is exact for all 2**32 inputs (test_raster_alu.py checks it against
    `int.bit_count`).  The HLSL side uses `countbits()`, the same function.
    """
    def v(r):
        return rdna2.Opnd("vgpr", r)

    def lit(x):
        return rdna2.Opnd("literal", x)

    def cst(x):
        return rdna2.Opnd("const", x)

    def ins(name, dst, srcs):
        return rdna2.Inst(0, 4, "VOP2", 0, name, dst=("vgpr", dst, 1), srcs=list(srcs))

    d, a, b = i.dst[1], i.srcs[0], i.srcs[1]
    out = [
        ins("v_lshrrev_b32_e32", s1, [cst(1), a]),
        ins("v_and_b32_e32", s1, [lit(0x55555555), v(s1)]),
        ins("v_sub_nc_u32_e32", s0, [a, v(s1)]),
        ins("v_lshrrev_b32_e32", s1, [cst(2), v(s0)]),
        ins("v_and_b32_e32", s2, [lit(0x33333333), v(s0)]),
        ins("v_and_b32_e32", s1, [lit(0x33333333), v(s1)]),
        ins("v_add_nc_u32_e32", s0, [v(s2), v(s1)]),
        ins("v_lshrrev_b32_e32", s1, [cst(4), v(s0)]),
        ins("v_add_nc_u32_e32", s0, [v(s0), v(s1)]),
        ins("v_and_b32_e32", s0, [lit(0x0F0F0F0F), v(s0)]),
        ins("v_lshrrev_b32_e32", s1, [cst(8), v(s0)]),
        ins("v_add_nc_u32_e32", s0, [v(s0), v(s1)]),
        ins("v_lshrrev_b32_e32", s1, [cst(16), v(s0)]),
        ins("v_add_nc_u32_e32", s0, [v(s0), v(s1)]),
        ins("v_and_b32_e32", s0, [lit(0x3F), v(s0)]),
        ins("v_add_nc_u32_e32", d, [v(s0), b]),
    ]
    for k, insn in enumerate(out):
        insn.offset = 4 * k
    return out



def reference_program(code: bytes):
    """Decode `code` into the instruction list the reference interpreter runs.

    Raster-local opcodes are decoded, `v_bcnt_u32_b32` is lowered to an exact
    equivalent sequence, and every offset is renumbered to stay contiguous.
    """
    insts = decode_program(code)
    if not any(i.name in REFERENCE_LOWERINGS for i in insts):
        return insts
    if any(i.name.startswith(("s_branch", "s_cbranch", "s_setpc"))
           for i in insts):
        raise Refused("the reference lowering cannot run a program with branches")
    s0, s1, s2 = _scratch_vgprs(insts, 3)
    out = []
    for i in insts:
        if i.name == "v_bcnt_u32_b32":
            out.extend(_bcnt_lowering(i, s0, s1, s2))
        else:
            out.append(rdna2.Inst(i.offset, i.size, i.enc, i.op, i.name, dst=i.dst,
                                  srcs=list(i.srcs), extra=dict(i.extra)))
    off = 0
    for i in out:
        i.offset = off
        off += i.size
    return out



def parse_isg1(raw: bytes):
    """Decode the container's ISG1 input signature, or None when absent."""
    try:
        parts = tr.dxil_parts(raw)[3]
    except Exception:                                     # noqa: BLE001
        return None
    part = parts.get(b"ISG1")
    if part is None:
        return None
    start, length = part
    if length < 8:
        return {"present": True, "elements": [], "error": "short ISG1 part"}
    count, _header = struct.unpack_from("<2I", raw, start)
    if count > ISG1_MAX_ELEMENTS:
        return {"present": True, "elements": [], "error": f"{count} elements"}
    if 8 + ISG1_STRIDE * count > length:
        return {"present": True, "elements": [], "error": "truncated elements"}
    elements = []
    for i in range(count):
        at = start + 8 + ISG1_STRIDE * i
        stream, sem, idx, sv, comp, row = struct.unpack_from("<6I", raw, at)
        mask, never_writes, min_precision, _pad = struct.unpack_from("<4B", raw, at + 24)
        elements.append({"stream": stream, "semantic_name": sem, "semantic_index": idx,
                         "system_value": sv, "component_type": comp, "register": row,
                         "mask": mask, "never_writes": never_writes,
                         "min_precision": min_precision})
    return {"present": True, "elements": elements, "count": count}


def program_meta(raw: bytes, profile: str, offset_text: str, code: bytes, name=None):
    """Metadata one stage needs: PSV0 bindings, CBV binding and ISG1."""
    meta = {"payload_offset": offset_text,
            "name": name or f"{profile}@{offset_text}",
            "profile": profile,
            "code_sha256": tr.hashlib.sha256(code).hexdigest()}
    binds, _ = tr.psv_meta(raw, profile, offset_text)
    meta["psv0_bindings"] = [dict(b) for b in binds]
    cbv = next((b for b in binds if int(b["type"]) == 2), None)
    if cbv:
        meta["cbv"] = {"reg": int(cbv["low"]), "space": int(cbv["space"])}
    meta["isg1"] = parse_isg1(raw)
    return meta


def vertex_stream_bits(vertex: int, kind: str, component: int) -> int:
    """The synthetic vertex-stream word the runner also writes."""
    if kind == "float":
        return rdna2.f2u(VERTEX_STREAM[vertex][component])
    return vertex & 0xFFFFFFFF


def resolve_input_abi(meta, inputs, mode=None):
    """Describe how the preloaded VGPRs are fed, from ISG1 evidence.

    `inputs` is the sorted list of preloaded VGPRs the program reads before
    writing them.  Every one of them must be described by the signature; a
    program that reads an undefined register cannot export a valid position.
    """
    inputs = sorted(inputs)
    if mode == "synthetic":
        if len(inputs) > 4:
            raise Refused("the synthetic POSITION ABI models at most 4 preloaded VGPRs")
        preload = [{"vgpr": r, "kind": "position", "component": k}
                   for k, r in enumerate(inputs)]
        return {"mode": ABI_SYNTHETIC, "draw": "position", "elements": [],
                "vertex_id": [], "preload": preload, "vertex_stride": 12,
                "input_layout": [{"semantic": "POSITION", "index": 0,
                                  "format": "R32G32B32_FLOAT", "offset": 0, "slot": 0}]}

    sig = meta.get("isg1") or {}
    if not sig.get("present"):
        if inputs:
            raise Refused(f"VS reads preloaded v{inputs[0]} but the container has no "
                          "ISG1 input signature")
        return {"mode": ABI_NONE, "draw": "none", "elements": [], "vertex_id": [],
                "preload": [], "vertex_stride": 0, "input_layout": []}
    if sig.get("error"):
        raise Refused(f"ISG1 input signature is not usable: {sig['error']}")
    elements = sig.get("elements") or []
    if not elements:
        if inputs:
            raise Refused(f"VS reads preloaded v{inputs[0]} but ISG1 declares no elements")
        return {"mode": ABI_NONE, "draw": "none", "elements": [], "vertex_id": [],
                "preload": [], "vertex_stride": 0, "input_layout": []}

    described = {}
    layout, vertex_id, instance_id = [], [], []
    offset = 0
    for n, e in enumerate(elements):
        mask = e["mask"] & 0xF
        comps = [k for k in range(4) if mask >> k & 1]
        if not comps:
            raise Refused(f"ISG1 element {n} declares no components")
        if comps != list(range(len(comps))):
            raise Refused(f"ISG1 element {n} has a non-contiguous mask 0x{mask:x}")
        base = 4 * e["register"]
        if base + len(comps) > 256:
            raise Refused(f"ISG1 element {n} names VGPR v{base} outside the file")
        if e["system_value"] == SV_VERTEX_ID:
            if len(comps) != 1 or e["component_type"] != 1:
                raise Refused(f"ISG1 element {n}: SV_VertexID must be one uint component")
            vertex_id.append(base)
            described[base] = {"vgpr": base, "kind": "vertex_id"}
            continue
        if e["system_value"] == SV_INSTANCE_ID:
            if len(comps) != 1 or e["component_type"] != 1:
                raise Refused(f"ISG1 element {n}: SV_InstanceID must be one uint component")
            described[base] = {"vgpr": base, "kind": "instance_id"}
            instance_id.append(base)
            continue
        if e["system_value"] != 0:
            raise Refused(f"ISG1 element {n}: system value {e['system_value']} is not modelled")
        cname = COMPONENT_TYPES.get(e["component_type"])
        if cname is None:
            raise Refused(f"ISG1 element {n}: component type {e['component_type']} "
                          "is not modelled")
        fmt = COMPONENT_FORMATS[(cname, len(comps))]
        entry = {"semantic": f"TEXCOORD{len(layout)}", "index": 0, "format": fmt,
                 "offset": offset, "slot": 0, "vgpr_base": base,
                 "components": [cname] * len(comps)}
        layout.append(entry)
        offset += COMPONENT_BYTES * len(comps)
        for k in comps:
            described[base + k] = {"vgpr": base + k, "kind": "attribute",
                                   "element": len(layout) - 1, "component": k,
                                   "component_type": cname}
    missing = [r for r in inputs if r not in described]
    if missing:
        raise Refused(f"VS reads preloaded v{missing[0]} which the ISG1 input "
                      f"signature does not describe (elements {len(elements)})")
    stride = (offset + 3) & ~3
    return {"mode": ABI_VERTEX_ID if not layout else ABI_STREAM,
            "draw": "vertexid" if not layout else "layout",
            "elements": elements, "vertex_id": sorted(vertex_id),
            "instance_id": sorted(instance_id),
            "input_layout": layout, "vertex_stride": stride,
            "preload": [described[r] for r in inputs]}


def abi_preload(abi, vertex: int):
    """Preloaded VGPR words for one vertex under `abi`."""
    if abi is None:
        return {4: rdna2.f2u(VERTS[vertex][0]), 5: rdna2.f2u(VERTS[vertex][1]),
                6: rdna2.f2u(VERTS[vertex][2])}
    out = {}
    for item in abi.get("preload") or []:
        kind = item["kind"]
        if kind == "vertex_id":
            out[item["vgpr"]] = vertex
        elif kind == "instance_id":
            out[item["vgpr"]] = 0          # DrawInstanced(3, 1, 0, 0): instance 0
        elif kind == "attribute":
            out[item["vgpr"]] = vertex_stream_bits(vertex, item["component_type"],
                                                   item["component"])
        elif kind == "position":
            out[item["vgpr"]] = rdna2.f2u(VERTS[vertex][item["component"]])
        else:                                             # pragma: no cover
            raise Refused(f"preload kind {kind} is not modelled")
    return out


def _write_proof(d: Path, name: str, off: str, code: bytes, hlsl: str, stage: str):
    rec = {
        "gate": GATE, "mode": "strict", "stage": stage, "program": name,
        "payload_offset": off, "code_sha256": tr.hashlib.sha256(code).hexdigest(),
        "hlsl_sha256": tr.hashlib.sha256(hlsl.encode("utf-8")).hexdigest(),
        "fp_mode": "default", "ulp_tolerance": 0,
    }
    (d / f"{stage}-translation.json").write_text(json.dumps(rec, indent=2) + "\n", encoding="utf-8")


def cmd_extract(a):
    out = Path(a.outdir)
    out.mkdir(parents=True, exist_ok=True)
    with open(a.archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for stage, off in (("vs", int(a.vs, 0)), ("ps", int(a.ps, 0))):
            profile, fp, progs, raw = tr.load_program(data, off, True)
            p, fssm = progs[0]
            if not profile.startswith(stage):
                raise SystemExit(f"{off:#x} is {profile}, not {stage}")
            try:
                meta = program_meta(raw, profile, f"{off:#x}", p.code)
            except tr.UnresolvedPsvLayout:
                raise
            (out / f"{stage}.bin").write_bytes(p.code)
            (out / f"{stage}.fssm").write_bytes(fssm)
            (out / f"{stage}.json").write_text(json.dumps(meta, indent=2) + "\n", encoding="utf-8")
            print(f"{stage}: {profile} {off:#x} {len(p.code)} bytes sha {meta['code_sha256'][:16]}")


def _src(o, sgprs):
    if o.kind == "vgpr":
        return f"asfloat(v{o.value})"
    if o.kind == "sgpr":
        return f"asfloat(s{o.value})"
    if o.kind == "const":
        return f"asfloat(0x{o.value:08x}u)"
    if o.kind == "literal":
        return f"asfloat(0x{o.value:08x}u)"
    if o.kind == "null":
        return "0.0f"
    raise Refused(f"source {o.text()} not modelled")


def _fexpr(o, i, e):
    b = _bits_src(o, None)
    if e.get("abs", 0) & (1 << i):
        b = f"(({b}) & 0x7fffffffu)"
    if e.get("neg", 0) & (1 << i):
        b = f"(({b}) ^ 0x80000000u)"
    return f"asfloat({b})"


def _fout(expr, e):
    if e.get("omod") == 1:
        expr = f"(({expr}) * 2.0)"
    elif e.get("omod") == 2:
        expr = f"(({expr}) * 4.0)"
    elif e.get("omod") == 3:
        expr = f"(({expr}) * 0.5)"
    if e.get("clamp"):
        expr = f"clamp(({expr}), 0.0, 1.0)"
    return f"asuint({expr})"


def _bits_src(o, sgprs):
    if o.kind == "vgpr":
        return f"v{o.value}"
    if o.kind == "sgpr":
        return f"s{o.value}"
    if o.kind in ("const", "literal"):
        return f"0x{o.value:08x}u"
    if o.kind == "null":
        return "0u"
    raise Refused(f"source {o.text()} not modelled")


VOP_RULES = frozenset({
    "v_nop", "v_mov_b32_e32",
    "v_lshlrev_b32_e32", "v_lshrrev_b32_e32", "v_ashrrev_i32_e32",
    "v_lshlrev_b32_e64", "v_lshrrev_b32_e64", "v_ashrrev_i32_e64",
    "v_and_b32_e32", "v_or_b32_e32", "v_xor_b32_e32", "v_not_b32_e32",
    "v_add_nc_u32_e32", "v_sub_nc_u32_e32", "v_mul_lo_u32", "v_mul_hi_u32",
    "v_bfe_u32", "v_lshl_add_u32", "v_bcnt_u32_b32",
    "v_add3_u32", "v_lshl_or_b32", "v_and_or_b32", "v_or3_b32", "v_xad_u32",
    "v_mad_u32_u24",
    "v_min_i32_e32", "v_max_i32_e32", "v_min_u32_e32", "v_max_u32_e32",
    "v_min_i32_e64", "v_max_i32_e64", "v_min_u32_e64", "v_max_u32_e64",
    "v_cvt_f32_ubyte0_e32", "v_cvt_f32_ubyte1_e32",
    "v_cvt_f32_ubyte2_e32", "v_cvt_f32_ubyte3_e32",
    "v_cvt_f32_u32_e32", "v_cvt_f32_i32_e32",
    "v_add_f32_e32", "v_add_f32_e64", "v_sub_f32_e32", "v_subrev_f32_e32",
    "v_mul_f32_e32", "v_mul_legacy_f32_e32", "v_mul_legacy_f32_e64",
    "v_min_f32_e32", "v_min_f32_e64", "v_max_f32_e32", "v_max_f32_e64",
    "v_fma_f32", "v_fmac_f32_e32",
    "v_trunc_f32_e32", "v_floor_f32_e32", "v_ceil_f32_e32", "v_fract_f32_e32",
    "v_cvt_pkrtz_f16_f32_e32",
})
# Ops whose operands may carry the abs/neg float modifiers.
VOP_FLOAT_MOD = frozenset({
    "v_add_f32_e32", "v_add_f32_e64", "v_sub_f32_e32", "v_subrev_f32_e32",
    "v_mul_f32_e32", "v_min_f32_e32", "v_min_f32_e64", "v_max_f32_e32",
    "v_max_f32_e64", "v_fma_f32", "v_fmac_f32_e32",
})
# Ops whose result honours omod/clamp.
VOP_FLOAT_OUT = frozenset({
    "v_add_f32_e32", "v_add_f32_e64", "v_sub_f32_e32", "v_subrev_f32_e32",
    "v_mul_f32_e32", "v_min_f32_e32", "v_min_f32_e64", "v_max_f32_e32",
    "v_max_f32_e64", "v_fma_f32", "v_fmac_f32_e32",
})


def _no_mods(n, e):
    if any(e.get(k) for k in ("abs", "opsel", "clamp", "omod", "neg")):
        raise Refused(f"{n} with float modifiers is not modelled")


# Scalar ALU the emitter models.  Every one is a plain 32-bit integer operation
# with no SCC side effect, so the HLSL `uint` arithmetic is the same function the
# shared interpreter implements for the same words.
SOP_RULES = frozenset({
    "s_and_b32", "s_or_b32", "s_xor_b32", "s_not_b32",
    "s_add_i32", "s_sub_i32", "s_mul_i32", "s_mul_hi_u32",
    "s_lshl_b32", "s_lshr_b32", "s_ashr_i32",
    "s_min_i32", "s_max_i32", "s_min_u32", "s_max_u32",
    "s_movk_i32", "s_addk_i32", "s_brev_b32",
    "s_ff1_i32_b32", "s_bcnt1_i32_b32", "s_bcnt0_i32_b32",
})


def _sop_hlsl(i, lines, helpers):
    """Emit the HLSL for one scalar ALU instruction; False if not modelled."""
    n = i.name
    if n not in SOP_RULES:
        return False
    d = i.dst[1]

    def src(k):
        return _bits_src(i.srcs[k], None)

    if n == "s_movk_i32":
        imm = i.extra["simm16"] & 0xFFFF
        imm = imm - 0x10000 if imm & 0x8000 else imm
        lines.append(f"    s{d} = 0x{imm & 0xFFFFFFFF:08x}u;")
        return True
    if n == "s_addk_i32":
        imm = i.extra["simm16"] & 0xFFFF
        imm = imm - 0x10000 if imm & 0x8000 else imm
        lines.append(f"    s{d} = s{d} + 0x{imm & 0xFFFFFFFF:08x}u;")
        return True
    if n == "s_not_b32":
        lines.append(f"    s{d} = ~{src(0)};")
        return True
    if n == "s_brev_b32":
        lines.append(f"    s{d} = reversebits({src(0)});")
        return True
    if n in ("s_ff1_i32_b32", "s_bcnt1_i32_b32", "s_bcnt0_i32_b32"):
        expr = {"s_ff1_i32_b32": f"firstbitlow({src(0)})",
                "s_bcnt1_i32_b32": f"(uint)countbits({src(0)})",
                "s_bcnt0_i32_b32": f"(uint)countbits(~{src(0)})"}[n]
        lines.append(f"    s{d} = {expr};")
        return True
    a, b = src(0), src(1)
    if n == "s_mul_hi_u32" and (not helpers or HLSL_MULHI[0] not in helpers):
        helpers.extend(HLSL_MULHI)
    expr = {
        "s_and_b32": f"({a} & {b})",
        "s_or_b32": f"({a} | {b})",
        "s_xor_b32": f"({a} ^ {b})",
        "s_add_i32": f"({a} + {b})",
        "s_sub_i32": f"({a} - {b})",
        "s_mul_i32": f"({a} * {b})",
        "s_mul_hi_u32": f"_mul_hi_u32({a}, {b})",
        "s_lshl_b32": f"({a} << ({b} & 31u))",
        "s_lshr_b32": f"({a} >> ({b} & 31u))",
        "s_ashr_i32": f"asuint(asint({a}) >> ({b} & 31u))",
        "s_min_i32": f"asuint(min(asint({a}), asint({b})))",
        "s_max_i32": f"asuint(max(asint({a}), asint({b})))",
        "s_min_u32": f"min({a}, {b})",
        "s_max_u32": f"max({a}, {b})",
    }[n]
    lines.append(f"    s{d} = {expr};")
    return True



def _vop_hlsl(i, lines, helpers):
    """Emit the HLSL for one vector ALU instruction; False if not modelled.

    Every rule here is the same arithmetic the shared interpreter implements for
    the same encoding, so the CPU reference and the HLSL agree bit for bit.  The
    float rules carry abs/neg through `_fexpr` and omod/clamp through `_fout`,
    exactly like `_modbits`/`_fout_bits` in rdna2.py.
    """
    n = i.name
    e = i.extra
    if n not in VOP_RULES:
        return False
    d = i.dst[1]
    if e.get("opsel"):
        raise Refused(f"{n} with opsel is not modelled")

    def out(expr):
        lines.append(f"    v{d} = {expr};")

    def src(k):
        return _bits_src(i.srcs[k], None)

    if n == "v_nop":
        lines.append("    // v_nop")
        return True
    if n == "v_mov_b32_e32":
        out(src(0))
        return True
    if n in ("v_lshlrev_b32_e32", "v_lshrrev_b32_e32", "v_ashrrev_i32_e32",
             "v_lshlrev_b32_e64", "v_lshrrev_b32_e64", "v_ashrrev_i32_e64"):
        _no_mods(n, e)
        a, b = src(0), src(1)
        if "lshl" in n:
            out(f"({b} << ({a} & 31u))")
        elif "lshr" in n:
            out(f"({b} >> ({a} & 31u))")
        else:
            out(f"asuint(asint({b}) >> ({a} & 31u))")
        return True
    if n in ("v_and_b32_e32", "v_or_b32_e32", "v_xor_b32_e32"):
        _no_mods(n, e)
        sym = {"v_and_b32_e32": "&", "v_or_b32_e32": "|", "v_xor_b32_e32": "^"}[n]
        out(f"({src(0)} {sym} {src(1)})")
        return True
    if n == "v_add_nc_u32_e32":
        _no_mods(n, e)
        out(f"({src(0)} + {src(1)})")
        return True
    if n == "v_sub_nc_u32_e32":
        _no_mods(n, e)
        out(f"({src(0)} - {src(1)})")
        return True
    if n == "v_mul_lo_u32":
        _no_mods(n, e)
        out(f"({src(0)} * {src(1)})")
        return True
    if n == "v_mul_hi_u32":
        _no_mods(n, e)
        if not helpers:
            helpers.extend(HLSL_MULHI)
        out(f"_mul_hi_u32({src(0)}, {src(1)})")
        return True
    if n == "v_bfe_u32":
        _no_mods(n, e)
        if not helpers or HLSL_BFE[0] not in helpers:
            helpers.extend(HLSL_BFE)
        out(f"_bfe_u32({src(0)}, {src(1)}, {src(2)})")
        return True
    if n == "v_lshl_add_u32":
        _no_mods(n, e)
        a, b, c = src(0), src(1), src(2)
        out(f"(({a} << ({b} & 31u)) + {c})")
        return True
    if n == "v_add3_u32":
        _no_mods(n, e)
        out(f"({src(0)} + {src(1)} + {src(2)})")
        return True
    if n == "v_lshl_or_b32":
        _no_mods(n, e)
        out(f"(({src(0)} << ({src(1)} & 31u)) | {src(2)})")
        return True
    if n == "v_and_or_b32":
        _no_mods(n, e)
        out(f"(({src(0)} & {src(1)}) | {src(2)})")
        return True
    if n == "v_or3_b32":
        _no_mods(n, e)
        out(f"({src(0)} | {src(1)} | {src(2)})")
        return True
    if n == "v_xad_u32":
        _no_mods(n, e)
        out(f"(({src(0)} ^ {src(1)}) + {src(2)})")
        return True
    if n == "v_mad_u32_u24":
        _no_mods(n, e)
        out(f"((({src(0)} & 0xffffffu) * ({src(1)} & 0xffffffu)) + {src(2)})")
        return True
    if n in ("v_min_i32_e32", "v_max_i32_e32", "v_min_i32_e64", "v_max_i32_e64",
             "v_min_u32_e32", "v_max_u32_e32", "v_min_u32_e64", "v_max_u32_e64"):
        _no_mods(n, e)
        fn = "min" if "_min_" in n else "max"
        a, b = src(0), src(1)
        if "_i32" in n:
            out(f"asuint({fn}(asint({a}), asint({b})))")
        else:
            out(f"{fn}({a}, {b})")
        return True
    if n == "v_not_b32_e32":
        _no_mods(n, e)
        out(f"~{src(0)}")
        return True
    if n in ("v_trunc_f32_e32", "v_floor_f32_e32", "v_ceil_f32_e32",
             "v_fract_f32_e32"):
        _no_mods(n, e)
        fn = {"v_trunc_f32_e32": "trunc", "v_floor_f32_e32": "floor",
              "v_ceil_f32_e32": "ceil", "v_fract_f32_e32": "frac"}[n]
        out(f"asuint({fn}(asfloat({src(0)})))")
        return True

    if n == "v_bcnt_u32_b32":
        _no_mods(n, e)
        if not helpers or HLSL_BCNT[0] not in helpers:
            helpers.extend(HLSL_BCNT)
        out(f"_bcnt_add({src(0)}, {src(1)})")
        return True
    if n.startswith("v_cvt_f32_ubyte"):
        _no_mods(n, e)
        shift = int(n[-5]) * 8
        out(f"asuint((float)(({src(0)} >> {shift}u) & 0xFFu))")
        return True
    if n in ("v_cvt_f32_u32_e32", "v_cvt_f32_i32_e32"):
        if e.get("abs") or e.get("neg"):
            raise Refused(f"{n} with abs/neg is not modelled")
        expr = f"(float){src(0)}" if n == "v_cvt_f32_u32_e32" \
            else f"(float)asint({src(0)})"
        out(_fout(expr, e))
        return True
    if n == "v_cvt_pkrtz_f16_f32_e32":
        _no_mods(n, e)
        if not helpers or HLSL_PKRTZ[0] not in helpers:
            helpers.extend(HLSL_PKRTZ)
        out(f"_pkrtz_pair({_src(i.srcs[0], None)}, {_src(i.srcs[1], None)})")
        return True
    # ---- float arithmetic ------------------------------------------------
    if n == "v_sub_f32_e32":
        _no_mods(n, e)
        out(f"asuint(asfloat({src(0)}) - asfloat({src(1)}))")
        return True
    if n in ("v_add_f32_e32", "v_add_f32_e64"):
        a, b = i.srcs[:2]
        out(_fout(f"{_fexpr(a, 0, e)} + {_fexpr(b, 1, e)}", e))
        return True
    if n == "v_mul_f32_e32":
        a, b = i.srcs[:2]
        out(_fout(f"{_fexpr(a, 0, e)} * {_fexpr(b, 1, e)}", e))
        return True
    if n == "v_subrev_f32_e32":
        a, b = i.srcs[:2]
        out(_fout(f"{_fexpr(b, 1, e)} - {_fexpr(a, 0, e)}", e))
        return True
    if n in ("v_mul_legacy_f32_e32", "v_mul_legacy_f32_e64"):
        if e.get("abs") or e.get("neg"):
            raise Refused(f"{n} with abs/neg is not modelled")
        if not helpers or HLSL_MULLEGACY[0] not in helpers:
            helpers.extend(HLSL_MULLEGACY)
        out(_fout(f"asfloat(_mul_legacy_f32({src(0)}, {src(1)}))", e))
        return True
    if n in ("v_min_f32_e32", "v_min_f32_e64", "v_max_f32_e32", "v_max_f32_e64"):
        a, b = i.srcs[:2]
        fn = "min" if n.startswith("v_min") else "max"
        out(_fout(f"{fn}({_fexpr(a, 0, e)}, {_fexpr(b, 1, e)})", e))
        return True
    if n == "v_fma_f32":
        a, b, c = i.srcs[:3]
        out(_fout(f"mad({_fexpr(a, 0, e)}, {_fexpr(b, 1, e)}, {_fexpr(c, 2, e)})", e))
        return True
    if n == "v_fmac_f32_e32":
        # dst is both the third operand and the destination: the interpreter
        # reads v[dst] before it writes it, and HLSL evaluates the right-hand
        # side first, so `v3 = mad(x, y, v3);` is the same instruction.
        a, b = i.srcs[:2]
        out(_fout(f"mad({_fexpr(a, 0, e)}, {_fexpr(b, 1, e)}, asfloat(v{d}))", e))
        return True
    raise Refused(f"{n} is in VOP_RULES but has no HLSL rule")   # pragma: no cover


def _cbv_reads(imm, count, stage):
    """`count` dwords of the bound CBV starting at byte offset `imm`.

    The CBV is declared as 256 uint4s, so any 4-byte-aligned offset and any
    width up to the whole buffer is expressible: the dword index and the
    component are derived from the byte offset instead of requiring a
    16-byte-aligned uint4 access.
    """
    if imm < 0:
        raise Refused(f"{stage} CBV load offset {imm} is negative")
    if imm % 4:
        raise Refused(f"{stage} CBV load offset {imm} is not 4-byte aligned")
    first = imm >> 2
    if first + count > CBV_DWORDS:
        raise Refused(f"{stage} CBV load at {imm} + {count} dwords runs past the "
                      f"{CBV_DWORDS}-dword CBV")
    return [f"C0v[{(first + k) >> 2}].{'xyzw'[(first + k) & 3]}" for k in range(count)]


HLSL_PKRTZ = [
    "uint _f16_rtz(uint b) {",
    "    uint sign = (b >> 16) & 0x8000u; uint e = (b >> 23) & 0xffu; uint m = b & 0x7fffffu;",
    "    if (e == 0xffu) return sign | 0x7c00u | (m != 0u ? 0x200u : 0u);",
    "    if (e == 0u) return sign;",
    "    int ne = (int)e - 112;",
    "    if (ne >= 31) return sign | 0x7c00u;",
    "    if (ne <= 0) return sign;",
    "    return sign | ((uint)ne << 10) | (m >> 13);",
    "}",
    "uint _pkrtz_pair(float a, float b) {",
    "    return _f16_rtz(asuint(a)) | (_f16_rtz(asuint(b)) << 16);",
    "}",
]

HLSL_MULHI = [
    "uint _mul_hi_u32(uint a, uint b) { return (uint)(((uint64_t)a * (uint64_t)b) >> 32); }",
]

# AMD's legacy multiply (v_mul_legacy_f32): a zero operand forces +0 whatever the
# other operand is, instead of the IEEE NaN that inf*0 produces.  This is the
# rule the shared interpreter implements, written out in bits so the two agree.
HLSL_MULLEGACY = [
    "uint _mul_legacy_f32(uint a, uint b) {",
    "    if ((a & 0x7fffffffu) == 0u || (b & 0x7fffffffu) == 0u) return 0u;",
    "    return asuint(asfloat(a) * asfloat(b));",
    "}",
]

HLSL_BCNT = [
    "uint _bcnt_add(uint a, uint b) { return (uint)countbits(a) + b; }",
]

# Bit field extract: offset = src1 & 31, width = (src2 & 31) + 1 (RDNA2 ISA).
HLSL_BFE = [
    "uint _bfe_u32(uint a, uint b, uint c) {",
    "    uint off = b & 31u; uint width = (c & 31u) + 1u;",
    "    uint mask = width == 32u ? 0xffffffffu : ((1u << width) - 1u);",
    "    return (a >> off) & mask;",
    "}",
]



def _hlsl_type(component_type: str, count: int) -> str:
    return component_type if count == 1 else f"{component_type}{count}"



def _vs_in_struct(abi):
    """`struct VSIn {...}` lines plus the per-element VGPR assignments."""
    mode = abi["mode"]
    decl, assigns = [], []
    if mode == ABI_SYNTHETIC:
        decl.append("struct VSIn { float4 POSITION : POSITION; };")
        for item in abi["preload"]:
            k = item["component"]
            assigns.append(f"    v{item['vgpr']} = asuint(inp.POSITION.{'xyzw'[k]});")
        return decl, assigns, "VSIn inp"
    if mode == ABI_NONE:
        return [], ["    // no preloaded inputs: ISG1 declares no elements"], ""
    fields = []
    for k, vid in enumerate(abi.get("vertex_id") or []):
        fields.append(f"    uint vid{k} : SV_VertexID;")
        assigns.append(f"    v{vid} = inp.vid{k};")
    for k, iid in enumerate(abi.get("instance_id") or []):
        fields.append(f"    uint iid{k} : SV_InstanceID;")
        assigns.append(f"    v{iid} = inp.iid{k};")
    for n, el in enumerate(abi["input_layout"]):
        cname = el["components"][0]
        fields.append(f"    {_hlsl_type(cname, len(el['components']))} attr{n} : {el['semantic']};")
        for k, comp_type in enumerate(el["components"]):
            reg = el["vgpr_base"] + k
            if comp_type == "uint":
                assigns.append(f"    v{reg} = inp.attr{n}.{'xyzw'[k]};")
            else:
                assigns.append(f"    v{reg} = asuint(inp.attr{n}.{'xyzw'[k]});")
    decl.append("struct VSIn {")
    decl.extend(fields)
    decl.append("};")
    return decl, assigns, "VSIn inp"


def translate_vs(code: bytes, meta, abi_mode=None):
    try:
        insts = decode_program(code)
    except rdna2.Unsupported as exc:
        raise Refused(_unmodelled(exc.enc, exc.op)) from None
    maxs = max([o.value for i in insts for o in i.srcs if o.kind == "sgpr"] +
               [i.dst[1] + i.dst[2] - 1 for i in insts if i.dst and i.dst[0] == "sgpr"] + [0])
    used_v = set()
    written_v = set()
    for i in insts:
        for o in i.srcs:
            if o.kind == "vgpr" and o.value not in written_v:
                used_v.add(o.value)
        if i.enc == "EXP":
            for r in i.extra["vsrcs"][:bin(i.extra["en"]).count("1")]:
                if r not in written_v:
                    used_v.add(r)
        written_v |= _writes(i)
    inputs = sorted(used_v)
    abi = resolve_input_abi(meta, inputs, abi_mode)
    exports = {}
    lines = []
    cbv_loads = []
    desc_quads = set()
    helpers = []
    for i in insts:
        n = i.name
        if i.enc == "SOPP":
            lines.append(f"    // {i.text()} (ignored)")
            continue
        if n in ("s_swappc_b64", "s_getpc_b64"):
            lines.append(f"    // {i.text()} (return-address bookkeeping)")
            continue
        if i.enc == "SMEM":
            # Same two-step shape the shipped PS uses: s_load_dword* fetches a
            # V# descriptor out of user SGPRs (elided, the descriptor is bound
            # statically), and s_buffer_load_* reads the constants it names.
            # A load straight out of a V# is *not* a data read, so it must not
            # become a C0v access.
            if not i.extra.get("buffer"):
                if i.dst[2] < 4:
                    raise Refused(f"VS {n} (SMEM op 0x{i.op:02x}) is not modelled")
                lines.append(f"    // {i.text()} (V# pointer fetch, bound as a CBV)")
                for quad in range(i.dst[2] // 4):
                    desc_quads.add(i.dst[1] + 4 * quad)
                continue
            if i.extra["sbase"] not in desc_quads:
                raise Refused(f"VS {n} base s[{i.extra['sbase']}:"
                              f"{i.extra['sbase'] + 3}] is not a fetched V# descriptor")
            reads = _cbv_reads(i.extra["imm"], i.dst[2], "VS")
            for k, read in enumerate(reads):
                lines.append(f"    s{i.dst[1] + k} = {read};")
            cbv_loads.append(i.extra["imm"])
            continue
        if n == "s_mov_b32":
            if i.dst[0] == "sgpr":
                lines.append(f"    s{i.dst[1]} = {_bits_src(i.srcs[0], None)};")
            else:
                lines.append(f"    // {i.text()} (special register ignored)")
            continue
        if _sop_hlsl(i, lines, helpers):
            continue
        if _vop_hlsl(i, lines, helpers):
            continue
        if i.enc == "EXP":
            tgt = i.extra["target"]
            if tgt < 12 or (tgt > 15 and tgt < 32):
                raise Refused(f"VS export target {tgt} is not a position/parameter")
            # The export is a side effect: it reads the VGPRs *at this point*.
            # Snapshot it here, because the shipped code reuses export VGPRs
            # afterwards (v2 is zeroed for param0 right after pos0 is written).
            vsrcs = i.extra["vsrcs"]
            tmp = f"_e{tgt}_{i.offset:x}"
            snap = ", ".join(f"asfloat(v{r})" for r in vsrcs[:4])
            lines.append(f"    float4 {tmp} = float4({snap});  // {i.text()}")
            exports[tgt] = (tmp, i.extra["en"])
            continue
        if i.enc == "VOP1" and i.op in (0x35, 0x36):
            raise Refused(_unmodelled(i.enc, i.op))
        raise Refused(f"VS lacks HLSL rule for {n}")

    if cbv_loads and not meta.get("cbv"):
        raise Refused("VS reads a CBV but PSV0 declares no CBV binding")
    if 12 not in exports:
        raise Refused("VS does not export pos0 (target 12): no valid position export")
    if bin(exports[12][1]).count("1") != 4:
        raise Refused("VS pos0 export is narrower than 4 components: no valid position export")
    decl = []
    for reg in range(maxs + 1):
        decl.append(f"    uint s{reg} = 0u;")
    vmax = max([i.dst[1] for i in insts if i.dst and i.dst[0] == "vgpr"] + inputs + [0])
    for reg in range(vmax + 1):
        decl.append(f"    uint v{reg} = 0u;")

    in_decl, in_assign, in_param = _vs_in_struct(abi)
    out_fields, out_assign = [], []
    # Emit the outputs in semantic order so the D3D12 register assignment the
    # VS produces matches the one the PS input signature expects (a
    # TEXCOORD0 declared after TEXCOORD1 lands in a different register).
    for tgt in sorted(exports, key=lambda t: (0 if t == 12 else 1, t)):
        tmp, en = exports[tgt]
        if tgt == 12:
            name, sem = "pos", "SV_Position"
        elif 13 <= tgt <= 15:
            # pos1..pos3 have no D3D12 output semantic (POSITIONn is not a
            # non-SV output name).  The export is still evaluated above so the
            # reference and the GPU agree on the program's effects, but it is
            # not carried into the pixel stage.
            lines.append(f"    // pos{tgt - 12} export {tmp} has no D3D12 output semantic")
            continue
        elif 32 <= tgt < 64:
            name, sem = f"p{tgt - 32}", f"TEXCOORD{tgt - 32}"
        else:
            raise Refused(f"VS export target {tgt} not modelled")
        out_fields.append(f"    float4 {name} : {sem};")
        out_assign.append(f"    o.{name} = {tmp};")

    head = []
    if cbv_loads:
        cbv_reg = meta["cbv"]["reg"]
        cbv_space = meta["cbv"]["space"]
        head = [f"// CBV from PSV0: b{cbv_reg} space{cbv_space}.",
                f"cbuffer C0Block : register(b{cbv_reg}, space{cbv_space}) {{ uint4 C0v[256]; }};",
                ""]
    hlsl = [
        f"// Translated from {meta['name']} ({meta['payload_offset']}, sha256 {meta['code_sha256'][:16]})",
        f"// Strict VS translation; input ABI: {abi['mode']}.",
    ] + head + helpers + in_decl + [
        "struct VSOut {",
    ] + out_fields + [
        "};",
        "",
        f"VSOut main({in_param})" if in_param else "VSOut main()",
        "{",
    ] + decl + in_assign + lines + [
        "    VSOut o;",
    ] + out_assign + [
        "    return o;",
        "}",
        "",
    ]
    return "\n".join(hlsl), insts, inputs, exports, abi


def varying_table(vexp, vs_exports):
    """Per-parameter export facts, from the reference VS run over the vertices.

    `vexp` is the VS's export map (target -> (tmp, enable mask)) and
    `vs_exports` the three export dictionaries `_run_vs` produced.  An entry is
    *constant* when the VS exported the same four 32-bit values for every drawn
    vertex, which is the only interpolation this reference can verify.
    """
    table = {}
    for idx in range(32):
        tgt = 32 + idx
        if tgt not in vexp:
            table[idx] = {"exported": False, "constant": False, "bits": None, "en": 0}
            continue
        vals = []
        for e in vs_exports:
            if tgt not in e or len(e[tgt][0]) < 4:
                vals = None
                break
            vals.append(tuple(e[tgt][0][:4]))
        constant = vals is not None and all(v == vals[0] for v in vals)
        table[idx] = {"exported": True, "en": vexp[tgt][1],
                      "constant": constant, "bits": vals[0] if constant else None}
    return table


def _check_interp_pairs(insts):
    """A p10 result may only be consumed by its matching p2.

    The reference lowers both halves of a p10/p2 pair to the attribute constant,
    which is exact for the *final* value but not for the intermediate one.  So
    the intermediate must not escape: it may only be read by the p2 that
    finishes the same attribute.
    """
    pending = {}
    for i in insts:
        if i.enc == "VINTRP":
            if i.name == "v_interp_p10_f32":
                pending[i.dst[1]] = i.extra["attr"]
                continue
            if i.name == "v_interp_p2_f32":
                prev = pending.pop(i.dst[1], None)
                if prev is None or prev != i.extra["attr"]:
                    raise Refused("v_interp_p2_f32 without a matching p10 of the "
                                  "same attribute")
                continue
        for o in i.srcs:
            if o.kind == "vgpr" and o.value in pending:
                raise Refused("a v_interp_p10_f32 result is read before its p2, so "
                              "the intermediate value is observable")
        if i.enc == "EXP":
            for r in i.extra["vsrcs"][:bin(i.extra["en"]).count("1")]:
                if r in pending:
                    raise Refused("a v_interp_p10_f32 result is exported before its "
                                  "p2, so the intermediate value is observable")
    if pending:
        raise Refused("v_interp_p10_f32 without a matching p2")


def translate_ps(code: bytes, meta, varyings=None):
    try:
        insts = decode_program(code)
    except rdna2.Unsupported as exc:
        raise Refused(_unmodelled(exc.enc, exc.op)) from None
    _check_interp_pairs(insts)
    maxs = max([o.value for i in insts for o in i.srcs if o.kind == "sgpr"] +
               [i.dst[1] + i.dst[2] - 1 for i in insts if i.dst and i.dst[0] == "sgpr"] + [0])
    exports = {}
    lines = []
    cbv_loads = []
    helpers = []
    interp_attrs = set()
    for i in insts:
        n = i.name
        if i.enc == "SOPP":
            lines.append(f"    // {i.text()} (ignored)")
            continue
        if n == "s_mov_b32":
            lines.append(f"    s{i.dst[1]} = {_bits_src(i.srcs[0], None)};")
            continue
        if _sop_hlsl(i, lines, helpers):
            continue
        if i.enc == "SMEM" and not i.extra.get("buffer") and i.op == 0x2:
            lines.append(f"    // {i.text()} (V# pointer fetch, bound as a CBV)")
            continue
        if i.enc == "SMEM" and i.extra.get("buffer"):
            reads = _cbv_reads(i.extra["imm"], i.dst[2], "PS")
            for k, read in enumerate(reads):
                lines.append(f"    s{i.dst[1] + k} = {read};")
            cbv_loads.append(i.extra["imm"])
            continue
        if i.enc == "VINTRP":
            idx = i.extra["attr_index"]
            comp = i.extra["attr_component"]
            sel = "xyzw"[comp]
            info = (varyings or {}).get(idx)
            if info is None:
                raise Refused(f"PS interpolates attr{idx}.{sel} but no vertex-stage "
                              "export table was supplied, so the value is undefined")
            if not info["exported"]:
                raise Refused(f"PS interpolates attr{idx}.{sel} but the VS does not "
                              f"export param{idx} (TEXCOORD{idx})")
            if not info["constant"]:
                raise Refused(f"PS interpolates attr{idx}.{sel}, which the VS exports "
                              "with a different value on some drawn vertex: the "
                              "reference shades uniformly, so a varying interpolation "
                              "cannot be verified")
            bits = info["bits"][comp]
            if not 1 <= (bits >> 23) & 0xFF <= 254:
                raise Refused(f"PS interpolates attr{idx}.{sel} = 0x{bits:08x}, which is "
                              "not a finite normal: the interpolator flushes denormals "
                              "and the two devices disagree on the sign")
            interp_attrs.add(idx)
            lines.append(f"    v{i.dst[1]} = asuint(inp.a{idx}.{sel});")
            continue
        if _vop_hlsl(i, lines, helpers):
            continue
        if i.enc == "EXP":
            tgt = i.extra["target"]
            if tgt >= 8:
                raise Refused("PS exporting a position target is not modelled")
            exports[tgt] = (i.extra["vsrcs"], i.extra["en"], i.extra["compr"])
            lines.append(f"    // {i.text()}")
            continue
        if i.enc == "VOP1" and i.op in (0x35, 0x36):
            raise Refused(_unmodelled(i.enc, i.op))
        raise Refused(f"PS lacks HLSL rule for {n}")

    if not exports:
        raise Refused("PS has no colour export")
    if cbv_loads and not meta.get("cbv"):
        raise Refused("PS reads a CBV but PSV0 declares no CBV binding")
    tgt, (vsrcs, en, compr) = sorted(exports.items())[0]
    if tgt != 0:
        raise Refused("only mrt0 is modelled")
    ncomp = bin(en).count("1")
    if compr:
        # two packed half pairs
        a, b = vsrcs[0], vsrcs[1]
        ret = (f"float4(f16tof32(v{a} & 0xffffu), f16tof32(v{a} >> 16), "
               f"f16tof32(v{b} & 0xffffu), f16tof32(v{b} >> 16))")
    elif ncomp == 4:
        ret = "float4(" + ", ".join(f"asfloat(v{r})" for r in vsrcs[:4]) + ")"
    elif ncomp == 1:
        ret = f"float4(asfloat(v{vsrcs[0]}), 0, 0, 1)"
    else:
        raise Refused("uncompressed export narrower than 4 is not modelled")

    decl = [f"    uint s{r} = 0u;" for r in range(maxs + 1)]
    vmax = max([i.dst[1] for i in insts if i.dst and i.dst[0] == "vgpr"] +
               [r for vs in exports.values() for r in vs[0]] + [0])
    decl += [f"    uint v{r} = 0u;" for r in range(vmax + 1)]
    cbv_reg = meta.get("cbv", {}).get("reg", 0)
    cbv_space = meta.get("cbv", {}).get("space", 0)
    # Only declare the cbuffer when the program actually reads it, so a
    # program with no PSV0 CBV does not carry a phantom b0/space0 binding
    # into the root signature.
    head = [f"// Strict PS translation. CBV from PSV0: b{cbv_reg} space{cbv_space}."]
    if cbv_loads:
        head += [f"cbuffer C0Block : register(b{cbv_reg}, space{cbv_space}) {{ uint4 C0v[256]; }};", ""]
    # The pixel-stage input signature carries one TEXCOORD per interpolated
    # attribute.  The VS exports them as TEXCOORDn, so the PSO links them by
    # semantic; the reference feeds the same constant the VS exported.
    ps_fields = ["    float4 pos : SV_Position;"]
    for idx in sorted(interp_attrs):
        ps_fields.append(f"    float4 a{idx} : TEXCOORD{idx};")
    hlsl = [
        f"// Translated from {meta['name']} ({meta['payload_offset']}, sha256 {meta['code_sha256'][:16]})",
    ] + head + helpers + [
        "struct PSIn {",
    ] + ps_fields + [
        "};",
        "float4 main(PSIn inp) : SV_Target",
        "{",
    ] + decl + lines + [
        f"    return {ret};",
        "}",
        "",
    ]
    return "\n".join(hlsl), insts, exports



def cmd_translate(a):
    d = Path(a.outdir)
    vmeta = json.loads((d / "vs.json").read_text(encoding="utf-8"))
    pmeta = json.loads((d / "ps.json").read_text(encoding="utf-8"))
    vcode = (d / "vs.bin").read_bytes()
    pcode = (d / "ps.bin").read_bytes()
    try:
        vhlsl, vinsts, vinputs, vexp, vabi = translate_vs(vcode, vmeta, a.abi)
        varyings, _ = vs_varyings(vcode, vexp, vabi)
        phlsl, pinsts, pexp = translate_ps(pcode, pmeta, varyings)
    except (rdna2.Unsupported, Refused) as e:
        print(f"REFUSED: {e}")
        return 3
    (d / "vs.hlsl").write_text(vhlsl, encoding="utf-8")
    (d / "ps.hlsl").write_text(phlsl, encoding="utf-8")
    (d / "vs.disasm.txt").write_text(
        "\n".join(f"{i.offset:06x}  {i.text()}" for i in vinsts) + "\n", encoding="utf-8")
    (d / "ps.disasm.txt").write_text(
        "\n".join(f"{i.offset:06x}  {i.text()}" for i in pinsts) + "\n", encoding="utf-8")
    (d / "vs-abi.json").write_text(json.dumps(vabi, indent=2) + "\n", encoding="utf-8")
    used = {i.extra["attr_index"]: varyings[i.extra["attr_index"]]
            for i in pinsts if i.enc == "VINTRP"}
    (d / "ps-interp.json").write_text(json.dumps({
        "note": ("interpolated attributes and the constant the VS exported for them; "
                 "the reference lowers v_interp_* to that constant and the HLSL reads "
                 "the matching TEXCOORD"),
        "attributes": {f"attr{k}": v for k, v in sorted(used.items())},
    }, indent=2) + "\n", encoding="utf-8")
    _write_proof(d, vmeta["name"], vmeta["payload_offset"], vcode, vhlsl, "vs")
    _write_proof(d, pmeta["name"], pmeta["payload_offset"], pcode, phlsl, "ps")
    print(vhlsl)
    print(phlsl)
    return 0



def _cbv_seed(color_bits, dwords=CBV_DWORDS):
    """The CBV the runner binds: C0v[0] is the colour, then dword i is i+1."""
    seed = list(color_bits)
    seed += [i + 1 for i in range(len(color_bits), dwords)]
    return seed


VSHARP_ADDR = 0x1000


def _vsharp_user_words(insts):
    """User SGPR words that supply a V# descriptor pointer.

    A shipped program fetches its descriptor with
    ``s_load_dwordx4 s[a:b], s[c:d]`` where ``s[c:d]`` was copied out of user
    data (``s_mov_b32 s2, s9``) or is itself a user word
    (``s_load_dwordx4 s[0:3], s[8:9], 0x60``).  The runner binds one CBV, so the
    descriptor base the reference sees must be the synthetic V# in the reference
    memory: the low word of every such pair is seeded with VSHARP_ADDR and the
    high word with 0.  Deriving the words from the code keeps a program that
    uses user data as a *value* unaffected.
    """
    written, copied = set(), {}
    for i in insts:
        if i.dst and i.dst[0] == "sgpr":
            if i.name == "s_mov_b32" and i.srcs[0].kind == "sgpr" \
                    and i.srcs[0].value not in written:
                copied[i.dst[1]] = i.srcs[0].value
            for k in range(i.dst[2]):
                written.add(i.dst[1] + k)
    seeds = set()
    for i in insts:
        if i.enc == "SMEM" and not i.extra.get("buffer"):
            base = i.extra["sbase"]
            for d in (0, 1):
                reg = base + d
                if reg in copied:
                    seeds.add(copied[reg] if d == 0 else None)
                elif reg not in written:
                    seeds.add(reg if d == 0 else None)
    seeds.discard(None)
    return seeds


def _reference_mem(insts, maxs, cbv_bits):
    """Memory + user-data block the runner's bindings correspond to."""
    mem, user = {}, [0] * (maxs + 1)
    cb_base = 0x400000
    for i, b in enumerate(_cbv_seed(cbv_bits)):
        mem[cb_base + 4 * i] = b
    seeds = _vsharp_user_words(insts)
    if not seeds and len(user) > 8:
        seeds = {8}
    for word in seeds:
        if word < len(user):
            user[word] = VSHARP_ADDR
    for k, v in enumerate([cb_base, 0, 4096, 0]):
        mem[VSHARP_ADDR + 4 * k] = v
    return mem, user


def _interp_lower(insts, varyings):
    """Lower `v_interp_*` to a move of the constant attribute value.

    Only reached for attributes the vertex stage exported identically on every
    drawn vertex (see the module docstring): the interpolated value is that
    constant, so a move is the exact result.  `translate_ps` has already
    refused every other case.
    """
    out = []
    for i in insts:
        if i.enc != "VINTRP":
            out.append(i)
            continue
        idx, comp = i.extra["attr_index"], i.extra["attr_component"]
        info = (varyings or {}).get(idx)
        if info is None or not info["constant"]:
            raise Refused(f"the reference has no constant for attr{idx} to "
                          "interpolate")
        out.append(rdna2.Inst(i.offset, 4, "VOP1", 0x01, "v_mov_b32_e32",
                              dst=("vgpr", i.dst[1], 1),
                              srcs=[rdna2.Opnd("literal", info["bits"][comp])]))
    off = 0
    for i in out:
        i.offset = off
        off += i.size
    return out


def _run_ps(code: bytes, color_bits, varyings=None):
    insts = _interp_lower(reference_program(code), varyings)
    maxs = max([o.value for i in insts for o in i.srcs if o.kind == "sgpr"] +
               [i.dst[1] + i.dst[2] - 1 for i in insts if i.dst and i.dst[0] == "sgpr"] + [0])
    abi = rdna2.LaunchAbi(user_sgprs=maxs + 1, tgid=(0, 0, 0), tidig_comp_cnt=0,
                          numthreads_x=1)
    mem, user = _reference_mem(insts, maxs, color_bits)
    interp = rdna2.WaveInterpreter(insts, abi, mem, {}, user)
    try:
        interp.run_wave((0, 0, 0), [(0, 0, 0)])
    except (RuntimeError, KeyError, ValueError) as exc:
        raise Refused(f"the reference interpreter cannot run the PS: {exc}") from None
    return interp.exports


def _run_vs(code: bytes, verts, abi=None, cbv_bits=None):
    insts = reference_program(code)
    maxs = max([o.value for i in insts for o in i.srcs if o.kind == "sgpr"] +
               [i.dst[1] + i.dst[2] - 1 for i in insts if i.dst and i.dst[0] == "sgpr"] + [0])
    # tidig_comp_cnt=-1 keeps the interpreter from writing v0.. from the lane
    # id: in a vertex shader the input VGPRs come from the input assembler, so
    # the explicit preload dict is the only source.  (The interpreter's tidig
    # preload is a compute-stage rule.)
    launch = rdna2.LaunchAbi(user_sgprs=maxs + 1, tgid=(0, 0, 0), tidig_comp_cnt=-1,
                             numthreads_x=1)
    out = []
    for n, v in enumerate(verts):
        mem, user = _reference_mem(insts, maxs, cbv_bits or [0, 0, 0, 0])
        interp = rdna2.WaveInterpreter(insts, launch, mem, {}, user)
        pre = abi_preload(abi, n)
        try:
            interp.run_wave((0, 0, 0), [(0, 0, 0)], preload=pre)
        except (RuntimeError, KeyError, ValueError) as exc:
            raise Refused(f"the reference interpreter cannot run the VS: {exc}") from None
        out.append(interp.exports)
    return out


def vs_varyings(vcode: bytes, vexp, abi):
    """Run the shipped VS per drawn vertex and describe its exports."""
    vs_exports = _run_vs(vcode, list(VERTS), abi)
    return varying_table(vexp, vs_exports), vs_exports


def blocker_ops(code: bytes, stage: str = "vs"):
    """Every instruction in `code` this emitter has no rule for.

    Reporting only: `translate_vs`/`translate_ps` refuse on the first one.  This
    scan names the whole set so the census can say which op costs how many
    programs, instead of hiding later blockers behind the first.
    """
    common = {"s_mov_b32"} | VOP_RULES | SOP_RULES
    extra = {"vs": {"s_swappc_b64", "s_getpc_b64"},
             "ps": {"v_interp_p10_f32", "v_interp_p2_f32", "v_interp_mov_f32"}}[stage]
    ok = common | extra
    out = {}
    try:
        insts = decode_program(code)
    except rdna2.Unsupported as exc:
        known = UNMODELLED_OPS.get((exc.enc, exc.op))
        out[known[0] if known else f"{exc.enc} 0x{exc.op:x}"] = 1
        return out
    for i in insts:
        if i.enc in ("SOPP", "SMEM", "EXP"):
            continue
        if i.name in ok:
            continue
        key = i.name or f"{i.enc} 0x{i.op:x}"
        out[key] = out.get(key, 0) + 1
    return out




def _u2f(bits):
    return struct.unpack("<f", struct.pack("<I", bits & 0xFFFFFFFF))[0]


VERTS = ((-1.0, -1.0, 0.0), (3.0, -1.0, 0.0), (-1.0, 3.0, 0.0))


def _clip_positions(vs_exports):
    """Per-vertex clip-space (x,y,z,w) from export target 12 (pos0).

    Returns None if any vertex does not export a position.
    """
    out = []
    for exp in vs_exports:
        if 12 not in exp:
            return None
        vals = exp[12][0]
        if len(vals) < 4:
            return None
        out.append(tuple(_u2f(v) for v in vals[:4]))
    return out


def _coverage(clip, W, H):
    """Pixel-centre coverage of the first triangle, as a set of (px, py).

    This is the reference fill rule, not a claim about RDNA2's edge rule:
    a pixel centre is inside when all three edge functions agree in sign with
    the triangle area.  Degenerate geometry (zero area, a non-positive or
    non-finite w, i.e. a vertex at the eye or behind it) covers nothing, which
    is what the degenerate wrapper VS exports (0,0,0,0).  A triangle with any
    vertex at or behind the eye therefore covers nothing here; a real pipeline
    would clip it and rasterise the visible part.  No modelled program needs
    that case.
    """
    if not clip or len(clip) < 3:
        return set()
    pts = []
    for (x, y, z, w) in clip[:3]:
        if not (math.isfinite(x) and math.isfinite(y) and math.isfinite(w)):
            return set()
        if w <= 0.0:
            return set()
        pts.append(((x / w * 0.5 + 0.5) * W, (0.5 - y / w * 0.5) * H))
    (x0, y0), (x1, y1), (x2, y2) = pts
    area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0)
    if area == 0.0:
        return set()
    sgn = 1.0 if area > 0.0 else -1.0
    xmin = max(0, int(math.floor(min(x0, x1, x2))))
    xmax = min(W - 1, int(math.ceil(max(x0, x1, x2))))
    ymin = max(0, int(math.floor(min(y0, y1, y2))))
    ymax = min(H - 1, int(math.ceil(max(y0, y1, y2))))
    covered = set()
    for py in range(ymin, ymax + 1):
        cy = py + 0.5
        for px in range(xmin, xmax + 1):
            cx = px + 0.5
            e0 = ((x2 - x1) * (cy - y1) - (y2 - y1) * (cx - x1)) * sgn
            e1 = ((x0 - x2) * (cy - y2) - (y0 - y2) * (cx - x2)) * sgn
            e2 = ((x1 - x0) * (cy - y0) - (y1 - y0) * (cx - x0)) * sgn
            if e0 >= 0.0 and e1 >= 0.0 and e2 >= 0.0:
                covered.add((px, py))
    return covered


def load_abi(d: Path):
    p = d / "vs-abi.json"
    if not p.is_file():
        return None
    try:
        return json.loads(p.read_text(encoding="utf-8"))
    except Exception:                                     # noqa: BLE001
        return None


def cmd_reference(a):
    d = Path(a.outdir)
    pcode = (d / "ps.bin").read_bytes()
    vcode = (d / "vs.bin").read_bytes()
    abi = load_abi(d)
    r, g, b, alpha = (int(a.color[i:i + 2], 16) for i in (0, 2, 4, 6))
    clear_bits = [rdna2.f2u(r / 255.0), rdna2.f2u(g / 255.0),
                  rdna2.f2u(b / 255.0), rdna2.f2u(alpha / 255.0)]
    cbv_hex = a.cbv_color or a.color
    cr, cg, cb, ca = (int(cbv_hex[i:i + 2], 16) for i in (0, 2, 4, 6))
    cbv_bits = [rdna2.f2u(cr / 255.0), rdna2.f2u(cg / 255.0),
                rdna2.f2u(cb / 255.0), rdna2.f2u(ca / 255.0)]
    # The vertex stage runs first: its exports are the pixel stage's inputs (and
    # the constant an interpolated attribute carries).
    W, H = a.width, a.height
    vs_exp = _run_vs(vcode, list(VERTS), abi, cbv_bits)
    vexp_targets = {i.extra["target"]: (None, i.extra["en"])
                    for i in decode_program(vcode) if i.enc == "EXP"}
    varyings = varying_table(vexp_targets, vs_exp)
    ps_exp = _run_ps(pcode, cbv_bits, varyings)
    if 0 not in ps_exp:
        raise SystemExit("PS did not export mrt0")
    vals, en, compr = ps_exp[0]
    if compr:
        def f16(bits):
            return rdna2._f16(bits & 0xFFFF)
        out = (rdna2.f2u(f16(vals[0])), rdna2.f2u(f16(vals[0] >> 16)),
               rdna2.f2u(f16(vals[1])), rdna2.f2u(f16(vals[1] >> 16)))
    else:
        out = tuple(vals[:4])
    clip = _clip_positions(vs_exp)
    covered = _coverage(clip, W, H) if clip else set()
    shaded = struct.pack("<4I", *out)
    clear = struct.pack("<4I", *clear_bits)
    blob = b"".join(shaded if (px, py) in covered else clear
                    for py in range(H) for px in range(W))
    Path(a.out).write_bytes(blob)
    sha = tr.hashlib.sha256(blob).hexdigest()
    interp = {f"attr{k}": v for k, v in sorted(varyings.items())
              if v["exported"] and k < 32}
    print(f"reference raster: {W}x{H}, coverage {len(covered)}/{W * H}, "
          f"PS export mrt0={out}, clear={tuple(clear_bits)}, sha256={sha[:16]}")
    print(f"reference VS exports: {vs_exp}")
    if getattr(a, "receipt", None):
        rec = {
            "width": W, "height": H, "color": a.color,
            "cbv_color": cbv_hex,
            "coverage": len(covered), "texels": W * H,
            "coverage_fraction": len(covered) / (W * H),
            "clear_rgba_bits": clear_bits, "cbv_rgba_bits": cbv_bits,
            "ps_export_mrt0_bits": list(out),
            "vs_clip_positions": clip,
            "vs_vertices": [list(v) for v in VERTS],
            "vs_input_abi": (abi or {}).get("mode"),
            "ps_interpolated_attributes": interp,
            "image_sha256": sha, "out": str(a.out),
            "fill_rule": "pixel-centre edge sign, zero area/w<=0 covers nothing",
            "shading": ("uniform: one PS evaluation per covered texel; an interpolated "
                        "attribute is the constant the VS exported for every vertex"),
        }
        Path(a.receipt).write_text(json.dumps(rec, indent=2) + "\n", encoding="utf-8")
    return 0



def cmd_verify(a):
    d = Path(a.outdir)
    bad = []
    for stage in ("vs", "ps"):
        hlsl = (d / f"{stage}.hlsl").read_text(encoding="utf-8")
        proof = json.loads((d / f"{stage}-translation.json").read_text(encoding="utf-8"))
        if "LENIENT" in hlsl or proof.get("gate") != GATE or proof.get("mode") != "strict":
            bad.append(stage)
        elif tr.hashlib.sha256(hlsl.encode("utf-8")).hexdigest() != proof.get("hlsl_sha256"):
            bad.append(stage + " hash")
    if bad:
        print("REFUSED: " + ", ".join(bad))
        return 3
    print("strict gate ok: vs + ps")
    return 0


def main():
    ap = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    p = sub.add_parser("extract"); p.add_argument("archive"); p.add_argument("vs")
    p.add_argument("ps"); p.add_argument("outdir")
    p = sub.add_parser("translate"); p.add_argument("outdir")
    p.add_argument("--abi", default=None, choices=["synthetic"],
                   help="force the labelled synthetic POSITION input binding")
    p = sub.add_parser("verify"); p.add_argument("outdir")
    p = sub.add_parser("reference"); p.add_argument("outdir")
    p.add_argument("--width", type=int, required=True); p.add_argument("--height", type=int, required=True)
    p.add_argument("--color", default="336699ff"); p.add_argument("--out", required=True)
    p.add_argument("--cbv-color", default=None,
                   help="seed the PS CBV with this colour instead of --color")
    p.add_argument("--receipt", default=None,
                   help="write a JSON raster receipt (coverage, clear, PS export, sha256)")
    a = ap.parse_args()
    fn = {"extract": cmd_extract, "translate": cmd_translate, "verify": cmd_verify,
          "reference": cmd_reference}[a.cmd]
    sys.exit(fn(a) or 0)


if __name__ == "__main__":
    main()
