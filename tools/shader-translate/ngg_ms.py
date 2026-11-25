#!/usr/bin/env python3
"""Native fallback: lower the canonical RDNA2 NGG shape to a mesh shader.

`mesh_gs_lower.py` decodes the shipped ``ms_6_6`` programs and refuses them by
name when no body is supplied.  This module is the *native fallback*: it
lowers the part of the program the container and the instruction stream do
prove, without inventing the arithmetic it does not.

What is lowered (canonical shape, measured on the archive)
----------------------------------------------------------
Every unique ``ms_6_6`` program ends with the same NGG tail::

    s_lshl_b32 sP, sP, 12
    s_or_b32   sC, sP, sV          ; m0 = (prims << 12) | verts
    s_mov_b32  m0, sC
    s_sendmsg  sendmsg(MSG_GS_ALLOC_REQ)
    exp pos0   ...                 ; per-lane vertex position (or a null export)
    exp paramN ...                 ; per-lane vertex attributes, register N
    exp prim   vW                  ; per-lane primitive word (10-bit indices)
    s_endpgm

The fallback turns that into:

* ``SetMeshOutputCounts(verts, prims)`` from the decoded m0 composition.  The
  two counts are *runtime metadata* (``vertex_count`` / ``primitive_count`` in
  the declaration record, the same place ``numthreads`` and the max output
  counts come from), because the native values are computed from a draw-args
  buffer the translator does not lower;
* ``out indices uint3[]`` from the decoded ``exp prim`` word: 10-bit fields at
  bits 0..9 / 10..19 / 20..29, with the ``0x80000000`` NGG "no primitive"
  marker recognised and dropped;
* ``out vertices`` from ``exp pos0`` and ``exp paramN``: the OSG1 element with
  register R takes its components from ``exp paramR`` (or ``exp pos0`` for
  ``SV_Position``), selected by the element mask.  That register mapping is
  what the container carries (OSG1 register + export target index); the
  element *order* is not invented;
* a 2x32 Wave64-on-32 emulation prelude: the D3D12 group is 64 threads (one
  NGG wave), split into two 32-lane halves that exchange through groupshared
  memory.  ``ngg_ballot64`` builds a real 64-bit lane mask from two groupshared
  32-bit ballots, so the module does not depend on a 64-wide hardware wave.

What is not lowered
-------------------
The per-lane *payload* (the arithmetic that produces the exported VGPRs) is
not translated.  The fallback constant-folds the export sources as far as the
linear instruction stream proves them (``s_mov``/``s_lshl``/``s_or``/
``v_mov``/``v_bfrev``/``v_and``/``v_or3``/... with constant inputs) and writes
0 for the rest.  Every module carries ``NGG_SHAPE_V1`` and
``semantic_equivalence: false``; the report counts ``shape_lowered`` separately
from ``translated`` and records ``payload_resolved``/``payload_unresolved``
components per program.

This is a shape/PSO path, not a semantic translation of the shipped
arithmetic.
"""
from __future__ import annotations

import re

SCHEMA = "vice.ngg-shape/1"
GATE = "ngg-shape-v1"
MARKER = "NGG_SHAPE_V1"

WAVE_SIZE = 64
HALF = 32
M0_VERTS_MASK = 0xFFF
M0_PRIM_SHIFT = 12
PRIM_NULL = 0x80000000
PRIM_INDEX_MASK = 0x3FF
POSITION_SV = 1

# Declaration keys the fallback needs in addition to the supplied-body path.
RUNTIME_KEYS = ("vertex_count", "primitive_count")

TOPOLOGY_INDICES = {"point": 1, "line": 2, "triangle": 3}

