"""Extended gfx1013 decoder for the all-stage shader census.

`tools/shader-translate/rdna2.py` is the compute-subset decoder owned by the
translation workstream.  This module imports it (never edits it), widens its
opcode tables at run time, and provides a decoder that covers every encoding
present in the shipped VS/PS/GS/MS corpus: VINTRP, FLAT/GLOBAL, EXP, the full
SOP1/SOP2/SOPK/SOPP/SOPC set, all VOP1/VOP2/VOP3/VOP3P/VOPC forms, DS,
MUBUF/MTBUF, SMEM and the MIMG family.

Decode only: no translation or execution claim.  The text formatter mirrors
LLVM's gfx1013 MC printer so each instruction can be compared one-for-one with
LLVM in `crosscheck.py`.
"""
from __future__ import annotations

import struct
import sys
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
sys.path.insert(0, str(HERE.parent / "shader-translate"))

import opcodes  # noqa: E402
import rdna2  # noqa: E402

# ---------------------------------------------------------------- shared facts
# gfx10 special scalar registers LLVM names but the compute-subset table omits.
_EXTRA_SPECIAL = {
    235: "src_shared_base",
    236: "src_shared_limit",
    237: "src_private_base",
    238: "src_private_limit",
    239: "src_pops_exiting_wave_id",
    254: "src_lds_direct",
}
rdna2.SPECIAL_REG.update(_EXTRA_SPECIAL)
rdna2.PAIR_REG.update({106: "vcc", 126: "exec", 125: "null"})

# SDWA decoding in rdna2.py looks these up globally.
rdna2.VOP1 = dict(opcodes.VOP1)
rdna2.VOP2 = dict(opcodes.VOP2)
rdna2.VOP3 = dict(opcodes.VOP3)
rdna2.VOP3P = dict(opcodes.VOP3P)
rdna2.VOPC = dict(opcodes.VOPC)
rdna2.DS = dict(opcodes.DS)
rdna2.MUBUF = dict(opcodes.MUBUF)
rdna2.MTBUF = dict(opcodes.MTBUF)
rdna2.MIMG = dict(opcodes.MIMG)
rdna2.SMEM_NAMES = dict(opcodes.SMEM)
rdna2.SOP1 = dict(opcodes.SOP1)
rdna2.SOP2 = dict(opcodes.SOP2)
rdna2.SOPK = dict(opcodes.SOPK)
rdna2.SOPP = dict(opcodes.SOPP)
rdna2.SOPC = dict(opcodes.SOPC)

STATIC_TABLES = {
    "SOPP": opcodes.SOPP, "SOP1": opcodes.SOP1, "SOPC": opcodes.SOPC,
    "SOPK": opcodes.SOPK, "SOP2": opcodes.SOP2, "VOP1": opcodes.VOP1,
    "VOP2": opcodes.VOP2, "VOP3": opcodes.VOP3, "VOP3P": opcodes.VOP3P,
    "VOPC": opcodes.VOPC, "MIMG": opcodes.MIMG, "MUBUF": opcodes.MUBUF,
    "MTBUF": opcodes.MTBUF, "DS": opcodes.DS, "VINTRP": opcodes.VINTRP,
    "SMEM": opcodes.SMEM, "FLAT": opcodes.FLAT,
}

IMG_DIM = {0: "SQ_RSRC_IMG_1D", 1: "SQ_RSRC_IMG_2D", 2: "SQ_RSRC_IMG_3D",
           3: "SQ_RSRC_IMG_CUBE", 4: "SQ_RSRC_IMG_1D_ARRAY",
           5: "SQ_RSRC_IMG_2D_ARRAY", 6: "SQ_RSRC_IMG_2D_MSAA",
           7: "SQ_RSRC_IMG_2D_MSAA_ARRAY"}


class Unsupported(Exception):
    def __init__(self, offset, why):
        self.offset = offset
        super().__init__(f"unsupported at +0x{offset:04x}: {why}")


# ---------------------------------------------------------------- instruction
@dataclass
class Inst(rdna2.Inst):
    """Same shape as rdna2.Inst, with our formatter."""

    def text(self) -> str:
        return format_inst(self)


def _s(code, pos, literal, *, vgpr=False):
    if vgpr:
        return rdna2.vector_src(code, pos, literal)
    return rdna2.scalar_src(code, pos, literal)


def _pair(o: rdna2.Opnd) -> str:
    return rdna2.pair_text(o)


def _vpair(o: rdna2.Opnd) -> str:
    if o.kind == "vgpr":
        return f"v[{o.value}:{o.value + 1}]"
    return o.text()


def _mod_src(o: rdna2.Opnd, i: int, extra: dict) -> str:
    t = o.text()
    if extra.get("abs", 0) & (1 << i):
        t = f"|{t}|"
    if extra.get("neg", 0) & (1 << i):
        t = f"neg({t})" if t == "0" else f"-{t}"
    return t


def _imm16(v: int) -> str:
    return str(v) if v <= 15 else hex(v)


HW_REG_NAMES = {
    1: "HW_REG_MODE", 2: "HW_REG_STATUS", 3: "HW_REG_TRAPSTS",
    5: "HW_REG_GPR_ALLOC", 6: "HW_REG_LDS_ALLOC", 7: "HW_REG_IB_STS",
    15: "HW_REG_SH_MEM_BASES", 16: "HW_REG_TBA_LO", 17: "HW_REG_TBA_HI",
    18: "HW_REG_TMA_LO", 19: "HW_REG_TMA_HI", 20: "HW_REG_FLAT_SCR_LO",
    21: "HW_REG_FLAT_SCR_HI", 22: "HW_REG_XNACK_MASK", 23: "HW_REG_HW_ID1",
    24: "HW_REG_HW_ID2", 25: "HW_REG_POPS_PACKER",
}


def _hwreg(simm: int) -> str:
    hid, off_enc, sz_enc = simm & 0x1F, (simm >> 5) & 0x3F, (simm >> 11) & 0x1F
    size = sz_enc + 1
    offset = off_enc >> 1 if hid == 1 else off_enc
    name = HW_REG_NAMES.get(hid, str(hid))
    return f"hwreg({name})" if (offset, size) == (0, 32) else \
           f"hwreg({name}, {offset}, {size})"


def _src_text(o: rdna2.Opnd, pair: bool) -> str:
    if not pair:
        return o.text()
    if o.kind == "vgpr":
        return f"v[{o.value}:{o.value + 1}]"
    if o.kind == "sgpr":
        return f"s[{o.value}:{o.value + 1}]"
    if o.kind == "special":
        return rdna2.PAIR_REG.get(o.value, o.text())
    return o.text()


def _suffix(extra: dict, *, omod=True, clamp=True) -> str:
    s = ""
    if clamp and extra.get("clamp"):
        s += " clamp"
    if omod:
        s += {1: " mul:2", 2: " mul:4", 3: " div:2"}.get(extra.get("omod", 0), "")
    return s


# ---------------------------------------------------------------- parsing
def _static(enc, op, pos):
    table = STATIC_TABLES.get(enc, {})
    if op not in table:
        raise Unsupported(pos, f"{enc} op 0x{op:x} is not in the gfx1013 table")
    return table[op]


def _lit_next(code, pos):
    return struct.unpack_from("<I", code, pos + 4)[0] if pos + 4 < len(code) else None


