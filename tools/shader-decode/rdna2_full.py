"""Extended gfx1013 (RDNA2) instruction decoder for full-stage inventory.

The decoder in ``tools/shader-translate/rdna2.py`` models the compute subset.
This module keeps that validated operand/`SDWA` handling but adds the encodings
the raster and mesh stages need (VINTRP, VOP3P packed math, EXP, FLAT, the full
SOP1/SOP2/SOPK/SOPP surface and the mesh ``s_sendmsg`` forms), so that every
native program in the shipped archive reaches ``s_endpgm``.

Opcode->mnemonic tables are generated facts from LLVM 17's gfx1013
disassembler (``opcodes-gfx1013.json``); no shader binary is stored here.  Every
decoded instruction is checked against real ``llvm-mc`` output by
``decode_all.py``; a disagreement is a failure.
"""
from __future__ import annotations

import json
import struct
import sys
from dataclasses import dataclass, field
from pathlib import Path

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE.parent / "shader-translate"))

import rdna2
from rdna2 import (INLINE_CONST_BITS, INLINE_FLOAT, PAIR_REG, SPECIAL_REG,
                   Opnd, Unsupported, f2u, pair_text, scalar_src, vector_src)

HERE = Path(__file__).resolve().parent
_TABLES = json.loads((HERE / "opcodes-gfx1013.json").read_text(encoding="utf-8"))["table"]


def _tab(name):
    return {int(k, 16): v for k, v in _TABLES.get(name, {}).items()}


SOPP = _tab("SOPP")
SOP1 = _tab("SOP1")
SOPC = _tab("SOPC")
SOPK = _tab("SOPK")
SOP2 = _tab("SOP2")
SMEM = _tab("SMEM")
VOP1 = _tab("VOP1")
VOP2 = _tab("VOP2")
VOP3 = _tab("VOP3")
VOP3P = _tab("VOP3P")
VOPC = _tab("VOPC")
MIMG = _tab("MIMG")
MIMG.update({0xE6: "image_bvh_intersect_ray", 0xE7: "image_bvh64_intersect_ray"})
MUBUF = _tab("MUBUF")
MTBUF = _tab("MTBUF")
DS = _tab("DS")
VINTRP = _tab("VINTRP")
FLAT = _tab("FLAT")

SUPPORTED = {"SOPP": SOPP, "SOP1": SOP1, "SOPC": SOPC, "SOPK": SOPK,
             "SOP2": SOP2, "SMEM": SMEM, "VOP1": VOP1, "VOP2": VOP2,
             "VOP3": VOP3, "VOP3P": VOP3P, "VOPC": VOPC, "MIMG": MIMG,
             "MUBUF": MUBUF, "MTBUF": MTBUF, "DS": DS, "VINTRP": VINTRP,
             "FLAT": FLAT}

# gfx10 scalar constants that the compute subset never needed.  These are the
# exact names LLVM 17 prints for source codes 0xeb..0xef and 0xfb..0xfe; each
# one was probed one word at a time (``s_mov_b32 s0, <code>``).  Codes 0xf9 and
# 0xfa are *not* vccz/execz on gfx10: LLVM cannot decode them at all, which is
# why the gcn-era 249/250/251 mapping is wrong here.
SPECIAL_SRC = {235: "src_shared_base", 236: "src_shared_limit",
               237: "src_private_base", 238: "src_private_limit",
               239: "src_pops_exiting_wave_id",
               251: "src_vccz", 252: "src_execz", 253: "src_scc",
               254: "src_lds_direct"}

# gfx10 operand encodings, probed against LLVM 17 gfx1013 for every 8-bit
# source code.  The legal space is 0..208, the specials above, and 235..248 /
# 251..254; 209..234 and 249..250 are not operand encodings at all, so a word
# that uses them has no gfx1013 instruction (LLVM prints ``<unknown>``).
TTMP_BASE, TTMP_COUNT = 108, 16          # 108..123 -> ttmp0..ttmp15
ILLEGAL_OPERAND_RANGES = ((209, 234), (249, 250))


class _SpecialOpnd(Opnd):
    def plain_text(self):
        return SPECIAL_SRC[self.value]


class _TtmpOpnd(Opnd):
    def plain_text(self):
        return f"ttmp{self.value}"


class Illegal(Unsupported):
    """A word that has no gfx1013 instruction (LLVM also prints ``<unknown>``).

    ``Unsupported`` means "this decoder does not model the encoding yet";
    ``Illegal`` means the encoding space itself has nothing here, which the
    full-span gate reports as a named refusal rather than a decode gap.  The
    gate still checks every ``Illegal`` against LLVM and reclassifies it as a
    decode gap if LLVM does decode the same word.
    """

    def __init__(self, offset, enc, op, why="", shape=None):
        super().__init__(offset, enc, op, why)
        self.shape = shape or f"{enc} op 0x{op:x}"
        self.detail = why.strip("() ") if why else ""
        self.args = (f"illegal at +0x{offset:04x}: {self.shape}"
                     f"{' ' + why if why else ''}",)

# ------------------------------------------------------------ text metadata
# 64-bit operand forms (LLVM prints s[a:b] / vcc / exec / null).
SOP1_PAIR = {n for n in SOP1.values() if n.endswith("_b64") or n.endswith("_b128")
             or n in ("s_swappc_b64", "s_getpc_b64", "s_setpc_b64", "s_rfe_b64")}
SOP1_I32_FROM_B64 = {"s_bcnt0_i32_b64", "s_bcnt1_i32_b64", "s_ff0_i32_b64",
                     "s_ff1_i32_b64", "s_flbit_i32_b64"}
SOP1_DST_PAIR = SOP1_PAIR - SOP1_I32_FROM_B64
SOP1_SRC_PAIR = (SOP1_DST_PAIR | SOP1_I32_FROM_B64) - {
    "s_bitset0_b64", "s_bitset1_b64", "s_bitreplicate_b64_b32", "s_getpc_b64",
    "s_setpc_b64", "s_rfe_b64"}
SOP1_ONE_SRC = {"s_getpc_b64"}
SOP1_SRC_ONLY = {"s_setpc_b64", "s_rfe_b64"}
SOP1_NO_DST = {"s_setpc_b64", "s_rfe_b64"}
SOP2_PAIR = {n for n in SOP2.values() if n.endswith("_b64")}
SOP2_SRC0_PAIR = {"s_bfe_u64", "s_bfe_i64", "s_lshl_b64", "s_lshr_b64",
                  "s_ashr_i64"} & set(SOP2.values())
SOP2_SRC0_ONLY_PAIR = {"s_bfm_b64"} & set(SOP2.values())
SOPC_PAIR = {n for n in SOPC.values()
             if n.endswith(("_b64", "_u64", "_i64", "_f64"))}

VOP3_ONE_SRC = set(rdna2.VOP3_ONE_SRC) | {n for n in VOP3.values()
                                          if n.endswith("_e64") and n.split("_e64")[0] in
                                          {"v_mov_b32", "v_not_b32", "v_bfrev_b32",
                                           "v_ffbh_u32", "v_ffbl_b32", "v_ffbh_i32",
                                           "v_sin_f32", "v_cos_f32"}}
VOP3_THREE_SRC = set(rdna2.VOP3_THREE_SRC) | {
    "v_mad_u32_u16", "v_mad_i32_i16", "v_alignbit_b32", "v_alignbyte_b32",
    "v_add3_u32", "v_lshl_or_b32", "v_and_or_b32", "v_or3_b32", "v_xad_u32",
    "v_lshl_add_u32", "v_add_lshl_u32", "v_perm_b32", "v_min3_f32",
    "v_min3_i32", "v_min3_u32", "v_max3_f32", "v_max3_i32", "v_max3_u32",
    "v_med3_f32", "v_med3_i32", "v_med3_u32", "v_cubeid_f32", "v_cubesc_f32",
    "v_cubetc_f32", "v_cubema_f32", "v_lerp_u8", "v_fma_f32", "v_fma_f16",
    "v_fma_f32_legacy", "v_mad_legacy_f32", "v_mad_f32", "v_mad_i32_i24",
    "v_mad_u32_u24", "v_cndmask_b32_e64", "v_bfe_u32", "v_bfe_i32",
    "v_bfi_b32", "v_cvt_pk_u8_f32", "v_permlane16_b32", "v_permlanex16_b32",
    "v_med3_f16", "v_min3_f16", "v_max3_f16"}
VOP3_CLASS = {"v_cmp_class_f32_e64", "v_cmpx_class_f32_e64",
              "v_cmp_class_f64_e64", "v_cmpx_class_f64_e64"}
VOP3_CARRY = {n for n in VOP3.values()
              if n.startswith(("v_add_co_", "v_sub_co_", "v_addc_co_",
                               "v_subb_co_", "v_subrev_co_"))}