# Opcodes the constant folder models exactly.  Anything else that writes a
# scalar or vector register invalidates it (never guessed).
SCALAR_FOLD = {
    "s_mov_b32", "s_movk_i32", "s_lshl_b32", "s_lshr_b32", "s_ashr_i32",
    "s_and_b32", "s_or_b32", "s_xor_b32", "s_not_b32", "s_add_i32",
    "s_sub_i32", "s_mul_i32", "s_bfe_u32", "s_bfm_b32", "s_andn2_b32",
    "s_orn2_b32", "s_lshl1_add_u32", "s_lshl2_add_u32", "s_lshl3_add_u32",
    "s_lshl4_add_u32", "s_min_u32", "s_max_u32",
}
VECTOR_FOLD = {
    "v_mov_b32_e32", "v_mov_b32_e64", "v_bfrev_b32_e32", "v_bfrev_b32_e64",
    "v_and_b32_e32", "v_and_b32_e64", "v_or_b32_e32", "v_or_b32_e64",
    "v_xor_b32_e32", "v_xor_b32_e64", "v_not_b32_e32", "v_not_b32_e64",
    "v_lshlrev_b32_e32", "v_lshlrev_b32_e64", "v_lshrrev_b32_e32",
    "v_lshrrev_b32_e64", "v_ashrrev_i32_e32", "v_ashrrev_i32_e64",
    "v_add_nc_u32_e32", "v_add_nc_u32_e64", "v_add_u32_e32", "v_add_u32_e64",
    "v_sub_nc_u32_e32", "v_subrev_nc_u32_e32", "v_lshl_add_u32",
    "v_or3_b32", "v_bfe_u32", "v_bfi_b32", "v_mul_u32_u24_e32",
    "v_mul_u32_u24_e64", "v_cvt_f32_u32_e32", "v_cvt_u32_f32_e32",
}


def _ref(code: str, detail: str, gate: str = "lowering") -> dict:
    return {"code": code, "gate": gate, "detail": detail}


def _src_value(src):
    """A constant source value, or None when the source is a register."""
    if src.kind in ("const", "literal", "imm"):
        return src.value & 0xFFFFFFFF
    return None


def _dst_regs(inst):
    if not inst.dst:
        return None, 0
    regclass, index, count = inst.dst[0], inst.dst[1], inst.dst[2]
    return regclass, count


