"""Wave32/Wave64 static classifier for the shipped gfx1013 shader spans.

    python wave_classify.py scan --archive <shaders.rpf> --programs <programs.tsv> \
        --out <wave-classes.json> [--limit N] [--stages vs,ps,...]
    python wave_classify.py classify --code <code.bin>
    python wave_classify.py rules

This module answers one question per native code span: **does the span depend
on more than 32 active lanes?**  It is a static classifier, not a translator,
an interpreter, a wave64 execution engine or an emulator.  It never runs a
shader and never claims a Wave64 lowering exists.

Four classes are reported:

``wave64_dependent``
    A positive marker proves the span's shipped result needs lanes 32..63:
    ``v_mbcnt_hi_u32_b32`` (lane id + 32), ``v_permlanex16_b32`` (cross-16-lane
    permute), ``v_readlane_b32``/``v_writelane_b32`` with a constant lane index
    >= 32, a ``ds_swizzle_b32`` whose 64-lane map reaches across lane 31/32, or
    a direct ``exec_hi``/``vcc_hi`` read or ``exec_hi`` write.

``wave32_safe``
    The span is a wave64 entry (a 64-bit EXEC/VCC/mask form or an intra-row lane
    feature) but carries no dependent or weak rule.  Only the low 32 mask bits
    can matter, so running it as Wave32 is self-consistent.  The full
    instruction stream was walked to ``s_endpgm``.

``undetermined``
    A lane feature whose bound is not statically proven (a dynamic
    ``v_readlane_b32``/``v_writelane_b32`` lane index, or a 64-bit ballot
    reduction whose 64-lane intent is not proven), or the stream could not be
    walked, and no dependent marker.  Absence of a marker is **not** proof of
    Wave32 safety here, so it is not upgraded.

``not_wave64``
    No 64-bit EXEC/VCC/mask form and no lane feature: plain Wave32-shaped code.

## Why a word walker instead of the strict decoder

The strict subset decoder (``rdna2.decode``) refuses 13,261 of the 15,110
unique spans (it models a small translation surface).  A classifier that only
looked at decodable spans would miss the 4,756 mesh spans that all carry
``v_mbcnt_hi_u32_b32``.  ``walk`` therefore traverses instruction boundaries
using only the RDNA2 encoding-class size rules (which do not depend on opcode
support), then reads the opcode fields directly.  On all 1,849 spans the strict
decoder *does* accept, the walker's dependent and weak rule sets match the
decoder's exactly (see ``test_wave_classify.py``); ``scan`` also reports a
bounded strict-decoder cross-check.

## Classification rules (exact)

Each rule has an id, a class (``dependent``/``safe``/``weak``/``info``) and the
reason text that is recorded as evidence.  See ``RULES``.  A span is
``wave64_dependent`` if any ``dependent`` rule fires; ``undetermined`` if a
``weak`` rule fires (and no ``dependent``); ``wave32_safe`` if it is a wave64
entry (a 64-bit mask form or lane feature) with no ``dependent``/``weak`` rule;
otherwise ``not_wave64``.

The DS-swizzle rule is deliberately conservative: the swizzle pattern is a
5-bit lane permutation, which in the documented 32-lane-group model never
crosses lane 31/32.  We still flag a pattern whose *flat 64-lane* source map
reaches across 31/32 (``SWAP`` and wider ``BITMASK_PERM``) as dependent, and
record the exact pattern, because a false "safe" is worse than a false
"dependent" for this classifier.
"""
from __future__ import annotations

import argparse
import csv
import hashlib
import json
import mmap
import struct
import sys
import time
from collections import Counter, defaultdict
from dataclasses import dataclass
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-audit"))

import rdna2  # noqa: E402  (in-repo decoder: encoding facts + optional cross-check)

SCHEMA = "vice.wave-classes/1"
STAGES = ("vs", "ps", "cs", "gs", "hs", "ds", "ms")
STAGE_CODES = {"vs": 1, "ps": 2, "cs": 3, "gs": 4, "hs": 5, "ds": 6, "ms": 7}

# wave_class wire codes (shared with shader_index.py / the C loader).
WAVE_CLASSES = ("undetermined", "wave32_safe", "wave64_dependent", "not_wave64")
WAVE_CLASS_CODES = {name: code for code, name in enumerate(WAVE_CLASSES)}

