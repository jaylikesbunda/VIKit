"""Minimal RDNA2 (gfx10.3, wave32) decoder + reference interpreter.

Self-authored from AMD's public RDNA2 ISA manual. Only the encodings and
opcodes listed in SUPPORTED are accepted; everything else raises
Unsupported with the byte offset, the encoding class and the opcode number.
Nothing is guessed.
"""

from __future__ import annotations

import math
import struct
from dataclasses import dataclass, field

try:                       # package import (tools/shader-translate on sys.path)
    import gfx10_formats as gfx10
except ImportError:        # pragma: no cover - direct script use
    from . import gfx10_formats as gfx10


class Unsupported(Exception):
    def __init__(self, offset, enc, op, why=""):
        self.offset, self.enc, self.op = offset, enc, op
        super().__init__(f"unsupported at +0x{offset:04x}: {enc} op 0x{op:x} {why}".rstrip())


# ---------------------------------------------------------------- operands
INLINE_FLOAT = {240: 0.5, 241: -0.5, 242: 1.0, 243: -1.0, 244: 2.0, 245: -2.0, 246: 4.0, 247: -4.0}
# gfx10 inline constant 248.  Confirmed against LLVM 17: it prints the value as
# `0.15915494` for src fields encoded 0xf8 (e.g. v_fma_f32 at 0xf901b44+0x60).
INLINE_CONST_BITS = {248: 0x3E22F983}
INLINE_CONST_TEXT = {0x3E22F983: "0.15915494"}
# HW encoding for special SGPRs (SIRegisterInfo.td, gfx10: VCC=106, EXEC=126, NULL=125).
SPECIAL_REG = {106: "vcc_lo", 107: "vcc_hi", 124: "m0", 125: "null",
               126: "exec_lo", 127: "exec_hi", 251: "vccz", 252: "execz", 253: "scc"}
PAIR_REG = {106: "vcc", 126: "exec", 125: "null"}


def f2u(x: float) -> int:
    try:
        return struct.unpack("<I", struct.pack("<f", x))[0]
    except OverflowError:
        # IEEE round-to-nearest overflows to signed infinity.
        return 0x7F800000 if x > 0 else 0xFF800000


@dataclass(frozen=True)
class Opnd:
    kind: str          # sgpr | vgpr | const | literal | null
    value: int = 0     # register index or raw 32-bit constant
    # SDWA source controls, present only on sub-dword operands:
    #   (sel, sext, abs, neg, modkind) with modkind in {int, float, none}
    sdwa: tuple = None

    def plain_text(self):
        if self.kind == "sgpr":
            return f"s{self.value}"
        if self.kind == "vgpr":
            return f"v{self.value}"
        if self.kind == "special":
            return SPECIAL_REG.get(self.value, f"<src{self.value}>")
        if self.kind == "null":
            return "null"
        if self.kind == "literal":
            return f"0x{self.value:x}"
        # inline constant: print like LLVM
        for code, fv in INLINE_FLOAT.items():
            if f2u(fv) == self.value:
                return repr(fv)
        if self.value in INLINE_CONST_TEXT:
            return INLINE_CONST_TEXT[self.value]
        v = self.value - (1 << 32) if self.value & 0x80000000 else self.value
        return str(v)

    def text(self):
        t = self.plain_text()
        if self.sdwa is None:
            return t
        _sel, sext, abs_, neg, modkind = self.sdwa
        if modkind == "int" and sext:
            return f"sext({t})"
        if modkind == "float":
            if abs_ and neg:
                return f"-|{t}|"
            if abs_:
                return f"|{t}|"
            if neg:
                return f"-{t}"
        return t


def scalar_src(code: int, offset: int, literal) -> Opnd:
    if code <= 105:
        return Opnd("sgpr", code)
    if code in SPECIAL_REG:
        return Opnd("special", code)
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
            raise Unsupported(offset, "operand", code, "(literal missing)")
        return Opnd("literal", literal)
    raise Unsupported(offset, "operand", code, "(special register not modelled)")


def vector_src(code9: int, offset: int, literal) -> Opnd:
    if code9 >= 256:
        return Opnd("vgpr", code9 - 256)
    return scalar_src(code9, offset, literal)


def pair_text(o: Opnd) -> str:
    """LLVM-style name of a 64-bit scalar operand (wave32 still prints pairs)."""
    if o.kind == "special":
        return PAIR_REG.get(o.value, o.text())
    if o.kind == "sgpr":
        return f"s[{o.value}:{o.value + 1}]"
    return o.text()


# ---------------------------------------------------------------- instructions
@dataclass
class Inst:
    offset: int
    size: int
    enc: str
    op: int
    name: str
    dst: tuple = ()          # (kind, first, count)
    srcs: list = field(default_factory=list)
    extra: dict = field(default_factory=dict)

    def text(self) -> str:
        n = self.name
        e = self.extra
        if e.get("placeholder"):
            return n
        if e.get("sdwa"):
            parts = []
            if self.enc == "VOPC":
                if self.dst[0] == "sgpr":
                    parts.append(f"s{self.dst[1]}")
                elif self.dst[0] == "vcc":
                    parts.append("vcc_lo")
            else:
                parts.append(f"v{self.dst[1]}")
            parts += [s.text() for s in self.srcs]
            tail = []
            if e.get("omod"):
                tail.append({1: "mul:2", 2: "mul:4", 3: "div:2"}[e["omod"]])
            if e.get("clamp"):
                tail.append("clamp")
            if self.enc != "VOPC":
                tail.append("dst_sel:" + SDWA_SEL[e["sdwa_dst"][0]])
                tail.append("dst_unused:" + SDWA_UNUSED[e["sdwa_dst"][1]])
            for i, s in enumerate(self.srcs):
                tail.append(f"src{i}_sel:" + SDWA_SEL[s.sdwa[0]])
            return f"{e['core']}_sdwa " + ", ".join(parts) + (" " + " ".join(tail) if tail else "")
        if e.get("dpp"):
            def dsrc(o, i):
                t = o.text()
                if e.get("abs", 0) & (1 << i):
                    t = f"|{t}|"
                if e.get("neg", 0) & (1 << i):
                    t = f"-{t}"
                return t
            if self.enc == "VOPC":
                head = n + " " + ", ".join(dsrc(o, i) for i, o in enumerate(self.srcs))
            elif self.dst[0] == "vcc":
                head = (n + " vcc_lo, "
                        + ", ".join(dsrc(o, i) for i, o in enumerate(self.srcs)))
            else:
                head = (n + f" v{self.dst[1]}, "
                        + ", ".join(dsrc(o, i) for i, o in enumerate(self.srcs)))
            if e.get("dpp8"):
                sel = [(e["dpp8_sel"] >> (3 * i)) & 7 for i in range(8)]
                return head + " dpp8:[" + ",".join(str(x) for x in sel) + "]"
            tail = dpp_ctrl_text(e["dpp_ctrl"])
            tail += f" row_mask:0x{e['row_mask']:x} bank_mask:0x{e['bank_mask']:x}"
            if e.get("bound_ctrl"):
                tail += " bound_ctrl:1"
            if e.get("fi"):
                tail += " fi:1"
            return head + " " + tail
        if self.enc == "VOP3P":
            def msrc(o, i):
                t = o.text()
                sel = (e.get("opsel", 0) >> i) & 1
                hi = (e.get("opsel_hi", 0) >> i) & 1
                nb = ((e.get("neg", 0) >> i) & 1) if (hi or sel == 0) else \
                     ((e.get("neg_hi", 0) >> i) & 1)
                return f"-{t}" if nb else t
            s = f"{n} v{self.dst[1]}, " + ", ".join(msrc(o, i) for i, o in enumerate(self.srcs))
            if e.get("opsel"):
                s += " op_sel:[" + ",".join(str((e["opsel"] >> i) & 1) for i in range(3)) + "]"
            if e.get("opsel_hi"):
                s += " op_sel_hi:[" + ",".join(str((e["opsel_hi"] >> i) & 1) for i in range(3)) + "]"
            if e.get("clamp"):
                s += " clamp"
            return s
        if n == "s_endpgm":
            return n
        if n == "s_inst_prefetch":
            return f"{n} 0x{e['simm16']:x}"
        if n == "s_nop":
            return f"{n} {e['simm16']}"
        if n == "s_waitcnt":
            s = e["simm16"]
            vm = (s & 0xF) | ((s >> 14) & 3) << 4
            exp = (s >> 4) & 7
            lgkm = (s >> 8) & 0x3F
            parts = []
            if vm != 63:
                parts.append(f"vmcnt({vm})")
            if exp != 7:
                parts.append(f"expcnt({exp})")
            if lgkm != 63:
                parts.append(f"lgkmcnt({lgkm})")
            return f"{n} " + " ".join(parts) if parts else f"{n} 0"
        if self.enc == "VINTRP":
            # OP 2 moves a parameter slot (p10/p20/p0) selected by VSRC; the
            # interpolating forms carry the barycentric register in VSRC.
            src = (str(e.get("param")) if n == "v_interp_mov_f32"
                   else self.srcs[0].text())
            attr = f"attr{e['attr']}.{'xyzw'[e['chan']]}"
            return f"{n} v{self.dst[1]}, {src}, {attr}"
        if self.enc == "VOP3" and e.get("interp"):
            high = " high" if e["high"] else ""
            attr = f"attr{e['attr']}.{'xyzw'[e['chan']]}"
            if n == "v_interp_p1ll_f16":
                return f"{n} v{self.dst[1]}, {self.srcs[0].text()}, {attr}{high}"
            return (f"{n} v{self.dst[1]}, {self.srcs[0].text()}, {attr}, "
                    f"{self.srcs[1].text()}{high}")
        if self.enc == "SMEM":
            k, first, cnt = self.dst
            d = f"s{first}" if cnt == 1 else f"s[{first}:{first + cnt - 1}]"
            off = e["imm"]
            if e.get("buffer"):
                base = f"s[{e['sbase']}:{e['sbase'] + 3}]"
                if e.get("soffset") is not None:
                    o = f"s{e['soffset']}"
                else:
                    o = f"0x{off:x}" if off else "null"
            else:
                base = f"s[{e['sbase']}:{e['sbase'] + 1}]"
                if e.get("soffset") is not None:
                    o = f"s{e['soffset']}"
                else:
                    o = f"0x{off:x}" if off else "null"
            return f"{n} {d}, {base}, {o}"
        if self.enc == "MIMG":
            nd = bin(e["dmask"]).count("1")
            if n == "image_gather4_lz":
                data = f"v[{e['vdata']}:{e['vdata'] + 3}]"
            else:
                data = f"v{e['vdata']}" if nd == 1 else f"v[{e['vdata']}:{e['vdata'] + nd - 1}]"
            if e["dim"] == 0:
                nwords = 1
            elif n in ("image_load_mip", "image_sample_l"):
                nwords = 3
            elif n == "image_gather4_lz" or e.get("a16"):
                nwords = 1 if e.get("a16") else 2
            else:
                nwords = 1 if e.get("a16") else 2
            if e["nsa"]:
                addr = "[" + ", ".join(f"v{a}" for a in e["addrs"]) + "]"
            elif e.get("a16") or nwords == 1:
                addr = f"v{e['addrs'][0]}"
            else:
                addr = f"v[{e['addrs'][0]}:{e['addrs'][0] + nwords - 1}]"
            samp = f", s[{e['ssamp']}:{e['ssamp'] + 3}]" if n.startswith("image_sample") or n == "image_gather4_lz" else ""
            return (f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 7}]" + samp + " "
                    f"dmask:0x{e['dmask']:x} dim:SQ_RSRC_IMG_{'1D' if e['dim'] == 0 else '2D'}"
                    + (" unorm" if e["unorm"] else "")
                    + (" a16" if e["a16"] else "") + (" d16" if e["d16"] else ""))
        if self.enc == "MTBUF":
            cnt = e["count"]
            data = f"v{e['vdata']}" if cnt == 1 else f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
            if e.get("idxen"):
                addr = f"v{e['vaddr']}"
            elif e["offen"]:
                addr = f"v{e['vaddr']}"
            else:
                addr = "off"
            soff = f"s{e['soffset']}" if e["soffset"] is not None else "0"
            mods = []
            if e["idxen"]:
                mods.append("idxen")
            if e["offen"]:
                mods.append("offen")
            if e["offset"]:
                mods.append(f"offset:{e['offset']}")
            tail = (" " + " ".join(mods)) if mods else ""
            return (f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 3}], "
                    f"{soff} format:[{gfx10.llvm_name(e['format'])}]{tail}")
        if self.enc == "MUBUF":
            cnt = e["count"]
            data = f"v{e['vdata']}" if cnt == 1 else f"v[{e['vdata']}:{e['vdata'] + cnt - 1}]"
            if e.get("idxen"):
                addr = f"v{e['vaddr']}"
            elif e["offen"]:
                addr = f"v{e['vaddr']}"
            else:
                addr = "off"
            soff = f"s{e['soffset']}" if e["soffset"] is not None else "0"
            mods = []
            if e["idxen"]:
                mods.append("idxen")
            if e["offen"]:
                mods.append("offen")
            if e["offset"]:
                mods.append(f"offset:{e['offset']}")
            if e.get("glc"):
                mods.append("glc")
            tail = (" " + " ".join(mods)) if mods else ""
            return (f"{n} {data}, {addr}, s[{e['srsrc']}:{e['srsrc'] + 3}], "
                    f"{soff}{tail}")
        if self.enc == "DS":
            if n == "ds_swizzle_b32":
                return (f"{n} v{e['vdst']}, v{e['vaddr']} "
                        f"{e['swizzle']['text']}")
            if n.startswith("ds_read"):
                if n in ("ds_read_b32", "ds_read_i8", "ds_read_u8", "ds_read_i16", "ds_read_u16"):
                    dst = f"v{e['vdst']}"
                elif n in ("ds_read_b64",):
                    dst = f"v[{e['vdst']}:{e['vdst'] + 1}]"
                elif n in ("ds_read_b96",):
                    dst = f"v[{e['vdst']}:{e['vdst'] + 2}]"
                elif n in ("ds_read_b128",):
                    dst = f"v[{e['vdst']}:{e['vdst'] + 3}]"
                else:
                    dst = f"v[{e['vdst']}:{e['vdst'] + 1}]"
                if "2" in n:
                    suffix = "".join(f" {k}:{e[k]}" for k in ("offset0", "offset1") if e[k])
                    return f"{n} {dst}, v{e['vaddr']}{suffix}"
                return f"{n} {dst}, v{e['vaddr']}" + (f" offset:{e['offset']}" if e["offset"] else "")
            if "rtn" in n:
                return (f"{n} v{e['vdst']}, v{e['vaddr']}, v{e['vdata0']}"
                        + (f" offset:{e['offset']}" if e["offset"] else ""))
            if n in ("ds_write2_b32", "ds_write2st64_b32"):
                suffix = "".join(f" {k}:{e[k]}" for k in ("offset0", "offset1") if e[k])
                return f"{n} v{e['vaddr']}, v{e['vdata0']}, v{e['vdata1']}{suffix}"
            if n == "ds_add_u32":
                return f"{n} v{e['vaddr']}, v{e['vdata0']}" + (
                    f" offset:{e['offset']}" if e["offset"] else "")
            if n in ("ds_write_b32", "ds_write_b8", "ds_write_b16"):
                data = f"v{e['vdata0']}"
            elif n in ("ds_write_b64",):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 1}]"
            elif n in ("ds_write_b96",):
                data = f"v[{e['vdata0']}:{e['vdata0'] + 2}]"
            else:
                data = f"v[{e['vdata0']}:{e['vdata0'] + 3}]"
            if "2" in n:
                extra = f" offset0:{e['offset0']} offset1:{e['offset1']}"
            elif e["offset"]:
                extra = f" offset:{e['offset']}"
            else:
                extra = ""
            return f"{n} v{e['vaddr']}, {data}{extra}"
        if self.enc == "EXP":
            names = {8: "mrtz", 9: "null", 12: "pos0", 13: "pos1", 14: "pos2", 15: "pos3",
                     20: "prim"}
            tgt = (f"mrt{e['target']}" if e["target"] < 8 else
                   f"param{e['target'] - 32}" if 32 <= e["target"] < 64 else
                   names.get(e["target"], f"target{e['target']}"))
            srcs = ", ".join(f"v{x}" for x in e["vsrcs"][:bin(e["en"]).count("1")])
            tail = " done" if e["done"] else ""
            if e["compr"]:
                tail += " compr"
            if e["vm"]:
                tail += " vm"
            return f"exp {tgt} {srcs}{tail}"
        if self.enc == "SOPK" and n == "s_setreg_imm32_b32":
            hw = e["hwreg_text"]
            return f"{n} {hw}, 0x{e['value']:x}" if e["value"] else f"{n} {hw}, 0"
        if self.enc == "SOPK":
            d = Opnd(*self.dst[:2]).text()
            return f"{n} {d}, 0x{e['simm16']:x}"
        if self.enc == "VOP2" and n == "v_cndmask_b32_e32":
            d = Opnd("vgpr", self.dst[1]).text()
            return f"{n} {d}, " + ", ".join(s.text() for s in self.srcs) + ", vcc_lo"
        if self.enc == "SOPP" and (n == "s_branch" or n.startswith("s_cbranch")):
            return f"{n} {e['simm16']}"
        if self.enc == "VOPC":
            srcs = ", ".join(s.text() for s in self.srcs)
            return f"{n} {srcs}" if n.startswith("v_cmpx_") else f"{n} vcc_lo, {srcs}"
        def msrc(o, i):
            t = o.text()
            if e.get("abs", 0) & (1 << i):
                t = f"|{t}|"
            if e.get("neg", 0) & (1 << i):
                t = f"-{t}"
            return t

        def msuffix():
            s = {1: " mul:2", 2: " mul:4", 3: " div:2"}.get(e.get("omod", 0), "")
            return s + (" clamp" if e.get("clamp") else "")

        if self.enc == "VOP3" and n.startswith("v_cmp"):
            srcs = ", ".join(msrc(s, i) for i, s in enumerate(self.srcs[:2]))
            if n.startswith("v_cmpx_"):
                return f"{n} {srcs}"
            d = "vcc_lo" if self.dst[0] == "vcc" else f"s{self.dst[1]}"
            return f"{n} {d}, {srcs}"
        if self.enc == "VOP3" and n in ("v_cvt_f32_u32_e64", "v_log_f32_e64"):
            return f"{n} v{self.dst[1]}, {msrc(self.srcs[0], 0)}{msuffix()}"
        if self.enc == "VOP3" and n in ("v_mul_lo_u32", "v_add_f32_e64"):
            return (f"{n} v{self.dst[1]}, " + ", ".join(msrc(s, i) for i, s in enumerate(self.srcs[:2]))
                    + msuffix())
        if self.enc == "VOP3" and n == "v_permlanex16_b32":
            # permlane carries two operand-select bits (one per packed source);
            # LLVM omits op_sel entirely when both bits are clear.
            sel = ("" if not e["opsel"] else
                   f" op_sel:[{e['opsel'] & 1},{(e['opsel'] >> 1) & 1}]")
            return (f"{n} v{self.dst[1]}, "
                    + ", ".join(msrc(s, i) for i, s in enumerate(self.srcs)) + sel)
        if self.enc == "VOP3":
            return (f"{n} v{self.dst[1]}, " + ", ".join(msrc(s, i) for i, s in enumerate(self.srcs))
                    + msuffix())
        if self.enc == "SOPC":
            if n in SOPC_PAIR:
                return f"{n} " + ", ".join(pair_text(s) for s in self.srcs)
            return f"{n} " + ", ".join(s.text() for s in self.srcs)
        if self.enc == "SOP1" and e.get("src64"):
            return (f"{n} {Opnd(self.dst[0], self.dst[1]).text()}, "
                    f"{pair_text(self.srcs[0])}")
        if self.enc == "SOP2" and n == "s_bfm_b64":
            # pair destination, two dword sources (offset, width)
            return (f"{n} {pair_text(Opnd(self.dst[0], self.dst[1]))}, "
                    + ", ".join(s.text() for s in self.srcs))
        if self.enc in ("SOP1", "SOP2") and e.get("pair"):
            d = pair_text(Opnd(self.dst[0], self.dst[1]))
            return f"{n} {d}, " + ", ".join(pair_text(s) for s in self.srcs)
        if not self.dst:
            return n + ("" if not self.srcs else " " + ", ".join(s.text() for s in self.srcs))
        k, first, _ = self.dst
        d = Opnd(k, first).text()
        return f"{n} {d}, " + ", ".join(s.text() for s in self.srcs)


SOPP = {0x00: "s_nop", 0x01: "s_endpgm", 0x02: "s_branch", 0x0C: "s_waitcnt",
        0x04: "s_cbranch_scc0", 0x05: "s_cbranch_scc1",
        0x06: "s_cbranch_vccz", 0x07: "s_cbranch_vccnz",
        0x08: "s_cbranch_execz", 0x09: "s_cbranch_execnz",
        0x0A: "s_barrier",
        0x20: "s_inst_prefetch"}