def decode(code: bytes):
    out = []
    pos = 0
    while pos < len(code):
        if pos + 4 > len(code):
            raise Unsupported(pos, "truncated instruction")
        w0, = struct.unpack_from("<I", code, pos)
        enc = rdna2.classify(w0)
        op = rdna2._opnum(enc, w0)

        if enc == "EXP":
            if pos + 8 > len(code):
                raise Unsupported(pos, "truncated exp")
            w1, = struct.unpack_from("<I", code, pos + 4)
            ins = Inst(pos, 8, enc, 0, "exp", extra={
                "en": w0 & 0xF, "target": (w0 >> 4) & 0x3F,
                "compr": (w0 >> 10) & 1, "done": (w0 >> 11) & 1,
                "vm": (w0 >> 12) & 1,
                "vsrcs": [w1 & 0xFF, (w1 >> 8) & 0xFF,
                          (w1 >> 16) & 0xFF, (w1 >> 24) & 0xFF]})
            out.append(ins)
            pos += 8
            continue

        if enc in ("VOP1", "VOP2", "VOPC") and (w0 & 0x1FF) in (0x0F9, 0x0FA, 0x0E9):
            if (w0 & 0x1FF) == 0x0F9:
                try:
                    raw = rdna2.decode_sdwa(code, pos, enc, w0)
                except rdna2.Unsupported as e:
                    raise Unsupported(pos, str(e))
                ins = Inst(raw.offset, raw.size, raw.enc, raw.op, raw.name,
                           dst=raw.dst, srcs=raw.srcs, extra=raw.extra)
            else:
                ins = _decode_dpp(code, pos, enc, w0)
            out.append(ins)
            pos += ins.size
            continue

        if enc == "VINTRP":
            if pos + 4 > len(code):
                raise Unsupported(pos, "truncated vintrp")
            ins = Inst(pos, 4, enc, op, _static(enc, op, pos),
                       dst=("vgpr", (w0 >> 18) & 0xFF, 1),
                       extra={"attr": (w0 >> 10) & 0x3F, "chan": (w0 >> 8) & 3,
                              "vsrc": w0 & 0xFF})
            out.append(ins)
            pos += 4
            continue

        if enc == "SOPP":
            ins = Inst(pos, 4, enc, op, _static(enc, op, pos),
                       extra={"simm16": w0 & 0xFFFF})
        elif enc == "SOP1":
            name = _static(enc, op, pos)
            sd = (w0 >> 16) & 0x7F
            ssrc = w0 & 0xFF
            lit = _lit_next(code, pos) if ssrc == 255 else None
            dst64 = name in SOP1_DST64
            src64 = name in SOP1_SRC64
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=() if name in SOP1_NO_DST else
                           ("special" if sd in rdna2.SPECIAL_REG else "sgpr", sd, 2 if dst64 else 1),
                       srcs=[_s(ssrc, pos, lit)] if name not in SOP1_NO_SRC else [],
                       extra={"pair": dst64, "src64": src64, "lit": lit})
        elif enc == "SOPC":
            name = _static(enc, op, pos)
            lit = _lit_next(code, pos) if (w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255 else None
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       srcs=[_s(w0 & 0xFF, pos, lit), _s((w0 >> 8) & 0xFF, pos, lit)])
        elif enc == "SOPK":
            name = _static(enc, op, pos)
            simm = w0 & 0xFFFF
            sd = (w0 >> 16) & 0x7F
            if op == 0x15:                    # s_setreg_imm32_b32
                if pos + 8 > len(code):
                    raise Unsupported(pos, "truncated setreg immediate")
                value, = struct.unpack_from("<I", code, pos + 4)
                ins = Inst(pos, 8, enc, op, name, dst=("sgpr", sd, 1),
                           extra={"value": value, "hwreg_text": _hwreg(simm),
                                  "simm16": simm})
            elif op == 0x13:                  # s_setreg_b32 hwreg(...), sN
                ins = Inst(pos, 4, enc, op, name, dst=("sgpr", sd, 1),
                           extra={"simm16": simm, "hwreg_text": _hwreg(simm),
                                  "setreg": True})
            elif op == 0x12:                  # s_getreg_b32 sN, hwreg(...)
                ins = Inst(pos, 4, enc, op, name, dst=("sgpr", sd, 1),
                           extra={"simm16": simm, "hwreg_text": _hwreg(simm),
                                  "getreg": True})
            else:
                ins = Inst(pos, 4, enc, op, name,
                           dst=("special" if sd in rdna2.SPECIAL_REG else "sgpr", sd, 1),
                           extra={"simm16": simm})
        elif enc == "SOP2":
            name = _static(enc, op, pos)
            sd = (w0 >> 16) & 0x7F
            lit = _lit_next(code, pos) if (w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255 else None
            dst64 = name in SOP2_DST64
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=("special" if sd in rdna2.SPECIAL_REG else "sgpr", sd, 2 if dst64 else 1),
                       srcs=[_s(w0 & 0xFF, pos, lit), _s((w0 >> 8) & 0xFF, pos, lit)],
                       extra={"pair": dst64, "src0_64": name in SOP2_SRC0_64,
                              "src1_64": name in SOP2_SRC1_64, "lit": lit})
        elif enc == "SMEM":
            w1 = _lit_next(code, pos)
            if w1 is None:
                raise Unsupported(pos, "truncated smem")
            name = _static(enc, op, pos)
            soff = (w1 >> 25) & 0x7F
            imm_raw = w1 & 0x1FFFFF
            imm = imm_raw - 0x200000 if imm_raw & 0x100000 else imm_raw
            cnt = _smem_count(name)
            ins = Inst(pos, 8, enc, op, name,
                       dst=("sgpr", (w0 >> 6) & 0x7F, cnt),
                       extra={"sbase": (w0 & 0x3F) * 2, "imm": imm,
                              "buffer": op >= 0x08 and not name.startswith("s_atomic"),
                              "soffset": None if soff in (125, 128) else soff,
                              "glc": (w0 >> 14) & 1, "dlc": (w0 >> 16) & 1})
        elif enc == "VOP1":
            name = _static(enc, op, pos)
            lit = _lit_next(code, pos) if (w0 & 0x1FF) == 255 else None
            if name in ("v_nop", "v_pipeflush", "v_clrexcp"):
                ins = Inst(pos, 4, enc, op, name)
            else:
                dkind = "sgpr" if name.startswith("v_readfirstlane") else "vgpr"
                ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                           dst=(dkind, (w0 >> 17) & 0xFF, 1),
                           srcs=[_s(w0 & 0x1FF, pos, lit, vgpr=True)])
        elif enc == "VOP2":
            name = _static(enc, op, pos)
            if name in VOP2_IMM8:
                lit, = struct.unpack_from("<I", code, pos + 4)
                a = _s(w0 & 0x1FF, pos, None, vgpr=True)
                b = rdna2.Opnd("vgpr", (w0 >> 9) & 0xFF)
                if name in ("v_madmk_f32", "v_fmamk_f32", "v_fmamk_f16"):
                    srcs = [a, rdna2.Opnd("literal", lit), b]
                else:
                    srcs = [a, b, rdna2.Opnd("literal", lit)]
                ins = Inst(pos, 8, enc, op, name,
                           dst=("vgpr", (w0 >> 17) & 0xFF, 1), srcs=srcs,
                           extra={"immediate": lit})
            elif name == "v_nop":
                ins = Inst(pos, 4, enc, op, name)
            else:
                lit = _lit_next(code, pos) if (w0 & 0x1FF) == 255 else None
                ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                           dst=("vgpr", (w0 >> 17) & 0xFF, 1),
                           srcs=[_s(w0 & 0x1FF, pos, lit, vgpr=True),
                                 rdna2.Opnd("vgpr", (w0 >> 9) & 0xFF)])
        elif enc == "VOP3":
            w1 = _lit_next(code, pos)
            if w1 is None:
                raise Unsupported(pos, "truncated vop3")
            codes = [w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF]
            lit = None
            size = 8
            if 255 in codes:
                if pos + 12 > len(code):
                    raise Unsupported(pos, "truncated vop3 literal")
                lit = struct.unpack_from("<I", code, pos + 8)[0]
                size = 12
            name = _static(enc, op, pos)
            extra = {"abs": (w0 >> 8) & 7, "opsel": (w0 >> 11) & 0xF,
                     "clamp": (w0 >> 15) & 1, "omod": (w1 >> 27) & 3,
                     "neg": (w1 >> 29) & 7}
            if name in VOP3_INTERP:
                extra["interp"] = (codes[0], codes[1], codes[2])
                ins = Inst(pos, size, enc, op, name, dst=("vgpr", w0 & 0xFF, 1),
                           extra=extra)
                out.append(ins)
                pos += size
                continue
            srcs = [_s(c, pos, lit, vgpr=True) for c in codes]
            nsrc = _vop3_nsrc(name, codes)
            srcs = srcs[:nsrc]
            sd = (w0 >> 8) & 0x7F
            vdst = w0 & 0xFF
            if name.startswith("v_cmp"):
                dst = ("special" if vdst in rdna2.SPECIAL_REG else "sgpr", vdst, 2)
            elif name in VOP3_CARRY:
                dst = ("vgpr", vdst, 1)
                extra["sdst"] = sd
            elif name in VOP3_DST64:
                dst = ("vgpr", vdst, 2)
            else:
                dst = ("vgpr", vdst, 1)
            if name in ("v_readlane_b32",):
                dst = ("sgpr", vdst, 1)
            if name in ("v_writelane_b32",):
                dst = ("vgpr", vdst, 1)
            ins = Inst(pos, size, enc, op, name, dst=dst, srcs=srcs, extra=extra)
        elif enc == "VOP3P":
            w1 = _lit_next(code, pos)
            codes = [w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF]
            lit = None
            size = 8
            if 255 in codes:
                if pos + 12 > len(code):
                    raise Unsupported(pos, "truncated vop3p literal")
                lit = struct.unpack_from("<I", code, pos + 8)[0]
                size = 12
            name = _static(enc, op, pos)
            ins = Inst(pos, size, enc, op, name, dst=("vgpr", w0 & 0xFF, 1),
                       srcs=[_s(c, pos, lit, vgpr=True) for c in codes],
                       extra={"opsel": (w0 >> 11) & 7,
                              "opsel_hi": ((w1 >> 27) & 1) | (((w1 >> 28) & 1) << 1) |
                                           (((w0 >> 14) & 1) << 2),
                              "neg": (w1 >> 29) & 7, "neg_hi": (w0 >> 8) & 7,
                              "clamp": (w0 >> 15) & 1, "omod": 0, "abs": 0})
        elif enc == "VOPC":
            name = _static(enc, op, pos)
            lit = _lit_next(code, pos) if (w0 & 0x1FF) == 255 else None
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=("exec" if name.startswith("v_cmpx_") else "vcc", 0, 1),
                       srcs=[_s(w0 & 0x1FF, pos, lit, vgpr=True),
                             rdna2.Opnd("vgpr", (w0 >> 9) & 0xFF)])
        elif enc == "MIMG":
            ins = _decode_mimg(code, pos, w0, op)
        elif enc == "MTBUF":
            w1 = _lit_next(code, pos)
            if w1 is None:
                raise Unsupported(pos, "truncated mtbuf")
            name = _static(enc, op, pos)
            fmt = (w0 >> 19) & 0x7F
            ins = Inst(pos, 8, enc, op, name, extra={
                "offset": w0 & 0xFFF, "offen": (w0 >> 12) & 1,
                "idxen": (w0 >> 13) & 1, "glc": (w0 >> 14) & 1,
                "vaddr": w1 & 0xFF, "vdata": (w1 >> 8) & 0xFF,
                "srsrc": ((w1 >> 16) & 0x1F) * 4, "soffset": None if ((w1 >> 24) & 0xFF) in (125, 128) else (w1 >> 24) & 0xFF,
                "tfe": (w1 >> 23) & 1, "format": fmt,
                "count": _access_count(name)})
        elif enc == "MUBUF":
            w1 = _lit_next(code, pos)
            if w1 is None:
                raise Unsupported(pos, "truncated mubuf")
            name = _static(enc, op, pos)
            d16 = ((w0 >> 25) & 1) and name.startswith(("buffer_load_format", "buffer_store_format"))
            if d16:
                name = name.replace("_format_", "_format_d16_")
            ins = Inst(pos, 8, enc, op, name, extra={
                "offset": w0 & 0xFFF, "offen": (w0 >> 12) & 1,
                "idxen": (w0 >> 13) & 1, "glc": (w0 >> 14) & 1,
                "lds": (w0 >> 15) & 1, "slc": (w0 >> 16) & 1,
                "vaddr": w1 & 0xFF,
                "vdata": (w1 >> 8) & 0xFF, "srsrc": ((w1 >> 16) & 0x1F) * 4,
                "soffset": None if ((w1 >> 24) & 0xFF) in (125, 128) else (w1 >> 24) & 0xFF,
                "tfe": (w1 >> 23) & 1,
                "count": _access_count(name)})
        elif enc == "DS":
            w1 = _lit_next(code, pos)
            if w1 is None:
                raise Unsupported(pos, "truncated ds")
            name = _static(enc, op, pos)
            off = w0 & 0xFFFF
            extra = {"offset": off, "offset0": off & 0xFF,
                     "offset1": (off >> 8) & 0xFF, "gds": (w0 >> 16) & 1,
                     "vaddr": w1 & 0xFF, "vdata0": (w1 >> 8) & 0xFF,
                     "vdata1": (w1 >> 16) & 0xFF, "vdst": (w1 >> 24) & 0xFF}
            if name == "ds_swizzle_b32":
                extra["swizzle"] = swizzle_control(off)
                ins = Inst(pos, 8, enc, op, name, dst=("vgpr", extra["vdst"], 1),
                           srcs=[rdna2.Opnd("vgpr", extra["vaddr"])], extra=extra)
            else:
                ins = Inst(pos, 8, enc, op, name, extra=extra)
        elif enc == "FLAT":
            w1 = _lit_next(code, pos)
            if w1 is None:
                raise Unsupported(pos, "truncated flat")
            base = _static(enc, op, pos)
            is_global = (w0 >> 15) & 1
            name = base.replace("flat_", "global_") if is_global else base
            ins = Inst(pos, 8, enc, op, name, extra={
                "offset": w0 & 0xFFF, "vaddr": w1 & 0xFF,
                "vdata": (w1 >> 24) & 0xFF, "saddr": (w1 >> 16) & 0x7F,
                "glc": (w0 >> 16) & 1, "slc": (w0 >> 17) & 1,
                "global": is_global, "count": _access_count(name)})
        else:
            raise Unsupported(pos, f"encoding {enc} is not modelled")

        out.append(ins)
        pos += ins.size
        if ins.name == "s_endpgm":
            break
    if not out or out[-1].name != "s_endpgm":
        raise Unsupported(pos, "no s_endpgm")
    return out