# 9-bit VOP3 opcodes that are lane-index/permute features.
OP_VOP3 = {
    "v_mbcnt_lo_u32_b32": 0x365,
    "v_mbcnt_hi_u32_b32": 0x366,
    "v_permlanex16_b32": 0x378,
    "v_readlane_b32": 0x360,
    "v_writelane_b32": 0x361,
}
OP_VOP3_BY_NUM = {v: k for k, v in OP_VOP3.items()}
# VOP3 interpolation forms encode ATTR/CHAN/HIGH in src0, not a register.
VOP3_INTERP_OPS = frozenset((0x342, 0x343, 0x35A))

# SOP1 / SOP2 64-bit forms (public gfx10 opcode numbers).
SOP1_B64 = frozenset((0x04, 0x08, 0x0A, 0x1F, 0x21, 0x24, 0x25, 0x26, 0x3A))
SOP2_B64 = frozenset((0x0B, 0x0F, 0x11, 0x13, 0x15, 0x17, 0x19, 0x1B,
                      0x1D, 0x1F, 0x21, 0x25))
# saveexec / wrexec write EXEC implicitly, so they are EXEC mask use whatever
# the printed operands are.
SOP1_IMPLICIT_EXEC = frozenset((0x24, 0x25, 0x26, 0x3A))
SOP1_REDUCE_B64 = frozenset((0x10, 0x14))          # s_bcnt1_i32_b64, s_ff1_i32_b64
EXEC_REGS = frozenset((126, 127))
VCC_REGS = frozenset((106, 107))
MASK_REGS = EXEC_REGS | VCC_REGS

# RDNA2 encoding-class size helpers (mirror rdna2.decode's size decisions).
_DPP_SDWA_MARKERS = frozenset((0x0F9, 0x0FA, 0x0E9))
_VOP2_IMMEDIATE = frozenset((0x20, 0x21, 0x2D))    # madmk / madak / fmaak


# ---------------------------------------------------------------- rule table
# id -> (class, reason).  "class" is one of dependent / safe / weak / info.
RULES = {
    "mbcnt_hi": (
        "dependent",
        "v_mbcnt_hi_u32_b32 adds 32 to the lane id; the result is only correct "
        "when lanes 32..63 exist"),
    "permlanex16": (
        "dependent",
        "v_permlanex16_b32 exchanges data across the 16-lane group boundary; "
        "the shipped use assumes the 64-lane wave model"),
    "readlane_lane_ge32": (
        "dependent",
        "v_readlane/v_writelane names a constant lane index >= 32, which does "
        "not exist in a 32-lane wave"),
    "readlane_dynamic_lane": (
        "weak",
        "v_readlane/v_writelane lane index is dynamic; the 0..63 bound is not "
        "statically proven, so Wave32 safety is not certified"),
    "ds_swizzle_cross_half": (
        "dependent",
        "ds_swizzle_b32 pattern maps a lane in 0..31 to a source >= 32 (or the "
        "reverse) under a flat 64-lane interpretation"),
    "exec_hi_write": (
        "dependent",
        "direct write to exec_hi: the high EXEC half only exists for lanes "
        "32..63"),
    "exec_hi_read": (
        "dependent",
        "exec_hi is read as a value: a scalar data dependency on lanes 32..63"),
    "vcc_hi_read": (
        "dependent",
        "vcc_hi is read as a value: the high half of a ballot, a data "
        "dependency on lanes 32..63"),
    "ballot_b64_reduce": (
        "weak",
        "s_bcnt1_i32_b64/s_ff1_i32_b64 over vcc/exec consumes both 32-bit "
        "halves; in Wave32 vcc_hi is always 0 so the low result is "
        "self-consistent, but the shipped 64-lane intent is not proven"),
    "exec64_mask": (
        "safe",
        "64-bit EXEC mask save/restore/boolean; only the low 32 bits can matter "
        "in Wave32"),
    "vcc64_mask": (
        "safe",
        "64-bit VCC mask boolean; vcc_hi is always 0 in Wave32"),
    "b64_pair_other": (
        "safe",
        "64-bit scalar pair operation that does not touch EXEC/VCC lane masks"),
    "dpp_intra_row": (
        "safe",
        "DPP16/DPP8 permutes within a 16-lane row and never crosses lane 31/32"),
    "ds_swizzle_intra32": (
        "safe",
        "ds_swizzle_b32 pattern stays within 32-lane groups"),
    "mbcnt_lo": (
        "safe",
        "v_mbcnt_lo_u32_b32 produces the low-half lane id and is correct in "
        "both wave widths when no v_mbcnt_hi follows"),
    "readlane_lane_lt32": (
        "safe",
        "v_readlane/v_writelane constant lane index < 32 exists in Wave32"),
    "cndmask_mask": (
        "info",
        "v_cndmask selects per lane from vcc; mask use, no cross-half flow"),
    "vcmpx_exec": (
        "info",
        "v_cmpx writes EXEC; a lane mask, no cross-half data flow"),
}