# ------------------------------------------------------------- constant fold
class Folder:
    """Conservative linear constant folder over the decoded instruction stream."""

    def __init__(self, insts):
        self.insts = insts
        self.sgpr = {}
        self.vgpr = {}
        self.unknown = 0
        self.at_exp = {}        # exp offset -> VGPR snapshot at that export
        self.at_alloc = None    # SGPR snapshot at MSG_GS_ALLOC_REQ

    def _get(self, regclass, index):
        if regclass == "sgpr":
            return self.sgpr.get(index)
        if regclass == "vgpr":
            return self.vgpr.get(index)
        return None

    def _set(self, regclass, index, value):
        if regclass == "sgpr":
            if value is None:
                self.sgpr.pop(index, None)
            else:
                self.sgpr[index] = value
        elif regclass == "vgpr":
            if value is None:
                self.vgpr.pop(index, None)
            else:
                self.vgpr[index] = value

    def value_of(self, src):
        constant = _src_value(src)
        if constant is not None:
            return constant
        return self._get(src.kind, src.value)

    def run(self):
        for inst in self.insts:
            self._step(inst)
        return self

    def _step(self, inst):
        regclass, count = _dst_regs(inst)
        name = inst.name
        if name == "exp":
            self.at_exp[inst.offset] = dict(self.vgpr)
        simm = inst.extra.get("simm16")
        if name == "s_sendmsg" and simm is not None and (simm & 0xF) == 9:
            self.at_alloc = dict(self.sgpr)
        # A destination wider than one dword (pairs, x2/x4) is not modelled.
        if regclass in ("sgpr", "vgpr") and count and count > 1:
            for index in range(inst.dst[1], inst.dst[1] + count):
                self._set(regclass, index, None)
            return
        if regclass == "sgpr":
            try:
                value = (self._eval_scalar(name, inst)
                         if name in SCALAR_FOLD else None)
            except (IndexError, KeyError, TypeError):
                value = None
            self._set("sgpr", inst.dst[1], value)
            return
        if regclass == "vgpr":
            try:
                value = (self._eval_vector(name, inst)
                         if name in VECTOR_FOLD else None)
            except (IndexError, KeyError, TypeError):
                value = None
            self._set("vgpr", inst.dst[1], value)
            return
        # v_readfirstlane_b32 writes an SGPR from a VGPR: exact when the VGPR
        # is constant (all lanes equal).
        if name == "v_readfirstlane_b32" and inst.dst and inst.dst[0] == "sgpr":
            source = inst.srcs[0] if inst.srcs else None
            self._set("sgpr", inst.dst[1],
                      self.value_of(source) if source is not None else None)
            return
        if name in ("s_cselect_b32", "s_cselect_b64", "s_cmp_eq_u32",
                    "s_cmp_gt_u32", "s_cmp_lt_u32", "s_cmpk_gt_u32"):
            # SCC-dependent: a destination SGPR is unknown.
            if inst.dst and inst.dst[0] == "sgpr":
                for index in range(inst.dst[1], inst.dst[1] + max(inst.dst[2], 1)):
                    self._set("sgpr", index, None)

    def _eval_scalar(self, name, inst):
        srcs = inst.srcs
        values = [self.value_of(src) for src in srcs]
        if name in ("s_mov_b32",):
            return values[0] if values else None
        if name == "s_movk_i32":
            if not values:
                return None
            value = values[0] & 0xFFFF
            return value | 0xFFFF0000 if value & 0x8000 else value
        if any(value is None for value in values):
            return None
        a = values[0]
        if name == "s_not_b32":
            return (~a) & 0xFFFFFFFF
        if name == "s_bfm_b32":
            return ((1 << (values[1] & 31)) - 1) << (a & 31) & 0xFFFFFFFF
        if name == "s_bfe_u32":
            control = values[1]
            offset = control & 31
            width = (control >> 16) & 0x7F
            if width == 0:
                return 0
            return (a >> offset) & ((1 << width) - 1)
        b = values[1] & 0xFFFFFFFF
        if name == "s_lshl_b32":
            return (a << (b & 31)) & 0xFFFFFFFF
        if name == "s_lshr_b32":
            return a >> (b & 31)
        if name == "s_ashr_i32":
            signed = a - (1 << 32) if a & 0x80000000 else a
            return (signed >> (b & 31)) & 0xFFFFFFFF
        if name == "s_and_b32":
            return a & b
        if name == "s_andn2_b32":
            return a & ~b & 0xFFFFFFFF
        if name == "s_orn2_b32":
            return a | ~b & 0xFFFFFFFF
        if name == "s_or_b32":
            return a | b
        if name == "s_xor_b32":
            return a ^ b
        if name in ("s_add_i32", "s_lshl1_add_u32", "s_lshl2_add_u32",
                    "s_lshl3_add_u32", "s_lshl4_add_u32"):
            shift = {"s_lshl1_add_u32": 1, "s_lshl2_add_u32": 2,
                     "s_lshl3_add_u32": 3, "s_lshl4_add_u32": 4}.get(name, 0)
            return ((a << shift) + b) & 0xFFFFFFFF
        if name == "s_sub_i32":
            return (a - b) & 0xFFFFFFFF
        if name == "s_mul_i32":
            return (a * b) & 0xFFFFFFFF
        if name == "s_min_u32":
            return min(a, b)
        if name == "s_max_u32":
            return max(a, b)
        return None

    def _eval_vector(self, name, inst):
        values = [self.value_of(src) for src in inst.srcs]
        if name in ("v_mov_b32_e32", "v_mov_b32_e64"):
            return values[0] if values else None
        if name == "v_bfrev_b32_e32" or name == "v_bfrev_b32_e64":
            if not values or values[0] is None:
                return None
            return int(f"{values[0]:032b}"[::-1], 2)
        if any(value is None for value in values):
            return None
        a = values[0]
        if name in ("v_not_b32_e32", "v_not_b32_e64"):
            return (~a) & 0xFFFFFFFF
        if name.startswith("v_lshlrev_b32"):
            return (values[1] << (a & 31)) & 0xFFFFFFFF
        if name.startswith("v_lshrrev_b32"):
            return values[1] >> (a & 31)
        if name.startswith("v_ashrrev_i32"):
            signed = values[1] - (1 << 32) if values[1] & 0x80000000 else values[1]
            return (signed >> (a & 31)) & 0xFFFFFFFF
        b = values[1]
        if name.startswith("v_and_b32"):
            return a & b
        if name.startswith("v_or_b32"):
            return a | b
        if name.startswith("v_xor_b32"):
            return a ^ b
        if name == "v_or3_b32":
            return a | b | values[2]
        if name.startswith("v_add_nc_u32") or name.startswith("v_add_u32"):
            return (a + b) & 0xFFFFFFFF
        if name.startswith("v_sub_nc_u32") or name.startswith("v_subrev_nc_u32"):
            return (b - a) & 0xFFFFFFFF
        if name == "v_lshl_add_u32":
            return ((a << (b & 31)) + values[2]) & 0xFFFFFFFF
        if name == "v_bfe_u32":
            offset = b & 31
            width = values[2] & 0x7F
            return 0 if width == 0 else (a >> offset) & ((1 << width) - 1)
        if name == "v_bfi_b32":
            return (a & b) | (~a & values[2])
        if name.startswith("v_mul_u32_u24"):
            return (a * b) & 0xFFFFFFFF
        return None