SOP1 = {0x03: "s_mov_b32", 0x04: "s_mov_b64", 0x07: "s_not_b32", 0x0B: "s_brev_b32", 0x0B: "s_brev_b32",
        0x09: "s_wqm_b32", 0x0A: "s_wqm_b64",
        0x0D: "s_bcnt0_i32_b32", 0x0F: "s_bcnt1_i32_b32",
        0x11: "s_ff0_i32_b32", 0x13: "s_ff1_i32_b32",
        0x15: "s_flbit_i32_b32", 0x17: "s_flbit_i32", 0x34: "s_abs_i32",
        0x21: "s_swappc_b64", 0x1F: "s_getpc_b64",
        0x24: "s_and_saveexec_b64", 0x25: "s_or_saveexec_b64", 0x26: "s_xor_saveexec_b64",
        0x3C: "s_and_saveexec_b32", 0x3D: "s_or_saveexec_b32",
        0x3E: "s_xor_saveexec_b32", 0x3F: "s_andn2_saveexec_b32",
        # gfx10 "wrexec" and bit-set scalar forms (opcode names from LLVM 17's
        # gfx1013 MC disassembler; see opcode-table-gfx1013.json).
        0x1B: "s_bitset0_b32", 0x47: "s_andn2_wrexec_b32",
        # 64-bit-source scalar forms used by the shipped VS/CS streams.  The
        # _i32_b64 family returns one dword from a two-dword source.
        0x10: "s_bcnt1_i32_b64", 0x14: "s_ff1_i32_b64",
        0x1D: "s_bitset1_b32", 0x3A: "s_andn2_wrexec_b64", 0x08: "s_not_b64"}
# SOP1 ops whose single source operand is a 64-bit scalar pair (the result is
# still one dword for the _i32_b64 forms).
SOP1_SRC64 = {"s_bcnt1_i32_b64", "s_ff1_i32_b64"}
SOP1_PAIR = {"s_mov_b64", "s_and_saveexec_b64", "s_or_saveexec_b64", "s_xor_saveexec_b64",
             "s_wqm_b64", "s_swappc_b64", "s_getpc_b64", "s_andn2_wrexec_b64",
             "s_not_b64"}
SOP2 = {0x00: "s_add_u32", 0x01: "s_sub_u32", 0x02: "s_add_i32", 0x03: "s_sub_i32",
        0x04: "s_addc_u32", 0x05: "s_subb_u32",
        0x06: "s_min_i32", 0x07: "s_min_u32", 0x08: "s_max_i32", 0x09: "s_max_u32",
        0x0A: "s_cselect_b32", 0x0B: "s_cselect_b64",
        0x0E: "s_and_b32", 0x0F: "s_and_b64", 0x10: "s_or_b32", 0x11: "s_or_b64",
        0x12: "s_xor_b32", 0x13: "s_xor_b64", 0x14: "s_andn2_b32", 0x15: "s_andn2_b64",
        0x16: "s_orn2_b32", 0x17: "s_orn2_b64",
        0x18: "s_nand_b32", 0x19: "s_nand_b64", 0x1A: "s_nor_b32", 0x1B: "s_nor_b64",
        0x1C: "s_xnor_b32", 0x1D: "s_xnor_b64",
        0x1E: "s_lshl_b32", 0x1F: "s_lshl_b64", 0x20: "s_lshr_b32", 0x21: "s_lshr_b64",
        0x22: "s_ashr_i32", 0x23: "s_ashr_i64",
        0x26: "s_mul_i32", 0x27: "s_bfe_u32", 0x28: "s_bfe_i32",
        0x2C: "s_absdiff_i32", 0x35: "s_mul_hi_u32", 0x36: "s_mul_hi_i32",
        0x25: "s_bfm_b64"}
SOP2_PAIR = {"s_and_b64", "s_or_b64", "s_xor_b64", "s_cselect_b64",
             "s_andn2_b64", "s_orn2_b64", "s_nand_b64", "s_nor_b64", "s_xnor_b64",
             "s_lshl_b64", "s_lshr_b64", "s_ashr_i64", "s_bfm_b64"}
SOPK = {0x00: "s_movk_i32", 0x0F: "s_addk_i32", 0x10: "s_mulk_i32",
        0x15: "s_setreg_imm32_b32", 0x17: "s_waitcnt_vscnt"}
# The compare-immediate forms (s_cmpk_*, SOPK 0x03..0x0E) have no destination
# and only write SCC.  They are left undecoded: the shared descriptor-provenance
# walk in blocker_census.py assumes every decoded SOPK instruction has a
# destination (`ins.dst[2]`), so decoding them there would degrade that walk.
# They stay visible in the census as `decode SOPK 0x3` / `0x4`.
SOPC = {0x00: "s_cmp_eq_i32", 0x01: "s_cmp_lg_i32", 0x02: "s_cmp_gt_i32",
        0x03: "s_cmp_ge_i32", 0x04: "s_cmp_lt_i32", 0x05: "s_cmp_le_i32",
        0x06: "s_cmp_eq_u32", 0x07: "s_cmp_lg_u32", 0x08: "s_cmp_gt_u32",
        0x09: "s_cmp_ge_u32", 0x0A: "s_cmp_lt_u32", 0x0B: "s_cmp_le_u32",
        # 64-bit scalar compares: both sources are register pairs.
        0x12: "s_cmp_eq_u64", 0x13: "s_cmp_lg_u64"}
SOPC_PAIR = {"s_cmp_eq_u64", "s_cmp_lg_u64"}
SMEM = {0x00: ("s_load_dword", 1), 0x01: ("s_load_dwordx2", 2), 0x02: ("s_load_dwordx4", 4),
        0x03: ("s_load_dwordx8", 8), 0x08: ("s_buffer_load_dword", 1),
        0x09: ("s_buffer_load_dwordx2", 2), 0x0A: ("s_buffer_load_dwordx4", 4),
        0x0B: ("s_buffer_load_dwordx8", 8), 0x0C: ("s_buffer_load_dwordx16", 16)}
APPROX_TRIG_VOP1 = {0x35: "v_sin_f32_e32", 0x36: "v_cos_f32_e32"}

VOP1 = {0x00: "v_nop", 0x01: "v_mov_b32_e32", 0x02: "v_readfirstlane_b32",
        0x05: "v_cvt_f32_i32_e32", 0x06: "v_cvt_f32_u32_e32",
        0x07: "v_cvt_u32_f32_e32", 0x08: "v_cvt_i32_f32_e32",
        0x0A: "v_cvt_f16_f32_e32", 0x0B: "v_cvt_f32_f16_e32",
        0x11: "v_cvt_f32_ubyte0_e32", 0x12: "v_cvt_f32_ubyte1_e32",
        0x13: "v_cvt_f32_ubyte2_e32", 0x14: "v_cvt_f32_ubyte3_e32",
        0x20: "v_fract_f32_e32", 0x21: "v_trunc_f32_e32", 0x22: "v_ceil_f32_e32",
        0x23: "v_rndne_f32_e32", 0x24: "v_floor_f32_e32",
        0x25: "v_exp_f32_e32", 0x27: "v_log_f32_e32",
        0x2A: "v_rcp_f32_e32", 0x2B: "v_rcp_iflag_f32_e32",
        0x2E: "v_rsq_f32_e32", 0x33: "v_sqrt_f32_e32",
        0x37: "v_not_b32_e32", 0x38: "v_bfrev_b32_e32",
        0x39: "v_ffbh_u32_e32", 0x3A: "v_ffbl_b32_e32", 0x3B: "v_ffbh_i32_e32",
        0x54: "v_rcp_f16_e32", 0x55: "v_sqrt_f16_e32",
        0x58: "v_exp_f16_e32"}
VOP2 = {0x01: "v_cndmask_b32_e32",
        0x03: "v_add_f32_e32", 0x04: "v_sub_f32_e32", 0x05: "v_subrev_f32_e32",
        0x06: "v_mac_legacy_f32_e32",
        0x07: "v_mul_legacy_f32_e32", 0x08: "v_mul_f32_e32",
        0x09: "v_mul_i32_i24_e32", 0x0A: "v_mul_hi_i32_i24_e32",
        0x0B: "v_mul_u32_u24_e32", 0x0C: "v_mul_hi_u32_u24_e32",
        0x0F: "v_min_f32_e32", 0x10: "v_max_f32_e32",
        0x11: "v_min_i32_e32", 0x12: "v_max_i32_e32",
        0x13: "v_min_u32_e32", 0x14: "v_max_u32_e32",
        0x16: "v_lshrrev_b32_e32", 0x18: "v_ashrrev_i32_e32", 0x1A: "v_lshlrev_b32_e32",
        0x1B: "v_and_b32_e32", 0x1C: "v_or_b32_e32", 0x1D: "v_xor_b32_e32",
        0x1E: "v_xnor_b32_e32",
        0x1F: "v_mac_f32_e32", 0x20: "v_madmk_f32_e32", 0x21: "v_madak_f32_e32",
        0x2D: "v_fmaak_f32",
        0x25: "v_add_nc_u32_e32", 0x26: "v_sub_nc_u32_e32",
        0x27: "v_subrev_nc_u32_e32", 0x2B: "v_fmac_f32_e32",
        0x2F: "v_cvt_pkrtz_f16_f32_e32",
        0x32: "v_add_f16_e32", 0x33: "v_sub_f16_e32", 0x35: "v_mul_f16_e32",
        0x39: "v_max_f16_e32", 0x3A: "v_min_f16_e32"}
VOP3 = {0x01: "v_cmp_lt_f32_e64", 0x02: "v_cmp_eq_f32_e64", 0x03: "v_cmp_le_f32_e64",
        0x04: "v_cmp_gt_f32_e64", 0x05: "v_cmp_lg_f32_e64", 0x06: "v_cmp_ge_f32_e64",
        0x83: "v_cmp_le_i32_e64", 0x84: "v_cmp_gt_i32_e64",
        0x0D: "v_cmp_neq_f32_e64",
        0x11: "v_cmpx_lt_f32_e64",
        0x81: "v_cmp_lt_i32_e64",
        0x88: "v_cmp_class_f32_e64",
        0xC0: "v_cmp_f_u32_e64", 0xC1: "v_cmp_lt_u32_e64", 0xC2: "v_cmp_eq_u32_e64",
        0xC3: "v_cmp_le_u32_e64", 0xC4: "v_cmp_gt_u32_e64", 0xC5: "v_cmp_ne_u32_e64",
        0xC6: "v_cmp_ge_u32_e64", 0xC7: "v_cmp_t_u32_e64",
        0x101: "v_cndmask_b32_e64", 0x103: "v_add_f32_e64", 0x104: "v_sub_f32_e64",
        0x105: "v_subrev_f32_e64", 0x107: "v_mul_legacy_f32_e64", 0x108: "v_mul_f32_e64",
        0x127: "v_subrev_nc_u32_e64", 0x12B: "v_fmac_f32_e64", 0x140: "v_mad_legacy_f32", 0x141: "v_mad_f32",
        0x142: "v_mad_i32_i24", 0x143: "v_mad_u32_u24",
        0x148: "v_bfe_u32", 0x149: "v_bfe_i32", 0x14A: "v_bfi_b32",
        0x14E: "v_alignbit_b32",
        0x144: "v_cubeid_f32", 0x145: "v_cubesc_f32",
        0x146: "v_cubetc_f32", 0x147: "v_cubema_f32",
        0x378: "v_permlanex16_b32",
        0x14B: "v_fma_f32", 0x186: "v_cvt_f32_u32_e64", 0x1A7: "v_log_f32_e64",
        0x1AA: "v_rcp_f32_e64", 0x1B3: "v_sqrt_f32_e64",
        0x169: "v_mul_lo_u32", 0x16A: "v_mul_hi_u32", 0x16B: "v_mul_lo_i32",
        0x16C: "v_mul_hi_i32",
        0x34B: "v_fma_f16", 0x34C: "v_fma_f32_legacy",
        0x151: "v_min3_f32", 0x152: "v_min3_i32", 0x153: "v_min3_u32",
        0x154: "v_max3_f32", 0x155: "v_max3_i32", 0x156: "v_max3_u32",
        0x157: "v_med3_f32", 0x158: "v_med3_i32", 0x159: "v_med3_u32",
        0x103: "v_add_f32_e64",
        0x10F: "v_min_f32_e64", 0x110: "v_max_f32_e64",
        0x111: "v_min_i32_e64", 0x112: "v_max_i32_e64",
        0x113: "v_min_u32_e64", 0x114: "v_max_u32_e64",
        0x116: "v_lshrrev_b32_e64", 0x118: "v_ashrrev_i32_e64", 0x11A: "v_lshlrev_b32_e64",
        0x365: "v_mbcnt_lo_u32_b32", 0x366: "v_mbcnt_hi_u32_b32",
        0x344: "v_perm_b32", 0x345: "v_xad_u32", 0x346: "v_lshl_add_u32",
        0x347: "v_add_lshl_u32", 0x360: "v_readlane_b32", 0x361: "v_writelane_b32",
        0x36D: "v_add3_u32", 0x36F: "v_lshl_or_b32", 0x371: "v_and_or_b32",
        0x372: "v_or3_b32", 0x376: "v_sub_nc_i32", 0x37F: "v_add_nc_i32",
        # gfx10 VOP3 families the shipped PS/VS streams use.  Opcode names come
        # from the LLVM 17 gfx1013 MC table (opcode-table-gfx1013.json).
        0x09: "v_cmp_nge_f32_e64", 0x0B: "v_cmp_ngt_f32_e64",
        0x0C: "v_cmp_nle_f32_e64", 0x0E: "v_cmp_nlt_f32_e64",
        0x13: "v_cmpx_le_f32_e64", 0x14: "v_cmpx_gt_f32_e64",
        0x16: "v_cmpx_ge_f32_e64",
        0x11F: "v_mac_f32_e64", 0x185: "v_cvt_f32_i32_e64",
        0x1A1: "v_trunc_f32_e64", 0x1A5: "v_exp_f32_e64",
        0x1AB: "v_rcp_iflag_f32_e64", 0x1AE: "v_rsq_f32_e64",
        0x10B: "v_mul_u32_u24_e64", 0x18B: "v_cvt_f32_f16_e64",
        0x1A0: "v_fract_f32_e64",
        # VOP3 16-bit interpolation.  The first source field is not a register:
        # it carries ATTR[5:0], CHAN[7:6] and the "high" selector at bit 8.
        0x342: "v_interp_p1ll_f16", 0x343: "v_interp_p1lv_f16",
        0x35A: "v_interp_p2_f16",
        0x364: "v_bcnt_u32_b32",
        # Decoded so the census sees them; the interpreter/HLSL path refuses
        # them by name (see VOP3_NO_RULE).
        0x15E: "v_cvt_pk_u8_f32", 0x311: "v_pack_b32_f16"}
# VOP3 interpolation: the src0 field encodes ATTR/CHAN/HIGH instead of a
# register, so these are decoded by a dedicated branch and never reach the
# generic three-source operand decoding.
VOP3_INTERP = {"v_interp_p1ll_f16", "v_interp_p1lv_f16", "v_interp_p2_f16"}
# VOP3 families that decode (so the census and the LLVM cross-check see them)
# but have no established exact rule in the shared interpreter/HLSL path.  The
# reason travels with the refusal so it names the instruction, not the encoding.
VOP3_NO_RULE = {
    "v_cvt_pk_u8_f32": "pack of one 8-bit channel from two f32 values; the "
                       "channel selector and rounding are not modelled",
    "v_pack_b32_f16": "pack two halves into one dword; no bit-exact rule",
}
VOP3_ONE_SRC = {"v_cvt_f32_u32_e64", "v_cvt_f32_i32_e64", "v_cvt_u32_f32_e64",
                "v_cvt_i32_f32_e64", "v_cvt_f16_f32_e64", "v_cvt_f32_f16_e64",
                "v_cvt_f32_ubyte0_e64", "v_cvt_f32_ubyte1_e64",
                "v_cvt_f32_ubyte2_e64", "v_cvt_f32_ubyte3_e64",
                "v_rcp_f32_e64", "v_rcp_iflag_f32_e64", "v_rsq_f32_e64",
                "v_sqrt_f32_e64", "v_fract_f32_e64", "v_trunc_f32_e64",
                "v_ceil_f32_e64", "v_rndne_f32_e64", "v_floor_f32_e64",
                "v_exp_f32_e64", "v_log_f32_e64", "v_not_b32_e64",
                "v_bfrev_b32_e64", "v_ffbh_u32_e64", "v_ffbl_b32_e64",
                "v_ffbh_i32_e64", "v_mov_b32_e64", "v_cvt_pkrtz_f16_f32_e64"}
# VOP3 forms with three real sources (everything else in VOP3 is a 1- or
# 2-source op with an unused third encoding slot).
VOP3_THREE_SRC = {"v_bfe_u32", "v_bfe_i32", "v_bfi_b32", "v_fma_f32", "v_fma_f16",
                  "v_fma_f32_legacy", "v_mad_legacy_f32", "v_mad_f32",
                  "v_mad_i32_i24", "v_mad_u32_u24", "v_mad_u32_u16", "v_mad_i32_i16",
                  "v_min3_f32", "v_min3_i32", "v_min3_u32", "v_max3_f32",
                  "v_max3_i32", "v_max3_u32", "v_med3_f32", "v_med3_i32",
                  "v_med3_u32", "v_add3_u32", "v_lshl_or_b32", "v_and_or_b32",
                  "v_or3_b32", "v_xad_u32", "v_perm_b32", "v_lshl_add_u32",
                  "v_add_lshl_u32", "v_cndmask_b32_e64", "v_cubeid_f32",
                  "v_cubesc_f32", "v_cubetc_f32", "v_cubema_f32", "v_lerp_u8",
                  "v_alignbit_b32", "v_alignbyte_b32", "v_permlanex16_b32",
                  "v_cvt_pk_u8_f32"}
VOPC = {
        0x0: "v_cmp_f_f32_e32",
        0x1: "v_cmp_lt_f32_e32",
        0x2: "v_cmp_eq_f32_e32",
        0x3: "v_cmp_le_f32_e32",
        0x4: "v_cmp_gt_f32_e32",
        0x5: "v_cmp_lg_f32_e32",
        0x6: "v_cmp_ge_f32_e32",
        0x7: "v_cmp_o_f32_e32",
        0x8: "v_cmp_u_f32_e32",
        0x9: "v_cmp_nge_f32_e32",
        0xA: "v_cmp_nlg_f32_e32",
        0xB: "v_cmp_ngt_f32_e32",
        0xC: "v_cmp_nle_f32_e32",
        0xD: "v_cmp_neq_f32_e32",
        0xE: "v_cmp_nlt_f32_e32",
        0xF: "v_cmp_tru_f32_e32",
        0x10: "v_cmpx_f_f32_e32",
        0x11: "v_cmpx_lt_f32_e32",
        0x12: "v_cmpx_eq_f32_e32",
        0x13: "v_cmpx_le_f32_e32",
        0x14: "v_cmpx_gt_f32_e32",
        0x15: "v_cmpx_lg_f32_e32",
        0x16: "v_cmpx_ge_f32_e32",
        0x17: "v_cmpx_o_f32_e32",
        0x18: "v_cmpx_u_f32_e32",
        0x19: "v_cmpx_nge_f32_e32",
        0x1A: "v_cmpx_nlg_f32_e32",
        0x1B: "v_cmpx_ngt_f32_e32",
        0x1C: "v_cmpx_nle_f32_e32",
        0x1D: "v_cmpx_neq_f32_e32",
        0x1E: "v_cmpx_nlt_f32_e32",
        0x1F: "v_cmpx_tru_f32_e32",
        0x80: "v_cmp_f_i32_e32",
        0x81: "v_cmp_lt_i32_e32",
        0x82: "v_cmp_eq_i32_e32",
        0x83: "v_cmp_le_i32_e32",
        0x84: "v_cmp_gt_i32_e32",
        0x85: "v_cmp_ne_i32_e32",
        0x86: "v_cmp_ge_i32_e32",
        0x87: "v_cmp_t_i32_e32",
        0x89: "v_cmp_lt_i16_e32",
        0x8A: "v_cmp_eq_i16_e32",
        0x8B: "v_cmp_le_i16_e32",
        0x8C: "v_cmp_gt_i16_e32",
        0x8D: "v_cmp_ne_i16_e32",
        0x8E: "v_cmp_ge_i16_e32",
        0x90: "v_cmpx_f_i32_e32",
        0x91: "v_cmpx_lt_i32_e32",
        0x92: "v_cmpx_eq_i32_e32",
        0x93: "v_cmpx_le_i32_e32",
        0x94: "v_cmpx_gt_i32_e32",
        0x95: "v_cmpx_ne_i32_e32",
        0x96: "v_cmpx_ge_i32_e32",
        0x97: "v_cmpx_t_i32_e32",
        0x99: "v_cmpx_lt_i16_e32",
        0x9A: "v_cmpx_eq_i16_e32",
        0x9B: "v_cmpx_le_i16_e32",
        0x9C: "v_cmpx_gt_i16_e32",
        0x9D: "v_cmpx_ne_i16_e32",
        0x9E: "v_cmpx_ge_i16_e32",
        0xA9: "v_cmp_lt_u16_e32",
        0xAA: "v_cmp_eq_u16_e32",
        0xAB: "v_cmp_le_u16_e32",
        0xAC: "v_cmp_gt_u16_e32",
        0xAD: "v_cmp_ne_u16_e32",
        0xAE: "v_cmp_ge_u16_e32",
        0xB9: "v_cmpx_lt_u16_e32",
        0xBA: "v_cmpx_eq_u16_e32",
        0xBB: "v_cmpx_le_u16_e32",
        0xBC: "v_cmpx_gt_u16_e32",
        0xBD: "v_cmpx_ne_u16_e32",
        0xBE: "v_cmpx_ge_u16_e32",
        0xC0: "v_cmp_f_u32_e32",
        0xC1: "v_cmp_lt_u32_e32",
        0xC2: "v_cmp_eq_u32_e32",
        0xC3: "v_cmp_le_u32_e32",
        0xC4: "v_cmp_gt_u32_e32",
        0xC5: "v_cmp_ne_u32_e32",
        0xC6: "v_cmp_ge_u32_e32",
        0xC7: "v_cmp_t_u32_e32",
        0xD0: "v_cmpx_f_u32_e32",
        0xD1: "v_cmpx_lt_u32_e32",
        0xD2: "v_cmpx_eq_u32_e32",
        0xD3: "v_cmpx_le_u32_e32",
        0xD4: "v_cmpx_gt_u32_e32",
        0xD5: "v_cmpx_ne_u32_e32",
        0xD6: "v_cmpx_ge_u32_e32",
        0xD7: "v_cmpx_t_u32_e32"
}
MIMG = {0x00: "image_load", 0x01: "image_load_mip", 0x08: "image_store",
        0x20: "image_sample", 0x24: "image_sample_l", 0x27: "image_sample_lz",
        0x28: "image_sample_c", 0x2f: "image_sample_c_lz",
        0x47: "image_gather4_lz"}