VOP3_CARRY_CI = {n for n in VOP3.values() if "_co_ci_" in n}
VOP3_64 = {n for n in VOP3.values()
           if "_f64" in n or "_u64" in n or "_i64" in n or n.endswith("_b64")}
VOP3_SHIFT64 = {"v_lshlrev_b64", "v_lshrrev_b64", "v_ashrrev_i64"}
VOP3P_THREE = {"v_pk_mad_i16", "v_pk_fma_f16", "v_pk_mad_u16",
               "v_fma_mix_f32", "v_fma_mixlo_f16", "v_fma_mixhi_f16"}
VOP2_SPECIAL_IMM = {0x20: "v_madmk_f32", 0x21: "v_madak_f32",
                    0x2c: "v_fmamk_f32", 0x2d: "v_fmaak_f32"}
# VOP2 opcodes whose second word is an immediate (or, for the f16 mk/ak forms,
# a literal): a DPP form cannot exist because DPP needs that word for its
# control bits.  LLVM prints <unknown> for such words.
VOP2_DPP_IMMEDIATE = set(VOP2_SPECIAL_IMM) | {0x37, 0x38}
# VOP2 opcodes with no SDWA form on gfx10: the accumulate ops and the
# immediate forms (LLVM prints <unknown> for every one of them).
VOP2_NO_SDWA = {0x06, 0x1F, 0x2B, 0x36, 0x3C} | VOP2_DPP_IMMEDIATE

MIMG_DIM = {0: "SQ_RSRC_IMG_1D", 1: "SQ_RSRC_IMG_2D", 2: "SQ_RSRC_IMG_3D",
            3: "SQ_RSRC_IMG_CUBE", 4: "SQ_RSRC_IMG_1D_ARRAY",
            5: "SQ_RSRC_IMG_2D_ARRAY", 6: "SQ_RSRC_IMG_2D_MSAA",
            7: "SQ_RSRC_IMG_2D_MSAA_ARRAY"}
MIMG_DATA_COUNT = {
    "image_load": "dmask", "image_load_mip": "dmask", "image_store": "dmask",
    "image_store_mip": "dmask", "image_get_resinfo": None,
    "image_atomic_swap": 1, "image_atomic_cmpswap": 2, "image_atomic_add": 1,
    "image_atomic_sub": 1, "image_atomic_smin": 1, "image_atomic_umin": 1,
    "image_atomic_smax": 1, "image_atomic_umax": 1, "image_atomic_and": 1,
    "image_atomic_or": 1, "image_atomic_xor": 1, "image_atomic_inc": 1,
    "image_atomic_dec": 1, "image_atomic_fcmpswap": 2, "image_atomic_fmin": 1,
    "image_atomic_fmax": 1,
}

# SOPP sendmsg text is taken from LLVM's own printer table (all 1,024 payloads).
_FACTS = json.loads((HERE / "facts-gfx1013.json").read_text(encoding="utf-8"))
SENDMSG_TEXT = {int(k): v for k, v in _FACTS["sendmsg"].items()}
EXP_NAMES = {int(k): v for k, v in _FACTS["exp"].items()}
VINTRP_TEXT = _FACTS["vintrp"]
VINTRP_PARAM = {int(k): v for k, v in _FACTS["vintrp_param"].items()}
FLAT_NAMES = _FACTS["flat"]


def _hex_or_dec(v):
    return str(v) if v <= 64 else f"0x{v:x}"


HWREG_NAMES = {
    1: "HW_REG_MODE", 2: "HW_REG_STATUS", 3: "HW_REG_TRAPSTS",
    5: "HW_REG_GPR_ALLOC", 6: "HW_REG_LDS_ALLOC", 7: "HW_REG_IB_STS",
    15: "HW_REG_SH_MEM_BASES", 16: "HW_REG_TBA_LO", 17: "HW_REG_TBA_HI",
    18: "HW_REG_TMA_LO", 19: "HW_REG_TMA_HI", 20: "HW_REG_FLAT_SCR_LO",
    21: "HW_REG_FLAT_SCR_HI", 22: "HW_REG_XNACK_MASK", 23: "HW_REG_HW_ID1",
    24: "HW_REG_HW_ID2", 25: "HW_REG_POPS_PACKER",
}


def hwreg_fields(simm):
    hid = simm & 0x3F
    offset = (simm >> 6) & 0x1F
    size = ((simm >> 11) & 0x1F) + 1
    name = HWREG_NAMES.get(hid, str(hid))
    text = (f"hwreg({name})" if (offset, size) == (0, 32)
            else f"hwreg({name}, {offset}, {size})")
    return hid, offset, size, text


def _sreg(code, literal, pair=False, offset=0):
    return _scalar_src(code, offset, literal)


def _scalar_src(code: int, offset: int, literal):
    """One 8-bit gfx10 scalar source field.

    Every accepted code is one LLVM 17 gfx1013 decodes (see
    ``ILLEGAL_OPERAND_RANGES``); a code outside the space raises ``Illegal``
    with the exact code, and a literal source with no literal word left in the
    span raises the truncation it is.
    """
    if code <= 105:
        return Opnd("sgpr", code)
    if code in SPECIAL_SRC:
        return _SpecialOpnd("special", code)
    if code in SPECIAL_REG:
        return Opnd("special", code)
    if TTMP_BASE <= code < TTMP_BASE + TTMP_COUNT:
        return _TtmpOpnd("ttmp", code - TTMP_BASE)
    if 128 <= code <= 192:
        return Opnd("const", code - 128)
    if 193 <= code <= 208:
        return Opnd("const", (-(code - 192)) & 0xFFFFFFFF)
    if code in INLINE_FLOAT:
        return Opnd("const", f2u(INLINE_FLOAT[code]))
    if code in INLINE_CONST_BITS:
        return Opnd("const", INLINE_CONST_BITS[code])
    if code == 255:
        if literal is None:
            # The literal word is the next dword and the span ended first.
            raise Unsupported(offset, "truncated", code, "(literal word missing)")
        return Opnd("literal", literal)
    raise Illegal(offset, "operand", code,
                  "(not a gfx10 operand encoding)", shape=f"operand 0x{code:x}")


def _vector_src(code9: int, offset: int, literal) -> Opnd:
    if code9 >= 256:
        return Opnd("vgpr", code9 - 256)
    return _scalar_src(code9, offset, literal)


def _sreg_text(code, literal, pair=False, offset=0):
    if pair:
        if TTMP_BASE <= code < TTMP_BASE + TTMP_COUNT:
            return f"ttmp[{code - TTMP_BASE}:{code - TTMP_BASE + 1}]"
        return pair_text(Opnd("sgpr" if code <= 123 and code not in SPECIAL_REG
                              else ("special" if code in SPECIAL_REG else "const"), code))
    return _scalar_src(code, offset, literal).text()