# ---------------------------------------------------------------- shape decode
def _last_write(insts, regclass, index, before):
    """Index of the last instruction writing (regclass, index) before `before`."""
    found = None
    for position, inst in enumerate(insts[:before]):
        cls, count = _dst_regs(inst)
        if cls == regclass and count and index >= inst.dst[1] and \
                index < inst.dst[1] + count:
            found = position
    return found


def trace_m0(insts):
    """Decode the canonical ``m0 = (prims << 12) | verts`` composition."""
    facts = {"canonical": False, "reason": None, "m0_offset": None,
             "alloc_offset": None, "verts": None, "prims": None,
             "m0_source": None, "shift": None}
    alloc = None
    for inst in insts:
        simm = inst.extra.get("simm16")
        if inst.name == "s_sendmsg" and simm is not None and (simm & 0xF) == 9:
            alloc = inst.offset
            break
    facts["alloc_offset"] = alloc
    if alloc is None:
        facts["reason"] = "no s_sendmsg sendmsg(MSG_GS_ALLOC_REQ)"
        return facts
    mov_index = None
    for position, inst in enumerate(insts):
        if inst.offset >= alloc:
            break
        if inst.name in ("s_mov_b32", "s_mov_b64") and inst.dst and \
                inst.dst[0] == "special" and inst.dst[1] == 124:   # m0
            mov_index = position
            facts["m0_offset"] = inst.offset
    if mov_index is None:
        facts["reason"] = "no s_mov_b32 m0, sN before MSG_GS_ALLOC_REQ"
        return facts
    mov = insts[mov_index]
    source = mov.srcs[0] if mov.srcs else None
    if source is None:
        facts["reason"] = "the m0 write has no source"
        return facts
    constant = _src_value(source)
    if constant is not None:
        facts.update(canonical=True, m0_source="immediate",
                     verts={"reg": None, "value": constant & M0_VERTS_MASK},
                     prims={"reg": None, "value": constant >> M0_PRIM_SHIFT},
                     shift=M0_PRIM_SHIFT)
        return facts
    if source.kind != "sgpr":
        facts["reason"] = f"m0 is written from a {source.kind} source"
        return facts
    m0_reg = source.value
    facts["m0_source"] = f"s{m0_reg}"
    or_index = _last_write(insts, "sgpr", m0_reg, mov_index)
    if or_index is None or insts[or_index].name not in ("s_or_b32", "s_or_b32_e64"):
        facts["reason"] = f"the last write to s{m0_reg} is not s_or_b32"
        return facts
    or_inst = insts[or_index]
    operands = [src for src in or_inst.srcs if src.kind == "sgpr"]
    if len(operands) != 2:
        facts["reason"] = "s_or_b32 does not have two SGPR operands"
        return facts
    shifted = None
    plain = None
    for src in operands:
        index = _last_write(insts, "sgpr", src.value, or_index)
        if index is None:
            # A preloaded SGPR has no write in the span; it is the plain count.
            plain = src.value
            continue
        inst = insts[index]
        if inst.name in ("s_lshl_b32", "s_lshl_b32_e64") and len(inst.srcs) >= 2:
            shift = _src_value(inst.srcs[1])
            if shift == M0_PRIM_SHIFT and inst.srcs[0].kind == "sgpr":
                shifted = inst.srcs[0].value
                facts["shift"] = shift
        else:
            plain = src.value
    if shifted is None or plain is None:
        facts["reason"] = ("m0 is not (prims << 12) | verts: no s_lshl_b32 by 12 "
                           "feeding one s_or_b32 operand")
        return facts
    facts.update(canonical=True, verts={"reg": f"s{plain}"},
                 prims={"reg": f"s{shifted}"})
    return facts