MIMG_COMPARE = {"image_sample_c", "image_sample_c_lz"}
# VOP3P gfx10 "mixed precision" FMA.  v_fma_mix_f32 has an exact f32 rule; the
# two half-precision mix forms decode (so the census and the LLVM cross-check
# see them) but are refused by name: HLSL f16 arithmetic rounds differently and
# no proof exists for it.
VOP3P = {0x20: "v_fma_mix_f32", 0x21: "v_fma_mixlo_f16", 0x22: "v_fma_mixhi_f16"}
VOP3P_HALF_MIX = {"v_fma_mixlo_f16", "v_fma_mixhi_f16"}
# ---------------------------------------------------------------- VINTRP
# RDNA2 VINTRP word (public ISA): OP[17:16], VDST[25:18], ATTR[15:10],
# CHAN[9:8], VSRC[7:0].  ATTR is the parameter slot (0..31) and CHAN its
# component, so the pair is the same (attr*4+chan) byte the raster path already
# keys its interpolation table on.  Only OP 0..2 exist on gfx1013; OP 3 is not
# an opcode slot (the LLVM 17 gfx1013 table has three VINTRP entries).
#
# Naming follows the raster path this decoder feeds (`raster.py`): OP 0 is
# LLVM's v_interp_p1_f32_e32, recorded here as v_interp_p10_f32 so the P10/P2
# pairing rule in raster.py keeps matching.  The interpreter and the HLSL
# lowering refuse all three by name: an exact value needs the parameter-cache
# P10/P20/P0 words, which neither path models.
VINTRP = {0x0: "v_interp_p10_f32", 0x1: "v_interp_p2_f32",
          0x2: "v_interp_mov_f32"}
VINTRP_PARAM = {0: "p10", 1: "p20", 2: "p0"}
MUBUF = {0x00: "buffer_load_format_x", 0x01: "buffer_load_format_xy",
         0x02: "buffer_load_format_xyz", 0x03: "buffer_load_format_xyzw",
         0x04: "buffer_store_format_x", 0x05: "buffer_store_format_xy",
         0x06: "buffer_store_format_xyz", 0x07: "buffer_store_format_xyzw",
         0x08: "buffer_load_ubyte", 0x09: "buffer_load_sbyte",
         0x0A: "buffer_load_ushort", 0x0B: "buffer_load_sshort",
         0x0C: "buffer_load_dword", 0x0D: "buffer_load_dwordx2",
         0x0E: "buffer_load_dwordx4", 0x0F: "buffer_load_dwordx3",
         0x18: "buffer_store_byte", 0x1A: "buffer_store_short",
         0x1C: "buffer_store_dword", 0x1D: "buffer_store_dwordx2",
         0x1E: "buffer_store_dwordx4", 0x1F: "buffer_store_dwordx3",
         0x32: "buffer_atomic_add", 0x3a: "buffer_atomic_or"}
MUBUF_COUNT = {0x00: 1, 0x01: 2, 0x02: 3, 0x03: 4,
               0x04: 1, 0x05: 2, 0x06: 3, 0x07: 4,
               0x08: 1, 0x09: 1, 0x0A: 1, 0x0B: 1,
               0x0C: 1, 0x0D: 2, 0x0E: 4, 0x0F: 3,
               0x18: 1, 0x1A: 1, 0x1C: 1, 0x1D: 2, 0x1E: 4, 0x1F: 3,
               0x32: 1, 0x3a: 1}
# MUBUF dword0 flag bits in gfx10.  Verified with LLVM 17's MC disassembler:
# bit12 offen, bit13 idxen, bit14 glc, bit15 dlc, bit16 lds, bit17 slc.
# (gfx10 removed the gfx9 addr64 bit; bit14 is glc, not addr64.)
MUBUF_ATOMIC = {"buffer_atomic_add", "buffer_atomic_or"}
# MTBUF carries its GFX10 unified format in the instruction, so unlike MUBUF it
# is a fully typed access.  GFX10 packed the old DFMT/NFMT pair into the 7-bit
# format field [25:19]; the encoding facts were checked against LLVM 17's
# `format:[BUF_FMT_...]` text for every shipped MTBUF instruction.
MTBUF = {0x00: "tbuffer_load_format_x", 0x01: "tbuffer_load_format_xy",
         0x02: "tbuffer_load_format_xyz", 0x03: "tbuffer_load_format_xyzw",
         0x04: "tbuffer_store_format_x", 0x05: "tbuffer_store_format_xy",
         0x06: "tbuffer_store_format_xyz", 0x07: "tbuffer_store_format_xyzw"}
MTBUF_COUNT = {0x00: 1, 0x01: 2, 0x02: 3, 0x03: 4,
               0x04: 1, 0x05: 2, 0x06: 3, 0x07: 4}
DS = {0x00: "ds_add_u32", 0x01: "ds_sub_u32", 0x02: "ds_rsub_u32",
      0x03: "ds_inc_u32", 0x04: "ds_dec_u32", 0x05: "ds_min_i32",
      0x06: "ds_max_i32", 0x07: "ds_min_u32", 0x08: "ds_max_u32",
      0x09: "ds_and_b32", 0x0A: "ds_or_b32", 0x0B: "ds_xor_b32",
      0x0D: "ds_write_b32", 0x0E: "ds_write2_b32", 0x0F: "ds_write2st64_b32",
      0x33: "ds_permute_b32", 0x34: "ds_bpermute_b32", 0x35: "ds_swizzle_b32",
      0x36: "ds_read_b32", 0x37: "ds_read2_b32", 0x38: "ds_read2st64_b32",
      0x39: "ds_read_i8", 0x3A: "ds_read_u8", 0x3B: "ds_read_i16", 0x3C: "ds_read_u16",
      0x4D: "ds_write_b64", 0x4E: "ds_write2_b64", 0x4F: "ds_write2st64_b64",
      0x76: "ds_read_b64", 0x77: "ds_read2_b64", 0x78: "ds_read2st64_b64",
      0xDE: "ds_write_b96", 0xDF: "ds_write_b128",
      0xFE: "ds_read_b96", 0xFF: "ds_read_b128"}
DS_RTN = {0x20: "ds_add_rtn_u32", 0x21: "ds_sub_rtn_u32", 0x22: "ds_rsub_rtn_u32",
          0x23: "ds_inc_rtn_u32", 0x24: "ds_dec_rtn_u32",
          0x25: "ds_min_rtn_i32", 0x26: "ds_max_rtn_i32",
          0x27: "ds_min_rtn_u32", 0x28: "ds_max_rtn_u32",
          0x29: "ds_and_rtn_b32", 0x2A: "ds_or_rtn_b32", 0x2B: "ds_xor_rtn_b32"}
DS.update(DS_RTN)

SUPPORTED = {"SOPP": SOPP, "SOP1": SOP1, "SOPC": SOPC, "SOPK": SOPK, "SOP2": SOP2,
             "SMEM": SMEM, "VOP1": VOP1, "VOP2": VOP2, "VOP3": VOP3, "VOPC": VOPC,
             "MIMG": MIMG, "MUBUF": MUBUF, "MTBUF": MTBUF, "DS": DS, "VOP3P": VOP3P}


def classify(w0: int):
    """Encoding class from the top bits (RDNA2 ISA §13)."""
    if w0 >> 23 == 0x17F:
        return "SOPP"
    if w0 >> 23 == 0x17D:
        return "SOP1"
    if w0 >> 23 == 0x17E:
        return "SOPC"
    if w0 >> 28 == 0xB:
        return "SOPK"
    if w0 >> 30 == 0x2:
        return "SOP2"
    if w0 >> 25 == 0x3F:
        return "VOP1"
    if w0 >> 25 == 0x3E:
        return "VOPC"
    if w0 >> 31 == 0:
        return "VOP2"
    top6 = w0 >> 26
    return {0x3D: "SMEM", 0x35: "VOP3", 0x33: "VOP3P", 0x3C: "MIMG", 0x36: "DS",
            0x38: "MUBUF", 0x3A: "MTBUF", 0x37: "FLAT", 0x3E: "EXP", 0x32: "VINTRP"}.get(top6, "UNKNOWN")


def _opnum(enc, w0):
    return {"SOPP": (w0 >> 16) & 0x7F, "SOP1": (w0 >> 8) & 0xFF, "SOPC": (w0 >> 16) & 0x7F,
            "SOPK": (w0 >> 23) & 0x1F, "SOP2": (w0 >> 23) & 0x7F, "VOP1": (w0 >> 9) & 0xFF,
            "VOPC": (w0 >> 17) & 0xFF, "VOP2": (w0 >> 25) & 0x3F, "SMEM": (w0 >> 18) & 0xFF,
            "VOP3": (w0 >> 16) & 0x3FF, "VOP3P": (w0 >> 16) & 0x7F, "MIMG": ((w0 >> 18) & 0x7F) | ((w0 & 1) << 7),
            "DS": (w0 >> 18) & 0xFF, "MUBUF": (w0 >> 18) & 0x7F, "MTBUF": (w0 >> 16) & 0x7,
            "FLAT": (w0 >> 18) & 0x7F, "EXP": 0, "VINTRP": (w0 >> 16) & 3}.get(enc, 0)


# ---------------------------------------------------------------- SDWA
# gfx10 sub-dword addressing (LLVM VOP_SDWA9e/VOP_SDWA9Ae/VOP_SDWA9Be):
#   dword0 bits 8:0 are the marker 0x0f9; the operand/destination fields move:
#     VOP1  bits 16:9 = opcode, 24:17 = vdst
#     VOP2  bits 16:9 = src1,   24:17 = vdst, 31:25 = opcode
#     VOPC  bits 16:9 = src1,   24:17 = opcode
#   dword1 (the SDWA control word) at bit offsets:
#     39:32 src0, 42:40 dst_sel, 44:43 dst_unused, 45 clamp, 47:46 omod
#     50:48 src0_sel, 51 src0 sext, 53:52 src0 {abs,neg}, 55 src0 is SGPR
#     58:56 src1_sel, 59 src1 sext, 61:60 src1 {abs,neg}, 63 src1 is SGPR
#   VOPC SDWA-B replaces dst_sel/dst_unused/clamp/omod with SD + SDST:
#     46:40 sdst, 47 sd (0 = VCC, 1 = the SGPR in sdst)
SDWA_SEL = {0: "BYTE_0", 1: "BYTE_1", 2: "BYTE_2", 3: "BYTE_3",
            4: "WORD_0", 5: "WORD_1", 6: "DWORD"}
SDWA_UNUSED = {0: "UNUSED_PAD", 1: "UNUSED_SEXT", 2: "UNUSED_PRESERVE"}

# Source types used only to decide whether the 2 modifier bits mean sext or
# abs/neg.  Everything else takes integer sources.  gfx10 has no SDWA form for
# these, so the lists are exactly the shipped gfx1013 surface.
_SDWA_SRC0_FLOAT = {
    "v_cvt_u32_f32", "v_cvt_i32_f32", "v_cvt_f16_f32",
    "v_cvt_f32_f16", "v_add_f16", "v_sub_f16", "v_mul_f16", "v_min_f16",
    "v_max_f16", "v_rcp_f16", "v_sqrt_f16", "v_exp_f16",
}
_SDWA_SRC1_FLOAT = {"v_add_f16", "v_sub_f16", "v_mul_f16", "v_min_f16", "v_max_f16"}
# SDWA forms with a 16-bit (half) result: dst_sel places the half result, it does
# not pick a 16-bit slice of a 32-bit result.
SDWA_RES16 = {"v_cvt_f16_f32", "v_cvt_f16_u16", "v_cvt_f16_i16",
              "v_cvt_u16_f16", "v_cvt_i16_f16",
              "v_add_f16", "v_sub_f16", "v_subrev_f16", "v_mul_f16",
              "v_min_f16", "v_max_f16", "v_rcp_f16", "v_sqrt_f16", "v_exp_f16",
              "v_log_f16", "v_fract_f16", "v_trunc_f16", "v_ceil_f16",
              "v_floor_f16", "v_rndne_f16"}
# Half-precision arithmetic results: decoded so they are visible to the census
# and the LLVM cross-check, but refused by the interpreter/translator (no
# bit-exact HLSL lowering is modelled yet).
SDWA_F16_ARITH = {"v_add_f16", "v_sub_f16", "v_mul_f16", "v_min_f16", "v_max_f16",
                  "v_rcp_f16", "v_sqrt_f16", "v_exp_f16"}


def _sdwa_modkind(core: str, which: int) -> str:
    if which == 0:
        return "float" if core in _SDWA_SRC0_FLOAT else "int"
    if core in _SDWA_SRC1_FLOAT:
        return "float"
    if core.startswith("v_cmp") and "_f16" in core:
        return "float"
    return "int"


def _sdwa_operand(code8: int, is_sgpr: int, sel: int, sext: int, abs_: int, neg: int,
                  modkind: str, offset: int) -> Opnd:
    if is_sgpr:
        if code8 <= 105:
            kind, val = "sgpr", code8
        elif code8 in SPECIAL_REG:
            kind, val = "special", code8
        elif 128 <= code8 <= 192:
            kind, val = "const", code8 - 128
        elif 193 <= code8 <= 208:
            kind, val = "const", (-(code8 - 192)) & 0xFFFFFFFF
        elif code8 in INLINE_FLOAT:
            kind, val = "const", f2u(INLINE_FLOAT[code8])
        else:
            raise Unsupported(offset, "operand", code8, "(SDWA scalar source not modelled)")
    else:
        kind, val = "vgpr", code8
    if modkind == "int":
        if abs_ or neg:
            raise Unsupported(offset, "operand", code8,
                              "(float modifiers on an SDWA integer source)")
        return Opnd(kind, val, (sel, bool(sext), False, False, "int"))
    if sext:
        raise Unsupported(offset, "operand", code8,
                          "(integer sign-extension on an SDWA float source)")
    return Opnd(kind, val, (sel, False, bool(abs_), bool(neg), "float"))


def swizzle_control(offset: int) -> dict:
    """Decode a ds_swizzle_b32 16-bit offset (AMD public ISA / LLVM Swizzle).

    * bit 15 set: QUAD_PERM, four 2-bit lane selections for each group of 4.
    * otherwise BITMASK_PERM: and/or/xor masks over the 5 lane-index bits.
      SWAP, REVERSE and BROADCAST are symbolic names the assembler assigns to
      specific bitmask encodings; the shipped corpus uses SWAP and plain
      BITMASK patterns (plus REVERSE in the synthetic control).
    """
    off = offset & 0xFFFF
    if off & 0x8000:
        sel = [(off >> (2 * i)) & 3 for i in range(4)]
        text = "offset:swizzle(QUAD_PERM," + ",".join(str(x) for x in sel) + ")"
        return {"kind": "QUAD_PERM", "sel": sel, "offset": off, "text": text}
    and_m, or_m, xor_m = off & 0x1F, (off >> 5) & 0x1F, (off >> 10) & 0x1F
    # Symbolic forms, in the order LLVM's printer tests them.
    if xor_m and and_m == 0x1F and or_m == 0:
        if xor_m & (xor_m - 1) == 0:
            text = f"offset:swizzle(SWAP,{xor_m})"
            return {"kind": "SWAP", "arg": xor_m, "and": and_m, "or": or_m,
                    "xor": xor_m, "offset": off, "text": text}
        if (xor_m + 1) & xor_m == 0:
            text = f"offset:swizzle(REVERSE,{xor_m + 1})"
            return {"kind": "REVERSE", "arg": xor_m + 1, "and": and_m, "or": or_m,
                    "xor": xor_m, "offset": off, "text": text}
    if xor_m == 0 and or_m and and_m:
        size = (~and_m & 0x1F) + 1
        if size in (2, 4, 8, 16, 32) and or_m < size:
            text = f"offset:swizzle(BROADCAST,{size},{or_m})"
            return {"kind": "BROADCAST", "size": size, "index": or_m, "and": and_m,
                    "or": or_m, "xor": xor_m, "offset": off, "text": text}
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


def swizzle_source_lane(lane: int, ctl: dict, wave_lanes: int = 32) -> int:
    """Source lane for an output lane.  Patterns do not cross 32-lane groups."""
    if ctl["kind"] == "QUAD_PERM":
        return (lane & ~3) + ctl["sel"][lane & 3]
    if ctl["kind"] == "BROADCAST":
        base = lane & ~(ctl["size"] - 1)
        return base + ctl["index"]
    base = lane & ~(wave_lanes - 1)
    j = ((lane & ctl["and"]) | ctl["or"]) ^ ctl["xor"]
    return base + (j & (wave_lanes - 1))


def decode_sdwa(code: bytes, pos: int, enc: str, w0: int) -> Inst:
    """Decode one two-dword VOP1/VOP2/VOPC SDWA instruction."""
    if pos + 8 > len(code):
        raise Unsupported(pos, enc, 0x0F9, "(SDWA control word truncated)")
    w1, = struct.unpack_from("<I", code, pos + 4)
    if enc == "VOP2":
        op, table = (w0 >> 25) & 0x3F, VOP2
        vdst, src1_code = (w0 >> 17) & 0xFF, (w0 >> 9) & 0xFF
    elif enc == "VOP1":
        op, table = (w0 >> 9) & 0xFF, VOP1
        vdst, src1_code = (w0 >> 17) & 0xFF, None
    else:
        op, table = (w0 >> 17) & 0xFF, VOPC
        vdst, src1_code = None, (w0 >> 9) & 0xFF
    if op not in table:
        raise Unsupported(pos, enc, op, "(SDWA form not modelled)")
    base = table[op]
    if not base.endswith("_e32"):
        raise Unsupported(pos, enc, op, "(SDWA base is not a VOP32 opcode)")
    core = base[:-4]

    s0field = w1 & 0xFF
    dst_sel, dst_unused = (w1 >> 8) & 7, (w1 >> 11) & 3
    clamp = (w1 >> 13) & 1
    omod = (w1 >> 14) & 3
    s0sel, s0int = (w1 >> 16) & 7, (w1 >> 19) & 1
    s0neg, s0abs = (w1 >> 20) & 1, (w1 >> 21) & 1
    s0sgpr = (w1 >> 23) & 1
    s1sel, s1int = (w1 >> 24) & 7, (w1 >> 27) & 1
    s1neg, s1abs = (w1 >> 28) & 1, (w1 >> 29) & 1
    s1sgpr = (w1 >> 31) & 1

    m0 = _sdwa_modkind(core, 0)
    srcs = [_sdwa_operand(s0field, s0sgpr, s0sel, s0int, s0abs, s0neg, m0, pos)]
    if enc in ("VOP2", "VOPC"):
        m1 = _sdwa_modkind(core, 1)
        srcs.append(_sdwa_operand(src1_code, s1sgpr, s1sel, s1int, s1abs, s1neg, m1, pos))

    is_float = "_f16" in core or "_f32" in core
    extra = {"sdwa": True, "core": core,
             "res16": core in SDWA_RES16,
             "clamp": clamp if is_float else 0,
             "omod": omod if is_float else 0}
    if enc == "VOPC":
        if core.startswith("v_cmpx_"):
            dst = ("exec", 0, 1)
        elif (w1 >> 15) & 1:
            dst = ("sgpr", (w1 >> 8) & 0x7F, 2)
        else:
            dst = ("vcc", 0, 1)
        extra["sdwa_dst"] = None
    else:
        dst = ("vgpr", vdst, 1)
        extra["sdwa_dst"] = (dst_sel, dst_unused)
    return Inst(pos, 8, enc, op, base, dst=dst, srcs=srcs, extra=extra)


# gfx10 DPP (data-parallel primitives) encoding, checked bit-by-bit against
# LLVM 17's gfx1013 MC disassembler.  The source-0 slot of a normal VOP1/VOP2/
# VOPC e32 word carries a reserved sentinel (0x0FA for DPP16, 0x0E9 for DPP8)
# and the real operands move into a second control dword:
#   src0[7:0], dpp_ctrl[15:8]  (DPP16; bit16 extends ctrl to 9 bits)
#   fi[18], bound_ctrl[19], src0_abs[20], src0_neg[21],
#   src1_abs[22], src1_neg[23], bank_mask[27:24], row_mask[31:28]
# DPP8 packs eight 3-bit lane selectors in bits[31:8] and has no masks/mods.
DPP16_MARKER = 0x0FA
DPP8_MARKER = 0x0E9