# ---------------------------------------------------------------- instruction
@dataclass
class Inst:
    offset: int
    size: int
    enc: str
    op: int
    name: str
    dst: tuple = ()
    srcs: list = field(default_factory=list)
    extra: dict = field(default_factory=dict)

    # -- helpers -------------------------------------------------------
    def _mod_src(self, i):
        e = self.extra
        o = self.srcs[i]
        t = o.text()
        if e.get("abs", 0) & (1 << i):
            t = f"|{t}|"
        if e.get("neg", 0) & (1 << i):
            t = f"-{t}"
        return t

    def _omod(self):
        e = self.extra
        s = " clamp" if e.get("clamp") else ""
        return s + {1: " mul:2", 2: " mul:4", 3: " div:2"}.get(e.get("omod", 0), "")

    def text(self):
        n, e = self.name, self.extra
        enc = self.enc

        if e.get("sdwa"):
            s = rdna2.Inst(self.offset, self.size, enc, self.op, n,
                           dst=self.dst, srcs=self.srcs, extra=e).text()
            if enc == "VOPC":
                for tok in (" mul:2", " mul:4", " div:2"):
                    s = s.replace(tok, "")
            return s

        if e.get("dpp"):
            def dsrc(o, i):
                t = o.text()
                if e["kind"] == "dpp8" or not any(x in n for x in ("_f32", "_f16", "_f64")):
                    return t
                if e.get("neg%d" % i):
                    t = f"neg({t})" if t == "0" else f"-{t}"
                if e.get("abs%d" % i):
                    t = f"|{t}|"
                return t
            parts = [f"v{self.dst[1]}"] + [dsrc(o, i) for i, o in enumerate(self.srcs)]
            if e["kind"] == "dpp8":
                sel = [str((e["sel"] >> (3 * i)) & 7) for i in range(8)]
                tail = "dpp8:[" + ",".join(sel) + "]"
            else:
                tail = (_dpp_ctrl_text(e["ctrl"]) +
                        f" row_mask:0x{e['row_mask']:x} bank_mask:0x{e['bank_mask']:x}")
                if e.get("bound_ctrl"):
                    tail += " bound_ctrl:1"
            if e.get("fi"):
                tail += " fi:1"
            return f"{n} " + ", ".join(parts) + " " + tail

        if enc == "VINTRP":
            return (f"{n} v{self.dst[1]}, {e['param_text']}, {e['attr_text']}"
                    if e.get("param_text") else
                    f"{n} v{self.dst[1]}, v{e['vsrc']}, {e['attr_text']}")

        if enc == "EXP":
            tgt = EXP_NAMES.get(e["target"], f"target{e['target']}")
            slots = []
            for i in range(4):
                if not (e["en"] >> i) & 1:
                    slots.append("off")
                else:
                    idx = (i // 2) if e["compr"] else i
                    slots.append(f"v{e['vsrcs'][idx]}")
            tail = " done" if e["done"] else ""
            if e["compr"]:
                tail += " compr"
            if e["vm"]:
                tail += " vm"
            return f"exp {tgt} " + ", ".join(slots) + tail

        if enc == "VOP3P":
            nsrc = len(self.srcs)
            is_pk = n.startswith("v_pk_")
            def msrc(o, i):
                t = o.text()
                if not is_pk:
                    if e.get("neg_hi", 0) & (1 << i):
                        t = f"|{t}|"
                    if e.get("neg", 0) & (1 << i):
                        t = f"neg({t})" if t == "0" else f"-{t}"
                    return t
                return t
            s = f"{n} v{self.dst[1]}, " + ", ".join(msrc(o, i) for i, o in enumerate(self.srcs))
            default_hi = (1 << nsrc) - 1 if is_pk else 0
            if e.get("opsel"):
                s += " op_sel:[" + ",".join(str((e["opsel"] >> i) & 1) for i in range(nsrc)) + "]"
            if (e.get("opsel_hi") & ((1 << nsrc) - 1)) != default_hi:
                s += " op_sel_hi:[" + ",".join(str((e["opsel_hi"] >> i) & 1)
                                               for i in range(nsrc)) + "]"
            if is_pk:
                if e.get("neg"):
                    s += " neg_lo:[" + ",".join(str((e["neg"] >> i) & 1) for i in range(nsrc)) + "]"
                if e.get("neg_hi"):
                    s += " neg_hi:[" + ",".join(str((e["neg_hi"] >> i) & 1) for i in range(nsrc)) + "]"
            if e.get("clamp"):
                s += " clamp"
            return s

        if enc == "VOP3" and e.get("interp"):
            parts = [f"v{self.dst[1]}"]
            if n.endswith("_mov_f32_e64"):
                parts.append(e["attr_text"])
            else:
                parts.append(self.srcs[0].text())
                parts.append(e["attr_text"])
                if len(self.srcs) > 1:
                    parts.append(self.srcs[1].text())
            return f"{n} " + ", ".join(parts) + (" high" if e.get("high") else "")

        if enc == "VOP3":
            def pv(o):
                if o.kind == "vgpr":
                    return f"v[{o.value}:{o.value + 1}]"
                return pair_text(o)
            src64 = e.get("src64", ())
            texts = [pv(o) if (i < len(src64) and src64[i]) else o.text()
                     for i, o in enumerate(self.srcs)]
            for i in range(len(texts)):
                if e.get("abs", 0) & (1 << i):
                    texts[i] = f"|{texts[i]}|"
                if e.get("neg", 0) & (1 << i):
                    texts[i] = f"neg({texts[i]})" if texts[i] == "0" else f"-{texts[i]}"
            srcs = ", ".join(texts)
            dst = f"v[{self.dst[1]}:{self.dst[1] + 1}]" if e.get("dst64") else f"v{self.dst[1]}"
            if n == "v_readlane_b32":
                dst = _sreg_text(self.dst[1], None)
            if n.startswith("v_cmpx"):
                head = n + " "
            elif n.startswith("v_cmp"):
                head = f"{n} {_sreg_text(self.dst[1], None)}, "
            else:
                head = f"{n} {dst}, "
            if n in VOP3_CARRY:
                sdst = _sreg_text(e["sdst"], None)
                return f"{n} {dst}, {sdst}, {srcs}" + self._omod()
            out = head + srcs + self._omod()
            if e.get("opsel"):
                nops = 2 if "permlane" in n else len(self.srcs) + 1
                out += " op_sel:[" + ",".join(str((e["opsel"] >> i) & 1)
                                             for i in range(nops)) + "]"
            return out

        if enc == "VOP2":
            if n == "v_illegal":
                return n
            if n == "v_cndmask_b32_e32":
                return f"{n} v{self.dst[1]}, " + ", ".join(s.text() for s in self.srcs) + ", vcc_lo"
            if "_co_ci_" in n:
                return (f"{n} v{self.dst[1]}, vcc_lo, "
                        + ", ".join(s.text() for s in self.srcs) + ", vcc_lo")
            return f"{n} v{self.dst[1]}, " + ", ".join(s.text() for s in self.srcs)

        if enc == "VOP1":
            if n == "v_nop":
                return n
            srcs = []
            for o in self.srcs:
                if e.get("src64") and o.kind == "vgpr":
                    srcs.append(f"v[{o.value}:{o.value + 1}]")
                elif e.get("src64"):
                    srcs.append(pair_text(o))
                else:
                    srcs.append(o.text())
            return f"{n} {self.dst and (('s' if self.dst[0] == 'sgpr' else 'v') + str(self.dst[1]))}, " + \
                   ", ".join(srcs)

        if enc == "VOPC":
            if e.get("pair_src"):
                def pv(o):
                    return f"v[{o.value}:{o.value + 1}]" if o.kind == "vgpr" else pair_text(o)
                srcs = ", ".join(pv(s) for s in self.srcs)
            else:
                srcs = ", ".join(s.text() for s in self.srcs)
            return f"{n} {srcs}" if n.startswith("v_cmpx") else f"{n} vcc_lo, {srcs}"

        if enc in ("SOP1", "SOP2"):
            if n in SOP1_ONE_SRC:
                return f"{n} {pair_text(Opnd(self.dst[0], self.dst[1]))}"
            if n in SOP1_SRC_ONLY:
                return f"{n} {pair_text(self.srcs[0])}"
            pdst = (enc == "SOP1" and n in SOP1_DST_PAIR) or (enc == "SOP2" and n in SOP2_PAIR)
            if pdst:
                out = f"{n} {pair_text(Opnd(self.dst[0], self.dst[1]))}, "
                if enc == "SOP2":
                    if n in SOP2_SRC0_ONLY_PAIR:
                        psrc = [self.srcs[0].text(), self.srcs[1].text()]
                    elif n in SOP2_SRC0_PAIR:
                        psrc = [pair_text(self.srcs[0]), self.srcs[1].text()]
                    else:
                        psrc = [pair_text(s) for s in self.srcs]
                else:
                    psrc = [pair_text(s) if n in SOP1_SRC_PAIR else s.text()
                            for s in self.srcs]
                return out + ", ".join(psrc)
            if self.dst:
                srcs_txt = [pair_text(s) if (enc == "SOP1" and n in SOP1_SRC_PAIR)
                            else s.text() for s in self.srcs]
                return f"{n} {Opnd(*self.dst[:2]).text()}, " + ", ".join(srcs_txt)
            return n + ("" if not self.srcs else " " + ", ".join(s.text() for s in self.srcs))

        if enc == "SOPK":
            if n in ("s_cmpk_eq_i32", "s_cmpk_lg_i32", "s_cmpk_gt_i32",
                     "s_cmpk_ge_i32", "s_cmpk_lt_i32", "s_cmpk_le_i32",
                     "s_cmpk_eq_u32", "s_cmpk_lg_u32", "s_cmpk_gt_u32",
                     "s_cmpk_ge_u32", "s_cmpk_lt_u32", "s_cmpk_le_u32"):
                return f"{n} {_sreg_text(self.dst[1], None)}, 0x{e['simm16']:x}"
            if n == "s_setreg_imm32_b32":
                return f"{n} {e['hwreg_text']}, {_hex_or_dec(e['value'])}"
            if n == "s_getreg_b32":
                return f"{n} {_sreg_text(self.dst[1], None)}, {e['hwreg_text']}"
            if n == "s_setreg_b32":
                return f"{n} {e['hwreg_text']}, {_sreg_text(self.dst[1], None)}"
            if n == "s_waitcnt_vscnt":
                return f"{n} null, 0x{e['simm16']:x}"
            return f"{n} {_sreg_text(self.dst[1], None)}, 0x{e['simm16']:x}"

        if enc == "SOPC":
            if n in SOPC_PAIR:
                return f"{n} {pair_text(self.srcs[0])}, {pair_text(self.srcs[1])}"
            return f"{n} " + ", ".join(s.text() for s in self.srcs)

        if enc == "SOPP":
            if n in ("s_nop", "s_waitcnt"):
                if n == "s_nop":
                    return f"{n} {e['simm16']}"
                s = e["simm16"]
                vm = (s & 0xF) | (((s >> 14) & 3) << 4)
                ex = (s >> 4) & 7
                lg = (s >> 8) & 0x3F
                if vm == 63 and ex == 7 and lg == 63:
                    return f"{n} vmcnt(63) expcnt(7) lgkmcnt(63)"
                parts = []
                if vm != 63:
                    parts.append(f"vmcnt({vm})")
                if ex != 7:
                    parts.append(f"expcnt({ex})")
                if lg != 63:
                    parts.append(f"lgkmcnt({lg})")
                return f"{n} " + " ".join(parts)
            if n == "s_sendmsg":
                return f"{n} {e['sendmsg_text']}"
            if n in ("s_branch",) or n.startswith("s_cbranch"):
                return f"{n} {e['simm16']}"
            if n in ("s_setkill", "s_sethalt", "s_sleep", "s_setprio", "s_trap",
                     "s_incperflevel", "s_decperflevel"):
                return f"{n} {_hex_or_dec(e['simm16'])}"
            if n in ("s_clause", "s_inst_prefetch"):
                return f"{n} 0x{e['simm16']:x}"
            if n == "s_waitcnt_depctr":
                return f"{n} 0x{e['simm16']:x}"
            if n in ("s_icache_inv", "s_endpgm", "s_endpgm_saved",
                     "s_endpgm_ordered_ps_done", "s_code_end", "s_wakeup",
                     "s_wait_idle", "s_barrier"):
                return n
            return f"{n} {e['simm16']}"

        if enc == "SMEM":
            if not self.dst:
                return n
            k, first, cnt = self.dst
            if cnt == 1:
                d = _sreg_text(first, None)
            elif cnt == 2 and first in PAIR_REG:
                d = PAIR_REG[first]
            else:
                d = f"s[{first}:{first + cnt - 1}]"
            if n.startswith("s_memtime") or n.startswith("s_memrealtime"):
                return f"{n} {d}"
            base = f"s[{e['sbase']}:{e['sbase'] + (3 if e['buffer'] else 1)}]"
            off = e["imm"]
            if e.get("soffset") is not None:
                out = f"{n} {d}, {base}, {_sreg_text(e['soffset'], None)}"
                if off:
                    out += f" offset:0x{off:x}"
                return out
            return f"{n} {d}, {base}, " + (f"0x{off:x}" if off else "null")

        if enc == "MIMG":
            return self._mimg_text()

        if enc == "MTBUF":
            return self._mtbuf_text()

        if enc == "MUBUF":
            return self._mubuf_text()

        if enc == "DS":
            return self._ds_text()

        if enc == "FLAT":
            return self._flat_text()

        if not self.dst:
            return n + ("" if not self.srcs else " " + ", ".join(s.text() for s in self.srcs))
        return f"{n} {Opnd(*self.dst[:2]).text()}, " + ", ".join(s.text() for s in self.srcs)

    # -- memory formats -------------------------------------------------
    def _mimg_text(self):
        n, e = self.name, self.extra
        if e.get("bvh"):
            addrs = ", ".join(f"v{a}" for a in e["addrs"][:e["naddr"]])
            return (f"{n} v[{e['vdata']}:{e['vdata'] + 3}], [{addrs}], "
                    f"s[{e['srsrc']}:{e['srsrc'] + 3}]")
        if e.get("count") is None:
            data = None
        elif e["count"] == "dmask":
            nd = bin(e["dmask"]).count("1")
            if e.get("d16"):
                nd = (nd + 1) // 2
            if "gather" in n:
                nd = 4
            if e.get("tfe"):
                nd += 1
            data = f"v{e['vdata']}" if nd == 1 else f"v[{e['vdata']}:{e['vdata'] + nd - 1}]"
        else:
            nd = e["count"]
            if e.get("tfe"):
                nd += 1
            data = f"v{e['vdata']}" if nd == 1 else f"v[{e['vdata']}:{e['vdata'] + nd - 1}]"
        naddr = e["naddr"]
        if e["nsa"]:
            addr = "[" + ", ".join(f"v{a}" for a in e["addrs"][:naddr]) + "]"
        elif e.get("a16") or naddr == 1:
            addr = f"v{e['addrs'][0]}" if naddr == 1 else \
                   f"v[{e['addrs'][0]}:{e['addrs'][0] + naddr - 1}]"
        else:
            addr = f"v[{e['addrs'][0]}:{e['addrs'][0] + naddr - 1}]"
        parts = []
        if data:
            parts.append(data)
        parts.append(addr)
        parts.append(f"s[{e['srsrc']}:{e['srsrc'] + 7}]")
        if e["has_samp"]:
            parts.append(f"s[{e['ssamp']}:{e['ssamp'] + 3}]")
        mods = [f"dmask:0x{e['dmask']:x}", "dim:" + MIMG_DIM[e["dim"]]]
        for k in ("unorm", "glc", "slc", "dlc", "tfe", "lwe", "r128", "a16", "d16"):
            if e.get(k):
                mods.append(k)
        return n + " " + ", ".join(parts) + " " + " ".join(mods)

    def _mtbuf_text(self):
        n, e = self.name, self.extra
        cnt = e["count"]
        data = f"v{e['vdata']}" if cnt == 1 else f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
        addr = f"v{e['vaddr']}" if (e.get("idxen") or e.get("offen")) else "off"
        if e["soffset"] is None:
            soff = "0"
        elif e["soffset"] in SPECIAL_REG:
            soff = Opnd("special", e["soffset"]).text()
        else:
            soff = f"s{e['soffset']}"
        import gfx10_formats as gfx10
        mods = []
        if e.get("idxen"):
            mods.append("idxen")
        if e.get("offen"):
            mods.append("offen")
        if e["offset"]:
            mods.append(f"offset:{e['offset']}")
        for k in ("glc", "slc", "dlc"):
            if e.get(k):
                mods.append(k)
        tail = (" " + " ".join(mods)) if mods else ""
        return (f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 3}], "
                f"{soff} format:[{gfx10.llvm_name(e['format'])}]{tail}")

    def _mubuf_text(self):
        n, e = self.name, self.extra
        if e.get("count") is None:
            if e.get("atomic_cmpswap"):
                cnt = 4 if e.get("atomic_x2") else 2
            else:
                cnt = 2 if e.get("atomic_x2") else 1
            data = f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]" if cnt > 1 else f"v{e['vdata']}"
        else:
            cnt = e["count"]
            data = f"v{e['vdata']}" if cnt == 1 else f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
        if e.get("idxen") or e.get("offen"):
            addr = (f"v[{e['vaddr']}:{e['vaddr'] + 1}]"
                    if (e.get("idxen") and e.get("offen")) else f"v{e['vaddr']}")
        else:
            addr = "off"
        if e["soffset"] is None:
            soff = "0"
        elif e["soffset"] in SPECIAL_REG:
            soff = Opnd("special", e["soffset"]).text()
        else:
            soff = f"s{e['soffset']}"
        mods = []
        if e.get("idxen"):
            mods.append("idxen")
        if e.get("offen"):
            mods.append("offen")
        if e.get("lds"):
            mods.append("lds")
        if e["offset"]:
            mods.append(f"offset:{e['offset']}")
        for k in ("glc", "slc", "dlc", "tfe"):
            if e.get(k):
                mods.append(k)
        tail = (" " + " ".join(mods)) if mods else ""
        return f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 3}], {soff}{tail}"

    def _ds_text(self):
        n, e = self.name, self.extra
        off = e["offset"]
        off0, off1 = e["offset0"], e["offset1"]
        gds = " gds" if e.get("gds") else ""
        if n == "ds_swizzle_b32":
            return (f"{n} v{e['vdst']}, v{e['vaddr']} {e['swizzle']['text']}".rstrip())
        if "read2" in n:
            dst = f"v[{e['vdst']}:{e['vdst'] + 1}]"
            tail = (f" offset0:{off0}" if off0 else "") + (f" offset1:{off1}" if off1 else "")
            return f"{n} {dst}, v{e['vaddr']}{tail}"
        if "write2" in n:
            if n.endswith("_b64"):
                d0, d1 = (f"v[{e['vdata0']}:{e['vdata0'] + 1}]",
                          f"v[{e['vdata1']}:{e['vdata1'] + 1}]")
            else:
                d0, d1 = f"v{e['vdata0']}", f"v{e['vdata1']}"
            tail = (f" offset0:{off0}" if off0 else "") + (f" offset1:{off1}" if off1 else "")
            return f"{n} v{e['vaddr']}, {d0}, {d1}{tail}"
        if n.startswith("ds_read"):
            if n.endswith("_b64"):
                dst = f"v[{e['vdst']}:{e['vdst'] + 1}]"
            elif n.endswith("_b96"):
                dst = f"v[{e['vdst']}:{e['vdst'] + 2}]"
            elif n.endswith("_b128"):
                dst = f"v[{e['vdst']}:{e['vdst'] + 3}]"
            else:
                dst = f"v{e['vdst']}"
            if "addtid" in n:
                return f"{n} {dst}" + (f" offset:{off}" if off else "")
            return f"{n} {dst}, v{e['vaddr']}" + (f" offset:{off}" if off else "")
        if n.startswith("ds_write"):
            if n.endswith("_b64"):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 1}]"
            elif n.endswith("_b96"):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 2}]"
            elif n.endswith("_b128"):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 3}]"
            else:
                data = f"v{e['vdata0']}"
            if "addtid" in n:
                return f"{n} {data}" + (f" offset:{off}" if off else "")
            return f"{n} v{e['vaddr']}, {data}" + (f" offset:{off}" if off else "")
        if n in ("ds_append", "ds_consume"):
            return f"{n} v{e['vdst']}" + (f" offset:{off}" if off else "") + gds
        if n == "ds_ordered_count":
            return f"{n} v{e['vdst']}, v{e['vaddr']}" + (f" offset:{off}" if off else "") + gds
        if n.startswith("ds_gws_"):
            return f"{n} v{e['vaddr']}" + (f" offset:{off}" if off else "") + gds
        if "rtn" in n:
            dst = (f"v[{e['vdst']}:{e['vdst'] + 1}]"
                   if ("_b64" in n and "condxchg" in n) else f"v{e['vdst']}")
            out = f"{n} {dst}, v{e['vaddr']}, v{e['vdata0']}"
            if "cmpst" in n:
                out += f", v{e['vdata1']}"
            if "wrxchg2" in n:
                out += f", v{e['vdata1']}"
            return out + (f" offset:{off}" if off else "") + gds
        if n in ("ds_permute_b32", "ds_bpermute_b32"):
            return (f"{n} v{e['vdst']}, v{e['vaddr']}, v{e['vdata0']}"
                    + (f" offset:{off}" if off else ""))
        if n.startswith("ds_cmpst") or n.startswith("ds_mskor"):
            return (f"{n} v{e['vaddr']}, v{e['vdata0']}, v{e['vdata1']}"
                    + (f" offset:{off}" if off else "") + gds)
        return (f"{n} v{e['vaddr']}, v{e['vdata0']}" + (f" offset:{off}" if off else "")
                + gds)

    def _flat_text(self):
        n, e = self.name, self.extra
        cnt = e["count"]
        if e.get("pair") and not e.get("atomic"):
            data = f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
        elif cnt > 1:
            data = f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
        else:
            data = f"v{e['vdata']}"
        if e["seg"] == "scratch":
            addr = f"v{e['vaddr']}"
        else:
            addr = f"v[{e['vaddr']}:{e['vaddr'] + 1}]"
        if e.get("atomic"):
            s = f"{n} {addr}, {data}"
        elif e.get("store"):
            s = f"{n} {addr}, {data}"
        else:
            s = f"{n} {data}, {addr}"
        if e["seg"] != "flat":
            sa = e["saddr"]
            if sa <= 105:
                s += f", s{sa}"
            elif sa in (124,):
                s += ", m0"
            else:
                s += ", off"
        mods = []
        if e.get("offset"):
            mods.append(f"offset:{e['offset']}")
        for k in ("glc", "slc", "dlc"):
            if e.get(k):
                mods.append(k)
        return s + ((" " + " ".join(mods)) if mods else "")