def swizzle_control(offset: int) -> dict:
    off = offset & 0xFFFF
    if off & 0x8000:
        sel = [(off >> (2 * i)) & 3 for i in range(4)]
        return {"kind": "QUAD_PERM", "sel": sel, "offset": off,
                "text": "offset:swizzle(QUAD_PERM," + ",".join(str(x) for x in sel) + ")"}
    and_m, or_m, xor_m = off & 0x1F, (off >> 5) & 0x1F, (off >> 10) & 0x1F
    if xor_m and and_m == 0x1F and or_m == 0:
        if xor_m & (xor_m - 1) == 0:
            return {"kind": "SWAP", "arg": xor_m, "and": and_m, "or": or_m,
                    "xor": xor_m, "offset": off,
                    "text": f"offset:swizzle(SWAP,{xor_m})"}
        if (xor_m + 1) & xor_m == 0:
            return {"kind": "REVERSE", "arg": xor_m + 1, "and": and_m, "or": or_m,
                    "xor": xor_m, "offset": off,
                    "text": f"offset:swizzle(REVERSE,{xor_m + 1})"}
    if xor_m == 0 and and_m:
        size = (~and_m & 0x1F) + 1
        if size in (2, 4, 8, 16, 32) and or_m < size:
            return {"kind": "BROADCAST", "size": size, "index": or_m, "and": and_m,
                    "or": or_m, "xor": xor_m, "offset": off,
                    "text": f"offset:swizzle(BROADCAST,{size},{or_m})"}
    chars = []
    for bit in range(4, -1, -1):
        a, o, x = (and_m >> bit) & 1, (or_m >> bit) & 1, (xor_m >> bit) & 1
        chars.append("i" if (a and x) else "p" if a else "1" if o else "0")
    return {"kind": "BITMASK", "and": and_m, "or": or_m, "xor": xor_m,
            "pattern": "".join(chars), "offset": off,
            "text": 'offset:swizzle(BITMASK_PERM,"' + "".join(chars) + '")'}