def export_shape(insts, osg1):
    """Map every OSG1 element onto its export target and component sources."""
    folder = Folder(insts).run()
    m0 = trace_m0(insts)
    exps = [inst for inst in insts if inst.name == "exp"]
    positions = [inst for inst in exps if inst.extra.get("target") in (12, 13, 14, 15)]
    params = {}
    for inst in exps:
        target = inst.extra.get("target")
        if target is not None and 32 <= target < 64:
            params.setdefault(target - 32, []).append(inst)
    prims = [inst for inst in exps if inst.extra.get("target") == 20]
    # exp paramN is the N-th parameter export; the OSG1 register field is the
    # output register, which also counts the position register.  The measured
    # canonical mapping is therefore the *order of first appearance* of the
    # non-position OSG1 registers: the k-th distinct register is param k.
    register_order = []
    for item in osg1.get("items") or ():
        if item["system_value"] == POSITION_SV:
            continue
        if item["register"] not in register_order:
            register_order.append(item["register"])
    elements = []
    for item in osg1.get("items") or ():
        register = item["register"]
        system = item["system_value"]
        if system == POSITION_SV:
            candidates = [inst for inst in positions if not inst.extra.get("en") == 0]
            source_kind = "pos0"
            param_index = None
        else:
            param_index = register_order.index(register)
            candidates = params.get(param_index, [])
            source_kind = f"param{param_index}"
        chosen = candidates[-1] if candidates else None
        components = []
        if chosen is not None:
            vsrcs = chosen.extra.get("vsrcs") or [0, 0, 0, 0]
            enabled = chosen.extra.get("en", 0)
            for component in range(4):
                if not (enabled >> component) & 1:
                    components.append({"component": component, "register": None,
                                       "value": None, "enabled": False})
                    continue
                reg = vsrcs[component]
                snapshot = folder.at_exp.get(chosen.offset) or {}
                value = snapshot.get(reg)
                components.append({"component": component, "register": f"v{reg}",
                                   "value": value, "enabled": True})
        elements.append({
            "semantic": item.get("semantic"),
            "semantic_index": item["semantic_index"],
            "system_value": system,
            "register": register,
            "param_index": param_index,
            "mask": item["mask"],
            "component_type": item["component_type"],
            "source": source_kind,
            "source_offset": chosen.offset if chosen is not None else None,
            "source_present": chosen is not None,
            "source_null": bool(chosen is not None and chosen.extra.get("en") == 0),
            "components": components,
        })
    prim_rows = []
    for inst in prims:
        vsrcs = inst.extra.get("vsrcs") or [0]
        reg = vsrcs[0] if vsrcs else 0
        snapshot = folder.at_exp.get(inst.offset) or {}
        value = snapshot.get(reg)
        prim_rows.append({
            "offset": inst.offset,
            "register": f"v{reg}",
            "value": value,
            "null_marker": value == PRIM_NULL,
            "enabled": bool(inst.extra.get("en")),
        })
    real_prims = [row for row in prim_rows if row["enabled"] and not row["null_marker"]]
    resolved = sum(1 for element in elements
                   for component in element["components"]
                   if component["enabled"] and component["value"] is not None)
    enabled = sum(1 for element in elements
                  for component in element["components"] if component["enabled"])
    return {
        "elements": elements,
        "prim_exports": prim_rows,
        "real_prim_exports": real_prims,
        "payload_components": enabled,
        "payload_resolved": resolved,
        "payload_unresolved": enabled - resolved,
        "counts": {
            "verts": (folder.at_alloc or {}).get(_reg_number(
                (m0.get("verts") or {}).get("reg"))),
            "prims": (folder.at_alloc or {}).get(_reg_number(
                (m0.get("prims") or {}).get("reg"))),
        },
    }


def _reg_number(name):
    if not name or not name.startswith("s"):
        return -1
    try:
        return int(name[1:])
    except ValueError:
        return -1