# ---------------------------------------------------------------- sendmsg
def swizzle_control(offset: int) -> dict:
    """ds_swizzle_b32 pattern, matching LLVM 17's naming rules exactly."""
    off = offset & 0xFFFF
    if off == 0:
        return {"kind": "NONE", "offset": 0, "text": ""}
    if off & 0x8000:
        sel = [(off >> (2 * i)) & 3 for i in range(4)]
        text = "offset:swizzle(QUAD_PERM," + ",".join(str(x) for x in sel) + ")"
        return {"kind": "QUAD_PERM", "sel": sel, "offset": off, "text": text}
    and_m, or_m, xor_m = off & 0x1F, (off >> 5) & 0x1F, (off >> 10) & 0x1F
    if xor_m and and_m == 0x1F and or_m == 0:
        if xor_m & (xor_m - 1) == 0:
            text = f"offset:swizzle(SWAP,{xor_m})"
            return {"kind": "SWAP", "arg": xor_m, "offset": off, "text": text}
        if (xor_m + 1) & xor_m == 0:
            text = f"offset:swizzle(REVERSE,{xor_m + 1})"
            return {"kind": "REVERSE", "arg": xor_m + 1, "offset": off, "text": text}
    if xor_m == 0:
        size = (~and_m & 0x1F) + 1
        if size in (2, 4, 8, 16, 32) and or_m < size:
            text = f"offset:swizzle(BROADCAST,{size},{or_m})"
            return {"kind": "BROADCAST", "size": size, "index": or_m,
                    "offset": off, "text": text}
    chars = []
    for bit in range(4, -1, -1):
        a, o, x = (and_m >> bit) & 1, (or_m >> bit) & 1, (xor_m >> bit) & 1
        if a:
            chars.append("i" if x else "p")
        else:
            chars.append("1" if o else "0")
    text = 'offset:swizzle(BITMASK_PERM,"' + "".join(chars) + '")'
    return {"kind": "BITMASK", "and": and_m, "or": or_m, "xor": xor_m,
            "pattern": "".join(chars), "offset": off, "text": text}