def decode_dpp(code: bytes, pos: int, enc: str, w0: int) -> Inst:
    """Decode one two-dword VOP1/VOP2/VOPC DPP16 or DPP8 instruction."""
    if pos + 8 > len(code):
        raise Unsupported(pos, enc, 0x0FA, "(DPP control word truncated)")
    w1, = struct.unpack_from("<I", code, pos + 4)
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
    base = table[op]
    if not base.endswith("_e32"):
        raise Unsupported(pos, enc, op, "(DPP base is not a VOP32 opcode)")
    core = base[:-4]
    srcs = [Opnd("vgpr", w1 & 0xFF)]
    if enc in ("VOP2", "VOPC"):
        srcs.append(Opnd("vgpr", src1))
    dpp8 = (w0 & 0x1FF) == DPP8_MARKER
    if dpp8:
        extra = {"dpp": True, "dpp8": True, "dpp8_sel": (w1 >> 8) & 0xFFFFFF}
    else:
        extra = {"dpp": True, "dpp8": False,
                 "dpp_ctrl": ((w1 >> 16) & 1) << 8 | ((w1 >> 8) & 0xFF),
                 "row_mask": (w1 >> 28) & 0xF, "bank_mask": (w1 >> 24) & 0xF,
                 "bound_ctrl": (w1 >> 19) & 1, "fi": (w1 >> 18) & 1,
                 "abs": ((w1 >> 23) & 1) << 1 | ((w1 >> 21) & 1),
                 "neg": ((w1 >> 22) & 1) << 1 | ((w1 >> 20) & 1)}
    if enc == "VOPC":
        dst = ("exec" if core.startswith("v_cmpx_") else "vcc", 0, 1)
    else:
        dst = ("vgpr", vdst, 1)
    return Inst(pos, 8, enc, op, core + "_dpp", dst=dst, srcs=srcs, extra=extra)


def dpp_ctrl_text(ctrl: int) -> str:
    """LLVM-style text for a DPP16 9-bit control value.

    The exact valid ranges were checked against LLVM 17's gfx1013 MC
    disassembler over 0x100..0x16f; the gaps (0x100/0x110/0x120, 0x131..0x133,
    0x135..0x137, 0x139..0x13b, 0x13d..0x13f, 0x144..0x14f) are invalid.
    """
    if ctrl < 0x100:
        q = [(ctrl >> (2 * i)) & 3 for i in range(4)]
        return "quad_perm:[" + ",".join(str(x) for x in q) + "]"
    if 0x101 <= ctrl <= 0x10F:
        return f"row_shl:{ctrl & 0xF}"
    if 0x111 <= ctrl <= 0x11F:
        return f"row_shr:{ctrl & 0xF}"
    if 0x121 <= ctrl <= 0x12F:
        return f"row_ror:{ctrl & 0xF}"
    if ctrl == 0x130:
        return "/* wave_shl is not supported starting from GFX10 */"
    if ctrl == 0x134:
        return "/* wave_rol is not supported starting from GFX10 */"
    if ctrl == 0x138:
        return "/* wave_shr is not supported starting from GFX10 */"
    if ctrl == 0x13C:
        return "/* wave_ror is not supported starting from GFX10 */"
    if ctrl == 0x140:
        return "row_mirror"
    if ctrl == 0x141:
        return "row_half_mirror"
    if ctrl in (0x142, 0x143):
        return "/* row_bcast is not supported starting from GFX10 */"
    if 0x150 <= ctrl <= 0x15F:
        return f"row_share:{ctrl & 0xF}"
    if 0x160 <= ctrl <= 0x16F:
        return f"row_xmask:{ctrl & 0xF}"
    return "/* Invalid dpp_ctrl value */"


def decode(code: bytes, *, approx_trig=False):
    out = []
    pos = 0
    while pos < len(code):
        w0, = struct.unpack_from("<I", code, pos)
        enc = classify(w0)
        op = _opnum(enc, w0)
        if enc == "EXP":
            if pos + 8 > len(code):
                raise Unsupported(pos, enc, 0, "(export word truncated)")
            w1, = struct.unpack_from("<I", code, pos + 4)
            extra = {"en": w0 & 0xF, "target": (w0 >> 4) & 0x3F,
                     "compr": (w0 >> 10) & 1, "done": (w0 >> 11) & 1,
                     "vm": (w0 >> 12) & 1,
                     "vsrcs": [w1 & 0xFF, (w1 >> 8) & 0xFF,
                               (w1 >> 16) & 0xFF, (w1 >> 24) & 0xFF]}
            ins = Inst(pos, 8, enc, 0, "exp", extra=extra)
            out.append(ins)
            pos += 8
            continue
        if enc == "VINTRP":
            name = VINTRP.get(op)
            if name is None:
                raise Unsupported(pos, enc, op,
                                  "(no gfx1013 VINTRP opcode slot; only OP 0..2 exist)")
            vdst = (w0 >> 18) & 0xFF
            attr = (w0 >> 10) & 0x3F
            chan = (w0 >> 8) & 3
            vsrc = w0 & 0xFF
            # VSRC addresses the vector register file: in a pixel shader the
            # hardware preloads the barycentrics into v0/v1, and LLVM prints
            # this operand as v<n>.  Only ATTR/CHAN are consumed by the
            # lowering.
            extra = {"attr": attr, "attr_index": attr, "attr_component": chan,
                     "chan": chan, "vsrc": vsrc, "vintrp": True}
            if op == 0x2:
                extra["param"] = VINTRP_PARAM.get(vsrc, vsrc)
            ins = Inst(pos, 4, enc, op, name, dst=("vgpr", vdst, 1),
                       srcs=[Opnd("vgpr", vsrc)], extra=extra)
            out.append(ins)
            pos += 4
            continue
        table = SUPPORTED.get(enc)
        if enc in ("VOP1", "VOP2", "VOPC") and (w0 & 0x1FF) == 0x0F9:
            ins = decode_sdwa(code, pos, enc, w0)
            out.append(ins)
            pos += ins.size
            continue
        if enc in ("VOP1", "VOP2", "VOPC") and (w0 & 0x1FF) in (DPP16_MARKER, DPP8_MARKER):
            ins = decode_dpp(code, pos, enc, w0)
            out.append(ins)
            pos += ins.size
            continue
        if table is None or op not in table:
            # VOP1 0x35/0x36 (v_sin/v_cos) are approximate transcendentals with
            # no bit-exact form.  The strict decoder refuses the bare encoding
            # so the census key stays `decode VOP1 0x35`; the named refusal
            # lives in the interpreter ("wave interpreter lacks v_sin_f32_e32")
            # and in raster.py's UNMODELLED_OPS table.
            if not (approx_trig and enc == "VOP1" and op in APPROX_TRIG_VOP1):
                raise Unsupported(pos, enc, op)
        nxt = struct.unpack_from("<I", code, pos + 4)[0] if pos + 4 < len(code) else None
        if enc == "SOPP":
            ins = Inst(pos, 4, enc, op, SOPP[op], extra={"simm16": w0 & 0xFFFF})
        elif enc == "SOP1":
            name = SOP1[op]
            sd = (w0 >> 16) & 0x7F
            lit = nxt if (w0 & 0xFF) == 255 else None
            pair = name in SOP1_PAIR
            extra = {"pair": pair}
            if name in SOP1_SRC64:
                # _i32_b64: one dword destination, a two-dword source pair.
                extra["src64"] = True
            if name == "s_andn2_wrexec_b32":
                # gfx10 "write EXEC" form: EXEC = S0 & ~EXEC.  Every shipped
                # instance encodes the same register in the (unused) sdst field
                # and ssrc0, and LLVM prints both.  The semantics of a distinct
                # sdst are not established, so refuse that encoding instead of
                # guessing.
                if sd != (w0 & 0xFF):
                    raise Unsupported(pos, enc, op,
                                      "(wrexec with distinct sdst/ssrc0 not modelled)")
                extra["wrexec"] = True
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=(("special" if sd in SPECIAL_REG else "sgpr"), sd, 2 if pair else 1),
                       srcs=[scalar_src(w0 & 0xFF, pos, lit)],
                       extra=extra)
        elif enc == "SOPC":
            lit = nxt if (w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255 else None
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, SOPC[op],
                       srcs=[scalar_src(w0 & 0xFF, pos, lit),
                             scalar_src((w0 >> 8) & 0xFF, pos, lit)])
        elif enc == "SOPK":
            sd = (w0 >> 16) & 0x7F
            simm = w0 & 0xFFFF
            if op == 0x15:      # s_setreg_imm32_b32, 32-bit immediate in next word
                if pos + 8 > len(code):
                    raise Unsupported(pos, enc, op, "(immediate truncated)")
                value, = struct.unpack_from("<I", code, pos + 4)
                hid, off_enc, sz_enc = simm & 0x1F, (simm >> 5) & 0x3F, (simm >> 11) & 0x1F
                size = sz_enc + 1
                # The only reachable form in the shipped corpus is MODE[3:2]
                # (encoded 0x0881, LLVM prints hwreg(HW_REG_MODE, 2, 2)).
                # Encoded offset 4 == documented bit offset 2 for HW_REG_MODE.
                offset = off_enc >> 1 if hid == 1 else off_enc
                names = {1: "HW_REG_MODE", 20: "HW_REG_FLAT_SCR_LO", 21: "HW_REG_FLAT_SCR_HI"}
                hw = names.get(hid, f"HW_REG_{hid}")
                hwt = f"hwreg({hw})" if (offset, size) == (0, 32) else \
                      f"hwreg({hw}, {offset}, {size})"
                extra = {"simm16": simm, "value": value, "hwreg": hid, "hwreg_text": hwt,
                         "hwreg_off": offset, "hwreg_size": size}
                ins = Inst(pos, 8, enc, op, SOPK[op], dst=("sgpr", sd, 1), extra=extra)
            else:
                ins = Inst(pos, 4, enc, op, SOPK[op],
                           dst=(("special" if sd in SPECIAL_REG else "sgpr"), sd, 1),
                           extra={"simm16": simm})
        elif enc == "SOP2":
            name = SOP2[op]
            sd = (w0 >> 16) & 0x7F
            lit = nxt if (w0 & 0xFF) == 255 or ((w0 >> 8) & 0xFF) == 255 else None
            pair = name in SOP2_PAIR
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=(("special" if sd in SPECIAL_REG else "sgpr"), sd, 2 if pair else 1),
                       srcs=[scalar_src(w0 & 0xFF, pos, lit),
                             scalar_src((w0 >> 8) & 0xFF, pos, lit)],
                       extra={"pair": pair})
        elif enc == "SMEM":
            w1 = nxt
            name, cnt = SMEM[op]
            buffer = op >= 0x08
            soff = (w1 >> 25) & 0x7F
            imm_raw = w1 & 0x1FFFFF
            imm = imm_raw - 0x200000 if imm_raw & 0x100000 else imm_raw
            if soff not in (125, 128) and soff > 105:
                raise Unsupported(pos, enc, op, f"(soffset {soff} not modelled)")
            ins = Inst(pos, 8, enc, op, name, dst=("sgpr", (w0 >> 6) & 0x7F, cnt),
                       extra={"sbase": (w0 & 0x3F) * 2, "imm": imm, "buffer": buffer,
                              "soffset": None if soff in (125, 128) else soff,
                              "glc": (w0 >> 14) & 1, "dlc": (w0 >> 16) & 1})
        elif enc == "VOP1":
            name = VOP1[op] if op in VOP1 else APPROX_TRIG_VOP1[op]
            if name == "v_nop":
                ins = Inst(pos, 4, enc, op, name)
            else:
                lit = nxt if (w0 & 0x1FF) == 255 else None
                dkind = "sgpr" if name == "v_readfirstlane_b32" else "vgpr"
                ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                           dst=(dkind, (w0 >> 17) & 0xFF, 1), srcs=[vector_src(w0 & 0x1FF, pos, lit)])
        elif enc == "VOP2":
            name = VOP2[op]
            if op in (0x20, 0x21, 0x2D):  # madmk/madak/fmaak: 32-bit immediate
                if pos + 8 > len(code):
                    raise Unsupported(pos, enc, op, "(immediate truncated)")
                lit = struct.unpack_from("<I", code, pos + 4)[0]
                srcs = [vector_src(w0 & 0x1FF, pos, None)]
                if op in (0x21, 0x2D):
                    srcs.append(Opnd("vgpr", (w0 >> 9) & 0xFF))
                srcs.append(Opnd("literal", lit))
                ins = Inst(pos, 8, enc, op, name, dst=("vgpr", (w0 >> 17) & 0xFF, 1),
                           srcs=srcs, extra={"immediate": lit})
            else:
                lit = nxt if (w0 & 0x1FF) == 255 else None
                ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                           dst=("vgpr", (w0 >> 17) & 0xFF, 1),
                           srcs=[vector_src(w0 & 0x1FF, pos, lit), Opnd("vgpr", (w0 >> 9) & 0xFF)])
        elif enc == "VOP3":
            w1 = nxt
            codes = [w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF]
            name = VOP3[op]
            if name in VOP3_INTERP:
                # src0 is ATTR/CHAN/HIGH, not a register.  src1 is the
                # barycentric VGPR and src2 (p1lv/p2 only) the P1 partial.
                lit = None
                size = 8
                if 255 in codes[1:]:
                    if pos + 12 > len(code):
                        raise Unsupported(pos, enc, op, "(literal truncated)")
                    lit = struct.unpack_from("<I", code, pos + 8)[0]
                    size = 12
                aw = codes[0]
                attr, chan, high = aw & 0x3F, (aw >> 6) & 3, (aw >> 8) & 1
                srcs = [vector_src(codes[1], pos, lit)]
                if name != "v_interp_p1ll_f16":
                    srcs.append(vector_src(codes[2], pos, lit))
                ins = Inst(pos, size, enc, op, name, dst=("vgpr", w0 & 0xFF, 1),
                           srcs=srcs,
                           extra={"interp": True, "attr": attr, "chan": chan,
                                  "high": high,
                                  "attr_text": f"attr{attr}.{'xyzw'[chan]}"
                                               + (" high" if high else "")})
                out.append(ins)
                pos += size
                continue
            lit = None
            size = 8
            if 255 in codes:
                if pos + 12 > len(code):
                    raise Unsupported(pos, enc, op, "(literal truncated)")
                lit = struct.unpack_from("<I", code, pos + 8)[0]
                size = 12
            abs_, opsel, clamp = (w0 >> 8) & 7, (w0 >> 11) & 0xF, (w0 >> 15) & 1
            omod, neg = (w1 >> 27) & 3, (w1 >> 29) & 7
            if name == "v_cmp_class_f32_e64" and (abs_ or opsel or clamp or omod
                                                or neg or (w0 & 0xFF) > 106):
                raise Unsupported(pos, enc, op, "(v_cmp_class requires an unmodified SGPR or vcc_lo destination)")
            if name == "v_log_f32_e64" and (abs_ & ~1 or neg & ~1 or opsel or clamp or omod):
                raise Unsupported(pos, enc, op, "(e64 log only supports src0 abs/neg)")
            if name == "v_cmp_gt_i32_e64" and (abs_ or opsel or clamp or omod or neg
                                               or (w0 & 0xFF) > 106):
                raise Unsupported(pos, enc, op, "(e64 signed gt requires an unmodified SGPR or vcc_lo destination)")
            if name == "v_subrev_nc_u32_e64" and (abs_ or opsel or clamp or omod or neg):
                raise Unsupported(pos, enc, op, "(e64 unsigned reverse subtract does not support modifiers)")
            srcs = [vector_src(c, pos, lit) for c in codes]
            nsrc = 1 if name in VOP3_ONE_SRC else (3 if name in VOP3_THREE_SRC else 2)
            srcs = srcs[:nsrc]
            dkind, dcount = "vgpr", 1
            if name.startswith("v_cmpx"):
                dkind, dcount = "exec", 1
            elif name.startswith("v_cmp"):
                if name == "v_cmp_gt_i32_e64":
                    dkind, dcount = ("vcc" if (w0 & 0xFF) == 106 else "sgpr"), 1
                elif name == "v_cmp_class_f32_e64":
                    dkind, dcount = ("vcc" if (w0 & 0xFF) == 106 else "sgpr"), 1
                else:
                    dkind = "sgpr"
                    dcount = 2
            elif name == "v_readlane_b32":
                dkind = "sgpr"
            ins = Inst(pos, size, enc, op, name, dst=(dkind, w0 & 0xFF, dcount), srcs=srcs,
                       extra={"abs": abs_, "opsel": opsel, "clamp": clamp,
                              "omod": omod, "neg": neg})
        elif enc == "VOP3P":
            w1 = nxt
            codes = [w1 & 0x1FF, (w1 >> 9) & 0x1FF, (w1 >> 18) & 0x1FF]
            lit = None
            size = 8
            if 255 in codes:
                if pos + 12 > len(code):
                    raise Unsupported(pos, enc, op, "(literal truncated)")
                lit = struct.unpack_from("<I", code, pos + 8)[0]
                size = 12
            opsel = (w0 >> 11) & 7
            opsel_hi = ((w1 >> 27) & 1) | (((w1 >> 28) & 1) << 1) | (((w0 >> 14) & 1) << 2)
            neg = (w1 >> 29) & 7
            neg_hi = (w0 >> 8) & 7
            clamp = (w0 >> 15) & 1
            ins = Inst(pos, size, enc, op, VOP3P[op], dst=("vgpr", w0 & 0xFF, 1),
                       srcs=[vector_src(c, pos, lit) for c in codes],
                       extra={"opsel": opsel, "opsel_hi": opsel_hi, "neg": neg,
                              "neg_hi": neg_hi, "clamp": clamp, "omod": 0, "abs": 0})
        elif enc == "VOPC":
            name = VOPC[op]
            lit = nxt if (w0 & 0x1FF) == 255 else None
            cmpx = name.startswith("v_cmpx_")
            srcs = [vector_src(w0 & 0x1FF, pos, lit), Opnd("vgpr", (w0 >> 9) & 0xFF)]
            ins = Inst(pos, 8 if lit is not None else 4, enc, op, name,
                       dst=("exec" if cmpx else "vcc", 0, 1), srcs=srcs)
        elif enc == "MIMG":
            w1 = nxt
            nsa, dim = (w0 >> 1) & 3, (w0 >> 3) & 7
            size = 8 + 4 * nsa
            if pos + size > len(code):
                raise Unsupported(pos, enc, op, "(NSA address words truncated)")
            addrs = [w1 & 0xFF]
            for k in range(nsa):
                word = struct.unpack_from("<I", code, pos + 8 + 4 * k)[0]
                addrs.extend((word >> (8 * j)) & 0xFF for j in range(4))
            extra = {"dmask": (w0 >> 8) & 0xF, "unorm": (w0 >> 12) & 1, "glc": (w0 >> 13) & 1,
                     "r128": (w0 >> 15) & 1, "tfe": (w0 >> 16) & 1, "lwe": (w0 >> 17) & 1,
                     "slc": (w0 >> 25) & 1, "dlc": (w0 >> 7) & 1, "a16": (w1 >> 30) & 1,
                     "d16": (w1 >> 31) & 1, "addrs": addrs, "nsa": nsa,
                     "vdata": (w1 >> 8) & 0xFF,
                     "srsrc": ((w1 >> 16) & 0x1F) * 4,
                     "ssamp": ((w1 >> 21) & 0x1F) * 4, "dim": dim}
            bad = [k for k in ("glc", "r128", "tfe", "lwe", "slc", "dlc") if extra[k]]
            if dim not in (0, 1, 5) or extra["dmask"] == 0 or bad:
                raise Unsupported(pos, enc, op,
                                  f"(only 1D/2D/2D-array, nonzero dmask, no modifiers; got dim={dim} "
                                  f"dmask={extra['dmask']:x} {bad})")
            compare_op = op in (0x28, 0x2f)
            sample_op = op in (0x20, 0x24, 0x27, 0x28, 0x2f)
            gather_op = op == 0x47
            if dim == 0 and (op != 0x00 or nsa or extra["a16"] or extra["d16"]
                             or not extra["unorm"]):
                raise Unsupported(pos, enc, op, "(1D only supports unmodified unorm image_load)")
            if op == 0x01 and extra["nsa"] not in (1,):
                raise Unsupported(pos, enc, op, "(image_load_mip needs x,y,mip address words)")
            if dim == 1 and op in (0x00, 0x08):
                # image_load/store: contiguous x,y or two NSA words.  a16 packs
                # both 16-bit integer coordinates into one address VGPR; d16
                # packs two 16-bit components per result VGPR.
                allowed = ((0, 1) if not extra["a16"] else (0,))
                if extra["nsa"] not in allowed:
                    raise Unsupported(pos, enc, op,
                                      f"(image_load/store needs {'1 packed (a16)' if extra['a16'] else '2'} address words)")
            if dim == 5 and op in (0x00, 0x08):
                # 2D array: x, y and the slice index are three contiguous
                # address words (a16 packs x/y, leaving x/y + slice).
                if extra["nsa"] != 0:
                    raise Unsupported(pos, enc, op,
                                      "(2D-array load/store needs contiguous x,y,slice words)")
            if sample_op or gather_op:
                if extra["a16"]:
                    raise Unsupported(pos, enc, op, "(a16 sample/gather not modelled)")
                if extra["d16"]:
                    raise Unsupported(pos, enc, op, "(d16 sample/gather not modelled)")
                if extra["nsa"] not in (0, 1):
                    raise Unsupported(pos, enc, op,
                                      "(sample/gather needs contiguous or one NSA address word)")
                if op == 0x47 and bin(extra["dmask"]).count("1") != 1:
                    raise Unsupported(pos, enc, op,
                                      "(image_gather4_lz needs exactly one dmask channel)")
            if op == 0x01:
                nwords = 4 if dim == 5 else 3     # x,y,(slice,)mip
            elif sample_op:
                # x,y[,slice] + lod (image_sample_l) + compare reference (_c)
                nwords = (3 if dim == 5 else 2) + (1 if op == 0x24 else 0) + \
                         (1 if compare_op else 0)
            elif gather_op:
                nwords = 3 if dim == 5 else 2
            elif dim == 0:
                nwords = 1
            elif dim == 5:
                nwords = 3 if not extra["a16"] else 2
            else:
                nwords = 1 if extra["a16"] else 2
            if not nsa and addrs[0] + nwords - 1 > 255:
                raise Unsupported(pos, enc, op, "(address register out of range)")
            if nsa:
                extra["addrs"] = addrs[:nwords]
            ins = Inst(pos, size, enc, op, MIMG[op], extra=extra)
        elif enc == "MTBUF":
            w1 = nxt
            if op not in MTBUF:
                raise Unsupported(pos, enc, op, "(MTBUF op not modelled)")
            fmt = (w0 >> 19) & 0x7F
            extra = {"offset": w0 & 0xFFF, "offen": (w0 >> 12) & 1,
                     "idxen": (w0 >> 13) & 1, "glc": (w0 >> 14) & 1,
                     "vaddr": w1 & 0xFF, "vdata": (w1 >> 8) & 0xFF,
                     "srsrc": ((w1 >> 16) & 0x1F) * 4, "soffset": (w1 >> 24) & 0xFF,
                     "tfe": (w1 >> 23) & 1, "format": fmt,
                     "count": MTBUF_COUNT[op]}
            if extra["tfe"]:
                raise Unsupported(pos, enc, op, "(MTBUF tfe not modelled)")
            if extra["soffset"] in (125, 128):
                extra["soffset"] = None if extra["soffset"] == 128 else 125
            elif extra["soffset"] > 105:
                raise Unsupported(pos, enc, op, f"(soffset {extra['soffset']} not modelled)")
            if gfx10.info(fmt)[1] == "INVALID":
                raise Unsupported(pos, enc, op, f"(MTBUF format field {fmt} is INVALID)")
            ins = Inst(pos, 8, enc, op, MTBUF[op], extra=extra)
        elif enc == "MUBUF":
            w1 = nxt
            if op not in MUBUF:
                raise Unsupported(pos, enc, op, "(MUBUF op not modelled)")
            extra = {"offset": w0 & 0xFFF, "offen": (w0 >> 12) & 1, "idxen": (w0 >> 13) & 1,
                     "glc": (w0 >> 14) & 1, "dlc": (w0 >> 15) & 1,
                     "lds": (w0 >> 16) & 1, "slc": (w0 >> 17) & 1,
                     "vaddr": w1 & 0xFF, "vdata": (w1 >> 8) & 0xFF,
                     "srsrc": ((w1 >> 16) & 0x1F) * 4, "soffset": (w1 >> 24) & 0xFF,
                     "count": MUBUF_COUNT[op]}
            if extra["soffset"] in (125, 128):
                extra["soffset"] = None if extra["soffset"] == 128 else 125
            elif extra["soffset"] > 105:
                raise Unsupported(pos, enc, op, f"(soffset {extra['soffset']} not modelled)")
            if MUBUF[op] in MUBUF_ATOMIC:
                # glc selects whether the pre-operation value is written back to
                # vdata.  dlc/slc are cache hints and lds is a shared-memory
                # target; none of those are modelled here.
                if extra["dlc"] or extra["slc"] or extra["lds"]:
                    raise Unsupported(pos, enc, op,
                                      "(atomic dlc/slc/lds modifiers not modelled)")
            elif extra["glc"] or extra["dlc"]:
                # Buffer loads/stores in the shipped corpus never set glc/dlc;
                # keep refusing them rather than silently dropping a cache hint.
                raise Unsupported(pos, enc, op, "(glc/dlc MUBUF not modelled)")
            ins = Inst(pos, 8, enc, op, MUBUF[op], extra=extra)
        elif enc == "DS":
            w1 = nxt
            if op not in DS:
                raise Unsupported(pos, enc, op, "(DS op not modelled)")
            extra = {"offset": w0 & 0xFFFF, "offset0": w0 & 0xFF,
                     "offset1": (w0 >> 8) & 0xFF, "gds": (w0 >> 16) & 1,
                     "vaddr": w1 & 0xFF, "vdata0": (w1 >> 8) & 0xFF,
                     "vdata1": (w1 >> 16) & 0xFF, "vdst": (w1 >> 24) & 0xFF}
            if extra["gds"]:
                raise Unsupported(pos, enc, op, "(GDS not modelled)")
            if op == 0x37 and extra["vdst"] == 255:
                raise Unsupported(pos, enc, op, "(paired LDS read destination exceeds v255)")
            if op in (0x0E, 0x0F) and extra["offset0"] == extra["offset1"]:
                raise Unsupported(pos, enc, op, "(paired LDS writes require distinct offsets)")
            if op == 0x35:
                # ds_swizzle_b32: the 16-bit offset is the pattern, there is no
                # LDS access and no vdata operand.
                extra["swizzle"] = swizzle_control(extra["offset"])
                ins = Inst(pos, 8, enc, op, DS[op],
                           dst=("vgpr", extra["vdst"], 1),
                           srcs=[Opnd("vgpr", extra["vaddr"])], extra=extra)
                out.append(ins)
                pos += ins.size
                continue
            if op in (0x33, 0x34):
                raise Unsupported(pos, enc, op, "(permute not modelled)")
            ins = Inst(pos, 8, enc, op, DS[op], extra=extra)
        out.append(ins)
        pos += ins.size
        if ins.name == "s_endpgm":
            break
    if not out or out[-1].name != "s_endpgm":
        raise Unsupported(pos, "stream", 0, "(no s_endpgm)")
    return out