def _decode_mimg(code, pos, w0, op):
    name = _static("MIMG", op, pos)
    w1, = struct.unpack_from("<I", code, pos + 4)
    nsa, dim = (w0 >> 1) & 3, (w0 >> 3) & 7
    size = 8 + 4 * nsa
    if pos + size > len(code):
        raise Unsupported(pos, "truncated mimg address words")
    addrs = [w1 & 0xFF]
    for k in range(nsa):
        word = struct.unpack_from("<I", code, pos + 8 + 4 * k)[0]
        addrs.extend([word & 0xFF, (word >> 8) & 0xFF, (word >> 16) & 0xFF,
                      (word >> 24) & 0xFF])
    naddr = 12 if name.startswith("image_bvh64") else 11 if name.startswith("image_bvh") else None
    if naddr:
        addrs = addrs[:naddr]
    wide = name.startswith("image_bvh")
    return Inst(pos, size, "MIMG", op, name, extra={
        "dmask": (w0 >> 8) & 0xF, "unorm": (w0 >> 12) & 1,
        "glc": (w0 >> 13) & 1, "r128": (w0 >> 15) & 1,
        "tfe": (w0 >> 16) & 1, "lwe": (w0 >> 17) & 1,
        "slc": (w0 >> 25) & 1, "dlc": (w0 >> 7) & 1,
        "a16": (w1 >> 30) & 1, "d16": (w1 >> 31) & 1,
        "addrs": addrs, "nsa": nsa, "vdata": (w1 >> 8) & 0xFF,
        "srsrc": ((w1 >> 16) & 0x1F) * 4, "ssamp": ((w1 >> 21) & 0x1F) * 4,
        "dim": dim, "bvh": wide})


def _smem_count(name: str) -> int:
    for n in (16, 8, 4, 2, 1):
        if name.endswith(f"x{n}"):
            return n
    return 1


def _access_count(name: str) -> int:
    n = _access_count_raw(name)
    if "_d16" in name:
        n = (n + 1) // 2
    return n


def _access_count_raw(name: str) -> int:
    if name.endswith("_xyzw"):
        return 4
    if name.endswith("_xyz"):
        return 3
    if name.endswith("_xy"):
        return 2
    if name.endswith("_x"):
        return 1
    for suffix, n in (("dwordx4", 4), ("dwordx3", 3), ("dwordx2", 2),
                      ("dword", 1), ("ubyte", 1), ("sbyte", 1),
                      ("ushort", 1), ("sshort", 1), ("byte", 1), ("short", 1)):
        if name.endswith(suffix):
            return n
    if "cmpswap" in name:
        return 4 if name.endswith("x2") else 2
    if name.endswith("x2"):
        return 2
    return 1


def _vop3_nsrc(name: str, codes) -> int:
    if name in VOP3_ONE_SRC:
        return 1
    if name in VOP3_THREE_SRC:
        return 3
    return 2


# ---------------------------------------------------------------- sets
SOP1_NO_SRC = {"s_getpc_b64", "s_wakeup"}
SOP1_NO_DST = {"s_setpc_b64", "s_rfe_b64", "s_wakeup"}
SOP1_DST64 = {
    "s_mov_b64", "s_not_b64", "s_brev_b64", "s_wqm_b64",
    "s_getpc_b64", "s_swappc_b64",
    "s_rfe_b64", "s_and_saveexec_b64", "s_or_saveexec_b64",
    "s_xor_saveexec_b64", "s_andn2_saveexec_b64", "s_orn2_saveexec_b64",
    "s_nand_saveexec_b64", "s_nor_saveexec_b64", "s_xnor_saveexec_b64",
    "s_quadmask_b64", "s_movrels_b64", "s_movreld_b64", "s_bitset0_b64",
    "s_bitset1_b64", "s_andn1_saveexec_b64", "s_orn1_saveexec_b64",
    "s_andn1_wrexec_b64", "s_andn2_wrexec_b64", "s_bitreplicate_b64_b32",
}
SOP1_SRC64 = dict.fromkeys([
    "s_mov_b64", "s_not_b64", "s_brev_b64", "s_wqm_b64", "s_bcnt0_i32_b64",
    "s_bcnt1_i32_b64", "s_ff0_i32_b64", "s_ff1_i32_b64", "s_flbit_i32_b64",
    "s_flbit_i32_i64", "s_setpc_b64", "s_swappc_b64", "s_rfe_b64",
    "s_and_saveexec_b64", "s_or_saveexec_b64", "s_xor_saveexec_b64",
    "s_andn2_saveexec_b64", "s_orn2_saveexec_b64", "s_nand_saveexec_b64",
    "s_nor_saveexec_b64", "s_xnor_saveexec_b64", "s_quadmask_b64",
    "s_movrels_b64", "s_movreld_b64", "s_andn1_saveexec_b64",
    "s_orn1_saveexec_b64", "s_andn1_wrexec_b64", "s_andn2_wrexec_b64",
])

SOP2_DST64 = {
    "s_and_b64", "s_or_b64", "s_xor_b64", "s_cselect_b64", "s_andn2_b64",
    "s_orn2_b64", "s_nand_b64", "s_nor_b64", "s_xnor_b64", "s_lshl_b64",
    "s_lshr_b64", "s_ashr_i64", "s_bfm_b64", "s_bfe_u64", "s_bfe_i64",
}
SOP2_SRC0_64 = set(SOP2_DST64) - {"s_bfm_b64"}
SOP2_SRC1_64 = {
    "s_and_b64", "s_or_b64", "s_xor_b64", "s_cselect_b64", "s_andn2_b64",
    "s_orn2_b64", "s_nand_b64", "s_nor_b64", "s_xnor_b64",
}

VOP2_IMM8 = {"v_madmk_f32", "v_madak_f32", "v_fmamk_f32", "v_fmaak_f32",
             "v_fmamk_f16", "v_fmaak_f16"}

VOP1_SRC64 = {
    "v_cvt_i32_f64_e32", "v_cvt_f64_i32_e32", "v_cvt_f32_f64_e32",
    "v_cvt_f64_f32_e32", "v_cvt_u32_f64_e32", "v_cvt_f64_u32_e32",
    "v_trunc_f64_e32", "v_ceil_f64_e32", "v_rndne_f64_e32",
    "v_floor_f64_e32", "v_fract_f64_e32", "v_rcp_f64_e32",
    "v_rsq_f64_e32", "v_sqrt_f64_e32", "v_frexp_exp_i32_f64_e32",
    "v_frexp_mant_f64_e32",
}