def sendmsg_text(simm16):
    return SENDMSG_TEXT.get(simm16, str(simm16))


# ---------------------------------------------------------------- decode
def _decode_sdwa(code, pos, enc, w0):
    """rdna2.decode_sdwa with our extended opcode tables visible to it."""
    saved = []
    for table, extra in ((rdna2.VOP1, VOP1), (rdna2.VOP2, VOP2),
                         (rdna2.VOPC, VOPC), (rdna2.VOP3, VOP3)):
        for k, v in extra.items():
            if k not in table:
                table[k] = v
                saved.append((table, k))
    try:
        ins = rdna2.decode_sdwa(code, pos, enc, w0)
    finally:
        for table, k in saved:
            del table[k]
    if enc == "VOPC":
        return Inst(ins.offset, ins.size, ins.enc, ins.op, ins.name,
                    dst=ins.dst, srcs=ins.srcs, extra=dict(ins.extra))
    return ins


def _decode_vintrp(code, pos, w0):
    nxt = struct.unpack_from("<I", code, pos + 4)[0] if pos + 4 < len(code) else None
    op = (w0 >> 16) & 3
    name = VINTRP.get(op)
    if name is None:
        raise Illegal(pos, "VINTRP", op, "(not a gfx1013 opcode slot)")
    vdst = (w0 >> 18) & 0xFF
    attr = (w0 >> 10) & 0x3F
    chan = (w0 >> 8) & 3
    vsrc = w0 & 0xFF
    if name.startswith("v_interp_mov"):
        param_text = VINTRP_PARAM.get(vsrc, f"invalid_param_{vsrc}")
        attr_text = VINTRP_TEXT.get(f"2:{attr}:{chan}", f"attr{attr}.{'xyzw'[chan]}")
    else:
        param_text = None
        attr_text = VINTRP_TEXT.get(f"{op}:{attr}:{chan}", f"attr{attr}.{'xyzw'[chan]}")
    return Inst(pos, 4, "VINTRP", op, name, dst=("vgpr", vdst, 1),
                extra={"attr": attr, "chan": chan, "attr_text": attr_text,
                       "param_text": param_text, "vsrc": vsrc})


# ---------------------------------------------------------------- DPP
def _dpp_ctrl_text(ctrl):
    if ctrl < 0x100:
        return "quad_perm:[" + ",".join(str((ctrl >> (2 * i)) & 3)
                                         for i in range(4)) + "]"
    base = ctrl & 0xFF
    fam, n = base >> 4, base & 0xF
    if fam == 0x0:
        return f"row_shl:{n}" if n else "/* Invalid dpp_ctrl value */"
    if fam == 0x1:
        return f"row_shr:{n}" if n else "/* Invalid dpp_ctrl value */"
    if fam == 0x2:
        return f"row_ror:{n}" if n else "/* Invalid dpp_ctrl value */"
    if fam == 0x3:
        return {0x30: "/* wave_shl is not supported starting from GFX10 */",
                0x34: "/* wave_rol is not supported starting from GFX10 */",
                0x38: "/* wave_shr is not supported starting from GFX10 */",
                0x3C: "/* wave_ror is not supported starting from GFX10 */"
                }.get(base, "/* Invalid dpp_ctrl value */")
    if fam == 0x4:
        return {0: "row_mirror", 1: "row_half_mirror",
                2: "/* row_bcast is not supported starting from GFX10 */",
                3: "/* row_bcast is not supported starting from GFX10 */"
                }[n]
    if fam == 0x5:
        return f"row_share:{n}"
    if fam == 0x6:
        return f"row_xmask:{n}"
    return "/* Invalid dpp_ctrl value */"