# ---------------------------------------------------------------- launch ABI
@dataclass
class LaunchAbi:
    user_sgprs: int
    tgid: tuple          # (x_en, y_en, z_en)
    tidig_comp_cnt: int
    numthreads_x: int

    def tgid_sgpr(self, axis):
        base = self.user_sgprs
        for a in range(axis):
            base += self.tgid[a]
        return base if self.tgid[axis] else None


FSSM_RSRC2_OFFSET = 0x138


def launch_abi(fssm: bytes) -> LaunchAbi:
    """COMPUTE_PGM_RSRC2 as stored in the FSSM header (field layout: RDNA2 ISA / PAL)."""
    rsrc2, nx = struct.unpack_from("<2I", fssm, FSSM_RSRC2_OFFSET)
    return LaunchAbi(user_sgprs=(rsrc2 >> 1) & 0x1F,
                     tgid=((rsrc2 >> 7) & 1, (rsrc2 >> 8) & 1, (rsrc2 >> 9) & 1),
                     tidig_comp_cnt=(rsrc2 >> 11) & 3, numthreads_x=nx)


# ---------------------------------------------------------------- reference interpreter
def _u32(x):
    return x & 0xFFFFFFFF


def mem_read_bytes(mem, addr: int, n: int):
    """Little-endian bytes from the dword-addressed reference memory."""
    out = []
    for i in range(n):
        a = addr + i
        out.append((mem.get(a & ~3, 0) >> (8 * (a & 3))) & 0xFF)
    return out


def mem_write_bytes(mem, addr: int, data: bytes):
    """Merge bytes into the dword-addressed reference memory."""
    for i, b in enumerate(data):
        a = addr + i
        w = a & ~3
        sh = 8 * (a & 3)
        old = mem.get(w, 0)
        mem[w] = (old & ~(0xFF << sh)) | (b << sh)


def bytes_to_words(data) -> list:
    return [int.from_bytes(bytes(data[i:i + 4]).ljust(4, b"\0"), "little")
            for i in range(0, len(data), 4)]


def words_to_bytes(words) -> bytes:
    return b"".join(struct.pack("<I", w & 0xFFFFFFFF) for w in words)


def _sx32(x):
    x &= 0xFFFFFFFF
    return x - (1 << 32) if x & 0x80000000 else x


def _f32(bits):
    return struct.unpack("<f", struct.pack("<I", bits & 0xFFFFFFFF))[0]


def _fround(x: float) -> float:
    """Round a Python float to the nearest f32 (host arithmetic step)."""
    return struct.unpack("<f", struct.pack("<f", x))[0]


def _f16(bits):
    return struct.unpack("<e", struct.pack("<H", bits & 0xFFFF))[0]


def _f16_bits(x):
    return struct.unpack("<H", struct.pack("<e", x))[0]


def _f32_to_f16_rtz(bits: int) -> int:
    """Round an f32 bit pattern toward zero to a half, returning 16 bits."""
    bits &= 0xFFFFFFFF
    sign = (bits >> 16) & 0x8000
    exp = (bits >> 23) & 0xFF
    mant = bits & 0x7FFFFF
    if exp == 0xFF:
        return sign | 0x7C00 | (0x200 if mant else 0)
    if exp == 0:
        return sign
    ne = exp - 127 + 15
    if ne >= 0x1F:
        return sign | 0x7C00
    if ne <= 0:
        return sign
    return sign | (ne << 10) | (mant >> 13)


DENORM_F32_MASK = 0x7F800000
DENORM_MANT_MASK = 0x007FFFFF


def flush_denorm(bits: int) -> int:
    """Flush a denormal f32 to signed zero, leaving zero/normal/inf/nan alone."""
    bits &= 0xFFFFFFFF
    if (bits & DENORM_F32_MASK) == 0 and (bits & DENORM_MANT_MASK) != 0:
        return bits & 0x80000000
    return bits


class FpMode:
    """MODE register (HW_REG_MODE).

    Bits [1:0] FP_ROUND (0 nearest-even, 1 +inf, 2 -inf, 3 toward zero);
    bit [2] FP_DENORM[0] (f32), bit [3] FP_DENORM[1] (f16/f64).
    A zero denorm bit means flush-to-zero.  The default here is preserve,
    because a program that never writes MODE gives no evidence of the
    title's dispatch-time value; every accepted FP-mode program writes it.
    """

    def __init__(self, mode: int = 0x0C):
        self.mode = mode & 0xFFFFFFFF

    def write(self, value: int, offset: int, size: int):
        if offset < 0 or size <= 0 or offset + size > 32:
            raise RuntimeError(f"MODE write offset {offset} size {size} out of range")
        mask = ((1 << size) - 1) << offset
        self.mode = (self.mode & ~mask) | ((value << offset) & mask) & 0xFFFFFFFF

    @property
    def round(self) -> int:
        return self.mode & 3

    @property
    def ftz32(self) -> bool:
        return ((self.mode >> 2) & 1) == 0

    def fin(self, bits: int) -> int:
        return flush_denorm(bits) if self.ftz32 else bits & 0xFFFFFFFF

    def fout(self, bits: int) -> int:
        return flush_denorm(bits) if self.ftz32 else bits & 0xFFFFFFFF


def _fbin(name, a, b, fp: FpMode):
    """Exact-nearest f32 add/sub/mul of two raw operands under the MODE bits."""
    if fp.round != 0:
        raise RuntimeError("directed f32 rounding (MODE[1:0]) not modelled")
    fa, fb = _f32(fp.fin(a)), _f32(fp.fin(b))
    r = fa + fb if "add" in name else fa - fb
    return fp.fout(f2u(r))


def _modbits(bits, i, e):
    if e.get("abs", 0) & (1 << i):
        bits &= 0x7FFFFFFF
    if e.get("neg", 0) & (1 << i):
        bits ^= 0x80000000
    return bits


def sdwa_read(bits: int, sel: int, sext: bool, abs_: bool, neg: bool) -> int:
    """Apply the SDWA source select (and its modifier) to one 32-bit operand."""
    bits &= 0xFFFFFFFF
    if sel <= 3:
        x, width = (bits >> (8 * sel)) & 0xFF, 8
    elif sel <= 5:
        x, width = (bits >> (16 * (sel - 4))) & 0xFFFF, 16
    else:
        x, width = bits, 32
    if sext and width < 32 and (x >> (width - 1)) & 1:
        x -= 1 << width
    x &= 0xFFFFFFFF
    if abs_:
        x &= 0x7FFFFFFF
    if neg:
        x ^= 0x80000000
    return x


def sdwa_merge(old: int, new: int, dst_sel: int, dst_unused: int, res16: bool = False) -> int:
    """Write the SDWA result into the selected sub-dword of old.

    A 16-bit result (f16 arithmetic and f16 conversions) is placed at dst_sel;
    a 32-bit result contributes only the selected byte/word of itself.
    """
    if dst_sel <= 3:
        sh, mask, width = 8 * dst_sel, 0xFF, 8
    elif dst_sel <= 5:
        sh, mask, width = 16 * (dst_sel - 4), 0xFFFF, 16
    else:
        return new & 0xFFFFFFFF
    if res16:
        field = (new >> (8 * dst_sel)) & 0xFF if dst_sel <= 3 else new & 0xFFFF
    else:
        field = (new >> sh) & mask
    if dst_unused == 0:          # UNUSED_PAD
        base = 0
    elif dst_unused == 1:        # UNUSED_SEXT
        base = 0xFFFFFFFF if (field >> (width - 1)) & 1 else 0
    elif dst_unused == 2:        # UNUSED_PRESERVE
        base = old
    else:
        raise RuntimeError(f"SDWA dst_unused {dst_unused} not modelled")
    return ((base & ~(mask << sh)) | (field << sh)) & 0xFFFFFFFF


def _fout_bits(x, e, fp: "FpMode | None" = None):
    if e.get("omod") == 1:
        x *= 2.0
    elif e.get("omod") == 2:
        x *= 4.0
    elif e.get("omod") == 3:
        x *= 0.5
    if e.get("clamp"):
        x = max(0.0, min(1.0, x))
    bits = f2u(x)
    return fp.fout(bits) if fp is not None else bits


def _pow2(e: int):
    from fractions import Fraction
    return Fraction(1 << e, 1) if e >= 0 else Fraction(1, 1 << -e)


def _frac_to_f32_bits(x) -> int:
    """Round an exact Fraction to the nearest f32 (RNE), returning its bits."""
    from fractions import Fraction
    if x == 0:
        return 0
    sign = 0x80000000 if x < 0 else 0
    x = -x if x < 0 else x
    e = x.numerator.bit_length() - x.denominator.bit_length()
    if _pow2(e) > x:
        e -= 1
    # subnormal range: clamp the exponent and round at 2^-149
    if e < -126:
        q = x / _pow2(-149)
    else:
        q = x / _pow2(e - 23)
    n = q.numerator // q.denominator
    r = q - n
    if r > Fraction(1, 2) or (r == Fraction(1, 2) and (n & 1)):
        n += 1
    if e < -126:
        if n >= (1 << 23):
            return sign | 0x00800000          # became the smallest normal
        return sign | n
    if n >= (1 << 24):
        n >>= 1
        e += 1
    if e > 127:
        return sign | 0x7F800000
    return sign | ((e + 127) << 23) | (n & 0x7FFFFF)


def fma_bits(a: int, b: int, c: int) -> int:
    """Exact fused f32 multiply-add (single rounding), on raw f32 bit patterns."""
    from fractions import Fraction
    fa, fb, fc = _f32(a), _f32(b), _f32(c)
    if not (math.isfinite(fa) and math.isfinite(fb) and math.isfinite(fc)):
        return f2u(fa * fb + fc)
    return _frac_to_f32_bits(Fraction(fa) * Fraction(fb) + Fraction(fc))


def _nomods(e):
    return not any(e.get(k) for k in ("abs", "opsel", "clamp", "omod", "neg"))


FLOAT_MOD_OK = {"v_add_f32_e32", "v_add_f32_e64", "v_fmac_f32_e32",
                "v_sub_f32_e32", "v_subrev_f32_e32",
                "v_mul_f32_e32", "v_mul_legacy_f32_e32", "v_min_f32_e32",
                "v_max_f32_e32", "v_fma_f32", "v_cvt_f32_u32_e32",
                "v_cvt_f32_u32_e64", "v_cvt_f32_i32_e32",
                "v_cvt_u32_f32_e32", "v_cvt_i32_f32_e32", "v_fma_mix_f32",
                "v_log_f32_e64",
                "v_sub_f32_e64", "v_subrev_f32_e64",
                "v_min_f32_e64", "v_max_f32_e64",
                "v_fmac_f32_e64", "v_mul_f32_e64",
                "v_mul_legacy_f32_e64", "v_mac_f32_e64",
                "v_mad_f32", "v_mad_legacy_f32",
                "v_cndmask_b32_e64",
                "v_rcp_f32_e64", "v_rcp_iflag_f32_e64",
                "v_rsq_f32_e64", "v_sqrt_f32_e64"}


def fp_class_bit(bits):
    """AMD v_cmp_class_f32 raw class bit for one float32 bit pattern."""
    exponent = (bits >> 23) & 255
    fraction = bits & 0x7FFFFF
    negative = bool(bits >> 31)
    if exponent == 255:
        return (2 if fraction & 0x400000 else 1) if fraction else (4 if negative else 512)
    if exponent == 0:
        return (16 if negative else 128) if fraction else (32 if negative else 64)
    return 8 if negative else 256


def cmp_cond(name, a, b):
    """Evaluate a VOPC/VOP3 compare mnemonic on raw 32-bit operands."""
    if "cmp_f_" in name:
        return False
    if "cmp_t_" in name or "cmp_tru_" in name:
        return True
    if name == "v_cmp_class_f32_e64":
        return bool(fp_class_bit(a) & b)
    if "_f32" in name:
        a, b = _f32(a), _f32(b)
    elif "_i32" in name:
        a, b = _sx32(a), _sx32(b)
    elif "_i16" in name:
        a = (a & 0xFFFF) - 0x10000 if a & 0x8000 else a & 0xFFFF
        b = (b & 0xFFFF) - 0x10000 if b & 0x8000 else b & 0xFFFF
    elif "_u16" in name:
        a, b = a & 0xFFFF, b & 0xFFFF
    # Negated forms must precede the positive token ("neq" contains "eq").
    for token, op in (("neq", lambda x, y: not (x == y)), ("nge", lambda x, y: not (x >= y)),
                      ("ngt", lambda x, y: not (x > y)), ("nle", lambda x, y: not (x <= y)),
                      ("nlg", lambda x, y: not (x != y)), ("nlt", lambda x, y: not (x < y)),
                      ("lt", lambda x, y: x < y), ("le", lambda x, y: x <= y),
                      ("lg", lambda x, y: x != y), ("gt", lambda x, y: x > y),
                      ("ge", lambda x, y: x >= y), ("eq", lambda x, y: x == y),
                      ("ne", lambda x, y: x != y)):
        if token in name:
            return op(a, b)
    raise RuntimeError(f"compare {name} not modelled")


class Interpreter:
    """Executes decoded instructions one lane at a time (no cross-lane ops are supported).

    memory: dict[address] -> dword. images: dict[base_address] -> Image.
    The 8-dword descriptor layout used here is interpreter-local (base, width, height);
    the shader treats descriptors as opaque, so only round-tripping matters.
    """

    def __init__(self, insts, abi: LaunchAbi, memory, images, user_data):
        self.insts, self.abi, self.mem, self.images, self.user = insts, abi, memory, images, user_data
        self.fp = FpMode()

    def _read(self, s, v, o: Opnd):
        if o.kind == "sgpr":
            bits = s[o.value]
        elif o.kind == "vgpr":
            bits = v[o.value]
        elif o.kind == "null" or (o.kind == "special" and o.value == 125):
            bits = 0
        elif o.kind == "special":
            raise RuntimeError(f"scalar interpreter lacks {o.text()}")
        else:
            bits = o.value
        if o.sdwa is not None:
            sel, sext, abs_, neg, _kind = o.sdwa
            return sdwa_read(bits, sel, sext, abs_, neg)
        return bits

    def run_lane(self, gid, tid):
        s = [0] * 106
        v = [0] * 256
        for i, val in enumerate(self.user):
            s[i] = val
        for axis in range(3):
            r = self.abi.tgid_sgpr(axis)
            if r is not None:
                s[r] = gid[axis]
        for axis in range(self.abi.tidig_comp_cnt + 1):
            v[axis] = tid[axis]
        for ins in self.insts:
            n = ins.name
            sdwa_dst = ins.extra.get("sdwa_dst")
            prev = v[ins.dst[1]] if sdwa_dst and ins.dst and ins.dst[0] == "vgpr" else 0
            if ins.enc == "SOPP":
                continue
            if n == "s_mov_b32":
                s[ins.dst[1]] = self._read(s, v, ins.srcs[0])
            elif n == "s_setreg_imm32_b32":
                hid, off, size, val = (ins.extra[k] for k in
                                       ("hwreg", "hwreg_off", "hwreg_size", "value"))
                if hid == 1:
                    self.fp.write(val, off, size)
                elif hid not in (20, 21):
                    raise RuntimeError(f"interpreter lacks s_setreg {ins.extra['hwreg_text']}")
            elif ins.enc == "SMEM":
                addr = s[ins.extra["sbase"]] | (s[ins.extra["sbase"] + 1] << 32)
                addr += ins.extra["imm"]
                for k in range(ins.dst[2]):
                    s[ins.dst[1] + k] = self.mem[addr + 4 * k]
            elif n == "v_mov_b32_e32":
                v[ins.dst[1]] = self._read(s, v, ins.srcs[0])
            elif n == "v_add_nc_u32_e32":
                v[ins.dst[1]] = _u32(self._read(s, v, ins.srcs[0]) + self._read(s, v, ins.srcs[1]))
            elif n == "v_lshlrev_b32_e32":
                v[ins.dst[1]] = _u32(self._read(s, v, ins.srcs[1]) << (self._read(s, v, ins.srcs[0]) & 31))
            elif n == "v_lshl_add_u32":
                a, b, c = (self._read(s, v, x) for x in ins.srcs)
                v[ins.dst[1]] = _u32((a << (b & 31)) + c)
            elif n == "image_store":
                e = ins.extra
                desc = s[e["srsrc"]:e["srsrc"] + 8]
                img = self.images[desc[0]]
                if desc[1] != img.width or desc[2] != img.height:
                    raise RuntimeError("descriptor does not match image")
                a0 = e["addrs"][0]
                x, y = v[a0], v[a0 + 1]
                if x < img.width and y < img.height:      # hardware drops out-of-range stores
                    img.texels[y][x] = tuple(v[e["vdata"] + k] for k in range(4))
            elif n == "s_endpgm":
                return
            else:
                raise RuntimeError(f"interpreter lacks {n}")
            if sdwa_dst:
                sel, unused = sdwa_dst
                v[ins.dst[1]] = sdwa_merge(prev, v[ins.dst[1]], sel, unused,
                                           ins.extra.get("res16", False))