# Rules that make a span a "wave64 entry": a 64-bit EXEC/VCC/mask form or a
# lane-index/permute feature.  info rules (v_cndmask/v_cmpx) do not by
# themselves make a span a wave64 entry.
B64_RULES = frozenset(("exec64_mask", "vcc64_mask", "b64_pair_other",
                       "ballot_b64_reduce"))
LANE_RULES = frozenset(("mbcnt_hi", "mbcnt_lo", "permlanex16",
                        "readlane_lane_ge32", "readlane_lane_lt32",
                        "readlane_dynamic_lane", "ds_swizzle_cross_half",
                        "ds_swizzle_intra32", "dpp_intra_row"))


@dataclass(slots=True)
class WalkInst:
    offset: int
    size: int          # -1 when the encoding class is unknown (walk stops)
    enc: str
    op: int
    w0: int
    w1: int | None
    w2: int | None


def _opnum(enc, w0):
    """Opcode number for one encoding class (no dict allocation)."""
    if enc == "SOPP" or enc == "SOPC":
        return (w0 >> 16) & 0x7F
    if enc == "SOP1":
        return (w0 >> 8) & 0xFF
    if enc == "SOPK":
        return (w0 >> 23) & 0x1F
    if enc == "SOP2":
        return (w0 >> 23) & 0x7F
    if enc == "VOP1":
        return (w0 >> 9) & 0xFF
    if enc == "VOPC":
        return (w0 >> 17) & 0xFF
    if enc == "VOP2":
        return (w0 >> 25) & 0x3F
    if enc == "SMEM":
        return (w0 >> 18) & 0xFF
    if enc == "VOP3":
        return (w0 >> 16) & 0x3FF
    if enc == "VOP3P":
        return (w0 >> 16) & 0x7F
    if enc == "MIMG":
        return ((w0 >> 18) & 0x7F) | ((w0 & 1) << 7)
    if enc == "DS":
        return (w0 >> 18) & 0xFF
    if enc in ("MUBUF", "FLAT"):
        return (w0 >> 18) & 0x7F
    if enc == "MTBUF":
        return (w0 >> 16) & 0x7
    if enc == "VINTRP":
        return (w0 >> 16) & 3
    return 0


def walk(code: bytes):
    """Walk instruction boundaries without requiring opcode support.

    Returns ``(instructions, stop)`` where ``stop`` is ``None`` when the walk
    reached ``s_endpgm`` (or the end of the code) and a reason string when an
    encoding class could not be sized.  Sizes follow the same rules as
    ``rdna2.decode``; only the size decision is used, never the operand model.
    """
    nwords = len(code) // 4
    if nwords == 0:
        return [], None
    words = struct.unpack_from("<%dI" % nwords, code, 0)
    out = []
    wi = 0
    while wi < nwords:
        w0 = words[wi]
        enc = rdna2.classify(w0)
        op = _opnum(enc, w0)
        w1 = words[wi + 1] if wi + 1 < nwords else None
        w2 = words[wi + 2] if wi + 2 < nwords else None
        size = _size(enc, op, w0, w1)
        offset = wi * 4
        if size is None:
            out.append(WalkInst(offset, -1, enc, op, w0, w1, w2))
            return out, f"unknown encoding {enc} at {offset:#x}"
        out.append(WalkInst(offset, size, enc, op, w0, w1, w2))
        if enc == "SOPP" and op == 0x01:      # s_endpgm
            return out, None
        wi += size // 4
    return out, None