VOP3_ONE_SRC = {
    "v_cvt_f32_u32_e64", "v_cvt_f32_i32_e64", "v_cvt_u32_f32_e64",
    "v_cvt_i32_f32_e64", "v_cvt_f16_f32_e64", "v_cvt_f32_f16_e64",
    "v_cvt_f32_ubyte0_e64", "v_cvt_f32_ubyte1_e64", "v_cvt_f32_ubyte2_e64",
    "v_cvt_f32_ubyte3_e64", "v_rcp_f32_e64", "v_rcp_iflag_f32_e64",
    "v_rsq_f32_e64", "v_sqrt_f32_e64", "v_fract_f32_e64", "v_trunc_f32_e64",
    "v_ceil_f32_e64", "v_rndne_f32_e64", "v_floor_f32_e64", "v_exp_f32_e64",
    "v_log_f32_e64", "v_not_b32_e64", "v_bfrev_b32_e64", "v_ffbh_u32_e64",
    "v_ffbl_b32_e64", "v_ffbh_i32_e64", "v_mov_b32_e64",
    "v_cvt_pkrtz_f16_f32_e64", "v_sin_f32_e64", "v_cos_f32_e64",
    "v_sqrt_f16_e64", "v_rcp_f16_e64", "v_exp_f16_e64", "v_log_f16_e64",
    "v_cvt_f16_u16_e64", "v_cvt_f16_i16_e64", "v_cvt_u16_f16_e64",
    "v_cvt_i16_f16_e64", "v_trunc_f16_e64", "v_ceil_f16_e64",
    "v_rndne_f16_e64", "v_floor_f16_e64", "v_fract_f16_e64",
    "v_sin_f16_e64", "v_cos_f16_e64", "v_sat_pk_u8_i16_e64",
    "v_cvt_norm_i16_f16_e64", "v_cvt_norm_u16_f16_e64", "v_frexp_mant_f32_e64",
    "v_frexp_exp_i32_f32_e64", "v_frexp_mant_f16_e64",
    "v_frexp_exp_i16_f16_e64", "v_movrels_b32_e64", "v_movreld_b32_e64",
    "v_movrelsd_b32_e64", "v_pipeflush", "v_clrexcp",
}
VOP3_THREE_SRC = {
    "v_bfe_u32", "v_bfe_i32", "v_bfi_b32", "v_fma_f32", "v_fma_f16",
    "v_fma_f32_legacy", "v_mad_legacy_f32", "v_mad_f32", "v_mad_i32_i24",
    "v_mad_u32_u24", "v_mad_u32_u16", "v_mad_i32_i16", "v_min3_f32",
    "v_min3_i32", "v_min3_u32", "v_max3_f32", "v_max3_i32", "v_max3_u32",
    "v_med3_f32", "v_med3_i32", "v_med3_u32", "v_add3_u32", "v_lshl_or_b32",
    "v_and_or_b32", "v_or3_b32", "v_xad_u32", "v_perm_b32", "v_lshl_add_u32",
    "v_add_lshl_u32", "v_cndmask_b32_e64", "v_cubeid_f32", "v_cubesc_f32",
    "v_cubetc_f32", "v_cubema_f32", "v_lerp_u8", "v_alignbit_b32",
    "v_alignbyte_b32", "v_sad_u8", "v_sad_hi_u8", "v_sad_u16", "v_sad_u32",
    "v_msad_u8", "v_qsad_pk_u16_u8", "v_mqsad_pk_u16_u8", "v_mqsad_u32_u8",
    "v_mad_u64_u32", "v_mad_i64_i32", "v_cvt_pk_u8_f32", "v_lerp_u8",
    "v_ldexp_f32", "v_ldexp_f16_e64", "v_xor3_b32", "v_add3_u32",
    "v_permlane16_b32", "v_permlanex16_b32",
    "v_add_co_ci_u32_e64", "v_sub_co_ci_u32_e64", "v_subrev_co_ci_u32_e64",
    "v_min3_f16", "v_min3_i16", "v_min3_u16", "v_max3_f16", "v_max3_i16",
    "v_max3_u16", "v_med3_f16", "v_med3_i16", "v_med3_u16",
}
VOP3_CARRY = {
    "v_add_co_u32", "v_sub_co_u32", "v_subrev_co_u32",
    "v_add_co_ci_u32", "v_sub_co_ci_u32", "v_subrev_co_ci_u32",
    "v_add_co_u32_e64", "v_sub_co_u32_e64", "v_subrev_co_u32_e64",
    "v_add_co_ci_u32_e64", "v_sub_co_ci_u32_e64", "v_subrev_co_ci_u32_e64",
}
VOP3_DST64 = {
    "v_lshlrev_b64", "v_lshrrev_b64", "v_ashrrev_i64", "v_mad_u64_u32",
    "v_mad_i64_i32", "v_add_f64", "v_mul_f64", "v_min_f64", "v_max_f64",
    "v_fma_f64", "v_ldexp_f64", "v_div_scale_f64", "v_div_fmas_f64",
    "v_cvt_f64_i32_e64", "v_cvt_f64_u32_e64", "v_cvt_f64_f32_e64",
    "v_cvt_i32_f64_e64", "v_cvt_u32_f64_e64", "v_cvt_f32_f64_e64",
    "v_trunc_f64_e64", "v_ceil_f64_e64", "v_rndne_f64_e64", "v_floor_f64_e64",
    "v_fract_f64_e64", "v_rcp_f64_e64", "v_rsq_f64_e64", "v_sqrt_f64_e64",
    "v_frexp_mant_f64_e64", "v_frexp_exp_i32_f64_e64",
}

VOP3_INTERP = {"v_interp_p1ll_f16", "v_interp_p1lv_f16", "v_interp_p2_f16"}
VOP3_OPSEL2 = {"v_permlane16_b32", "v_permlanex16_b32"}

# 64-bit sources: the named VGPR operands print as v[a:b].
VOP3_PAIR_SRC = {
    "v_lshlrev_b64": (1,), "v_lshrrev_b64": (1,),
    "v_ashrrev_i64": (1,), "v_mad_u64_u32": (0, 2),
    "v_mad_i64_i32": (0, 2), "v_add_f64": (0, 1), "v_mul_f64": (0, 1),
    "v_min_f64": (0, 1), "v_max_f64": (0, 1), "v_fma_f64": (0, 1, 2),
    "v_ldexp_f64": (0,), "v_div_scale_f64": (0, 1), "v_div_fmas_f64": (0, 1, 2),
    "v_cvt_f64_i32_e64": (), "v_cvt_f64_u32_e64": (), "v_cvt_f64_f32_e64": (),
    "v_cvt_i32_f64_e64": (0,), "v_cvt_u32_f64_e64": (0,),
    "v_cvt_f32_f64_e64": (0,), "v_trunc_f64_e64": (0,), "v_ceil_f64_e64": (0,),
    "v_rndne_f64_e64": (0,), "v_floor_f64_e64": (0,), "v_fract_f64_e64": (0,),
    "v_rcp_f64_e64": (0,), "v_rsq_f64_e64": (0,), "v_sqrt_f64_e64": (0,),
    "v_frexp_mant_f64_e64": (0,), "v_frexp_exp_i32_f64_e64": (0,),
}

# ---------------------------------------------------------------- formatting
def _fmt_sendmsg(simm: int) -> str:
    msg = simm & 0xF
    op = (simm >> 4) & 3
    stream = (simm >> 8) & 3
    msg_names = {1: "MSG_INTERRUPT", 3: "MSG_GS_DONE", 4: "MSG_SAVEWAVE",
                 5: "MSG_STALL_WAVE_GEN", 6: "MSG_HALT_WAVES",
                 7: "MSG_ORDERED_PS_DONE", 8: "MSG_EARLY_PRIM_DEALLOC",
                 9: "MSG_GS_ALLOC_REQ", 10: "MSG_GET_DOORBELL",
                 11: "MSG_GET_DDID", 15: "MSG_SYSMSG"}
    gs_ops = {0: "GS_OP_NOP", 1: "GS_OP_CUT", 2: "GS_OP_EMIT", 3: "GS_OP_EMIT_CUT"}
    sys_ops = {1: "SYSMSG_OP_ECC_ERR_INTERRUPT"}
    if msg == 2 and op:
        msg_name = "MSG_GS"
    else:
        msg_name = msg_names.get(msg, str(msg))
    op_name = None
    if msg == 2 and op:
        op_name = gs_ops.get(op, str(op))
    elif msg == 3:
        op_name = gs_ops.get(op, str(op))
    elif msg == 15:
        op_name = sys_ops.get(op, str(op))
    if msg == 2 and op_name is not None:
        return f"sendmsg({msg_name}, {op_name}, {stream})"
    if op_name is not None:
        return f"sendmsg({msg_name}, {op_name})"
    if isinstance(msg_name, str) and msg_name.startswith("MSG_") and op == 0 and stream == 0:
        return f"sendmsg({msg_name})"
    return f"sendmsg({msg_name}, {op}, {stream})"


def _decode_dpp(code, pos, enc, w0):
    """VOP1/VOP2/VOPC DPP16 (marker 0xFA) and DPP8 (0xFB).

    word0 carries the normal opcode/destination fields and the 0xFA/0xFB
    sentinel in the source slot.  word1 carries src0 in bits 7:0, the DPP
    control in bits 15:8, row mask 19:16, bank mask 23:20, bound_ctrl 24 and
    fi 25 (DPP16).  DPP8 packs eight 3-bit lane selectors in bits 26:3.
    """
    if pos + 8 > len(code):
        raise Unsupported(pos, "truncated DPP control word")
    w1, = struct.unpack_from("<I", code, pos + 4)
    if enc == "VOP2":
        op, table = (w0 >> 25) & 0x3F, opcodes.VOP2
        vdst, src1 = (w0 >> 17) & 0xFF, (w0 >> 9) & 0xFF
    elif enc == "VOP1":
        op, table = (w0 >> 9) & 0xFF, opcodes.VOP1
        vdst, src1 = (w0 >> 17) & 0xFF, None
    else:
        op, table = (w0 >> 17) & 0xFF, opcodes.VOPC
        vdst, src1 = None, (w0 >> 9) & 0xFF
    if op not in table:
        raise Unsupported(pos, f"{enc} op 0x{op:x} is not in the gfx1013 table")
    base = table[op]
    core = base[:-4] if base.endswith("_e32") else base
    name = core + "_dpp"
    src0 = rdna2.Opnd("vgpr", w1 & 0xFF)
    srcs = [src0]
    if enc in ("VOP2", "VOPC"):
        srcs.append(rdna2.Opnd("vgpr", src1))
    extra = {"dpp": True, "dpp8": (w0 & 0x1FF) == 0xE9,
             "dpp_ctrl9": (((w1 >> 16) & 1) << 8) | ((w1 >> 8) & 0xFF),
             "row_mask": (w1 >> 24) & 0xF,
             "bank_mask": (w1 >> 28) & 0xF, "bound_ctrl": (w1 >> 19) & 1,
             "fi": (w1 >> 18) & 1, "dpp8_sel": (w1 >> 8) & 0xFFFFFF}
    if enc == "VOPC":
        dst = ("exec" if core.startswith("v_cmpx_") else "vcc", 0, 1)
    else:
        dst = ("vgpr", vdst, 1)
    return Inst(pos, 8, enc, op, name, dst=dst, srcs=srcs, extra=extra)


