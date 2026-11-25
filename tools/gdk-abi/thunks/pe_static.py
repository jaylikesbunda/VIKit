"""pe_static.py -- read-only PE view for the thunk scanner.

The file is opened 'rb' once and parsed from bytes with pefile; code is
disassembled with capstone.  Nothing is mapped, loaded or executed, and the
input file is never written.

Provides: section/RVA helpers, import/export/delay-import tables, the .pdata
function list, incremental-link (ILT) jump-stub resolution, CFG dispatch
detection, string/GUID decoding.
"""
from __future__ import annotations

import re
import struct
import sys

sys.dont_write_bytecode = True

import pefile  # noqa: E402
from capstone import CS_ARCH_X86, CS_MODE_64, Cs  # noqa: E402
from capstone.x86 import X86_OP_IMM, X86_OP_MEM, X86_REG_RIP  # noqa: E402


class PEStatic:
    def __init__(self, path: str):
        self.path = path
        with open(path, "rb") as fh:  # read-only, never written
            self.data = fh.read()
        self.pe = pefile.PE(data=self.data, fast_load=True)
        dirs = pefile.DIRECTORY_ENTRY
        self.pe.parse_data_directories(directories=[
            dirs["IMAGE_DIRECTORY_ENTRY_EXPORT"],
            dirs["IMAGE_DIRECTORY_ENTRY_IMPORT"],
            dirs["IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT"],
            dirs["IMAGE_DIRECTORY_ENTRY_EXCEPTION"],
            dirs["IMAGE_DIRECTORY_ENTRY_LOAD_CONFIG"],
        ])
        self.base = self.pe.OPTIONAL_HEADER.ImageBase
        self.is64 = self.pe.FILE_HEADER.Machine == 0x8664
        self.md = Cs(CS_ARCH_X86, CS_MODE_64)
        self.md.detail = True
        self.sections = []
        for s in self.pe.sections:
            name = s.Name.rstrip(b"\0").decode("latin1")
            size = max(s.Misc_VirtualSize, s.SizeOfRawData)
            self.sections.append((name, s.VirtualAddress, size,
                                  s.PointerToRawData, s.SizeOfRawData,
                                  s.Characteristics))
        self.iat = {}
        for d in getattr(self.pe, "DIRECTORY_ENTRY_IMPORT", []) or []:
            dll = d.dll.decode("latin1")
            for i in d.imports:
                nm = i.name.decode("latin1") if i.name else "#%d" % i.ordinal
                self.iat[i.address - self.base] = (dll, nm)
        for d in getattr(self.pe, "DIRECTORY_ENTRY_DELAY_IMPORT", []) or []:
            dll = d.dll.decode("latin1")
            for i in d.imports:
                nm = i.name.decode("latin1") if i.name else "#%d" % i.ordinal
                self.iat[i.address - self.base] = (dll + "[delay]", nm)
        self.exports = {}
        exp = getattr(self.pe, "DIRECTORY_ENTRY_EXPORT", None)
        if exp is not None:
            for e in exp.symbols:
                if e.name:
                    self.exports.setdefault(e.address, e.name.decode("latin1"))
        self.funcs = []
        for e in getattr(self.pe, "DIRECTORY_ENTRY_EXCEPTION", []) or []:
            st = e.struct
            self.funcs.append((st.BeginAddress, st.EndAddress))
        self.funcs = sorted(set(self.funcs))
        self.func_starts = {a: z for a, z in self.funcs}
        self.guard_dispatch_slot = None
        self.guard_check_slot = None
        lc = getattr(self.pe, "DIRECTORY_ENTRY_LOAD_CONFIG", None)
        if lc is not None:
            st = lc.struct
            for attr, dst in (("GuardCFDispatchFunctionPointer", "guard_dispatch_slot"),
                              ("GuardCFCheckFunctionPointer", "guard_check_slot")):
                v = getattr(st, attr, 0) or 0
                if v:
                    setattr(self, dst, v - self.base)
        self._ilt_cache = {}
        self._dis_cache = {}
        # exports whose RVA is an incremental-link jump stub also name the
        # function the stub lands on
        self.export_of = dict(self.exports)
        for rva, name in list(self.exports.items()):
            if self.is_code(rva):
                t = self.resolve_ilt(rva)
                if t[0] == "code":
                    self.export_of.setdefault(t[1], name)

    # ------------------------------------------------------------ layout
    def section_of(self, rva):
        if rva is None:
            return None
        for name, va, size, _raw, _rsz, _ch in self.sections:
            if va <= rva < va + size:
                return name
        return None

    def is_code(self, rva):
        for _name, va, size, _raw, _rsz, ch in self.sections:
            if va <= rva < va + size:
                return bool(ch & 0x20000000)  # IMAGE_SCN_MEM_EXECUTE
        return False

    def off(self, rva):
        for _name, va, size, raw, rsz, _ch in self.sections:
            if va <= rva < va + size:
                o = rva - va
                if o >= rsz:
                    return None
                return raw + o
        return None

    def read(self, rva, n):
        o = self.off(rva)
        if o is None:
            return None
        return self.data[o:o + n]

    def qword(self, rva):
        d = self.read(rva, 8)
        if d is None or len(d) < 8:
            return None
        return struct.unpack("<Q", d)[0]

    def rva_of_off(self, off):
        for _name, va, _size, raw, rsz, _ch in self.sections:
            if raw <= off < raw + rsz:
                return va + off - raw
        return None

    def find_all(self, needle: bytes):
        out = []
        for m in re.finditer(re.escape(needle), self.data):
            r = self.rva_of_off(m.start())
            if r is not None:
                out.append(r)
        return out

    # ------------------------------------------------------------ data
    def cstr(self, rva, maxlen=200):
        d = self.read(rva, maxlen)
        if not d:
            return None
        z = d.find(b"\0")
        s = d[:z if z >= 0 else len(d)]
        if len(s) < 2 or not all(0x20 <= c < 0x7f or c in (9, 10, 13) for c in s):
            return None
        return s.decode("latin1")

    def wstr(self, rva, maxlen=200):
        d = self.read(rva, maxlen * 2)
        if not d:
            return None
        out = []
        for i in range(0, len(d) - 1, 2):
            c = struct.unpack_from("<H", d, i)[0]
            if c == 0:
                break
            if not (0x20 <= c < 0x7f):
                return None
            out.append(chr(c))
        if len(out) < 2:
            return None
        return "".join(out)

    def guid_at(self, rva):
        d = self.read(rva, 16)
        if d is None or len(d) < 16:
            return None
        a, b, c = struct.unpack_from("<IHH", d, 0)
        r = d[8:]
        return "%08X-%04X-%04X-%s-%s" % (a, b, c, r[:2].hex().upper(),
                                          r[2:].hex().upper())

    # ------------------------------------------------------------ code
    def func_containing(self, rva):
        lo, hi, best = 0, len(self.funcs) - 1, None
        while lo <= hi:
            m = (lo + hi) // 2
            if self.funcs[m][0] <= rva:
                best = m
                lo = m + 1
            else:
                hi = m - 1
        if best is not None and self.funcs[best][0] <= rva < self.funcs[best][1]:
            return self.funcs[best]
        return None

    def disasm(self, start, end):
        key = (start, end)
        hit = self._dis_cache.get(key)
        if hit is not None:
            return hit
        code = self.read(start, end - start)
        res = list(self.md.disasm(code, self.base + start)) if code else []
        if len(self._dis_cache) < 20000:
            self._dis_cache[key] = res
        return res

    def rip_target(self, ins):
        for op in ins.operands:
            if op.type == X86_OP_MEM and op.mem.base == X86_REG_RIP:
                return ins.address + ins.size + op.mem.disp - self.base
        return None

    def branch_imm(self, ins):
        if ins.mnemonic == "call" or ins.mnemonic.startswith("j"):
            if len(ins.operands) == 1 and ins.operands[0].type == X86_OP_IMM:
                return ins.operands[0].imm - self.base
        return None

    def resolve_ilt(self, rva, depth=6):
        """Follow incremental-link / import jump stubs.  Returns
        ('code', rva) or ('import', dll, name) or ('dispatch',)."""
        key = rva
        if key in self._ilt_cache:
            return self._ilt_cache[key]
        res = ("code", rva)
        cur = rva
        for _ in range(depth):
            ins = self.disasm(cur, cur + 16)
            if not ins:
                break
            i = ins[0]
            if i.mnemonic == "jmp":
                t = self.branch_imm(i)
                if t is not None:
                    cur = t
                    res = ("code", cur)
                    continue
                m = self.rip_target(i)
                if m is not None:
                    if m in self.iat:
                        res = ("import",) + self.iat[m]
                    elif self.guard_dispatch_slot is not None and m == self.guard_dispatch_slot:
                        res = ("dispatch",)
                    break
                if i.op_str == "rax":
                    res = ("dispatch",)
                break
            break
        self._ilt_cache[key] = res
        return res