@dataclass
class Image:
    width: int
    height: int
    texels: list
    fmt: int = 0
    view: str = "float"

    @classmethod
    def filled(cls, w, h, rgba_bits, fmt=0, view="float"):
        return cls(w, h, [[tuple(rgba_bits) for _ in range(w)] for _ in range(h)],
                   fmt=fmt, view=view)

    @classmethod
    def pattern(cls, w, h, fmt=0, view="float"):
        """Deterministic source texture; must match d3d12_run.cpp.

        For a uint/sint view the same dwords are filled with integer-valued
        texels (100 + y*W + x, ...), which is what the D3D12 runner does.
        """
        if view == "uint":
            def comp(x, y):
                return (100 + y * w + x, 200 + x, 300 + y, 1)
        elif view == "sint":
            def comp(x, y):
                return (-(100 + y * w + x) & 0xFFFFFFFF,
                        -(200 + x) & 0xFFFFFFFF, -(300 + y) & 0xFFFFFFFF,
                        1)
        elif view == "half":
            # R16G16B16A16_FLOAT source: the proof values are exact in f16, so
            # the CPU stores the equivalent f32 bits and d16 packs them back.
            def comp(x, y):
                return (f2u(float(1 + y * w + x)), f2u(float(2 + x)),
                        f2u(float(3 + y)), f2u(1.0))
        else:
            def comp(x, y):
                return (0x3F800000 + y * w + x, 0x40000000 + x,
                        0x40400000 + y, 0x3F800000)
        return cls(w, h, [[comp(x, y) for x in range(w)] for y in range(h)],
                   fmt=fmt, view=view)

    def sample(self, u_bits: int, v_bits: int, lod_bits: int, filt: int):
        """Point/bilinear sample with CLAMP addressing, matching D3D D3D12.

        Only mip 0 exists in the proof harness (the bound texture has one mip),
        so the LOD selects mip 0.  `filt`: 0 = point, 1 = bilinear.
        """
        u, v = _f32(u_bits), _f32(v_bits)
        if math.isnan(u) or math.isnan(v):
            return (0, 0, 0, 0)
        # CLAMP address mode: clamp the normalized coordinate to [0,1] and the
        # resulting texel index to the texture bounds.
        u = min(max(u, 0.0), 1.0)
        v = min(max(v, 0.0), 1.0)
        fx = _fround(u * self.width)
        fy = _fround(v * self.height)
        if filt == 0:
            x = min(int(_fround(fx * 256.0)) >> 8, self.width - 1)
            y = min(int(_fround(fy * 256.0)) >> 8, self.height - 1)
            return tuple(self.texels[y][x])
        # bilinear: sample at (u*W - 0.5); 8-bit fixed-point weights, matching
        # the D3D "at least 8 bits of sub-texel precision" rule.
        sx = _fround(fx - 0.5)
        sy = _fround(fy - 0.5)
        x0, y0 = math.floor(sx), math.floor(sy)
        wx = int(_fround(_fround(sx - x0) * 256.0))
        wy = int(_fround(_fround(sy - y0) * 256.0))
        wx = min(wx, 255)
        wy = min(wy, 255)
        x0c = min(max(x0, 0), self.width - 1)
        x1c = min(max(x0 + 1, 0), self.width - 1)
        y0c = min(max(y0, 0), self.height - 1)
        y1c = min(max(y0 + 1, 0), self.height - 1)
        t00, t01 = self.texels[y0c][x0c], self.texels[y0c][x1c]
        t10, t11 = self.texels[y1c][x0c], self.texels[y1c][x1c]
        # D3D bilinear for float formats: 8-bit fixed-point weights, the four
        # products summed at full precision and rounded once to f32.  The exact
        # sum fits in a double (24-bit mantissa x 16-bit weight), so the Python
        # double result is exact and struct.pack rounds once (RNE).
        w00 = (256 - wx) * (256 - wy)
        w01 = wx * (256 - wy)
        w10 = (256 - wx) * wy
        w11 = wx * wy
        out = []
        for c in range(4):
            v = (_f32(t00[c]) * w00 + _f32(t01[c]) * w01 +
                 _f32(t10[c]) * w10 + _f32(t11[c]) * w11) / 65536.0
            out.append(f2u(v))
        return tuple(out)

    def gather(self, u_bits: int, v_bits: int, channel: int):
        """2x2 gather at mip 0 with EDGE CLAMP (declared approximation).

        This mirrors the HLSL lowering (four texel fetches at the rounded base
        coordinate).  It is exact for a CLAMP sampler on a single-mip resource;
        it does NOT reproduce wrap/mirror addressing at the border.
        """
        u, v = _f32(u_bits), _f32(v_bits)
        if math.isnan(u) or math.isnan(v):
            return (0, 0, 0, 0)
        fx = _fround(u * self.width)
        fy = _fround(v * self.height)
        sx = _fround(fx - 0.5)
        sy = _fround(fy - 0.5)
        x0, y0 = math.floor(sx), math.floor(sy)

        def tex(x, y):
            x = min(max(x, 0), self.width - 1)
            y = min(max(y, 0), self.height - 1)
            return self.texels[y][x][channel]

        # Gather order: (x0,y1) (x1,y1) (x1,y0) (x0,y0).
        return (tex(x0, y0 + 1), tex(x0 + 1, y0 + 1),
                tex(x0 + 1, y0), tex(x0, y0))


def decode_sampler_descriptor(values) -> dict:
    """Decode the validated gfx10 S# subset (SQ_IMG_SAMP_WORD0..3).

    The shipped mipmap/DoF/TAA samplers build this descriptor in SGPRs with
    s_mov/s_movk.  Only the point+clamp form is accepted; every other field is
    refused with the exact value so the next form is explicit, never guessed.

      word0 0x00000092: CLAMP_X=2, CLAMP_Y=2, CLAMP_Z=2 (clamp), no aniso,
                        no compare/truncate/degamma bits.
      word1 0x00C00000: MIN_LOD=0, MAX_LOD=0xC00 (12.0 in 1/256 units),
                        LOD_BIAS=0 (signed 8-bit fraction).
      word2 0x14500000: MAG/MIN/Z/MIP filters = 0 (point); the upper bits are
                        the title's values (not interpreted for 2D point).
      word3 0x00000000: no border-colour/compare extras.
    """
    if len(values) != 4:
        raise ValueError(f"sampler descriptor has {len(values)} dwords, expected 4")
    s0, s1, s2, s3 = (int(v) & 0xFFFFFFFF for v in values)
    clamp = [s0 & 7, (s0 >> 3) & 7, (s0 >> 6) & 7]
    max_aniso_ratio = (s0 >> 9) & 7
    compare = (s0 >> 12) & 7
    if s0 & (1 << 15):
        raise ValueError(f"S# word0 0x{s0:08x}: FORCE_UNNORMALIZED has no D3D12 equivalent")
    if any(c > 3 for c in clamp):
        raise ValueError(f"S# word0 0x{s0:08x}: clamp {clamp} uses a border mode whose "
                         "colour-table entry is not in the S#")
    min_lod = s1 & 0xFFF
    max_lod = (s1 >> 12) & 0xFFF
    bias = (s1 >> 24) & 0xFF
    if bias & 0x80:
        bias -= 256
    if max_lod < min_lod:
        raise ValueError(f"S# word1 0x{s1:08x}: MAX_LOD < MIN_LOD")
    mag, mn = (s2 >> 20) & 3, (s2 >> 22) & 3
    zf, mip = (s2 >> 24) & 3, (s2 >> 26) & 3
    anisotropic = mag >= 2 or mn >= 2
    d3d_filter = 0x55 if anisotropic else (((mn & 1) << 4) | ((mag & 1) << 2) | (mip & 1))
    if compare:
        d3d_filter |= 0x80       # D3D12 comparison-filter bit
    if ((s3 >> 30) & 3) == 3:
        raise ValueError(f"S# word3 0x{s3:08x}: BORDER_COLOR_TYPE REGISTER needs the "
                         "border-colour table")
    return {
        "values": [s0, s1, s2, s3],
        "min_lod": min_lod / 256.0,
        "max_lod": max_lod / 256.0,
        "lod_bias": bias / 256.0,
        "filters": {"mag": mag, "min": mn, "z": zf, "mip": mip},
        # GFX clamp 0/1/2/3 -> D3D12 WRAP/MIRROR/CLAMP/MIRROR_ONCE
        "address": {"u": clamp[0] + 1, "v": clamp[1] + 1, "w": clamp[2] + 1},
        "d3d_filter": d3d_filter,
        "clamp": clamp,
        "comparison": compare != 0,
        # GFX compare 1..7 -> D3D12 2..8; 0 means a non-comparison sampler.
        "comparison_func": (compare + 1) if compare else 1,
        "max_aniso": min(1 << max_aniso_ratio, 16) if anisotropic else 1,
    }