def _mimg_coords(dim: int) -> int:
    return {0: 1, 1: 2, 2: 3, 3: 3, 4: 2, 5: 3, 6: 2, 7: 3}.get(dim, 2)


def _mimg_nwords(name: str, dim: int, a16: int) -> int:
    if name.startswith("image_get_resinfo"):
        return 1
    coords = _mimg_coords(dim)
    if a16:
        coords = max(1, coords - 1)
    if name.startswith(("image_load", "image_store")):
        return coords + (1 if "mip" in name else 0)
    if name.startswith("image_atomic"):
        return coords
    if name.startswith("image_gather4"):
        rest = name[len("image_gather4_"):]
        toks = rest.split("_")
        return coords + (1 if "l" in toks else 0) \
            + (1 if ("c" in toks or "cl" in toks) else 0) \
            + (1 if "o" in toks else 0)
    if name.startswith("image_sample"):
        rest = name[len("image_sample_"):] if name != "image_sample" else ""
        toks = rest.split("_") if rest else []
        n = coords
        if "d" in toks or "cd" in toks:
            n += 4
        if "c" in toks or "cd" in toks or "cl" in toks:
            n += 1
        if "l" in toks or "b" in toks:
            n += 1
        if "o" in toks:
            n += 1
        return n
    return coords