def _size(enc, op, w0, w1):
    """Instruction size in bytes for one encoding class (mirrors rdna2.decode)."""
    if enc == "SOPP":
        return 4
    if enc == "SOP1":
        return 8 if (w0 & 0xFF) == 255 else 4
    if enc == "SOPC":
        return 8 if ((w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255) else 4
    if enc == "SOPK":
        return 8 if op == 0x15 else 4          # s_setreg_imm32_b32
    if enc == "SOP2":
        return 8 if ((w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255) else 4
    if enc in ("VOP1", "VOP2", "VOPC"):
        marker = w0 & 0x1FF
        if enc == "VOP2" and op in _VOP2_IMMEDIATE:
            return 8
        if marker in _DPP_SDWA_MARKERS or marker == 255:
            return 8
        return 4
    if enc == "VOP3":
        if w1 is None:
            return 8
        codes = (w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF)
        check = codes[1:] if op in VOP3_INTERP_OPS else codes
        return 12 if 255 in check else 8
    if enc == "VOP3P":
        if w1 is None:
            return 8
        codes = (w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF)
        return 12 if 255 in codes else 8
    if enc == "MIMG":
        return 8 + 4 * ((w0 >> 1) & 3)         # NSA address words
    if enc in ("DS", "MUBUF", "MTBUF", "FLAT", "SMEM", "EXP"):
        return 8
    if enc == "VINTRP":
        return 4
    return None


def swizzle_crosses_32(ctl: dict) -> bool:
    """True when the flat 64-lane source map sends any lane across 31/32."""
    for lane in range(64):
        src = rdna2.swizzle_source_lane(lane, ctl, 64)
        if (lane < 32) != (src < 32):
            return True
    return False


def _source_codes(ins):
    """Source register codes for one instruction (for high-half data reads)."""
    enc, op, w0, w1 = ins.enc, ins.op, ins.w0, ins.w1
    if enc == "SOP1":
        return (w0 & 0xFF,)
    if enc in ("SOP2", "SOPC"):
        return (w0 & 0xFF, (w0 >> 8) & 0xFF)
    if enc == "VOP1":
        return (w0 & 0x1FF,)
    if enc in ("VOP2", "VOPC"):
        # src1 is an 8-bit VGPR index in VOP2/VOPC, never a scalar special.
        return (w0 & 0x1FF,)
    if enc in ("VOP3", "VOP3P") and w1 is not None:
        codes = (w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF)
        # VOP3 interpolation: src0 is ATTR/CHAN/HIGH, not a register.
        return codes[1:] if (enc == "VOP3" and op in VOP3_INTERP_OPS) else codes
    return ()


def _lane_operand(w1, w2):
    """Classify a v_readlane/v_writelane lane operand.

    Returns ``("const", n)``, ``("dynamic", None)``.  Inline constants are
    128..192 (value 0..64); a literal (255) is the next dword.
    """
    s1 = (w1 >> 9) & 0x1FF
    if s1 == 255:
        if w2 is None:
            return "dynamic", None
        return "const", w2
    if 128 <= s1 <= 192:
        return "const", s1 - 128
    return "dynamic", None


# ---------------------------------------------------------------- analysis
def analyze_walk(insts, stop):
    """Turn a walked instruction stream into rule evidence and a class.

    Only the first occurrence of each rule is kept as an evidence record, plus
    the total count per rule.  This keeps a 12,000-instruction mesh span cheap
    while still recording exact evidence for every rule that fires.
    """
    rule_counts = Counter()
    first = {}             # rule -> evidence dict (first occurrence)
    reasons = []           # human refusal reasons (dependent/weak only)
    seen_reason = set()

    def add(rule, offset, mnemonic, detail=""):
        cls, reason = RULES[rule]
        rule_counts[rule] += 1
        if rule not in first:
            first[rule] = {"offset": offset, "rule": rule, "mnemonic": mnemonic,
                           "detail": detail or reason, "class": cls}
        if cls in ("dependent", "weak") and rule not in seen_reason:
            seen_reason.add(rule)
            reasons.append(reason)

    for ins in insts:
        if ins.size < 0:
            continue
        enc, op = ins.enc, ins.op
        w0, w1 = ins.w0, ins.w1
        if enc == "VOP3":
            name = OP_VOP3_BY_NUM.get(op)
            if name == "v_mbcnt_hi_u32_b32":
                add("mbcnt_hi", ins.offset, name)
            elif name == "v_mbcnt_lo_u32_b32":
                add("mbcnt_lo", ins.offset, name)
            elif name == "v_permlanex16_b32":
                add("permlanex16", ins.offset, name)
            elif name in ("v_readlane_b32", "v_writelane_b32"):
                kind, lane = _lane_operand(w1, ins.w2)
                if kind == "const" and lane >= 32:
                    add("readlane_lane_ge32", ins.offset, name, f"{name} lane={lane}")
                elif kind == "const":
                    add("readlane_lane_lt32", ins.offset, name, f"{name} lane={lane}")
                else:
                    add("readlane_dynamic_lane", ins.offset, name, f"{name} lane=dynamic")
            elif op == 0x101:                      # v_cndmask_b32_e64
                add("cndmask_mask", ins.offset, "v_cndmask_b32_e64")
        elif enc == "DS" and op == 0x35:      # ds_swizzle_b32
            ctl = rdna2.swizzle_control(w0 & 0xFFFF)
            if swizzle_crosses_32(ctl):
                add("ds_swizzle_cross_half", ins.offset, "ds_swizzle_b32",
                    f"ds_swizzle_b32 {ctl['text']} crosses lane 31/32")
            else:
                add("ds_swizzle_intra32", ins.offset, "ds_swizzle_b32",
                    f"ds_swizzle_b32 {ctl['text']}")
        elif enc in ("VOP1", "VOP2", "VOPC"):
            marker = w0 & 0x1FF
            if marker in (0x0FA, 0x0E9):
                add("dpp_intra_row", ins.offset,
                    "dpp8" if marker == 0x0E9 else "dpp16")
            if enc == "VOPC" and op >= 0x10:      # v_cmpx_* writes EXEC
                add("vcmpx_exec", ins.offset, "v_cmpx")
            if enc == "VOP2" and op == 0x01:      # v_cndmask_b32_e32
                add("cndmask_mask", ins.offset, "v_cndmask_b32_e32")
        elif enc == "SOP1":
            sdst = (w0 >> 16) & 0x7F
            ssrc0 = w0 & 0xFF
            if op in SOP1_B64:
                if op in SOP1_IMPLICIT_EXEC or {sdst, ssrc0} & EXEC_REGS:
                    add("exec64_mask", ins.offset, "s_*_b64 exec")
                elif {sdst, ssrc0} & VCC_REGS:
                    add("vcc64_mask", ins.offset, "s_*_b64 vcc")
                else:
                    add("b64_pair_other", ins.offset, "s_*_b64 pair")
            if op in SOP1_REDUCE_B64 and ssrc0 in MASK_REGS:
                add("ballot_b64_reduce", ins.offset, "s_bcnt1/ff1_i32_b64")
            if op == 0x03 and sdst == 127:        # s_mov_b32 exec_hi
                add("exec_hi_write", ins.offset, "s_mov_b32 exec_hi")
        elif enc == "SOP2":
            sdst = (w0 >> 16) & 0x7F
            s0, s1 = w0 & 0xFF, (w0 >> 8) & 0xFF
            if op in SOP2_B64:
                regs = {sdst, s0, s1}
                if regs & EXEC_REGS:
                    add("exec64_mask", ins.offset, "s_*_b64 exec")
                elif regs & VCC_REGS:
                    add("vcc64_mask", ins.offset, "s_*_b64 vcc")
                else:
                    add("b64_pair_other", ins.offset, "s_*_b64 pair")

        # High-half scalar reads: exec_hi (127) / vcc_hi (107) used as a value.
        # A 64-bit mask form names the pair base (126/106), never the _hi half,
        # so any 107/127 source field is a data read of lanes 32..63.
        for code in _source_codes(ins):
            if code == 127:
                add("exec_hi_read", ins.offset, f"{enc} <- exec_hi")
            elif code == 107:
                add("vcc_hi_read", ins.offset, f"{enc} <- vcc_hi")

    evidence = list(first.values())
    strong = [e for e in evidence if e["class"] == "dependent"]
    weak = [e for e in evidence if e["class"] == "weak"]
    safe = [e for e in evidence if e["class"] == "safe"]
    rules_fired = {e["rule"] for e in evidence}
    has_64bit = bool(rules_fired & B64_RULES)
    has_lane = bool(rules_fired & LANE_RULES)
    is_entry = has_64bit or has_lane
    if strong:
        wave_class = "wave64_dependent"
    elif stop is not None:
        wave_class = "undetermined"
        reasons = reasons or [f"instruction stream not fully walked: {stop}"]
    elif weak:
        wave_class = "undetermined"
    elif is_entry:
        wave_class = "wave32_safe"
    else:
        wave_class = "not_wave64"
    return {
        "wave_class": wave_class,
        "evidence": evidence,
        "refusal_reasons": reasons,
        "rule_counts": dict(rule_counts),
        "strong_rules": sorted({e["rule"] for e in strong}),
        "weak_rules": sorted({e["rule"] for e in weak}),
        "safe_rules": sorted({e["rule"] for e in safe}),
        "has_64bit_mask_use": has_64bit,
        "has_lane_feature": has_lane,
        "is_wave64_entry": is_entry,
        "walk_stop": stop,
    }


def classify_code(code: bytes, *, stage=None, crosscheck=False):
    """Classify one native code span.  Returns a JSON-ready dict."""
    insts, stop = walk(code)
    result = analyze_walk(insts, stop)
    result.update({
        "stage": stage,
        "code_bytes": len(code),
        "code_sha256": hashlib.sha256(code).hexdigest(),
        "instruction_count": sum(1 for i in insts if i.size > 0),
        "walked_instructions": len(insts),
    })
    if crosscheck:
        result["decode_crosscheck"] = _decode_crosscheck(code, result)
    return result


def _decode_crosscheck(code, result):
    """Compare the walker's rule sets with the strict decoder, if it decodes.

    Dependent and weak rules are compared separately so the agreement claim is
    exact: ``ballot_b64_reduce`` is a weak rule and must appear in the decoder's
    weak set, not its dependent set.
    """
    try:
        decoded = rdna2.decode(code)
    except Exception as exc:                  # Unsupported or malformed
        return {"decoded": False, "reason": f"{type(exc).__name__}: {exc}"}
    dep, weak = set(), set()
    for ins in decoded:
        n = ins.name
        if n == "v_mbcnt_hi_u32_b32":
            dep.add("mbcnt_hi")
        elif n == "v_permlanex16_b32":
            dep.add("permlanex16")
        elif n in ("v_readlane_b32", "v_writelane_b32"):
            lane = ins.srcs[1] if len(ins.srcs) > 1 else None
            if lane is not None and lane.kind in ("const", "literal"):
                if lane.value >= 32:
                    dep.add("readlane_lane_ge32")
            else:
                weak.add("readlane_dynamic_lane")
        elif n == "ds_swizzle_b32":
            if swizzle_crosses_32(ins.extra["swizzle"]):
                dep.add("ds_swizzle_cross_half")
        elif n == "s_mov_b32" and ins.dst and ins.dst[0] == "special" and ins.dst[1] == 127:
            dep.add("exec_hi_write")
        elif n in ("s_bcnt1_i32_b64", "s_ff1_i32_b64") and ins.srcs \
                and ins.srcs[0].kind == "special" and ins.srcs[0].value in MASK_REGS:
            weak.add("ballot_b64_reduce")
        for s in ins.srcs:
            if s.kind == "special" and s.value == 127:
                dep.add("exec_hi_read")
            elif s.kind == "special" and s.value == 107:
                dep.add("vcc_hi_read")
    walk_dep = set(result["strong_rules"])
    walk_weak = set(result["weak_rules"])
    agree = dep == walk_dep and weak == walk_weak
    return {"decoded": True, "instructions": len(decoded),
            "decoder_dependent_rules": sorted(dep),
            "walker_dependent_rules": sorted(walk_dep),
            "decoder_weak_rules": sorted(weak),
            "walker_weak_rules": sorted(walk_weak),
            "agree": agree}


# ---------------------------------------------------------------- corpus scan
def stage_of(profile):
    return (profile or "").split("_")[0]


def load_unique_spans(programs, stages=None):
    """Deduplicate containers by (stage, code_sha256), preserving first row."""
    unique = {}
    native = Counter()
    with Path(programs).open(encoding="utf-8", newline="") as f:
        for row in csv.DictReader(f, delimiter="\t"):
            stage = stage_of(row.get("profile"))
            if stages and stage not in stages:
                continue
            native[stage] += 1
            key = (stage, row.get("code_sha256"))
            unique.setdefault(key, row)
    return unique, native


def scan(archive, programs, *, stages=None, limit=0, crosscheck=0, workers=1):
    """Classify every unique span.  ``limit`` bounds spans per stage (0 = all).

    ``crosscheck`` runs the strict decoder on at most that many decoded spans
    and records agreement.  ``workers`` is accepted for CLI symmetry; the scan
    is single-process (container inflate dominates, not classification).
    """
    from translate import load_program   # in-repo read-only container reader

    unique, native = load_unique_spans(programs, stages)
    by_stage = defaultdict(list)
    for (stage, _sha), row in unique.items():
        by_stage[stage].append(row)
    for stage in by_stage:
        by_stage[stage].sort(key=lambda r: r["code_sha256"])
        if limit:
            by_stage[stage] = by_stage[stage][:limit]

    started = time.time()
    per_stage = {}
    rule_spans = Counter()
    rule_instr = Counter()
    class_spans = Counter()
    class_spans_stage = defaultdict(Counter)
    cross = {"attempted": 0, "decoded": 0, "agree": 0, "disagree": 0}
    examples = defaultdict(list)
    container_errors = Counter()
    spans = []
    entry_spans = Counter()          # wave64 entries by stage
    entry_classes = Counter()        # class of the wave64 entries only
    t_load = t_class = 0.0

    with open(archive, "rb") as f, mmap.mmap(f.fileno(), 0, access=mmap.ACCESS_READ) as data:
        for stage in STAGES:
            rows = by_stage.get(stage, [])
            if not rows:
                continue
            entry = {"stage": stage, "native_programs": native.get(stage, 0),
                     "unique_spans": len(unique_stage(unique, stage)),
                     "examined_spans": len(rows),
                     "classes": Counter(), "rule_spans": Counter(),
                     "rule_instructions": Counter(), "wave64_entries": 0,
                     "container_errors": 0}
            for row in rows:
                sha = row["code_sha256"]
                off = int(row["payload_offset"], 0)
                t0 = time.perf_counter()
                try:
                    profile, _fp, progs, raw = load_program(data, off, True)
                    prog, _fssm = progs[int(row.get("variant_index") or 0)]
                except Exception as exc:
                    container_errors[f"{stage}: {type(exc).__name__}"] += 1
                    entry["container_errors"] += 1
                    class_spans["undetermined"] += 1
                    class_spans_stage[stage]["undetermined"] += 1
                    spans.append({"stage": stage, "code_sha256": sha,
                                  "payload_offset": row["payload_offset"],
                                  "wave_class": "undetermined",
                                  "container_error": f"{type(exc).__name__}: {exc}"})
                    continue
                t_load += time.perf_counter() - t0
                do_cross = crosscheck and cross["attempted"] < crosscheck
                t0 = time.perf_counter()
                res = classify_code(prog.code, stage=stage, crosscheck=do_cross)
                t_class += time.perf_counter() - t0
                if do_cross:
                    cc = res.get("decode_crosscheck", {})
                    if cc.get("decoded"):
                        cross["decoded"] += 1
                        cross["agree" if cc.get("agree") else "disagree"] += 1
                    cross["attempted"] += 1
                cls = res["wave_class"]
                class_spans[cls] += 1
                class_spans_stage[stage][cls] += 1
                entry["classes"][cls] += 1
                if res["is_wave64_entry"]:
                    entry_spans[stage] += 1
                    entry["wave64_entries"] += 1
                    entry_classes[cls] += 1
                for rule, count in res["rule_counts"].items():
                    rule_spans[rule] += 1
                    rule_instr[rule] += count
                    entry["rule_spans"][rule] += 1
                    entry["rule_instructions"][rule] += count
                    if len(examples[rule]) < 3:
                        examples[rule].append({
                            "stage": stage, "code_sha256": sha[:16],
                            "payload_offset": row["payload_offset"],
                            "detail": next(e["detail"] for e in res["evidence"]
                                           if e["rule"] == rule)})
                spans.append({
                    "stage": stage, "code_sha256": sha,
                    "payload_offset": row["payload_offset"],
                    "wave_class": cls,
                    "is_wave64_entry": res["is_wave64_entry"],
                    "has_64bit_mask_use": res["has_64bit_mask_use"],
                    "has_lane_feature": res["has_lane_feature"],
                    "strong_rules": res["strong_rules"],
                    "weak_rules": res["weak_rules"],
                    "safe_rules": res["safe_rules"],
                    "refusal_reasons": res["refusal_reasons"],
                })
            entry["classes"] = dict(entry["classes"])
            entry["rule_spans"] = dict(entry["rule_spans"])
            entry["rule_instructions"] = dict(entry["rule_instructions"])
            per_stage[stage] = entry

    elapsed = time.time() - started
    examined = sum(e["examined_spans"] for e in per_stage.values())
    report = {
        "schema": SCHEMA,
        "kind": "static wave-width classifier; not a translation or wave64 "
                "execution/emulation claim",
        "archive": str(archive),
        "programs_tsv": str(programs),
        "stages": list(per_stage),
        "unique_spans": len(unique),
        "examined_spans": examined,
        "elapsed_seconds": round(elapsed, 2),
        "load_seconds": round(t_load, 2),
        "classify_seconds": round(t_class, 2),
        "spans_per_second": round(examined / elapsed, 1) if elapsed else None,
        "classes": dict(class_spans),
        "classes_by_stage": {s: dict(c) for s, c in class_spans_stage.items()},
        "wave64_entries": {
            "total": sum(entry_spans.values()),
            "by_stage": dict(entry_spans),
            "split": dict(entry_classes),
            "note": "wave64 entries are spans with a 64-bit EXEC/VCC/mask form "
                    "or a lane-index/permute feature; the split is the class "
                    "assigned to those entries only",
        },
        "rule_spans": dict(rule_spans),
        "rule_instructions": dict(rule_instr),
        "rules": {rid: {"class": cls, "reason": reason}
                  for rid, (cls, reason) in RULES.items()},
        "rule_examples": {k: v for k, v in examples.items()},
        "container_errors": dict(container_errors),
        "decode_crosscheck": cross,
        "per_stage": per_stage,
        "spans": spans,
    }
    return report


def unique_stage(unique, stage):
    return [(s, h) for (s, h) in unique if s == stage]


# ---------------------------------------------------------------- CLI
def cmd_scan(a):
    report = scan(a.archive, a.programs,
                  stages=tuple(a.stages.split(",")) if a.stages else None,
                  limit=a.limit, crosscheck=a.crosscheck)
    Path(a.out).write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
    print(json.dumps({
        "unique_spans": report["unique_spans"],
        "examined_spans": report["examined_spans"],
        "classes": report["classes"],
        "wave64_entries": report["wave64_entries"],
        "elapsed_seconds": report["elapsed_seconds"],
        "load_seconds": report["load_seconds"],
        "classify_seconds": report["classify_seconds"],
        "spans_per_second": report["spans_per_second"],
        "decode_crosscheck": report["decode_crosscheck"],
        "rule_spans": report["rule_spans"],
    }, indent=2))
    print(f"-> {a.out}")


def cmd_classify(a):
    code = Path(a.code).read_bytes()
    res = classify_code(code, crosscheck=True)
    print(json.dumps(res, indent=2))


def cmd_rules(_a):
    print(json.dumps({rid: {"class": cls, "reason": reason}
                      for rid, (cls, reason) in RULES.items()}, indent=2))


def main():
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    sub = ap.add_subparsers(dest="cmd", required=True)
    s = sub.add_parser("scan")
    s.add_argument("--archive", required=True)
    s.add_argument("--programs", required=True)
    s.add_argument("--out", required=True)
    s.add_argument("--stages", default=None)
    s.add_argument("--limit", type=int, default=0)
    s.add_argument("--crosscheck", type=int, default=0)
    s.set_defaults(func=cmd_scan)
    c = sub.add_parser("classify")
    c.add_argument("--code", required=True)
    c.set_defaults(func=cmd_classify)
    r = sub.add_parser("rules")
    r.set_defaults(func=cmd_rules)
    a = ap.parse_args()
    a.func(a)


if __name__ == "__main__":
    main()