class WaveInterpreter:
    """One wave32 (32 lanes) with EXEC, VCC and SCC.

    Scalar registers are wave-uniform and executed once per wave; vector writes
    are predicated by EXEC. Comparisons build their mask with the same rule the
    HLSL translation uses: ballot(cond && lane active). There are no cross-lane
    ops yet other than v_readfirstlane, which uses the lowest active lane.
    """

    def __init__(self, insts, abi: LaunchAbi, memory, images, user, shared=None,
                 sampler_filter=None, lds_bytes=None):
        self.insts, self.abi, self.mem, self.images, self.user = insts, abi, memory, images, user
        self.by_off = {i.offset: i for i in insts}
        self.fp = FpMode()
        self.lds = shared if shared is not None else {}
        self.lds_bytes = lds_bytes
        self.sampler_filter = sampler_filter   # None = the shader's S#, else 0/1

    # --- register reads ---------------------------------------------------
    @staticmethod
    def _sval(o: Opnd, s, vcc, exec_, scc):
        if o.kind == "sgpr":
            return s[o.value]
        if o.kind in ("const", "literal"):
            return o.value & 0xFFFFFFFF
        if o.kind == "special":
            if o.value == 106: return vcc
            if o.value == 107: return 0
            if o.value == 126: return exec_
            if o.value == 127: return 0
            if o.value == 125: return 0
            if o.value == 124: return s[124]
            if o.value == 251: return int(vcc == 0)
            if o.value == 252: return int(exec_ == 0)
            if o.value == 253: return scc
        raise RuntimeError(f"wave interpreter lacks source {o.text()}")

    @classmethod
    def _sval64(cls, o: Opnd, s, vcc, exec_, scc):
        if o.kind == "sgpr":
            return s[o.value], s[o.value + 1]
        if o.kind == "special":
            if o.value == 106: return vcc, 0
            if o.value == 126: return exec_, 0
            if o.value == 125: return 0, 0
        return cls._sval(o, s, vcc, exec_, scc), 0

    @classmethod
    def _vval(cls, o: Opnd, v, lane, s, vcc, exec_, scc):
        if o.kind == "vgpr":
            bits = v[lane][o.value]
        else:
            bits = cls._sval(o, s, vcc, exec_, scc)
        if o.sdwa is not None:
            sel, sext, abs_, neg, _kind = o.sdwa
            return sdwa_read(bits, sel, sext, abs_, neg)
        return bits

    @staticmethod
    def _sx32(x):
        x &= 0xFFFFFFFF
        return x - (1 << 32) if x & 0x80000000 else x

    # --- execution --------------------------------------------------------
    def run_wave(self, gid, tids, preload=None):
        for _ in self.run_wave_steps(gid, tids, preload):
            pass

    def run_wave_steps(self, gid, tids, preload=None):
        s = [0] * 128
        v = [[0] * 256 for _ in range(len(tids))]
        for i, val in enumerate(self.user):
            s[i] = val
        if preload:
            for reg, val in preload.items():
                v[0][reg] = val
        for axis in range(3):
            r = self.abi.tgid_sgpr(axis)
            if r is not None:
                s[r] = gid[axis]
        for lane, tid in enumerate(tids):
            for axis in range(self.abi.tidig_comp_cnt + 1):
                v[lane][axis] = tid[axis]
        exec_, vcc, scc = (1 << len(tids)) - 1, 0, 0
        pc, steps = 0, 0
        while True:
            steps += 1
            if steps > 100000:
                raise RuntimeError("wave interpreter: step limit")
            ins = self.by_off.get(pc)
            if ins is None:
                raise RuntimeError(f"wave interpreter: no instruction at +0x{pc:x}")
            n, e = ins.name, ins.extra
            nxt = pc + ins.size

            if ins.enc == "SOPP":
                if n == "s_endpgm":
                    self.last_v, self.last_s, self.last_exec = v, s, exec_
                    return
                if n == "s_branch":
                    pc = nxt + 4 * e["simm16"]
                    continue
                if n == "s_barrier":
                    pc = nxt
                    yield ins.offset
                    continue
                if n.startswith("s_cbranch"):
                    target = nxt + 4 * e["simm16"]
                    if n == "s_cbranch_scc0":   taken = scc == 0
                    elif n == "s_cbranch_scc1": taken = scc != 0
                    elif n == "s_cbranch_vccz": taken = vcc == 0
                    elif n == "s_cbranch_vccnz": taken = vcc != 0
                    elif n == "s_cbranch_execz": taken = exec_ == 0
                    elif n == "s_cbranch_execnz": taken = exec_ != 0
                    else: raise RuntimeError(f"wave interpreter lacks {n}")
                    pc = target if taken else nxt
                    continue
                pc = nxt
                continue

            if ins.enc == "SOP1":
                d = ins.dst[1]
                src = ins.srcs[0]
                if n == "s_mov_b32":
                    val = self._sval(src, s, vcc, exec_, scc)
                    if ins.dst[0] == "sgpr":
                        s[d] = val
                    elif ins.dst[0] == "special":
                        if d == 106: vcc = val
                        elif d == 126: exec_ = val
                        elif d != 125: raise RuntimeError(f"wave interpreter: write {SPECIAL_REG.get(d)}")
                    else:
                        raise RuntimeError(f"wave interpreter: dst {ins.dst[0]}")
                elif n == "s_mov_b64":
                    a0, a1 = self._sval64(src, s, vcc, exec_, scc)
                    if ins.dst[0] == "sgpr":
                        s[d], s[d + 1] = a0, a1
                    elif ins.dst[0] == "special":
                        if d == 106: vcc = a0
                        elif d == 126: exec_ = a0
                        elif d != 125: raise RuntimeError(f"wave interpreter: write {SPECIAL_REG.get(d)}")
                    else:
                        raise RuntimeError(f"wave interpreter: dst {ins.dst[0]}")
                elif n in ("s_and_saveexec_b64", "s_or_saveexec_b64", "s_xor_saveexec_b64",
                           "s_and_saveexec_b32", "s_or_saveexec_b32", "s_xor_saveexec_b32",
                           "s_andn2_saveexec_b32"):
                    is32 = n.endswith("_b32")
                    slo = self._sval(src, s, vcc, exec_, scc)
                    old = exec_
                    if is32:
                        s[d] = old
                    else:
                        s[d], s[d + 1] = old, 0
                    if n.startswith("s_andn2"): exec_ = old & ~slo
                    elif n.startswith("s_and"): exec_ = old & slo
                    elif n.startswith("s_or"): exec_ = old | slo
                    else: exec_ = old ^ slo
                elif n == "s_not_b64":
                    lo, hi = self._sval64(src, s, vcc, exec_, scc)
                    if ins.dst[0] == "sgpr":
                        s[d], s[d + 1] = _u32(~lo), _u32(~hi)
                    elif ins.dst[0] == "special":
                        if d == 106:
                            vcc = _u32(~lo)
                        elif d == 126:
                            exec_ = _u32(~lo)
                        elif d != 125:
                            raise RuntimeError(f"wave interpreter: write {SPECIAL_REG.get(d)}")
                    else:
                        raise RuntimeError(f"wave interpreter: dst {ins.dst[0]}")
                elif n in ("s_bitset0_b32", "s_bitset1_b32"):
                    a = self._sval(src, s, vcc, exec_, scc) & 31
                    if n == "s_bitset0_b32":
                        s[d] = _u32(s[d] & ~(1 << a))
                    else:
                        s[d] = _u32(s[d] | (1 << a))
                elif n in ("s_bcnt1_i32_b64", "s_ff1_i32_b64"):
                    lo, hi = self._sval64(src, s, vcc, exec_, scc)
                    v64 = (hi << 32) | lo
                    if n == "s_bcnt1_i32_b64":
                        s[d] = _u32(v64.bit_count())
                    else:
                        s[d] = _u32((v64 & -v64).bit_length() - 1 if v64 else -1)
                elif n in ("s_not_b32", "s_bcnt0_i32_b32", "s_bcnt1_i32_b32",
                           "s_ff0_i32_b32", "s_ff1_i32_b32", "s_flbit_i32_b32",
                           "s_flbit_i32", "s_abs_i32", "s_brev_b32"):
                    a = self._sval(src, s, vcc, exec_, scc)
                    if n == "s_not_b32":
                        r = ~a
                    elif n == "s_bcnt0_i32_b32":
                        r = (~a & 0xFFFFFFFF).bit_count()
                    elif n == "s_bcnt1_i32_b32":
                        r = a.bit_count()
                    elif n == "s_ff0_i32_b32":
                        z = ~a & 0xFFFFFFFF
                        r = (z & -z).bit_length() - 1 if z else -1
                    elif n == "s_ff1_i32_b32":
                        r = (a & -a).bit_length() - 1 if a else -1
                    elif n == "s_flbit_i32_b32":
                        r = 31 - (a.bit_length() - 1) if a else -1
                    elif n == "s_flbit_i32":
                        x = a ^ (0xFFFFFFFF if a & 0x80000000 else 0)
                        r = 31 - (x.bit_length() - 1) if x else -1
                    elif n == "s_brev_b32":
                        r = int(f"{a & 0xFFFFFFFF:032b}"[::-1], 2)
                    else:
                        r = abs(self._sx32(a))
                    s[d] = _u32(r)
                elif n in ("s_wqm_b32", "s_wqm_b64"):
                    val = self._sval(src, s, vcc, exec_, scc)
                    out = 0
                    for q in range(0, 32, 4):
                        if val & (0xF << q):
                            out |= 0xF << q
                    if ins.dst[0] == "special":
                        if d == 126: exec_ = out
                        elif d == 106: vcc = out
                        elif d != 125: raise RuntimeError(f"wave interpreter: write {SPECIAL_REG.get(d)}")
                    else:
                        s[d] = out
                        if not n.endswith("_b32"):
                            s[d + 1] = 0
                elif n in ("s_swappc_b64", "s_getpc_b64"):
                    # Return-address bookkeeping at entry only; no reachable
                    # consumer in the accepted subset reads these registers.
                    if ins.dst[0] == "sgpr":
                        s[d], s[d + 1] = 0, 0
                else:
                    raise RuntimeError(f"wave interpreter lacks {n}")
                pc = nxt
                continue

            if ins.enc == "SOP2":
                d = ins.dst[1]
                a, b = ins.srcs
                if n in ("s_and_b64", "s_or_b64", "s_xor_b64", "s_andn2_b64", "s_orn2_b64",
                         "s_nand_b64", "s_nor_b64", "s_xnor_b64"):
                    alo, ahi = self._sval64(a, s, vcc, exec_, scc)
                    blo, bhi = self._sval64(b, s, vcc, exec_, scc)
                    op = {"s_and_b64": lambda x, y: x & y,
                          "s_or_b64": lambda x, y: x | y,
                          "s_xor_b64": lambda x, y: x ^ y,
                          "s_andn2_b64": lambda x, y: x & ~y,
                          "s_orn2_b64": lambda x, y: x | ~y,
                          "s_nand_b64": lambda x, y: ~(x & y),
                          "s_nor_b64": lambda x, y: ~(x | y),
                          "s_xnor_b64": lambda x, y: ~(x ^ y)}[n]
                    s[d], s[d + 1] = _u32(op(alo, blo)), _u32(op(ahi, bhi))
                elif n in ("s_lshl_b64", "s_lshr_b64", "s_ashr_i64"):
                    alo, ahi = self._sval64(a, s, vcc, exec_, scc)
                    sh = self._sval(b, s, vcc, exec_, scc) & 63
                    v64 = (ahi << 32) | alo
                    if n == "s_lshl_b64":
                        r = (v64 << sh) & ((1 << 64) - 1)
                    elif n == "s_lshr_b64":
                        r = v64 >> sh
                    else:
                        sv = v64 - (1 << 64) if v64 & (1 << 63) else v64
                        r = (sv >> sh) & ((1 << 64) - 1)
                    s[d], s[d + 1] = r & 0xFFFFFFFF, (r >> 32) & 0xFFFFFFFF
                elif n == "s_cselect_b32":
                    s[d] = self._sval(a, s, vcc, exec_, scc) if scc else \
                           self._sval(b, s, vcc, exec_, scc)
                else:
                    av = self._sval(a, s, vcc, exec_, scc)
                    bv = self._sval(b, s, vcc, exec_, scc)
                    if n == "s_add_u32": s[d] = _u32(av + bv)
                    elif n == "s_sub_u32": s[d] = _u32(av - bv)
                    elif n == "s_add_i32": s[d] = _u32(self._sx32(av) + self._sx32(bv))
                    elif n == "s_sub_i32": s[d] = _u32(self._sx32(av) - self._sx32(bv))
                    elif n == "s_mul_i32": s[d] = _u32(self._sx32(av) * self._sx32(bv))
                    elif n == "s_mul_hi_u32": s[d] = _u32((av * bv) >> 32)
                    elif n == "s_mul_hi_i32": s[d] = _u32((self._sx32(av) * self._sx32(bv)) >> 32)
                    elif n == "s_addc_u32":
                        r = av + bv + scc
                        s[d] = _u32(r)
                        scc = 1 if r > 0xFFFFFFFF else 0
                    elif n == "s_subb_u32":
                        r = av - bv - scc
                        s[d] = _u32(r)
                        scc = 1 if r < 0 else 0
                    elif n == "s_absdiff_i32":
                        s[d] = _u32(abs(self._sx32(av) - self._sx32(bv)))
                    elif n == "s_and_b32": s[d] = av & bv
                    elif n == "s_or_b32": s[d] = av | bv
                    elif n == "s_xor_b32": s[d] = av ^ bv
                    elif n == "s_lshl_b32": s[d] = _u32(av << (bv & 31))
                    elif n == "s_lshr_b32": s[d] = av >> (bv & 31)
                    elif n == "s_ashr_i32": s[d] = _u32(self._sx32(av) >> (bv & 31))
                    elif n == "s_min_i32": s[d] = _u32(min(self._sx32(av), self._sx32(bv)))
                    elif n == "s_max_i32": s[d] = _u32(max(self._sx32(av), self._sx32(bv)))
                    elif n == "s_min_u32": s[d] = min(av, bv)
                    elif n == "s_max_u32": s[d] = max(av, bv)
                    else: raise RuntimeError(f"wave interpreter lacks {n}")
                pc = nxt
                continue

            if ins.enc == "SOPC":
                if n in SOPC_PAIR:
                    alo, ahi = self._sval64(ins.srcs[0], s, vcc, exec_, scc)
                    blo, bhi = self._sval64(ins.srcs[1], s, vcc, exec_, scc)
                    eq = (alo == blo and ahi == bhi)
                    scc = int(eq if n == "s_cmp_eq_u64" else not eq)
                    pc = nxt
                    continue
                a, b = (self._sval(x, s, vcc, exec_, scc) for x in ins.srcs)
                sx = self._sx32
                scc = int({"s_cmp_eq_i32": sx(a) == sx(b), "s_cmp_lg_i32": sx(a) != sx(b),
                           "s_cmp_gt_i32": sx(a) > sx(b), "s_cmp_ge_i32": sx(a) >= sx(b),
                           "s_cmp_lt_i32": sx(a) < sx(b), "s_cmp_le_i32": sx(a) <= sx(b),
                           "s_cmp_eq_u32": a == b, "s_cmp_lg_u32": a != b,
                           "s_cmp_gt_u32": a > b, "s_cmp_ge_u32": a >= b,
                           "s_cmp_lt_u32": a < b, "s_cmp_le_u32": a <= b}[n])
                pc = nxt
                continue

            if ins.enc == "SOPK":
                simm = e["simm16"]
                sx = simm - 0x10000 if simm & 0x8000 else simm
                d = ins.dst[1]
                if n == "s_movk_i32":
                    s[d] = _u32(sx)
                elif n == "s_addk_i32":
                    s[d] = _u32(s[d] + sx)
                elif n == "s_mulk_i32":
                    s[d] = _u32(s[d] * sx)
                elif n == "s_setreg_imm32_b32":
                    hid, off, size, val = (e[k] for k in
                                           ("hwreg", "hwreg_off", "hwreg_size", "value"))
                    if hid == 1:
                        self.fp.write(val, off, size)
                    elif hid not in (20, 21):
                        raise RuntimeError(f"wave interpreter lacks {e['hwreg_text']}")
                elif n != "s_waitcnt_vscnt":
                    raise RuntimeError(f"wave interpreter lacks {n}")
                pc = nxt
                continue

            if ins.enc == "SMEM":
                if e.get("buffer"):
                    base = s[e["sbase"]] | ((s[e["sbase"] + 1] & 0xFFFF) << 32)
                    off = s[e["soffset"]] if e.get("soffset") is not None else 0
                    addr = base + off + e["imm"]
                else:
                    base = s[e["sbase"]] | (s[e["sbase"] + 1] << 32)
                    off = s[e["soffset"]] if e.get("soffset") is not None else 0
                    addr = base + off + e["imm"]
                for k in range(ins.dst[2]):
                    s[ins.dst[1] + k] = self.mem[addr + 4 * k]
                pc = nxt
                continue

            if ins.enc in ("VOP1", "VOP2", "VOP3", "VOPC", "VOP3P"):
                if n == "v_nop":
                    pc = nxt
                    continue
                if e.get("interp"):
                    raise RuntimeError(
                        f"wave interpreter: {n} needs the parameter-cache words "
                        "(P10/P20/P0) for its attribute, which are not modelled")
                if n in VOP3P_HALF_MIX:
                    raise RuntimeError(
                        f"wave interpreter: {n} is a packed half-precision mixed "
                        "FMA; HLSL f16 arithmetic has different rounding and no "
                        "bit-exact rule is established")
                if n in VOP3_NO_RULE:
                    raise RuntimeError(f"wave interpreter lacks {n}: {VOP3_NO_RULE[n]}")
                if "_f16" in n and (n.startswith("v_cmp") or e.get("core") in SDWA_F16_ARITH):
                    raise RuntimeError(f"wave interpreter: 16-bit {n} not modelled")
                if n == "v_readfirstlane_b32":
                    active = exec_ & ((1 << len(tids)) - 1)
                    if not active:
                        raise RuntimeError("v_readfirstlane with empty exec")
                    src = ins.srcs[0]
                    lane = (active & -active).bit_length() - 1
                    s[ins.dst[1]] = self._vval(src, v, lane, s, vcc, exec_, scc)
                    pc = nxt
                    continue
                if n.startswith("v_cmp"):
                    mask = 0
                    for lane in range(len(tids)):
                        if not (exec_ >> lane) & 1:
                            continue
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        b = self._vval(ins.srcs[1], v, lane, s, vcc, exec_, scc)
                        if "_f32" in n and n != "v_cmp_class_f32_e64":
                            a = self.fp.fin(_modbits(a, 0, e))
                            b = self.fp.fin(_modbits(b, 1, e))
                        elif n != "v_cmp_class_f32_e64" and not _nomods(e):
                            raise RuntimeError("integer compare with float modifiers")
                        if cmp_cond(n, a, b):
                            mask |= 1 << lane
                    if n.startswith("v_cmpx_"):
                        exec_ = mask
                    elif ins.dst[0] == "sgpr":
                        s[ins.dst[1]] = mask
                        if ins.dst[2] == 2:
                            s[ins.dst[1] + 1] = 0
                    else:
                        vcc = mask
                    pc = nxt
                    continue
                if not _nomods(e) and n not in FLOAT_MOD_OK:
                    raise RuntimeError(f"modifiers on {n} not modelled")
                for lane in range(len(tids)):
                    if not (exec_ >> lane) & 1:
                        continue
                    prev = v[lane][ins.dst[1]] if e.get("sdwa_dst") else 0
                    if n == "v_mov_b32_e32":
                        v[lane][ins.dst[1]] = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                    elif n == "v_lshl_add_u32":
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32((a << (b & 31)) + c)
                    elif n == "v_add_nc_u32_e32":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32(a + b)
                    elif n == "v_mul_lo_u32":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32(a * b)
                    elif n in ("v_cvt_f32_ubyte0_e32", "v_cvt_f32_ubyte1_e32",
                               "v_cvt_f32_ubyte2_e32", "v_cvt_f32_ubyte3_e32"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        shift = {"v_cvt_f32_ubyte0_e32": 0, "v_cvt_f32_ubyte1_e32": 8,
                                 "v_cvt_f32_ubyte2_e32": 16, "v_cvt_f32_ubyte3_e32": 24}[n]
                        v[lane][ins.dst[1]] = _fout_bits(float((a >> shift) & 0xFF), e, self.fp)
                    elif n == "v_cvt_f16_f32_e32":
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        v[lane][ins.dst[1]] = _f16_bits(_f32(self.fp.fin(_modbits(a, 0, e))))
                    elif n in ("v_cvt_f32_f16_e32", "v_cvt_f32_f16_e64"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        v[lane][ins.dst[1]] = _fout_bits(_f16(a & 0xFFFF), e, self.fp)
                    elif n == "v_log_f32_e64":
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        x = _f32(self.fp.fin(_modbits(a, 0, e)))
                        r = float("-inf") if x == 0.0 else (float("nan") if x < 0.0 or math.isnan(x) else math.log2(x))
                        v[lane][ins.dst[1]] = _fout_bits(r, e, self.fp)
                    elif n in ("v_fract_f32_e32", "v_fract_f32_e64", "v_trunc_f32_e32",
                               "v_ceil_f32_e32",
                               "v_rndne_f32_e32", "v_floor_f32_e32",
                               "v_exp_f32_e32", "v_log_f32_e32",
                               "v_trunc_f32_e64", "v_exp_f32_e64"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        fa = _f32(self.fp.fin(_modbits(a, 0, e)))
                        if n in ("v_fract_f32_e32", "v_fract_f32_e64"):
                            r = fa - math.floor(fa)
                        elif n in ("v_trunc_f32_e32", "v_trunc_f32_e64"): r = math.trunc(fa)
                        elif n == "v_ceil_f32_e32":  r = math.ceil(fa)
                        elif n == "v_floor_f32_e32": r = math.floor(fa)
                        elif n == "v_rndne_f32_e32": r = round(fa)
                        elif n in ("v_exp_f32_e32", "v_exp_f32_e64"): r = 2.0 ** fa
                        else:                        r = math.log2(fa) if fa > 0 else float("-inf")
                        v[lane][ins.dst[1]] = _fout_bits(r, e, self.fp)
                    elif n == "v_not_b32_e32":
                        v[lane][ins.dst[1]] = _u32(~self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc))
                    elif n == "v_bfrev_b32_e32":
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        v[lane][ins.dst[1]] = int(f"{a:032b}"[::-1], 2)
                    elif n in ("v_ffbh_u32_e32", "v_ffbl_b32_e32", "v_ffbh_i32_e32"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        if n == "v_ffbh_u32_e32":
                            r = 31 - (a.bit_length() - 1) if a else -1
                        elif n == "v_ffbl_b32_e32":
                            r = (a & -a).bit_length() - 1 if a else -1
                        else:
                            aa = _sx32(a)
                            r = 31 - ((abs(aa)).bit_length() - 1) if aa else -1
                        v[lane][ins.dst[1]] = _u32(r)
                    elif n in ("v_add_f32_e32", "v_add_f32_e64", "v_sub_f32_e32", "v_mul_f32_e32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        fa = _f32(self.fp.fin(_modbits(a, 0, e)))
                        fb = _f32(self.fp.fin(_modbits(b, 1, e)))
                        if self.fp.round != 0:
                            raise RuntimeError("directed f32 rounding (MODE[1:0]) not modelled")
                        r = fa + fb if n in ("v_add_f32_e32", "v_add_f32_e64") else \
                            fa - fb if n == "v_sub_f32_e32" else fa * fb
                        v[lane][ins.dst[1]] = _fout_bits(r, e, self.fp)
                    elif n in ("v_rcp_f32_e32", "v_rcp_iflag_f32_e32", "v_rsq_f32_e32",
                               "v_sqrt_f32_e32", "v_rcp_f32_e64", "v_rcp_iflag_f32_e64",
                               "v_rsq_f32_e64", "v_sqrt_f32_e64"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        fa = _f32(self.fp.fin(_modbits(a, 0, e)))
                        try:
                            if n in ("v_rcp_f32_e32", "v_rcp_iflag_f32_e32",
                                     "v_rcp_f32_e64", "v_rcp_iflag_f32_e64"):
                                r = 1.0 / fa
                            elif n in ("v_rsq_f32_e32", "v_rsq_f32_e64"):
                                r = 1.0 / math.sqrt(fa)
                            else:
                                r = math.sqrt(fa)
                        except (ZeroDivisionError, ValueError):
                            # IEEE: 1/+-0 = +-inf, rsqrt(negative) = NaN.
                            if fa == 0.0:
                                r = math.copysign(float("inf"), fa)
                            else:
                                r = float("nan")
                        v[lane][ins.dst[1]] = _fout_bits(r, e, self.fp)
                    elif n in ("v_cvt_f32_u32_e32", "v_cvt_f32_u32_e64"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        if e.get("abs") or e.get("neg"):
                            raise RuntimeError("integer-to-float conversion with abs/neg")
                        v[lane][ins.dst[1]] = _fout_bits(float(a), e)
                    elif n in ("v_cvt_f32_i32_e32", "v_cvt_f32_i32_e64"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        if e.get("abs") or e.get("neg"):
                            raise RuntimeError("integer-to-float conversion with abs/neg")
                        v[lane][ins.dst[1]] = _fout_bits(float(_sx32(a)), e)
                    elif n == "v_cvt_u32_f32_e32":
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        if e.get("omod") or e.get("clamp"):
                            raise RuntimeError("float-to-integer conversion with omod/clamp")
                        if self.fp.round != 0:
                            raise RuntimeError("directed f32 rounding not modelled")
                        v[lane][ins.dst[1]] = _u32(int(_f32(self.fp.fin(_modbits(a, 0, e)))))
                    elif n == "v_cvt_i32_f32_e32":
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        if e.get("omod") or e.get("clamp"):
                            raise RuntimeError("float-to-integer conversion with omod/clamp")
                        if self.fp.round != 0:
                            raise RuntimeError("directed f32 rounding not modelled")
                        v[lane][ins.dst[1]] = _u32(int(_f32(self.fp.fin(_modbits(a, 0, e)))))
                    elif n == "v_cndmask_b32_e32":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = a if (vcc >> lane) & 1 else b
                    elif n == "v_cndmask_b32_e64":
                        a, b, m = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if not _nomods(e):
                            if e.get("opsel"):
                                raise RuntimeError("v_cndmask opsel not modelled")
                            a = _modbits(a, 0, e)
                            b = _modbits(b, 1, e)
                            r = a if (m >> lane) & 1 else b
                            if e.get("omod") or e.get("clamp"):
                                r = _fout_bits(_f32(r), e, self.fp)
                            v[lane][ins.dst[1]] = r
                        else:
                            v[lane][ins.dst[1]] = a if (m >> lane) & 1 else b
                    elif n == "v_mul_legacy_f32_e32":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        a, b = self.fp.fin(_modbits(a, 0, e)), self.fp.fin(_modbits(b, 1, e))
                        v[lane][ins.dst[1]] = (_fout_bits(0.0, e, self.fp)
                                               if (a & 0x7FFFFFFF) == 0 or (b & 0x7FFFFFFF) == 0
                                               else _fout_bits(_f32(a) * _f32(b), e, self.fp))
                    elif n in ("v_min_f32_e32", "v_max_f32_e32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        fa = _f32(self.fp.fin(_modbits(a, 0, e)))
                        fb = _f32(self.fp.fin(_modbits(b, 1, e)))
                        v[lane][ins.dst[1]] = _fout_bits(
                            min(fa, fb) if n.startswith("v_min") else max(fa, fb), e, self.fp)
                    elif n in ("v_min_i32_e32", "v_max_i32_e32", "v_min_u32_e32", "v_max_u32_e32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if "_i32" in n:
                            a, b = _sx32(a), _sx32(b)
                        r = min(a, b) if n.startswith("v_min") else max(a, b)
                        v[lane][ins.dst[1]] = _u32(r)
                    elif n in ("v_lshlrev_b32_e32", "v_lshrrev_b32_e32", "v_ashrrev_i32_e32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if n == "v_lshlrev_b32_e32":
                            r = _u32(b << (a & 31))
                        elif n == "v_lshrrev_b32_e32":
                            r = b >> (a & 31)
                        else:
                            r = _u32(_sx32(b) >> (a & 31))
                        v[lane][ins.dst[1]] = r
                    elif n in ("v_and_b32_e32", "v_or_b32_e32", "v_xor_b32_e32", "v_xnor_b32_e32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        r = {"v_and_b32_e32": a & b, "v_or_b32_e32": a | b,
                             "v_xor_b32_e32": a ^ b, "v_xnor_b32_e32": ~(a ^ b)}[n]
                        v[lane][ins.dst[1]] = _u32(r)
                    elif n in ("v_sub_nc_u32_e32", "v_subrev_nc_u32_e32", "v_subrev_nc_u32_e64"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32(a - b if n == "v_sub_nc_u32_e32" else b - a)
                    elif n == "v_subrev_f32_e32":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _fout_bits(
                            _f32(self.fp.fin(_modbits(b, 1, e)))
                            - _f32(self.fp.fin(_modbits(a, 0, e))), e, self.fp)
                    elif n == "v_fmac_f32_e32":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        r = fma_bits(self.fp.fin(_modbits(a, 0, e)),
                                     self.fp.fin(_modbits(b, 1, e)),
                                     self.fp.fin(v[lane][ins.dst[1]]))
                        v[lane][ins.dst[1]] = _fout_bits(_f32(r), e, self.fp)
                    elif n == "v_fma_f32":
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        r = fma_bits(self.fp.fin(_modbits(a, 0, e)),
                                     self.fp.fin(_modbits(b, 1, e)),
                                     self.fp.fin(_modbits(c, 2, e)))
                        v[lane][ins.dst[1]] = _fout_bits(_f32(r), e, self.fp)
                    elif n == "v_fma_mix_f32":
                        def _mixbits(bits, i):
                            sel = (e["opsel"] >> i) & 1
                            hi = (e["opsel_hi"] >> i) & 1
                            if hi:
                                x = _f32(self.fp.fin(bits))
                                nb = (e["neg"] >> i) & 1
                            else:
                                x = _f16((bits >> (16 * sel)) & 0xFFFF)
                                nb = ((e["neg"] >> i) & 1) if sel == 0 \
                                    else ((e["neg_hi"] >> i) & 1)
                            return f2u(-x if nb else x)
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc)
                                   for x in ins.srcs[:3])
                        r = fma_bits(_mixbits(a, 0), _mixbits(b, 1), _mixbits(c, 2))
                        v[lane][ins.dst[1]] = _fout_bits(_f32(r), e, self.fp)
                    elif n == "v_add_lshl_u32":
                        if not _nomods(e):
                            raise RuntimeError("integer op with float modifiers")
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32((a + b) << (c & 31))
                    elif n in ("v_mul_legacy_f32_e64", "v_mul_f32_e64"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        fa = _f32(self.fp.fin(_modbits(a, 0, e)))
                        fb = _f32(self.fp.fin(_modbits(b, 1, e)))
                        if n == "v_mul_legacy_f32_e64" and ((a & 0x7FFFFFFF) == 0 or (b & 0x7FFFFFFF) == 0):
                            v[lane][ins.dst[1]] = _fout_bits(0.0, e, self.fp)
                        else:
                            v[lane][ins.dst[1]] = _fout_bits(fa * fb, e, self.fp)
                    elif n in ("v_mad_f32", "v_mad_legacy_f32"):
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:3])
                        if n == "v_mad_legacy_f32" and ((a & 0x7FFFFFFF) == 0 or (b & 0x7FFFFFFF) == 0):
                            v[lane][ins.dst[1]] = _fout_bits(
                                _f32(self.fp.fin(_modbits(c, 2, e))), e, self.fp)
                        else:
                            r = fma_bits(self.fp.fin(_modbits(a, 0, e)),
                                         self.fp.fin(_modbits(b, 1, e)),
                                         self.fp.fin(_modbits(c, 2, e)))
                            v[lane][ins.dst[1]] = _fout_bits(_f32(r), e, self.fp)
                    elif n in ("v_sub_f32_e64",):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        v[lane][ins.dst[1]] = _fout_bits(
                            _f32(self.fp.fin(_modbits(a, 0, e)))
                            - _f32(self.fp.fin(_modbits(b, 1, e))), e, self.fp)
                    elif n == "v_subrev_f32_e64":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        v[lane][ins.dst[1]] = _fout_bits(
                            _f32(self.fp.fin(_modbits(b, 1, e)))
                            - _f32(self.fp.fin(_modbits(a, 0, e))), e, self.fp)
                    elif n == "v_fmac_f32_e64":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        r = fma_bits(self.fp.fin(_modbits(a, 0, e)),
                                     self.fp.fin(_modbits(b, 1, e)),
                                     self.fp.fin(v[lane][ins.dst[1]]))
                        v[lane][ins.dst[1]] = _fout_bits(_f32(r), e, self.fp)
                    elif n in ("v_mac_f32_e32", "v_mac_legacy_f32_e32", "v_mac_f32_e64"):
                        # V_MAC_F32 (both widths) is D = S0*S1 + D, the same rule
                        # the e32 form already uses: the destination is the third
                        # operand and is read before it is written.
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        r = fma_bits(self.fp.fin(_modbits(a, 0, e)),
                                     self.fp.fin(_modbits(b, 1, e)),
                                     self.fp.fin(v[lane][ins.dst[1]]))
                        v[lane][ins.dst[1]] = _fout_bits(_f32(r), e, self.fp)
                    elif n in ("v_madmk_f32_e32", "v_madak_f32_e32", "v_fmaak_f32"):
                        a = self._vval(ins.srcs[0], v, lane, s, vcc, exec_, scc)
                        lit = e["immediate"]
                        if n == "v_madmk_f32_e32":
                            r = fma_bits(self.fp.fin(_modbits(a, 0, e)),
                                         self.fp.fin(lit),
                                         self.fp.fin(v[lane][ins.dst[1]]))
                        else:
                            b = self._vval(ins.srcs[1], v, lane, s, vcc, exec_, scc)
                            r = fma_bits(self.fp.fin(_modbits(a, 0, e)),
                                         self.fp.fin(_modbits(b, 1, e)),
                                         self.fp.fin(lit))
                        v[lane][ins.dst[1]] = _fout_bits(_f32(r), e, self.fp)
                    elif n in ("v_mul_i32_i24_e32", "v_mul_hi_i32_i24_e32",
                               "v_mul_u32_u24_e32", "v_mul_hi_u32_u24_e32",
                               "v_mul_u32_u24_e64"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if "i32_i24" in n:
                            a = (a & 0xFFFFFF) - 0x1000000 if a & 0x800000 else a & 0xFFFFFF
                            b = (b & 0xFFFFFF) - 0x1000000 if b & 0x800000 else b & 0xFFFFFF
                        else:
                            a, b = a & 0xFFFFFF, b & 0xFFFFFF
                        p = a * b
                        v[lane][ins.dst[1]] = _u32((p >> 32) if "hi" in n else p)
                    elif n in ("v_bfe_u32", "v_bfe_i32"):
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        off, width = b & 31, (c & 31) + 1
                        raw = (a >> off) & ((1 << width) - 1)
                        if n == "v_bfe_i32" and (raw & (1 << (width - 1))):
                            raw -= 1 << width
                        v[lane][ins.dst[1]] = _u32(raw)
                    elif n == "v_bfi_b32":
                        a, b, m = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32((a & m) | (b & ~m))
                    elif n == "v_alignbit_b32":
                        a, b, sh = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        sh &= 31
                        v[lane][ins.dst[1]] = _u32(b if sh == 0 else
                                                   ((b >> sh) | (a << (32 - sh))))
                    elif n in ("v_mad_u32_u24", "v_mad_i32_i24"):
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if n == "v_mad_i32_i24":
                            a = a & 0xFFFFFF
                            b = b & 0xFFFFFF
                            a = a - 0x1000000 if a & 0x800000 else a
                            b = b - 0x1000000 if b & 0x800000 else b
                        else:
                            a, b = a & 0xFFFFFF, b & 0xFFFFFF
                        v[lane][ins.dst[1]] = _u32(a * b + c)
                    elif n in ("v_mul_hi_u32", "v_mul_lo_i32", "v_mul_hi_i32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if n == "v_mul_hi_u32":
                            v[lane][ins.dst[1]] = _u32((a * b) >> 32)
                        elif n == "v_mul_lo_i32":
                            v[lane][ins.dst[1]] = _u32(_sx32(a) * _sx32(b))
                        else:
                            p = _sx32(a) * _sx32(b)
                            v[lane][ins.dst[1]] = _u32(p >> 32)
                    elif n == "v_add3_u32":
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32(a + b + c)
                    elif n == "v_lshl_or_b32":
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32((a << (b & 31)) | c)
                    elif n == "v_and_or_b32":
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32((a & b) | c)
                    elif n == "v_or3_b32":
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32(a | b | c)
                    elif n == "v_xad_u32":
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32((a ^ b) + c)
                    elif n in ("v_sub_nc_i32", "v_add_nc_i32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        v[lane][ins.dst[1]] = _u32(_sx32(a) - _sx32(b) if n == "v_sub_nc_i32"
                                                   else _sx32(a) + _sx32(b))
                    elif n in ("v_min3_f32", "v_max3_f32", "v_med3_f32",
                               "v_min3_i32", "v_max3_i32", "v_med3_i32",
                               "v_min3_u32", "v_max3_u32", "v_med3_u32"):
                        a, b, c = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if "_f32" in n:
                            a, b, c = _f32(self.fp.fin(a)), _f32(self.fp.fin(b)), _f32(self.fp.fin(c))
                        elif "_i32" in n:
                            a, b, c = _sx32(a), _sx32(b), _sx32(c)
                        vals = sorted((a, b, c))
                        r = vals[0] if "min3" in n else vals[2] if "max3" in n else vals[1]
                        if "_f32" in n:
                            v[lane][ins.dst[1]] = _fout_bits(r, e, self.fp)
                        else:
                            v[lane][ins.dst[1]] = _u32(r)
                    elif n == "v_bcnt_u32_b32":
                        # D = popcount(S0) + S1
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        v[lane][ins.dst[1]] = _u32(a.bit_count() + b)
                    elif n in ("v_mbcnt_lo_u32_b32", "v_mbcnt_hi_u32_b32"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if n == "v_mbcnt_lo_u32_b32":
                            m = a & ((1 << lane) - 1)
                        else:
                            m = 0
                        v[lane][ins.dst[1]] = _u32(m.bit_count() + b)
                    elif n in ("v_lshlrev_b32_e64", "v_lshrrev_b32_e64", "v_ashrrev_i32_e64"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        if n == "v_lshlrev_b32_e64":
                            r = _u32(b << (a & 31))
                        elif n == "v_lshrrev_b32_e64":
                            r = b >> (a & 31)
                        else:
                            r = _u32(_sx32(b) >> (a & 31))
                        v[lane][ins.dst[1]] = r
                    elif n in ("v_min_f32_e64", "v_max_f32_e64"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        fa = _f32(self.fp.fin(_modbits(a, 0, e)))
                        fb = _f32(self.fp.fin(_modbits(b, 1, e)))
                        v[lane][ins.dst[1]] = _fout_bits(
                            min(fa, fb) if n.startswith("v_min") else max(fa, fb), e, self.fp)
                    elif n in ("v_min_i32_e64", "v_max_i32_e64", "v_min_u32_e64", "v_max_u32_e64"):
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs[:2])
                        if "_i32" in n:
                            a, b = _sx32(a), _sx32(b)
                        v[lane][ins.dst[1]] = _u32(min(a, b) if n.startswith("v_min") else max(a, b))
                    elif n == "v_perm_b32":
                        raise RuntimeError("v_perm_b32 not modelled")
                    elif n == "v_cvt_pkrtz_f16_f32_e32":
                        a, b = (self._vval(x, v, lane, s, vcc, exec_, scc) for x in ins.srcs)
                        lo = _f32_to_f16_rtz(a)
                        hi = _f32_to_f16_rtz(b)
                        v[lane][ins.dst[1]] = (lo | (hi << 16)) & 0xFFFFFFFF
                    else:
                        raise RuntimeError(f"wave interpreter lacks {n}")
                    if e.get("sdwa_dst"):
                        sel, unused = e["sdwa_dst"]
                        v[lane][ins.dst[1]] = sdwa_merge(prev, v[lane][ins.dst[1]], sel, unused,
                                                         e.get("res16", False))
                pc = nxt
                continue

            if ins.enc == "EXP":
                # Exports are the raster path's interface; record the last value
                # per target for the reference rasteriser.
                self.exports = getattr(self, "exports", {})
                for lane in range(len(tids)):
                    if not (exec_ >> lane) & 1:
                        continue
                    vals = [v[lane][r] for r in e["vsrcs"]]
                    self.exports[e["target"]] = (vals, e["en"], e["compr"])
                pc = nxt
                continue

            if ins.enc == "MUBUF":
                desc = s[e["srsrc"]:e["srsrc"] + 4]
                base = desc[0] | ((desc[1] & 0xFFFF) << 32)
                num = desc[2]
                stride = (desc[1] >> 16) & 0x3FFF
                soff = s[e["soffset"]] if e["soffset"] is not None else 0
                cnt = e["count"]
                limit = (num + 1) * stride if stride else num + 1
                for lane in range(len(tids)):
                    if not (exec_ >> lane) & 1:
                        continue
                    va = self._vval(Opnd("vgpr", e["vaddr"]), v, lane, s, vcc, exec_, scc)
                    addr = base + e["offset"] + soff
                    if e["idxen"]:
                        addr += va * stride
                    elif e["offen"]:
                        addr += va
                    if e["idxen"] and va > num:
                        off_ok = False
                    else:
                        off_ok = (addr - base) + 4 * cnt <= limit
                    if n.startswith("buffer_load"):
                        vals = []
                        for k in range(cnt):
                            vals.append(self.mem.get(addr + 4 * k, 0) if off_ok else 0)
                        vd = e["vdata"]
                        if n in ("buffer_load_ubyte", "buffer_load_sbyte",
                                 "buffer_load_ushort", "buffer_load_sshort"):
                            b = vals[0]
                            if n.endswith("ubyte"):
                                b &= 0xFF
                            elif n.endswith("sbyte"):
                                b = (b & 0xFF) - 0x100 if (b & 0x80) else (b & 0xFF)
                            elif n.endswith("ushort"):
                                b &= 0xFFFF
                            else:
                                b = (b & 0xFFFF) - 0x10000 if (b & 0x8000) else (b & 0xFFFF)
                            v[lane][vd] = _u32(b)
                        else:
                            for k in range(cnt):
                                v[lane][vd + k] = vals[k]
                    elif n.startswith("buffer_store"):
                        if not off_ok:
                            continue
                        vd = e["vdata"]
                        if n == "buffer_store_byte":
                            b = v[lane][vd] & 0xFF
                        elif n == "buffer_store_short":
                            b = v[lane][vd] & 0xFFFF
                        else:
                            b = v[lane][vd]
                        self.mem[addr] = b
                        for k in range(1, cnt):
                            self.mem[addr + 4 * k] = v[lane][vd + k]
                    else:
                        raise RuntimeError(f"wave interpreter lacks {n}")
                pc = nxt
                continue

            if ins.enc == "MTBUF":
                desc = s[e["srsrc"]:e["srsrc"] + 4]
                base = desc[0] | ((desc[1] & 0xFFFF) << 32)
                num = desc[2]
                stride = (desc[1] >> 16) & 0x3FFF
                dsel = desc[3] if len(desc) > 3 else 0
                soff = s[e["soffset"]] if e["soffset"] is not None else 0
                fmt = e["format"]
                ew = gfx10.element_dwords(fmt)
                nbytes = 4 * ew
                limit = (num + 1) * stride if stride else num + 1
                for lane in range(len(tids)):
                    if not (exec_ >> lane) & 1:
                        continue
                    va = self._vval(Opnd("vgpr", e["vaddr"]), v, lane, s, vcc, exec_, scc)
                    addr = base + e["offset"] + soff
                    if e["idxen"]:
                        addr += va * stride
                    elif e["offen"]:
                        addr += va
                    if e["idxen"] and va > num:
                        off_ok = False
                    else:
                        off_ok = (addr - base) + nbytes <= limit
                    vd = e["vdata"]
                    if n.startswith("tbuffer_load"):
                        if not off_ok:
                            comps = [0, 0, 0, 0]
                        else:
                            comps = gfx10.decode_words(fmt, bytes_to_words(
                                mem_read_bytes(self.mem, addr, nbytes)))
                        for j in range(e["count"]):
                            sel = (dsel >> (3 * j)) & 7
                            if sel == 0:
                                val = 0
                            elif sel == 1:
                                val = gfx10._f32_bits(1.0)
                            elif 4 <= sel <= 7:
                                val = comps[sel - 4]
                            else:
                                raise RuntimeError(f"MTBUF DST_SEL {sel} not modelled")
                            v[lane][vd + j] = _u32(val)
                    else:
                        if not off_ok:
                            continue
                        comps = [v[lane][vd + j] for j in range(e["count"])]
                        words = gfx10.encode_words(fmt, comps)
                        mem_write_bytes(self.mem, addr, words_to_bytes(words))
                pc = nxt
                continue

            if ins.enc == "DS":
                if n == "ds_swizzle_b32":
                    ctl = e["swizzle"]
                    for lane in range(len(tids)):
                        if not (exec_ >> lane) & 1:
                            continue
                        src_lane = swizzle_source_lane(lane, ctl, 32)
                        val = 0
                        if src_lane < len(tids) and (exec_ >> src_lane) & 1:
                            val = v[src_lane][e["vaddr"]]
                        v[lane][e["vdst"]] = val
                    pc = nxt
                    continue
                for lane in range(len(tids)):
                    if not (exec_ >> lane) & 1:
                        continue
                    va = self._vval(Opnd("vgpr", e["vaddr"]), v, lane, s, vcc, exec_, scc)
                    vd = e["vdst"]
                    d0 = e["vdata0"]
                    if self.lds_bytes is not None and n in ("ds_read2_b32", "ds_write2_b32",
                                                             "ds_write2st64_b32", "ds_add_u32"):
                        offsets = ([e["offset0"] * (256 if n == "ds_write2st64_b32" else 4),
                                    e["offset1"] * (256 if n == "ds_write2st64_b32" else 4)]
                                   if n != "ds_add_u32" else [e["offset"]])
                        if any(_u32(va + off) + 4 > self.lds_bytes for off in offsets):
                            raise RuntimeError(f"+0x{ins.offset:04x}: LDS access exceeds FSSM allocation")
                    if n in ("ds_read_b32", "ds_read_u8", "ds_read_i8", "ds_read_u16",
                             "ds_read_i16"):
                        w = self.lds.get((va + e["offset"]) >> 2, 0)
                        if n == "ds_read_u8":
                            w &= 0xFF
                        elif n == "ds_read_i8":
                            w = (w & 0xFF) - 0x100 if (w & 0x80) else (w & 0xFF)
                        elif n == "ds_read_u16":
                            w &= 0xFFFF
                        elif n == "ds_read_i16":
                            w = (w & 0xFFFF) - 0x10000 if (w & 0x8000) else (w & 0xFFFF)
                        v[lane][vd] = _u32(w)
                    elif n == "ds_read_b64":
                        for k in range(2):
                            v[lane][vd + k] = self.lds.get(((va + e["offset"]) >> 2) + k, 0)
                    elif n == "ds_read_b96":
                        for k in range(3):
                            v[lane][vd + k] = self.lds.get(((va + e["offset"]) >> 2) + k, 0)
                    elif n == "ds_read_b128":
                        for k in range(4):
                            v[lane][vd + k] = self.lds.get(((va + e["offset"]) >> 2) + k, 0)
                    elif n == "ds_read2_b32":
                        v[lane][vd] = self.lds.get(_u32(va + e["offset0"] * 4) >> 2, 0)
                        v[lane][vd + 1] = self.lds.get(_u32(va + e["offset1"] * 4) >> 2, 0)
                    elif n == "ds_read2st64_b32":
                        v[lane][vd] = self.lds.get((va + e["offset0"] * 64) >> 2, 0)
                        v[lane][vd + 1] = self.lds.get((va + e["offset1"] * 64) >> 2, 0)
                    elif n == "ds_read2_b64":
                        for k in range(2):
                            v[lane][vd + k] = self.lds.get(((va + e["offset0"] * 8) >> 2) + k, 0)
                            v[lane][vd + 2 + k] = self.lds.get(((va + e["offset1"] * 8) >> 2) + k, 0)
                    elif n == "ds_write_b32":
                        self.lds[(va + e["offset"]) >> 2] = v[lane][d0]
                    elif n == "ds_write_b8":
                        a = (va + e["offset"]) >> 2
                        sh = ((va + e["offset"]) & 3) * 8
                        w = self.lds.get(a, 0)
                        self.lds[a] = (w & ~(0xFF << sh)) | ((v[lane][d0] & 0xFF) << sh)
                    elif n == "ds_write_b16":
                        a = (va + e["offset"]) >> 2
                        sh = ((va + e["offset"]) & 2) * 8
                        w = self.lds.get(a, 0)
                        self.lds[a] = (w & ~(0xFFFF << sh)) | ((v[lane][d0] & 0xFFFF) << sh)
                    elif n in ("ds_write_b64", "ds_write_b96", "ds_write_b128"):
                        cntw = {"ds_write_b64": 2, "ds_write_b96": 3, "ds_write_b128": 4}[n]
                        for k in range(cntw):
                            self.lds[((va + e["offset"]) >> 2) + k] = v[lane][d0 + k]
                    elif n == "ds_write2_b32":
                        self.lds[_u32(va + e["offset0"] * 4) >> 2] = v[lane][d0]
                        self.lds[_u32(va + e["offset1"] * 4) >> 2] = v[lane][e["vdata1"]]
                    elif n == "ds_write2st64_b32":
                        self.lds[_u32(va + e["offset0"] * 256) >> 2] = v[lane][d0]
                        self.lds[_u32(va + e["offset1"] * 256) >> 2] = v[lane][e["vdata1"]]
                    elif n in ("ds_add_u32", "ds_sub_u32", "ds_rsub_u32", "ds_min_i32",
                               "ds_max_i32", "ds_min_u32", "ds_max_u32", "ds_and_b32",
                               "ds_or_b32", "ds_xor_b32",
                               "ds_add_rtn_u32", "ds_sub_rtn_u32", "ds_rsub_rtn_u32",
                               "ds_min_rtn_i32", "ds_max_rtn_i32", "ds_min_rtn_u32",
                               "ds_max_rtn_u32", "ds_and_rtn_b32", "ds_or_rtn_b32",
                               "ds_xor_rtn_b32"):
                        a = _u32(va + e["offset"]) >> 2
                        old = self.lds.get(a, 0)
                        x = v[lane][d0]
                        base_n = n.replace("_rtn", "")
                        if base_n in ("ds_add_u32",):
                            r = _u32(old + x)
                        elif base_n == "ds_sub_u32":
                            r = _u32(old - x)
                        elif base_n == "ds_rsub_u32":
                            r = _u32(x - old)
                        elif base_n == "ds_min_i32":
                            r = _u32(min(_sx32(old), _sx32(x)))
                        elif base_n == "ds_max_i32":
                            r = _u32(max(_sx32(old), _sx32(x)))
                        elif base_n == "ds_min_u32":
                            r = min(old, x)
                        elif base_n == "ds_max_u32":
                            r = max(old, x)
                        elif base_n == "ds_and_b32":
                            r = old & x
                        elif base_n == "ds_or_b32":
                            r = old | x
                        else:
                            r = old ^ x
                        self.lds[a] = _u32(r)
                        if "_rtn" in n:
                            v[lane][vd] = old
                    else:
                        raise RuntimeError(f"wave interpreter lacks {n}")
                pc = nxt
                continue

            if ins.enc == "MIMG":
                if n not in ("image_load", "image_load_mip", "image_store",
                             "image_sample_l", "image_sample_lz", "image_gather4_lz"):
                    raise RuntimeError(f"wave interpreter lacks {n}")
                desc = s[e["srsrc"]:e["srsrc"] + 8]
                img = self.images[desc[0]]
                vd = e["vdata"]
                comps = [k for k in range(4) if (e["dmask"] >> k) & 1]
                kind = gfx10.info(img.fmt)[1] if getattr(img, "fmt", 0) else "FLOAT"
                if n.startswith("image_sample"):
                    try:
                        sd = decode_sampler_descriptor(s[e["ssamp"]:e["ssamp"] + 4])
                    except ValueError as err:
                        raise RuntimeError(f"sample {n}: {err}")
                    filt = sd["d3d_filter"] if self.sampler_filter is None \
                        else self.sampler_filter
                for lane in range(len(tids)):
                    if not (exec_ >> lane) & 1:
                        continue
                    if e["dim"] == 0:
                        x, y, lod = v[lane][e["addrs"][0]], 0, 0
                    elif e.get("a16"):
                        pack = v[lane][e["addrs"][0]]
                        x, y = pack & 0xFFFF, (pack >> 16) & 0xFFFF
                        lod = 0
                    elif e["nsa"]:
                        x, y = v[lane][e["addrs"][0]], v[lane][e["addrs"][1]]
                        lod = v[lane][e["addrs"][2]] if n == "image_sample_l" else 0
                    else:
                        va = e["addrs"][0]
                        x, y = v[lane][va], v[lane][va + 1]
                        lod = v[lane][va + 2] if n == "image_sample_l" else 0
                    if n in ("image_sample_l", "image_sample_lz"):
                        tex = img.sample(x, y, lod, filt)
                        for j, c in enumerate(comps):
                            v[lane][vd + j] = tex[c]
                        continue
                    if n == "image_gather4_lz":
                        ch = comps[0]
                        got = img.gather(x, y, ch)
                        for j, g in enumerate(got):
                            v[lane][vd + j] = g
                        continue
                    inside = x < img.width and y < img.height
                    if e.get("d16"):
                        if n in ("image_load", "image_load_mip"):
                            tex = img.texels[y][x] if inside else (0, 0, 0, 0)
                            for p, c in enumerate(comps):
                                raw = tex[c]
                                if kind in ("UINT", "SINT"):
                                    packed = raw & 0xFFFF
                                else:
                                    packed = gfx10.f32_to_f16_bits(raw) & 0xFFFF
                                idx = vd + p // 2
                                if p % 2 == 0:
                                    v[lane][idx] = packed
                                else:
                                    v[lane][idx] = (v[lane][idx] & 0xFFFF) | (packed << 16)
                        elif inside:
                            tex = list(img.texels[y][x])
                            for p, c in enumerate(comps):
                                raw = (v[lane][vd + p // 2] >> (16 * (p % 2))) & 0xFFFF
                                tex[c] = (raw if kind in ("UINT", "SINT")
                                          else gfx10.f16_to_f32_bits(raw))
                            img.texels[y][x] = tuple(tex)
                        continue
                    if n in ("image_load", "image_load_mip"):
                        tex = img.texels[y][x] if inside else (0, 0, 0, 0)
                        for j, c in enumerate(comps):
                            v[lane][vd + j] = tex[c]
                    elif inside:
                        tex = list(img.texels[y][x])
                        for j, c in enumerate(comps):
                            tex[c] = v[lane][vd + j]
                        img.texels[y][x] = tuple(tex)
                pc = nxt
                continue

            if ins.enc == "VINTRP":
                raise RuntimeError(
                    f"wave interpreter: {n} needs the parameter-cache words "
                    "(P10/P20/P0) for its attribute, which are not modelled")

            raise RuntimeError(f"wave interpreter lacks {ins.enc} {n}")