def decode_dpp(code: bytes, pos: int, enc: str, w0: int):
    """VOP1/VOP2 DPP16 (SRC0 0xfa) and DPP8 (SRC0 0xe9/0xea)."""
    if pos + 8 > len(code):
        raise Unsupported(pos, enc, 0xE9, "(DPP control word truncated)")
    w1, = struct.unpack_from("<I", code, pos + 4)
    src0_code = w0 & 0x1FF
    if enc == "VOP2":
        op, table = (w0 >> 25) & 0x3F, VOP2
        vdst, src1 = (w0 >> 17) & 0xFF, (w0 >> 9) & 0xFF
    elif enc == "VOP1":
        op, table = (w0 >> 9) & 0xFF, VOP1
        vdst, src1 = (w0 >> 17) & 0xFF, None
    else:
        op, table = (w0 >> 17) & 0xFF, VOPC
        vdst, src1 = None, (w0 >> 9) & 0xFF
    if op not in table:
        raise Unsupported(pos, enc, op, "(DPP form not modelled)")
    core = table[op]
    if core.endswith("_e32"):
        core = core[:-4]
    name = core + "_dpp"
    if enc == "VOP2" and op in VOP2_DPP_IMMEDIATE:
        # v_madmk/v_madak/v_fmamk/v_fmaak keep their immediate in w1, which a
        # DPP form needs for the control word: gfx1013 has no such instruction
        # (LLVM prints <unknown>).
        raise Illegal(pos, enc, op, "(no DPP form of an immediate instruction)",
                      shape=name)
    if src0_code == 0xFA:
        if (w1 >> 20) & 0xF:
            # DPP16 leaves w1 bits 23:20 reserved; LLVM rejects any word that
            # sets one of them.
            raise Illegal(pos, enc, op, "(reserved DPP16 bits 23:20 are set)",
                          shape=name)
        extra = {"dpp": True, "core": core, "vsrc0": w1 & 0xFF}
        extra["kind"] = "dpp16"
        extra["ctrl"] = (w1 >> 8) & 0x1FF
        extra["row_mask"] = (w1 >> 24) & 0xF
        extra["bank_mask"] = (w1 >> 28) & 0xF
        extra["bound_ctrl"] = (w1 >> 19) & 1
        extra["fi"] = (w1 >> 18) & 1
    else:
        extra = {"dpp": True, "core": core,
                 "vsrc0": w1 & 0xFF,
                 "neg0": (w1 >> 20) & 1, "abs0": (w1 >> 21) & 1,
                 "neg1": (w1 >> 22) & 1, "abs1": (w1 >> 23) & 1}
        extra["kind"] = "dpp8"
        extra["sel"] = (w1 >> 8) & 0xFFFFFF
        extra["fi"] = 1 if src0_code == 0xEA else 0
    dst = ("vcc" if enc == "VOPC" else "vgpr", vdst, 1)
    srcs = [Opnd("vgpr", extra["vsrc0"])]
    if src1 is not None:
        srcs.append(Opnd("vgpr", src1))
    return Inst(pos, 8, enc, op, name, dst=dst, srcs=srcs, extra=extra)


def shape_of(raw: bytes) -> str | None:
    """Exact refusal shape for the instruction at the start of ``raw``.

    ``None`` when the word decodes.  Otherwise the same names the gate uses:
    ``SOPC op 0x1c`` (no such opcode), ``word 0xffffffff`` (no encoding
    class), ``operand 0xd5`` (not an operand encoding), ``v_illegal``.
    ``raw`` should carry up to 12 bytes so a literal-bearing instruction is
    not mistaken for a truncated one.
    """
    last = None
    for size in (4, 8, 12):
        chunk = raw[:size]
        if len(chunk) < size:
            break
        try:
            insts = decode(chunk, require_endpgm=False)
        except Unsupported as exc:
            last = exc
            if "truncated" in str(exc):
                continue        # the instruction may be longer than this chunk
            break
        else:
            if insts and insts[0].offset + insts[0].size == size:
                return None
            break
    if last is None:
        return None
    if isinstance(last, Illegal):
        return last.shape
    if last.enc == "operand":
        return f"operand 0x{last.op:x}"
    return f"{last.enc} op 0x{last.op:x}"