# --------------------------------------------------------------------- HLSL
def prelude(columns):
    """The 2x32 Wave64-on-32 emulation helpers (groupshared, no wave intrinsics)."""
    return f"""// ---- 2x32 Wave64-on-32 emulation (gate {GATE}) ---------------------------
// The D3D12 group is one 64-lane NGG wave split into two 32-lane halves.
// Cross-half data and the 64-bit lane mask travel through groupshared memory,
// never through a wave intrinsic, so a wave32 target is correct.
#define NGG_WAVE_SIZE {WAVE_SIZE}
#define NGG_HALF_SIZE {HALF}
groupshared uint g_ngg_ballot[2];
groupshared uint g_ngg_stage[NGG_WAVE_SIZE][{columns}];

uint ngg_lane(uint3 gtid) {{ return gtid.x; }}            // 0..63
uint ngg_half(uint lane) {{ return lane >> 5; }}          // 0 or 1
uint ngg_sub(uint lane) {{ return lane & 31u; }}
uint ngg_mbcnt(uint3 gtid) {{ return ngg_lane(gtid); }}    // v_mbcnt_lo + v_mbcnt_hi

uint64_t ngg_ballot64(bool pred, uint lane) {{
    uint half = ngg_half(lane), sub = ngg_sub(lane);
    if (sub == 0u) g_ngg_ballot[half] = 0u;
    GroupMemoryBarrierWithGroupSync();
    if (pred) InterlockedOr(g_ngg_ballot[half], 1u << sub);
    GroupMemoryBarrierWithGroupSync();
    return ((uint64_t)g_ngg_ballot[1] << 32) | (uint64_t)g_ngg_ballot[0];
}}
bool ngg_mask_bit(uint64_t mask, uint lane) {{
    return ((mask >> lane) & 1ull) != 0ull;
}}
void ngg_stage(uint lane, uint column, uint value) {{
    g_ngg_stage[lane][column] = value;
}}
uint ngg_readlane(uint lane, uint column) {{
    return g_ngg_stage[lane][column];
}}
"""


def _hex32(value):
    return f"0x{value:08x}u"


def _float_expr(value):
    if value is None:
        return "asfloat(0u)"
    return f"asfloat({_hex32(value)})"


def build_body(shape, declaration, struct_name, index_type, members):
    """The lowered body: counts, indices and vertex exports in NGG shape."""
    topology = declaration["output_topology"]
    index_count = TOPOLOGY_INDICES[topology]
    columns = 4 * max(1, len(shape["elements"]))
    lines = []
    lines.append(f"    uint lane = ngg_mbcnt(gtid);")
    lines.append(f"    uint ngg_verts = {declaration['vertex_count']}u;")
    lines.append(f"    uint ngg_prims = {declaration['primitive_count']}u;")
    lines.append("    // native m0 = (prims << 12) | verts, then MSG_GS_ALLOC_REQ")
    lines.append("    uint m0 = (ngg_prims << 12) | ngg_verts;")
    lines.append("    (void)m0;")
    lines.append("    // SetMeshOutputCounts must dominate every output store, so every")
    lines.append("    // thread in the group calls it with the same uniform counts.")
    lines.append("    SetMeshOutputCounts(ngg_verts, ngg_prims);")
    lines.append("    // stage every exported component through groupshared memory")
    lines.append("    uint64_t active = ngg_ballot64(lane < ngg_verts, lane);")
    for element_index, element in enumerate(shape["elements"]):
        for component in element["components"]:
            if not component["enabled"]:
                continue
            column = 4 * element_index + component["component"]
            value = component["value"]
            provenance = (f"native {element['source']} "
                          f"{component['register']}")
            if value is None:
                lines.append(f"    ngg_stage(lane, {column}, 0u);"
                             f"   // {element['source']} component "
                             f"{component['component']}: UNRESOLVED ({provenance})")
            else:
                lines.append(f"    ngg_stage(lane, {column}, {_hex32(value)});"
                             f"   // {element['source']} component "
                             f"{component['component']}: {provenance}")
    lines.append("    GroupMemoryBarrierWithGroupSync();")
    lines.append("    if (ngg_mask_bit(active, lane)) {")
    lines.append(f"        {struct_name} out_vertex;")
    for element_index, element in enumerate(shape["elements"]):
        member, type_name, width = members[element_index]
        # The element mask selects components of the source export register;
        # a non-contiguous mask (e.g. TEXCOORD5 mask 0x0c) keeps its component
        # order, and the k-th struct component is the k-th set bit.
        selected = [c for c in range(4) if (element["mask"] >> c) & 1]
        if type_name in ("float", "half", "double"):
            values = [f"asfloat(ngg_readlane(lane, {4 * element_index + c}))"
                      for c in selected]
        else:
            values = [f"ngg_readlane(lane, {4 * element_index + c})"
                      for c in selected]
        vector = {1: "", 2: "2", 3: "3", 4: "4"}[width]
        lines.append(f"        out_vertex.{member} = "
                     f"{type_name}{vector}({', '.join(values[:width])});")
    lines.append("        verts[lane] = out_vertex;")
    lines.append("    }")
    if index_count == 3:
        prim_expr = ("uint3(prim_word & 0x3ffu, (prim_word >> 10) & 0x3ffu, "
                     "(prim_word >> 20) & 0x3ffu)")
    elif index_count == 2:
        prim_expr = "uint2(prim_word & 0x3ffu, (prim_word >> 10) & 0x3ffu)"
    else:
        prim_expr = "uint1(prim_word & 0x3ffu)"
    lines.append("    uint64_t prim_active = ngg_ballot64(lane < ngg_prims, lane);")
    lines.append("    if (ngg_mask_bit(prim_active, lane)) {")
    real = shape["real_prim_exports"]
    if real and real[0]["value"] is not None:
        lines.append(f"        uint prim_word = {_hex32(real[0]['value'])};"
                     f"   // native exp prim {real[0]['register']}")
    elif real:
        lines.append(f"        uint prim_word = 0u;   // native exp prim "
                     f"{real[0]['register']}: UNRESOLVED payload")
    else:
        lines.append("        uint prim_word = 0u;   // no real exp prim word decoded")
    lines.append(f"        prims[lane] = {prim_expr};")
    lines.append("    }")
    return "\n".join(lines), columns