def format_inst(ins: Inst) -> str:
    n, e, enc = ins.name, ins.extra, ins.enc
    if e.get("sdwa"):
        text = rdna2.Inst.text(ins)
        if enc == "VOPC":
            text = " ".join(t for t in text.split()
                            if t not in ("mul:2", "mul:4", "div:2", "clamp"))
        return text
    if e.get("dpp"):
        d = f"v{ins.dst[1]}" if ins.dst and ins.dst[0] == "vgpr" else ""
        parts = ([d] if d else []) + [s.text() for s in ins.srcs]
        if n.startswith("v_cmpx_"):
            head = n + " " + ", ".join(s.text() for s in ins.srcs)
        elif ins.dst and ins.dst[0] == "vcc":
            head = n + " vcc_lo, " + ", ".join(s.text() for s in ins.srcs)
        else:
            head = n + " " + ", ".join(parts)
        if e["dpp8"]:
            sel = [(e["dpp8_sel"] >> (3 * i)) & 7 for i in range(8)]
            return head + " dpp8:[" + ",".join(str(x) for x in sel) + "]"
        c = e["dpp_ctrl9"]
        tail = ""
        if c < 0x100:
            q = [(c >> (2 * i)) & 3 for i in range(4)]
            tail = " quad_perm:[" + ",".join(str(x) for x in q) + "]"
        elif 0x101 <= c <= 0x10F:
            tail = f" row_shl:{c & 0xF}"
        elif 0x111 <= c <= 0x11F:
            tail = f" row_shr:{c & 0xF}"
        elif 0x121 <= c <= 0x12F:
            tail = f" row_ror:{c & 0xF}"
        elif 0x131 <= c <= 0x13F:
            tail = f" row_rol:{c & 0xF}"
        elif c == 0x140:
            tail = " row_mirror"
        elif c == 0x141:
            tail = " row_half_mirror"
        elif c in (0x142, 0x143):
            tail = " /* row_bcast is not supported starting from GFX10 */"
        elif 0x150 <= c <= 0x15F:
            tail = f" row_share:{c & 0xF}"
        elif 0x160 <= c <= 0x16F:
            tail = f" row_xmask:{c & 0xF}"
        elif 0x130 <= c <= 0x13F:
            tail = " /* wave_shl is not supported starting from GFX10 */"
        else:
            tail = " /* Invalid dpp_ctrl value */"
        tail += f" row_mask:0x{e['row_mask']:x} bank_mask:0x{e['bank_mask']:x}"
        if e["bound_ctrl"]:
            tail += " bound_ctrl:1"
        if e["fi"]:
            tail += " fi:1"
        return head + tail

    if enc == "EXP":
        names = {8: "mrtz", 9: "null", 12: "pos0", 13: "pos1", 14: "pos2",
                 15: "pos3", 20: "prim"}
        tgt = (f"mrt{e['target']}" if e["target"] < 8 else
               f"param{e['target'] - 32}" if 32 <= e["target"] < 64 else
               names.get(e["target"], f"target{e['target']}"))
        srcs = ", ".join((f"v{e['vsrcs'][i]}" if (e["en"] >> i) & 1 else "off")
                         for i in range(4))
        if e["compr"]:
            srcs = ", ".join(((f"v{e['vsrcs'][0]}" if e["en"] & 1 else "off"),
                              (f"v{e['vsrcs'][0]}" if e["en"] & 1 else "off"),
                              (f"v{e['vsrcs'][1]}" if e["en"] & 4 else "off"),
                              (f"v{e['vsrcs'][1]}" if e["en"] & 4 else "off")))
        tail = " done" if e["done"] else ""
        if e["compr"]:
            tail += " compr"
        if e["vm"]:
            tail += " vm"
        return f"exp {tgt} {srcs}{tail}"

    if enc == "VINTRP":
        ch = "xyzw"[e["chan"]]
        if ins.op == 2:
            src = {0: "p10", 1: "p20", 2: "p0"}.get(e["vsrc"], f"invalid_param_{e['vsrc']}")
        else:
            src = f"v{e['vsrc']}"
        return f"{n} v{ins.dst[1]}, {src}, attr{e['attr']}.{ch}"

    if enc == "SOPP":
        simm = e["simm16"]
        if n in ("s_nop", "s_setkill", "s_sethalt", "s_sleep", "s_setprio",
                 "s_trap", "s_incperflevel", "s_decperflevel"):
            return f"{n} {_imm16(simm)}"
        if n == "s_inst_prefetch" or n == "s_clause" or n == "s_round_mode" \
                or n == "s_denorm_mode" or n == "s_wait_idle" \
                or n == "s_waitcnt_depctr" or n == "s_ttracedata_imm":
            return f"{n} 0x{simm:x}"
        if n == "s_branch" or n.startswith("s_cbranch") or n.startswith("s_subvector"):
            return f"{n} {simm}"
        if n == "s_waitcnt":
            vm = (simm & 0xF) | ((simm >> 14) & 3) << 4
            exp = (simm >> 4) & 7
            lgkm = (simm >> 8) & 0x3F
            parts = []
            if vm != 63:
                parts.append(f"vmcnt({vm})")
            if exp != 7:
                parts.append(f"expcnt({exp})")
            if lgkm != 63:
                parts.append(f"lgkmcnt({lgkm})")
            if not parts:
                parts = [f"vmcnt({vm})", f"expcnt({exp})", f"lgkmcnt({lgkm})"]
            return f"{n} " + " ".join(parts)
        if n in ("s_sendmsg", "s_sendmsghalt"):
            return f"{n} {_fmt_sendmsg(simm)}"
        return n

    if enc == "SOP1":
        d = None
        if ins.dst:
            d = _pair(rdna2.Opnd(*ins.dst[:2])) if e.get("pair") else \
                rdna2.Opnd(ins.dst[0], ins.dst[1]).text()
        src = None
        if ins.srcs:
            src = _pair(ins.srcs[0]) if e.get("src64") else ins.srcs[0].text()
        if d and src:
            return f"{n} {d}, {src}"
        if d:
            return f"{n} {d}"
        if src:
            return f"{n} {src}"
        return n

    if enc == "SOPC":
        pair = ("_u64" in n or "_i64" in n)
        return f"{n} " + ", ".join(_src_text(s, pair) for s in ins.srcs)

    if enc == "SOPK":
        simm = e["simm16"]
        if n == "s_setreg_imm32_b32":
            v = e["value"]
            return f"{n} {e['hwreg_text']}, {v if v <= 9 else hex(v)}"
        if n == "s_setreg_b32":
            return f"{n} {e['hwreg_text']}, s{ins.dst[1]}"
        if n == "s_getreg_b32":
            return f"{n} s{ins.dst[1]}, {e['hwreg_text']}"
        d = rdna2.Opnd(ins.dst[0], ins.dst[1]).text()
        if n.startswith("s_cmpk") or n in ("s_cmp_eq_i32", "s_nop"):
            return f"{n} {d}, 0x{simm:x}"
        if n == "s_version":
            return f"{n} 0x{simm:x}"
        return f"{n} {d}, 0x{simm:x}"

    if enc == "SOP2":
        d = _pair(rdna2.Opnd(*ins.dst[:2])) if e.get("pair") else \
            rdna2.Opnd(ins.dst[0], ins.dst[1]).text()
        s0 = _pair(ins.srcs[0]) if e.get("src0_64") else ins.srcs[0].text()
        s1 = _pair(ins.srcs[1]) if e.get("src1_64") else ins.srcs[1].text()
        return f"{n} {d}, {s0}, {s1}"

    if enc == "SMEM":
        k, first, cnt = ins.dst
        if cnt == 1:
            d = rdna2.SPECIAL_REG.get(first, f"s{first}")
        elif first in rdna2.PAIR_REG:
            d = rdna2.PAIR_REG[first]
        else:
            d = f"s[{first}:{first + cnt - 1}]"
        base = f"s[{e['sbase']}:{e['sbase'] + 3}]" if e["buffer"] else \
               f"s[{e['sbase']}:{e['sbase'] + 1}]"
        if e.get("soffset") is not None:
            o = rdna2.SPECIAL_REG.get(e["soffset"], f"s{e['soffset']}")
        else:
            o = f"0x{e['imm']:x}" if e["imm"] else "null"
        return f"{n} {d}, {base}, {o}"

    if enc == "VOP1":
        if not ins.dst:
            return n
        d = rdna2.Opnd(ins.dst[0], ins.dst[1]).text()
        if not ins.srcs:
            return f"{n} {d}"
        src = _src_text(ins.srcs[0], n in VOP1_SRC64)
        return f"{n} {d}, {src}"

    if enc == "VOP2":
        if not ins.dst:
            return n
        d = f"v{ins.dst[1]}"
        if n == "v_cndmask_b32_e32":
            return f"{n} {d}, " + ", ".join(s.text() for s in ins.srcs) + ", vcc_lo"
        if n.startswith(("v_add_co_ci_u32", "v_sub_co_ci_u32", "v_subrev_co_ci_u32")):
            return f"{n} {d}, vcc_lo, " + ", ".join(s.text() for s in ins.srcs) + ", vcc_lo"
        return f"{n} {d}, " + ", ".join(s.text() for s in ins.srcs)

    if enc == "VOPC":
        pair = ("_u64" in n or "_i64" in n or "_f64" in n)
        srcs = ", ".join(_src_text(s, pair) for s in ins.srcs)
        return f"{n} {srcs}" if n.startswith("v_cmpx_") else f"{n} vcc_lo, {srcs}"

    if enc == "VOP3":
        if e.get("interp"):
            a, b, c = e["interp"]
            attr = a & 0x3F
            chan = "xyzw"[(a >> 6) & 3]
            high = " high" if (a >> 8) & 1 else ""
            vsrc = f"v{b - 256}" if b >= 256 else f"s{b}"
            if n == "v_interp_p1ll_f16":
                return f"{n} v{ins.dst[1]}, {vsrc}, attr{attr}.{chan}{high}"
            vsrc2 = f"v{c - 256}" if c >= 256 else f"s{c}"
            return f"{n} v{ins.dst[1]}, {vsrc}, attr{attr}.{chan}, {vsrc2}{high}"
        def mod(i, o):
            return _mod_src(o, i, e)
        pairs = VOP3_PAIR_SRC.get(n, ())
        srcs = []
        for i, o in enumerate(ins.srcs):
            t = o.text() if n in VOP3_CARRY else mod(i, o)
            if i in pairs:
                t = _src_text(o, True)
                if e.get("abs", 0) & (1 << i):
                    t = f"|{t}|"
                if e.get("neg", 0) & (1 << i):
                    t = f"-{t}"
            srcs.append(t)
        if n.startswith("v_cmp"):
            pair = ("_u64" in n or "_i64" in n or "_f64" in n)
            srcs2 = []
            for i, o in enumerate(ins.srcs[:2]):
                t = _src_text(o, pair)
                if e.get("abs", 0) & (1 << i):
                    t = f"|{t}|"
                if e.get("neg", 0) & (1 << i):
                    t = f"neg({t})" if t == "0" else f"-{t}"
                srcs2.append(t)
            sd = ("vcc_lo" if ins.dst[1] == 106 else
                  rdna2.SPECIAL_REG.get(ins.dst[1], f"s{ins.dst[1]}")) \
                if ins.dst[0] == "special" else \
                rdna2.Opnd(ins.dst[0], ins.dst[1]).text()
            if n.startswith("v_cmpx_"):
                return f"{n} " + ", ".join(srcs2)
            return f"{n} {sd}, " + ", ".join(srcs2)
        if n in VOP3_CARRY:
            sd = (rdna2.SPECIAL_REG.get(e["sdst"], f"s{e['sdst']}"))
            return f"{n} v{ins.dst[1]}, {sd}, " + ", ".join(srcs)
        if n in ("v_readlane_b32",):
            return f"{n} s{ins.dst[1]}, " + ", ".join(srcs[:2])
        if n in ("v_writelane_b32",):
            return f"{n} v{ins.dst[1]}, " + ", ".join(srcs[:2])
        d = _vpair(rdna2.Opnd("vgpr", ins.dst[1])) if n in VOP3_DST64 else f"v{ins.dst[1]}"
        s = f"{n} {d}, " + ", ".join(srcs)
        if e.get("opsel") and ("_f16" in n or "pack" in n or n in VOP3_OPSEL2):
            if n in VOP3_OPSEL2:
                nsel = 2
            elif n == "v_pack_b32_f16":
                nsel = 3
            else:
                nsel = 4
            s += " op_sel:[" + ",".join(str((e["opsel"] >> i) & 1) for i in range(nsel)) + "]"
        return s + _suffix(e)

    if enc == "VOP3P":
        nsrc = 3 if ("fma" in n or "mix" in n) else 2
        packed = n.startswith("v_pk_")
        if packed:
            srcs = [o.text() for o in ins.srcs[:nsrc]]
        else:
            def msrc(o, i):
                t = o.text()
                if e.get("neg_hi", 0) & (1 << i):
                    t = f"|{t}|"
                if e.get("neg", 0) & (1 << i):
                    t = f"-{t}"
                return t
            srcs = [msrc(o, i) for i, o in enumerate(ins.srcs[:nsrc])]
        s = f"{n} v{ins.dst[1]}, " + ", ".join(srcs)
        if e.get("opsel"):
            s += " op_sel:[" + ",".join(str((e["opsel"] >> i) & 1) for i in range(nsrc)) + "]"
        hi_bits = [(e.get("opsel_hi", 0) >> i) & 1 for i in range(nsrc)]
        if (not all(hi_bits)) if packed else any(hi_bits):
            s += " op_sel_hi:[" + ",".join(str(x) for x in hi_bits) + "]"
        if packed:
            if e.get("neg"):
                s += " neg_lo:[" + ",".join(str((e["neg"] >> i) & 1) for i in range(nsrc)) + "]"
            if e.get("neg_hi"):
                s += " neg_hi:[" + ",".join(str((e["neg_hi"] >> i) & 1) for i in range(nsrc)) + "]"
        if e.get("clamp"):
            s += " clamp"
        return s

    if enc == "MIMG":
        if e.get("bvh"):
            addr = "[" + ", ".join(f"v{a}" for a in e["addrs"]) + "]"
            return (f"{n} v[{e['vdata']}:{e['vdata'] + 3}], {addr}, "
                    f"s[{e['srsrc']}:{e['srsrc'] + 3}]")
        nd = 4 if n.startswith("image_gather4") else bin(e["dmask"]).count("1")
        if e["d16"]:
            nd = (nd + 1) // 2
        if nd == 1:
            data = f"v{e['vdata']}"
        else:
            data = f"v[{e['vdata']}:{e['vdata'] + nd - 1}]"
        nwords = _mimg_nwords(n, e["dim"], e["a16"])
        if e["nsa"]:
            addr = "[" + ", ".join(f"v{a}" for a in e["addrs"][:nwords]) + "]"
        elif nwords == 1:
            addr = f"v{e['addrs'][0]}"
        else:
            addr = f"v[{e['addrs'][0]}:{e['addrs'][0] + nwords - 1}]"
        samp = f", s[{e['ssamp']}:{e['ssamp'] + 3}]" if (
            n.startswith("image_sample") or n.startswith("image_gather4")
            or n == "image_get_lod") else ""
        dimname = IMG_DIM.get(e["dim"], "SQ_RSRC_IMG_%d" % e["dim"])
        return (f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 7}]" + samp +
                f" dmask:0x{e['dmask']:x} dim:{dimname}"
                + (" unorm" if e["unorm"] else "")
                + (" a16" if e["a16"] else "") + (" d16" if e["d16"] else "")
                + (" r128" if e.get("r128") else "")
                + (" tfe" if e.get("tfe") else "")
                + (" lwe" if e.get("lwe") else "")
                + (" glc" if e.get("glc") else "")
                + (" slc" if e.get("slc") else "")
                + (" dlc" if e.get("dlc") else ""))

    if enc in ("MTBUF", "MUBUF"):
        cnt = e["count"]
        data = f"v{e['vdata']}" if cnt == 1 else f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
        if e.get("idxen") or e.get("offen"):
            addr = f"v[{e['vaddr']}:{e['vaddr'] + 1}]" if (e.get("idxen") and e.get("offen")) \
                else f"v{e['vaddr']}"
        else:
            addr = "off"
        soff = f"s{e['soffset']}" if e["soffset"] is not None else "0"
        mods = []
        if e.get("idxen"):
            mods.append("idxen")
        if e.get("offen"):
            mods.append("offen")
        if e["offset"]:
            mods.append(f"offset:{e['offset']}")
        if e.get("glc"):
            mods.append("glc")
        if e.get("slc"):
            mods.append("slc")
        if e.get("dlc"):
            mods.append("dlc")
        tail = (" " + " ".join(mods)) if mods else ""
        if enc == "MTBUF":
            import gfx10_formats as gfx10
            return (f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 3}], "
                    f"{soff} format:[{gfx10.llvm_name(e['format'])}]{tail}")
        return (f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 3}], "
                f"{soff}{tail}")

    if enc == "DS":
        if n == "ds_swizzle_b32":
            return f"{n} v{e['vdst']}, v{e['vaddr']} {e['swizzle']['text']}"
        if n in ("ds_bpermute_b32", "ds_permute_b32"):
            return f"{n} v{e['vdst']}, v{e['vaddr']}, v{e['vdata0']}"
        if n.startswith("ds_cmpst_rtn") and not n.endswith("_b64") and not n.endswith("_f64"):
            return (f"{n} v{e['vdst']}, v{e['vaddr']}, v{e['vdata0']}, v{e['vdata1']}"
                    + (f" offset:{e['offset']}" if e["offset"] else ""))
        if n.startswith("ds_condxchg32_rtn_b64"):
            return (f"{n} v[{e['vdst']}:{e['vdst'] + 1}], v[{e['vaddr']}:{e['vaddr'] + 1}], "
                    f"v[{e['vdata0']}:{e['vdata0'] + 1}]")
        if n.startswith("ds_read"):
            if n.startswith(("ds_read_b128",)):
                dst = f"v[{e['vdst']}:{e['vdst'] + 3}]"
            elif n.startswith(("ds_read_b96",)):
                dst = f"v[{e['vdst']}:{e['vdst'] + 2}]"
            elif n.startswith(("ds_read_b64",)):
                dst = f"v[{e['vdst']}:{e['vdst'] + 1}]"
            elif n.startswith(("ds_read2",)):
                dst = f"v[{e['vdst']}:{e['vdst'] + 1}]"
            else:
                dst = f"v{e['vdst']}"
            if "read2" in n:
                tail = f" offset0:{e['offset0']}" if e["offset0"] else ""
                tail += f" offset1:{e['offset1']}"
                return f"{n} {dst}, v{e['vaddr']}{tail}"
            return f"{n} {dst}, v{e['vaddr']}" + (f" offset:{e['offset']}" if e["offset"] else "")
        if n in ("ds_add_rtn_f32", "ds_add_rtn_u64", "ds_add_rtn_u32", "ds_sub_rtn_u32",
                 "ds_rsub_rtn_u32", "ds_inc_rtn_u32", "ds_dec_rtn_u32",
                 "ds_min_rtn_i32", "ds_max_rtn_i32", "ds_min_rtn_u32",
                 "ds_max_rtn_u32", "ds_and_rtn_b32", "ds_or_rtn_b32",
                 "ds_xor_rtn_b32", "ds_mskor_rtn_b32", "ds_wrxchg_rtn_b32",
                 "ds_cmpst_rtn_b32", "ds_cmpst_rtn_f32", "ds_min_rtn_f32",
                 "ds_max_rtn_f32", "ds_wrap_rtn_b32"):
            return (f"{n} v{e['vdst']}, v{e['vaddr']}, v{e['vdata0']}" +
                    (f" offset:{e['offset']}" if e["offset"] else ""))
        if n.startswith("ds_write"):
            if n in ("ds_write_b128",):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 3}]"
            elif n in ("ds_write_b96",):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 2}]"
            elif n in ("ds_write_b64",):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 1}]"
            else:
                data = f"v{e['vdata0']}"
            if "write2" in n:
                if n.endswith("_b64"):
                    data = f"v[{e['vdata0']}:{e['vdata0'] + 1}], v[{e['vdata1']}:{e['vdata1'] + 1}]"
                else:
                    data = f"v{e['vdata0']}, v{e['vdata1']}"
                tail = f" offset0:{e['offset0']}" if e["offset0"] else ""
                tail += f" offset1:{e['offset1']}"
            else:
                if n == "ds_write_b128":
                    data = f"v[{e['vdata0']}:{e['vdata0'] + 3}]"
                elif n == "ds_write_b96":
                    data = f"v[{e['vdata0']}:{e['vdata0'] + 2}]"
                elif n == "ds_write_b64":
                    data = f"v[{e['vdata0']}:{e['vdata0'] + 1}]"
                else:
                    data = f"v{e['vdata0']}"
                tail = f" offset:{e['offset']}" if e["offset"] else ""
            return f"{n} v{e['vaddr']}, {data}{tail}"
        # cmpst / mskor / atomics: 3 register operands
        if any(tag in n for tag in ("cmpst", "mskor", "wrxchg", "condxchg")):
            return (f"{n} v{e['vaddr']}, v{e['vdata0']}, v{e['vdata1']}" +
                    (f" offset:{e['offset']}" if e["offset"] else ""))
        return f"{n} v{e['vaddr']}, v{e['vdata0']}" + \
               (f" offset:{e['offset']}" if e["offset"] else "")

    if enc == "FLAT":
        cnt = e["count"]
        if n.startswith("global_atomic"):
            cnt = 2 if "cmpswap" in n or n.endswith("x2") else 1
        data = f"v{e['vdata']}" if cnt == 1 else f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
        la = f"v[{e['vaddr']}:{e['vaddr'] + 1}]"
        if e["global"]:
            base = f"s[{e['saddr']}:{e['saddr'] + 1}]" if e["saddr"] != 0x7D else "off"
        else:
            base = None
        tail = f" offset:{e['offset']}" if e["offset"] else ""
        if e["glc"]:
            tail += " glc"
        if e["slc"]:
            tail += " slc"
        if n.startswith(("flat_load", "global_load")):
            parts = f"{data}, {la}"
        else:
            parts = f"{la}, {data}"
        if base:
            parts += f", {base}"
        return f"{n} {parts}{tail}"

    return n