def decode(code: bytes, require_endpgm: bool = True):
    """Decode ``code``; stop after the first ``s_endpgm``.

    ``require_endpgm=False`` returns the instructions decoded so far even when
    the stream ends without an ``s_endpgm``; the full-span gate uses that to
    report the exact unterminated tail of a declared span.
    """
    out = []
    pos = 0
    while pos < len(code):
        if pos + 4 > len(code):
            # A span must be a whole number of dwords; report the exact byte.
            raise Unsupported(pos, "truncated", 0, "(truncated instruction)")
        w0, = struct.unpack_from("<I", code, pos)
        enc = rdna2.classify(w0)
        op = rdna2._opnum(enc, w0)
        nxt = struct.unpack_from("<I", code, pos + 4)[0] if pos + 4 < len(code) else None

        if enc == "EXP":
            if pos + 8 > len(code):
                raise Unsupported(pos, enc, 0, "(export word truncated)")
            w1, = struct.unpack_from("<I", code, pos + 4)
            extra = {"en": w0 & 0xF, "target": (w0 >> 4) & 0x3F,
                     "compr": (w0 >> 10) & 1, "done": (w0 >> 11) & 1,
                     "vm": (w0 >> 12) & 1,
                     "vsrcs": [w1 & 0xFF, (w1 >> 8) & 0xFF,
                               (w1 >> 16) & 0xFF, (w1 >> 24) & 0xFF]}
            out.append(Inst(pos, 8, enc, 0, "exp", extra=extra))
            pos += 8
            continue

        if enc == "VINTRP":
            ins = _decode_vintrp(code, pos, w0)
            out.append(ins)
            pos += ins.size
            continue

        if enc in ("VOP1", "VOP2", "VOPC") and (w0 & 0x1FF) == 0x0F9:
            if enc == "VOP2" and op in VOP2_NO_SDWA:
                name = VOP2[op]
                if name.endswith("_e32"):
                    name = name[:-4]
                raise Illegal(pos, enc, op, "(no SDWA form of this opcode)",
                              shape=name + "_sdwa")
            ins = _decode_sdwa(code, pos, enc, w0)
            out.append(ins)
            pos += ins.size
            continue

        if enc in ("VOP1", "VOP2") and (w0 & 0x1FF) in (0x0FA, 0x0E9, 0x0EA):
            ins = decode_dpp(code, pos, enc, w0)
            out.append(ins)
            pos += ins.size
            continue

        table = SUPPORTED.get(enc)
        if enc != "FLAT" and (table is None or op not in table):
            if enc == "UNKNOWN":
                raise Illegal(pos, enc, op,
                              "(the word has no gfx1013 encoding class)",
                              shape=f"word 0x{w0:08x}")
            raise Illegal(pos, enc, op, "(not a gfx1013 opcode slot)")

        if enc == "SOPP":
            extra = {"simm16": w0 & 0xFFFF}
            if op == 0x10:
                extra["sendmsg_text"] = sendmsg_text(extra["simm16"])
            ins = Inst(pos, 4, enc, op, SOPP[op], extra=extra)

        elif enc == "SOP1":
            name = SOP1[op]
            sd = (w0 >> 16) & 0x7F
            lit = nxt if (w0 & 0xFF) == 255 else None
            pair = name in SOP1_PAIR
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=(("special" if sd in SPECIAL_REG else "sgpr"), sd,
                            2 if pair else 1),
                       srcs=[] if name in SOP1_ONE_SRC else [_scalar_src(w0 & 0xFF, pos, lit)],
                       extra={"pair": pair})

        elif enc == "SOPC":
            lit = nxt if (w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255 else None
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, SOPC[op],
                       srcs=[_scalar_src(w0 & 0xFF, pos, lit),
                             _scalar_src((w0 >> 8) & 0xFF, pos, lit)])

        elif enc == "SOPK":
            sd = (w0 >> 16) & 0x7F
            simm = w0 & 0xFFFF
            name = SOPK[op]
            if op == 0x15:      # s_setreg_imm32_b32
                if pos + 8 > len(code):
                    raise Unsupported(pos, enc, op, "(immediate truncated)")
                value, = struct.unpack_from("<I", code, pos + 4)
                hid, offset, size, hwt = hwreg_fields(simm)
                ins = Inst(pos, 8, enc, op, name, dst=("sgpr", sd, 1),
                           extra={"simm16": simm, "value": value,
                                  "hwreg_text": hwt})
            elif name in ("s_getreg_b32", "s_setreg_b32"):
                hid, offset, size, hwt = hwreg_fields(simm)
                ins = Inst(pos, 4, enc, op, name, dst=("sgpr", sd, 1),
                           extra={"simm16": simm, "hwreg_text": hwt})
            else:
                ins = Inst(pos, 4, enc, op, name,
                           dst=(("special" if sd in SPECIAL_REG else "sgpr"), sd, 1),
                           extra={"simm16": simm})

        elif enc == "SOP2":
            name = SOP2[op]
            sd = (w0 >> 16) & 0x7F
            lit = nxt if (w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255 else None
            pair = name in SOP2_PAIR
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=(("special" if sd in SPECIAL_REG else "sgpr"), sd,
                            2 if pair else 1),
                       srcs=[_scalar_src(w0 & 0xFF, pos, lit),
                             _scalar_src((w0 >> 8) & 0xFF, pos, lit)],
                       extra={"pair": pair})

        elif enc == "SMEM":
            name = SMEM[op]
            buffer = name.startswith("s_buffer_")
            noload = name in ("s_dcache_inv", "s_dcache_wb", "s_dcache_inv_vol",
                              "s_dcache_wb_vol")
            clock = name in ("s_memtime", "s_memrealtime", "s_memtime_b32",
                             "s_memrealtime_b32")
            cnt = 0
            for suffix, c in (("x16", 16), ("x8", 8), ("x4", 4), ("x2", 2)):
                if name.endswith(suffix):
                    cnt = c
                    break
            else:
                cnt = 1
            if name.startswith("s_atomic_"):
                cnt = 1
            if clock:
                cnt = 2
            if noload:
                cnt = 0
            soff = (nxt >> 25) & 0x7F
            imm_raw = nxt & 0x1FFFFF
            imm = imm_raw - 0x200000 if imm_raw & 0x100000 else imm_raw
            ins = Inst(pos, 8, enc, op, name,
                       dst=("sgpr", (w0 >> 6) & 0x7F, cnt) if cnt else (),
                       extra={"sbase": (w0 & 0x3F) * 2, "imm": imm,
                              "buffer": buffer,
                              "soffset": None if soff in (125, 128) else soff})

        elif enc == "VOP1":
            name = VOP1[op]
            if name == "v_nop":
                ins = Inst(pos, 4, enc, op, name)
            else:
                lit = nxt if (w0 & 0x1FF) == 255 else None
                dkind = "sgpr" if name == "v_readfirstlane_b32" else "vgpr"
                src64 = "_f64" in name
                ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                           dst=(dkind, (w0 >> 17) & 0xFF, 1),
                           srcs=[_vector_src(w0 & 0x1FF, pos, lit)],
                           extra={"src64": src64})

        elif enc == "VOP2":
            name = VOP2[op]
            if name == "v_illegal":
                # VOP2 opcode 0 is not a gfx1013 instruction.  LLVM prints
                # ``v_illegal`` (no operands) for the all-zero word only and
                # ``<unknown>`` for every other VOP2 op-0 word, because the
                # encoding has no operand fields to give it.
                if w0 == 0:
                    ins = Inst(pos, 4, enc, op, name)
                else:
                    raise Illegal(pos, enc, op,
                                  "(VOP2 opcode 0 is illegal unless the whole "
                                  "word is zero)", shape="v_illegal")
            elif op in VOP2_SPECIAL_IMM:
                if pos + 8 > len(code):
                    raise Unsupported(pos, enc, op, "(immediate truncated)")
                lit = struct.unpack_from("<I", code, pos + 4)[0]
                s0 = _vector_src(w0 & 0x1FF, pos, None)
                vsrc1 = Opnd("vgpr", (w0 >> 9) & 0xFF)
                imm = Opnd("literal", lit)
                order = [s0, imm, vsrc1] if op in (0x20, 0x2c) else [s0, vsrc1, imm]
                ins = Inst(pos, 8, enc, op, name, dst=("vgpr", (w0 >> 17) & 0xFF, 1),
                           srcs=order, extra={"immediate": lit})
            else:
                lit = nxt if (w0 & 0x1FF) == 255 else None
                nsrc = 2
                ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                           dst=("vgpr", (w0 >> 17) & 0xFF, 1),
                           srcs=[_vector_src(w0 & 0x1FF, pos, lit),
                                 Opnd("vgpr", (w0 >> 9) & 0xFF)])

        elif enc == "VOP3":
            if pos + 8 > len(code):
                raise Unsupported(pos, enc, op, "(instruction word truncated)")
            w1 = nxt
            codes = [w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF]
            name = VOP3[op]
            if "interp" in name:
                attr_code = codes[0]
                attr = attr_code & 0x3F
                chan = (attr_code >> 6) & 3
                high = (attr_code >> 8) & 1
                attr_text = VINTRP_TEXT.get(f"0:{attr}:{chan}",
                                            f"attr{attr}.{'xyzw'[chan]}")
                srcs = []
                if not name.endswith("_mov_f32_e64"):
                    vsrc = codes[1]
                    srcs.append(Opnd("vgpr", vsrc & 0xFF))
                    if name.endswith("_p1lv_f16") or name.endswith("_p2_f16") or \
                            name.endswith("_p2_f32_e64"):
                        srcs.append(Opnd("vgpr", codes[2] & 0xFF))
                ins = Inst(pos, 8, enc, op, name, dst=("vgpr", w0 & 0xFF, 1),
                           srcs=srcs, extra={"interp": True, "attr_text": attr_text,
                                             "high": high})
                out.append(ins)
                pos += 8
                continue
            nsrc = 1 if name in VOP3_ONE_SRC else (3 if name in VOP3_THREE_SRC else 2)
            if name in VOP3_CLASS:
                nsrc = 2
            if name in VOP3_CARRY_CI:
                nsrc = 3
            lit = None
            size = 8
            if 255 in codes[:nsrc]:
                if pos + 12 > len(code):
                    raise Unsupported(pos, enc, op, "(literal truncated)")
                lit = struct.unpack_from("<I", code, pos + 8)[0]
                size = 12
            abs_, opsel, clamp = (w0 >> 8) & 7, (w0 >> 11) & 0xF, (w0 >> 15) & 1
            if name in VOP3_CARRY:
                # [15:8] is the carry destination, not abs/opsel/clamp.
                abs_, opsel, clamp = 0, 0, 0
            omod, neg = (w1 >> 27) & 3, (w1 >> 29) & 7
            srcs = [_vector_src(c, pos, lit) for c in codes][:nsrc]
            src64 = ()
            if name in VOP3_SHIFT64:
                src64 = (False, True)
            elif name in VOP3_64 and not name.startswith("v_cmp"):
                src64 = tuple(True for _ in range(nsrc))
            elif name in VOP3_64:
                src64 = tuple(True for _ in range(nsrc))
            dkind, dcount = "vgpr", 2 if (name in VOP3_64 and not name.startswith("v_cmp")) else 1
            if name.startswith("v_cmp"):
                dkind, dcount = "sgpr", 1
            elif name.startswith("v_cmpx"):
                dkind, dcount = "exec", 1
            elif name in ("v_readlane_b32",):
                dkind = "sgpr"
            dst = ("special" if (w0 & 0xFF) in SPECIAL_REG else dkind, w0 & 0xFF, dcount)
            ins = Inst(pos, size, enc, op, name, dst=dst, srcs=srcs,
                       extra={"abs": abs_, "opsel": opsel, "clamp": clamp,
                              "omod": omod, "neg": neg,
                              "dst64": dcount == 2, "src64": src64,
                              "sdst": (w0 >> 8) & 0xFF})

        elif enc == "VOP3P":
            if pos + 8 > len(code):
                raise Unsupported(pos, enc, op, "(instruction word truncated)")
            w1 = nxt
            codes = [w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF]
            name = VOP3P[op]
            nsrc = 3 if name in VOP3P_THREE else 2
            lit = None
            size = 8
            if 255 in codes[:nsrc]:
                if pos + 12 > len(code):
                    raise Unsupported(pos, enc, op, "(literal truncated)")
                lit = struct.unpack_from("<I", code, pos + 8)[0]
                size = 12
            opsel = (w0 >> 11) & 7
            opsel_hi = ((w1 >> 27) & 1) | (((w1 >> 28) & 1) << 1) | (((w0 >> 14) & 1) << 2)
            neg = (w1 >> 29) & 7
            neg_hi = (w0 >> 8) & 7
            clamp = (w0 >> 15) & 1
            ins = Inst(pos, size, enc, op, name, dst=("vgpr", w0 & 0xFF, 1),
                       srcs=[_vector_src(c, pos, lit) for c in codes][:nsrc],
                       extra={"opsel": opsel, "opsel_hi": opsel_hi, "neg": neg,
                              "neg_hi": neg_hi, "clamp": clamp})

        elif enc == "VOPC":
            name = VOPC[op]
            lit = nxt if (w0 & 0x1FF) == 255 else None
            cmpx = name.startswith("v_cmpx_")
            pair = name.endswith("_u64_e32") or name.endswith("_i64_e32") or \
                   name.endswith("_f64_e32")
            if pair:
                srcs = [_vector_src(w0 & 0x1FF, pos, lit),
                        Opnd("vgpr", (w0 >> 9) & 0xFF)]
            else:
                srcs = [_vector_src(w0 & 0x1FF, pos, lit),
                        Opnd("vgpr", (w0 >> 9) & 0xFF)]
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=("exec" if cmpx else "vcc", 0, 1), srcs=srcs,
                       extra={"pair_src": pair})

        elif enc == "MIMG":
            nsa, dim = (w0 >> 1) & 3, (w0 >> 3) & 7
            size = 8 + 4 * nsa
            if pos + size > len(code):
                raise Unsupported(pos, enc, op, "(NSA address words truncated)")
            addrs = [nxt & 0xFF]
            for k in range(nsa):
                aw = struct.unpack_from("<I", code, pos + 8 + 4 * k)[0]
                addrs.extend([aw & 0xFF, (aw >> 8) & 0xFF, (aw >> 16) & 0xFF,
                              (aw >> 24) & 0xFF])
            name = MIMG[op]
            extra = {"dmask": (w0 >> 8) & 0xF, "unorm": (w0 >> 12) & 1,
                     "glc": (w0 >> 13) & 1, "r128": (w0 >> 15) & 1,
                     "tfe": (w0 >> 16) & 1, "lwe": (w0 >> 17) & 1,
                     "slc": (w0 >> 25) & 1, "dlc": (w0 >> 7) & 1,
                     "a16": (nxt >> 30) & 1, "d16": (nxt >> 31) & 1,
                     "addrs": addrs, "nsa": nsa, "dim": dim,
                     "vdata": (nxt >> 8) & 0xFF,
                     "srsrc": ((nxt >> 16) & 0x1F) * 4,
                     "ssamp": ((nxt >> 21) & 0x1F) * 4,
                     "has_samp": name.startswith("image_sample") or
                                 name.startswith("image_gather") or
                                 name in ("image_get_lod",),
                     "count": "dmask"}
            base = name
            if base.startswith("image_bvh"):
                extra["bvh"] = True
                extra["naddr"] = 12 if "bvh64" in base else 11
                extra["count"] = "bvh"
                ins = Inst(pos, size, enc, op, name, extra=extra)
                out.append(ins)
                pos += size
                continue
            ndim = {0: 1, 1: 2, 2: 3, 3: 3, 4: 2, 5: 3, 6: 2, 7: 3}.get(dim, 2)
            if base.startswith("image_load"):
                naddr = ndim + (1 if "mip" in base else 0)
            elif base.startswith("image_store"):
                naddr = ndim + (1 if "mip" in base else 0)
            elif base == "image_get_resinfo":
                naddr = 1
            elif base == "image_get_lod":
                naddr = ndim
            elif base.startswith("image_atomic"):
                naddr = ndim
            else:
                t = base.replace("image_sample", "").replace("image_gather4", "")
                toks = [x for x in t.split("_") if x]
                add = 0
                for tok in toks:
                    if tok in ("d", "cd"):
                        add += 4
                    if tok == "cd":
                        add += 1
                    if tok in ("l", "b", "c", "cl", "o"):
                        add += 1
                naddr = ndim + add
            if extra.get("a16"):
                naddr = (naddr + 1) // 2
            extra["naddr"] = naddr
            ins = Inst(pos, size, enc, op, name, extra=extra)

        elif enc == "MTBUF":
            if op not in MTBUF:
                raise Illegal(pos, enc, op, "(not a gfx1013 opcode slot)")
            fmt = (w0 >> 19) & 0x7F
            extra = {"offset": w0 & 0xFFF, "offen": (w0 >> 12) & 1,
                     "idxen": (w0 >> 13) & 1, "glc": (w0 >> 14) & 1,
                     "vaddr": nxt & 0xFF, "vdata": (nxt >> 8) & 0xFF,
                     "srsrc": ((nxt >> 16) & 0x1F) * 4,
                     "soffset": (nxt >> 24) & 0xFF,
                     "format": fmt,
                     "count": 1 if op in (0x00, 0x04) else
                              (2 if op in (0x01, 0x05) else (3 if op in (0x02, 0x06) else 4))}
            if extra["soffset"] in (125, 128):
                extra["soffset"] = None if extra["soffset"] == 128 else 125
            ins = Inst(pos, 8, enc, op, MTBUF[op], extra=extra)

        elif enc == "MUBUF":
            if op not in MUBUF:
                raise Illegal(pos, enc, op, "(not a gfx1013 opcode slot)")
            name = MUBUF[op]
            d16 = (w0 >> 25) & 1
            if d16 and "_format_" in name:
                name = name.replace("_format_", "_format_d16_")
            extra = {"offset": w0 & 0xFFF, "offen": (w0 >> 12) & 1,
                     "idxen": (w0 >> 13) & 1, "glc": (w0 >> 14) & 1,
                     "lds": (w0 >> 15) & 1, "vaddr": nxt & 0xFF,
                     "vdata": (nxt >> 8) & 0xFF,
                     "srsrc": ((nxt >> 16) & 0x1F) * 4,
                     "soffset": (nxt >> 24) & 0xFF}
            if extra["soffset"] in (125, 128):
                extra["soffset"] = None if extra["soffset"] == 128 else 125
            cnt = 1
            for suffix, c in (("x4", 4), ("x3", 3), ("x2", 2), ("xyzw", 4),
                              ("xyz", 3), ("xy", 2)):
                if name.endswith(suffix):
                    cnt = c
                    break
            if name.endswith("_x") or name.endswith("_d16"):
                cnt = 1
            if "_format_d16_" in name:
                cnt = (cnt + 1) // 2
            extra["count"] = cnt if name.startswith(("buffer_load", "buffer_store")) else None
            extra["atomic_x2"] = "atomic" in name and name.endswith("_x2")
            extra["atomic_cmpswap"] = "cmpswap" in name
            if "atomic" in name:
                extra["count"] = None
            ins = Inst(pos, 8, enc, op, name, extra=extra)

        elif enc == "DS":
            if op not in DS:
                raise Illegal(pos, enc, op, "(not a gfx1013 opcode slot)")
            name = DS[op]
            extra = {"offset": w0 & 0xFFFF, "offset0": w0 & 0xFF,
                     "offset1": (w0 >> 8) & 0xFF, "gds": (w0 >> 16) & 1,
                     "vaddr": nxt & 0xFF, "vdata0": (nxt >> 8) & 0xFF,
                     "vdata1": (nxt >> 16) & 0xFF, "vdst": (nxt >> 24) & 0xFF}
            if name == "ds_swizzle_b32":
                extra["swizzle"] = swizzle_control(extra["offset"])
            ins = Inst(pos, 8, enc, op, name, extra=extra)

        elif enc == "FLAT":
            op = (w0 >> 18) & 0x7F
            seg = "global" if (w0 & 0x8000) else ("scratch" if (w0 & 0x4000) else "flat")
            name = FLAT_NAMES.get(f"{seg}:0x{op:x}")
            if name is None:
                raise Illegal(pos, enc, op, "(not a gfx1013 opcode slot)")
            if pos + 8 > len(code):
                raise Unsupported(pos, enc, op, "(address word truncated)")
            extra = {"seg": seg, "offset": w0 & 0xFFF,
                     "glc": (w0 >> 16) & 1, "slc": (w0 >> 17) & 1,
                     "dlc": (w0 >> 12) & 1,
                     "vaddr": nxt & 0xFF, "vdata": (nxt >> 24) & 0xFF,
                     "saddr": (nxt >> 16) & 0x7F}
            is_load = "_load_" in name
            is_store = "_store_" in name
            is_atomic = "_atomic_" in name
            cnt = 1
            if name.endswith("x2"):
                cnt = 2
            elif name.endswith("x3"):
                cnt = 3
            elif name.endswith("x4"):
                cnt = 4
            extra.update({"load": is_load, "store": is_store,
                          "atomic": is_atomic, "count": cnt,
                          "pair": name.endswith("_x2")})
            ins = Inst(pos, 8, enc, op, name, extra=extra)

        out.append(ins)
        pos += ins.size
        if ins.name == "s_endpgm":
            break
    if require_endpgm and (not out or out[-1].name != "s_endpgm"):
        raise Unsupported(pos, "stream", 0, "(no s_endpgm)")
    return out