def _member_name(semantic, index):
    base = re.sub(r"[^0-9A-Za-z_]", "", (semantic or "attr").lower()) or "attr"
    if base.startswith("sv_"):
        base = base[3:]
    return f"{base}{index}" if index else base


def _hlsl_scalar(component_type):
    return {1: "uint", 2: "int", 3: "float", 4: "uint", 5: "int",
            6: "half", 7: "uint64_t", 8: "int64_t", 9: "double"}.get(
                component_type, "uint")


# ------------------------------------------------------------------ lowering
def lower_ngg(evidence, declaration):
    """Lower one NGG program to a shape-faithful mesh body, or refuse by name."""
    refusals = []
    control = evidence.get("control") or {}
    osg1 = evidence.get("osg1") or {}
    insts = evidence.get("_instructions")
    if insts is None:
        return {"status": "refused", "gate": GATE, "hlsl_body": None,
                "refusals": [_ref("ms.ngg_no_instructions",
                                  "the decoded instruction stream is required for "
                                  "the NGG shape lowering")],
                "shape": None}
    if not control.get("present") or not control.get("prim"):
        return {"status": "refused", "gate": GATE, "hlsl_body": None,
                "refusals": [_ref("ms.ngg_not_canonical",
                                  "the program does not carry MSG_GS_ALLOC_REQ + "
                                  "exp prim")],
                "shape": None}
    m0 = trace_m0(insts)
    if not m0["canonical"]:
        refusals.append(_ref("ms.ngg_m0_shape_unresolved", m0["reason"] or
                             "m0 is not (prims << 12) | verts"))
    shape = export_shape(insts, osg1)
    if not any(element["source_present"] for element in shape["elements"]
               if element["system_value"] == POSITION_SV):
        refusals.append(_ref("ms.ngg_position_export_missing",
                             "no enabled exp pos0 export; SV_Position cannot be "
                             "written"))
    if len(shape["real_prim_exports"]) > 1:
        refusals.append(_ref(
            "ms.ngg_multiple_prim_exports",
            f"{len(shape['real_prim_exports'])} non-marker exp prim exports; the "
            "canonical shape exports at most one per lane"))
    for element in shape["elements"]:
        if element["component_type"] not in (1, 2, 3, 4, 5):
            refusals.append(_ref(
                "ms.ngg_component_type",
                f"OSG1 {element.get('semantic')}{element['semantic_index']} has "
                f"component type {element['component_type']}, which the shape "
                "lowering does not reinterpret"))
        if element["source_present"]:
            continue
        refusals.append(_ref(
            "ms.ngg_export_register_unmapped",
            f"OSG1 {element.get('semantic')}{element['semantic_index']} uses "
            f"register {element['register']} but there is no "
            f"exp {element['source']} for it"))
    for key in RUNTIME_KEYS:
        if declaration.get(key) in (None, "", []):
            refusals.append(_ref(
                "ms.ngg_runtime_metadata_missing",
                f"{key} is runtime metadata (the native value is computed from a "
                "draw-args buffer); supply it in the declaration record",
                "pso_path"))
    topology = declaration.get("output_topology")
    if topology not in TOPOLOGY_INDICES:
        refusals.append(_ref("ms.output_topology_invalid",
                             f"output_topology {topology!r} is not one of "
                             f"{sorted(TOPOLOGY_INDICES)}"))
    if declaration.get("numthreads") not in (None, [WAVE_SIZE, 1, 1]) and \
            list(declaration.get("numthreads") or []) != [WAVE_SIZE, 1, 1]:
        refusals.append(_ref(
            "ms.ngg_launch_shape_mismatch",
            f"the 2x32 emulation runs one {WAVE_SIZE}-thread NGG wave; numthreads "
            f"{declaration.get('numthreads')} is not [{WAVE_SIZE}, 1, 1]",
            "pso_path"))
    for key in ("vertex_count", "primitive_count"):
        value = declaration.get(key)
        if value is not None and (not isinstance(value, int) or value < 0):
            refusals.append(_ref("ms.ngg_runtime_metadata_invalid",
                                 f"{key} {value!r} is not a non-negative integer"))
    if declaration.get("vertex_count") is not None and \
            declaration.get("max_vertices") is not None and \
            isinstance(declaration.get("vertex_count"), int) and \
            declaration["vertex_count"] > declaration["max_vertices"]:
        refusals.append(_ref("ms.ngg_runtime_metadata_invalid",
                             "vertex_count exceeds max_vertices"))
    if declaration.get("primitive_count") is not None and \
            declaration.get("max_primitives") is not None and \
            isinstance(declaration.get("primitive_count"), int) and \
            declaration["primitive_count"] > declaration["max_primitives"]:
        refusals.append(_ref("ms.ngg_runtime_metadata_invalid",
                             "primitive_count exceeds max_primitives"))
    if refusals:
        return {"status": "refused", "gate": GATE, "hlsl_body": None,
                "refusals": refusals, "shape": shape, "m0": m0}
    # The caller passes the exact member identifiers its emitted struct uses,
    # so two semantics that lower to the same base name (SV_Position and
    # POSITION) cannot collide in the body.
    members = evidence.get("_members") or declaration.pop("_members", None)
    if members is None:
        members = [(_member_name(element.get("semantic") or "ATTR",
                                element["semantic_index"]),
                    _hlsl_scalar(element["component_type"]),
                    bin(element["mask"]).count("1"))
                   for element in shape["elements"]]
    body, columns = build_body(shape, declaration, "MSOutput",
                               TOPOLOGY_INDICES[topology], members)
    return {"status": "shape", "gate": GATE, "hlsl_body": body,
            "refusals": [], "shape": shape, "m0": m0,
            "stage_columns": columns,
            "payload_components": shape["payload_components"],
            "payload_resolved": shape["payload_resolved"],
            "payload_unresolved": shape["payload_unresolved"],
            "counts_source": "runtime-metadata",
            "prim_exports": len(shape["prim_exports"]),
            "real_prim_exports": len(shape["real_prim_exports"]),
            "summary": (f"m0=(prims<<12)|verts at +0x{m0['m0_offset']:x}, "
                        f"alloc +0x{m0['alloc_offset']:x}, "
                        f"{len(shape['real_prim_exports'])} prim word(s), "
                        f"{shape['payload_resolved']}/"
                        f"{shape['payload_components']} payload components "
                        "constant-folded")}


def describe(evidence):
    """Shape facts for the report (no HLSL)."""
    insts = evidence.get("_instructions") or []
    m0 = trace_m0(insts)
    shape = export_shape(insts, evidence.get("osg1") or {})
    return {"gate": GATE, "m0": m0,
            "payload_components": shape["payload_components"],
            "payload_resolved": shape["payload_resolved"],
            "payload_unresolved": shape["payload_unresolved"],
            "prim_exports": len(shape["prim_exports"]),
            "real_prim_exports": len(shape["real_prim_exports"]),
            "elements": [
                {"semantic": element["semantic"],
                 "semantic_index": element["semantic_index"],
                 "register": element["register"],
                 "source": element["source"],
                 "source_present": element["source_present"],
                 "mask": element["mask"]}
                for element in shape["elements"]]}
