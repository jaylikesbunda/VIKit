"""flow.py -- tiny linear abstract interpreter over x64 instructions.

It tracks, over the basic blocks of one function body, where each
register and stack slot came from: an entry parameter, an immediate, an
image address (lea rip), a global load, a stack address, the return value of
a call, or a field/vtable load from one of those.  It is deliberately
conservative: at a join point only values that agree on every incoming edge
survive, and an unreachable block starts with nothing known.  Everything is
static; no code is executed.

Value tuples:
  ('arg', i)            entry parameter i (0..3 = rcx,rdx,r8,r9; >=4 stack)
  ('imm', v)            immediate
  ('addr', rva)         image address (lea reg,[rip+X])
  ('load', rva)         qword loaded from image address rva
  ('sp', off)           address on the stack, relative to entry rsp
  ('stk', off)          unknown content of stack slot off
  ('ret', site, tgt)    return value of the call at site
  ('deref', base, d)    qword loaded from base+d
  ('lea', base, d)      base+d (address arithmetic on a non-stack value)
  ('obj', tag)          object pointer returned through an out-param
  ('out', site, tgt)    value a callee wrote through a stack out-param
  ('u8', v)             low byte of v (bool result)
"""
from __future__ import annotations

import sys

sys.dont_write_bytecode = True

from capstone.x86 import X86_OP_IMM, X86_OP_MEM, X86_OP_REG, X86_REG_RIP  # noqa: E402

R64 = {}
for _full, _subs in {
    "rax": ("rax", "eax", "ax", "al", "ah"), "rbx": ("rbx", "ebx", "bx", "bl", "bh"),
    "rcx": ("rcx", "ecx", "cx", "cl", "ch"), "rdx": ("rdx", "edx", "dx", "dl", "dh"),
    "rsi": ("rsi", "esi", "si", "sil"), "rdi": ("rdi", "edi", "di", "dil"),
    "rbp": ("rbp", "ebp", "bp", "bpl"), "rsp": ("rsp", "esp", "sp", "spl"),
    "r8": ("r8", "r8d", "r8w", "r8b"), "r9": ("r9", "r9d", "r9w", "r9b"),
    "r10": ("r10", "r10d", "r10w", "r10b"), "r11": ("r11", "r11d", "r11w", "r11b"),
    "r12": ("r12", "r12d", "r12w", "r12b"), "r13": ("r13", "r13d", "r13w", "r13b"),
    "r14": ("r14", "r14d", "r14w", "r14b"), "r15": ("r15", "r15d", "r15w", "r15b"),
}.items():
    for _i, _s in enumerate(_subs):
        R64[_s] = (_full, 8 if _i == 0 else (4 if _i == 1 else 2 if _i == 2 else 1))

VOLATILE = ("rax", "rcx", "rdx", "r8", "r9", "r10", "r11")
ARGREGS = ("rcx", "rdx", "r8", "r9")


class CallEvent:
    __slots__ = ("site", "target", "kind", "args", "effective", "ins_index", "tail")

    def __init__(self, site, target, kind, args, effective, ins_index, tail):
        self.site = site            # rva of the call instruction
        self.target = target        # resolve_ilt() tuple, or None for indirect
        self.kind = kind            # 'direct' | 'import' | 'dispatch' | 'indirect'
        self.args = args            # [rcx, rdx, r8, r9, stack0, stack1, ...]
        self.effective = effective  # value of the called pointer (indirect/dispatch)
        self.ins_index = ins_index
        self.tail = tail


class Flow:
    def __init__(self, pe, start, end, on_call=None, obj_globals=None):
        self.pe = pe
        self.start = start
        self.end = end
        self.on_call = on_call
        self.obj_globals = obj_globals or {}
        self.events = []
        self.stores = []  # (site, dest_rva, value) for stores to image globals
        self._probe = {}  # call site -> eax immediate (stack-probe calls)

    @staticmethod
    def regname(name):
        return R64.get(name, (None, 0))

    def run(self):
        """Basic-block dataflow: a block's entry state is the meet (equal
        values only) of its predecessors' exit states.  The fixpoint is
        computed silently; events are recorded in one final pass."""
        ins_list = self.pe.disasm(self.start, self.end)
        self._ins_list = ins_list
        if not ins_list:
            return self.events
        base = self.pe.base
        addr_idx = {i.address - base: k for k, i in enumerate(ins_list)}
        leaders = {0}
        succ_of = {}
        for k, ins in enumerate(ins_list):
            mn = ins.mnemonic
            if mn.startswith("j") or mn in ("ret", "int3", "ud2"):
                if k + 1 < len(ins_list):
                    leaders.add(k + 1)
                t = self.pe.branch_imm(ins)
                if t is not None and t in addr_idx:
                    leaders.add(addr_idx[t])
        order = sorted(leaders)
        blocks = []
        for n, b in enumerate(order):
            e = order[n + 1] if n + 1 < len(order) else len(ins_list)
            blocks.append((b, e))
        block_at = {b: n for n, (b, _e) in enumerate(blocks)}
        preds = {n: [] for n in range(len(blocks))}
        for n, (b, e) in enumerate(blocks):
            last = ins_list[e - 1]
            mn = last.mnemonic
            succ = []
            t = self.pe.branch_imm(last)
            if mn == "jmp":
                if t is not None and t in addr_idx:
                    succ.append(block_at[addr_idx[t]])
            elif mn.startswith("j"):
                if t is not None and t in addr_idx:
                    succ.append(block_at[addr_idx[t]])
                if e < len(ins_list):
                    succ.append(block_at[e])
            elif mn in ("ret", "int3", "ud2"):
                pass
            elif e < len(ins_list):
                succ.append(block_at[e])
            succ_of[n] = succ
            for s_ in succ:
                preds[s_].append(n)
        entry = ({"rcx": ("arg", 0), "rdx": ("arg", 1), "r8": ("arg", 2),
                  "r9": ("arg", 3), "rsp": ("sp", 0)},
                 {0x28 + 8 * (k - 4): ("arg", k) for k in range(4, 12)})
        exit_state = {}
        self.final = False
        saved_events = self.events

        frame = {}

        def meet_obj(a, b):
            # A runtime object out-param is NULL-initialised before the query;
            # on the failure edge it is still 0.  Keep the object tag: code
            # that dereferences it only runs on the success edge.
            if a == b:
                return a
            if a is not None and b is not None:
                if a[0] == "obj" and b == ("imm", 0):
                    return a
                if b[0] == "obj" and a == ("imm", 0):
                    return b
            return None

        def entry_state(n):
            if n == 0:
                return dict(entry[0]), dict(entry[1])
            ps = [exit_state[p] for p in preds[n] if p in exit_state]
            if not ps:
                # Block only reachable through an unresolved jump table.  MSVC
                # x64 bodies keep rsp fixed after the prologue, so the frame
                # rsp of the entry block is the best (and only) assumption.
                return ({"rsp": frame["rsp"]} if "rsp" in frame else {}), {}
            r = dict(ps[0][0])
            m = dict(ps[0][1])
            for pr, pm in ps[1:]:
                r = {k: v for k, v in r.items() if pr.get(k) == v}
                m = {k: v2 for k, v2 in ((k, meet_obj(v, pm.get(k))) for k, v in m.items())
                     if v2 is not None}
            return r, m

        for _it in range(4):
            changed = False
            self.events = []
            for n, (b, e) in enumerate(blocks):
                regs, mem = entry_state(n)
                for k in range(b, e):
                    self._exec(ins_list[k], k, regs, mem)
                st = (regs, mem)
                if n == 0 and "rsp" in regs and "rsp" not in frame:
                    frame["rsp"] = regs["rsp"]
                if exit_state.get(n) != st:
                    exit_state[n] = st
                    changed = True
            if not changed:
                break
        self.final = True
        self.events = saved_events
        self.stores = []
        for n, (b, e) in enumerate(blocks):
            regs, mem = entry_state(n)
            for k in range(b, e):
                self._exec(ins_list[k], k, regs, mem)
        return self.events

    def _exec(self, ins, idx, regs, mem):
        try:
            self._step(ins, idx, regs, mem)
        except Exception:  # pragma: no cover - robust on odd encodings
            self._reset(regs)

    # ------------------------------------------------------------ helpers
    def _get(self, regs, name):
        full, _w = self.regname(name)
        if full is None:
            return None
        return regs.get(full)

    def _set(self, regs, name, val):
        full, width = self.regname(name)
        if full is None:
            return
        if width in (1, 2):
            # byte/word moves keep a parameter identity (bool params are
            # forwarded as mov r8b, dil) and mark a narrowed call result
            if val is not None and val[0] == "arg":
                pass
            elif val is not None and val[0] in ("ret", "u8"):
                val = val if val[0] == "u8" else ("u8", val)
            else:
                val = None
        elif width == 4 and val is not None:
            val = ("imm", val[1] & 0xFFFFFFFF) if val[0] == "imm" else val
        if val is None:
            regs.pop(full, None)
        else:
            regs[full] = val

    def _addr(self, ins, op, regs):
        m = op.mem
        if m.base == X86_REG_RIP:
            return ("addr", ins.address + ins.size + m.disp - self.pe.base)
        if m.index != 0 or m.base == 0:
            return None
        base = self._get(regs, ins.reg_name(m.base))
        if base is None:
            return None
        if base[0] == "sp":
            return ("sp", base[1] + m.disp)
        if base[0] == "imm":
            return ("imm", base[1] + m.disp)
        return ("ptr", base, m.disp)

    def _load(self, a, mem):
        if a is None:
            return None
        if a[0] == "addr":
            if a[1] in self.obj_globals:
                return self.obj_globals[a[1]]
            return ("load", a[1])
        if a[0] == "sp":
            return mem.get(a[1], ("stk", a[1]))
        if a[0] == "ptr":
            return ("deref", a[1], a[2])
        return None

    def _store(self, a, val, mem, site):
        if a is None:
            return
        if a[0] == "sp":
            if val is None:
                mem.pop(a[1], None)
            else:
                mem[a[1]] = val
        elif a[0] == "addr":
            self.stores.append((site, a[1], val))

    def _opval(self, ins, op, regs, mem):
        if op.type == X86_OP_IMM:
            return ("imm", op.imm & 0xFFFFFFFFFFFFFFFF)
        if op.type == X86_OP_REG:
            return self._get(regs, ins.reg_name(op.reg))
        if op.type == X86_OP_MEM:
            return self._load(self._addr(ins, op, regs), mem)
        return None

    @staticmethod
    def _reset(regs):
        sp = regs.get("rsp")
        regs.clear()
        if sp is not None:
            regs["rsp"] = sp

    # ------------------------------------------------------------ step
    def _step(self, ins, idx, regs, mem):
        mn = ins.mnemonic
        ops = ins.operands
        site = ins.address - self.pe.base
        if mn in ("mov", "movabs", "movzx", "movsxd", "movsx") and len(ops) == 2:
            dst, src = ops
            if dst.type == X86_OP_REG:
                v = self._opval(ins, src, regs, mem)
                if mn in ("movzx", "movsx") and v is not None and v[0] != "imm":
                    # a bool/byte parameter is forwarded as movzx edx, dl:
                    # keep the parameter identity, drop anything else
                    if not (src.type == X86_OP_REG and v[0] == "arg"):
                        v = None
                self._set(regs, ins.reg_name(dst.reg), v)
            elif dst.type == X86_OP_MEM:
                v = self._opval(ins, src, regs, mem)
                if dst.size != 8 and v is not None and v[0] != "imm":
                    v = None
                self._store(self._addr(ins, dst, regs), v, mem, site)
            return
        if mn == "lea" and len(ops) == 2:
            a = self._addr(ins, ops[1], regs)
            if a is not None and a[0] == "ptr":
                a = ("lea", a[1], a[2])
            self._set(regs, ins.reg_name(ops[0].reg), a)
            return
        if mn == "xor" and len(ops) == 2 and ops[0].type == X86_OP_REG and \
                ops[1].type == X86_OP_REG and ops[0].reg == ops[1].reg:
            self._set(regs, ins.reg_name(ops[0].reg), ("imm", 0))
            return
        if mn == "push":
            sp = regs.get("rsp", ("sp", 0))
            nsp = ("sp", sp[1] - 8)
            regs["rsp"] = nsp
            v = self._opval(ins, ops[0], regs, mem) if ops else None
            self._store(nsp, v, mem, site)
            return
        if mn == "pop":
            sp = regs.get("rsp", ("sp", 0))
            if ops and ops[0].type == X86_OP_REG:
                self._set(regs, ins.reg_name(ops[0].reg), mem.get(sp[1]))
            regs["rsp"] = ("sp", sp[1] + 8)
            return
        if mn in ("sub", "add", "and", "or", "shl", "shr") and len(ops) == 2:
            dst, src = ops
            if dst.type == X86_OP_REG:
                full, _w = self.regname(ins.reg_name(dst.reg))
                cur = regs.get(full)
                sv = self._opval(ins, src, regs, mem)
                if full == "rsp" and sv is not None and sv[0] == "ret" and                         sv[1] in self._probe:
                    # mov eax, N / call __chkstk / sub rsp, rax
                    sv = ("imm", self._probe[sv[1]])
                if full == "rsp" and cur is not None and cur[0] == "sp" and sv and sv[0] == "imm":
                    regs["rsp"] = ("sp", cur[1] - sv[1] if mn == "sub" else cur[1] + sv[1])
                    return
                if mn in ("and", "or") and sv and sv[0] == "imm":
                    imm = sv[1]
                    if mn == "or" and (imm & 0xFFFFFFFF) == 0xFFFFFFFF:
                        self._set(regs, ins.reg_name(dst.reg), ("imm", 0xFFFFFFFF))
                        return
                    if cur and cur[0] == "imm":
                        nv = cur[1] & imm if mn == "and" else cur[1] | imm
                        self._set(regs, ins.reg_name(dst.reg), ("imm", nv))
                        return
                self._set(regs, ins.reg_name(dst.reg), None)
            elif dst.type == X86_OP_MEM:
                sv = self._opval(ins, src, regs, mem)
                if mn == "and" and sv == ("imm", 0):
                    self._store(self._addr(ins, dst, regs), ("imm", 0), mem, site)
                else:
                    self._store(self._addr(ins, dst, regs), None, mem, site)
            return
        if mn == "call":
            self._call(ins, idx, regs, mem, site, tail=False)
            return
        if mn == "jmp":
            t = self.pe.branch_imm(ins)
            if t is None or not (self.start <= t < self.end):
                self._call(ins, idx, regs, mem, site, tail=True)
            return
        if mn in ("ret", "int3", "ud2"):
            return
        if mn.startswith("j") or mn in ("cmp", "test", "nop", "bt"):
            return
        if ops and ops[0].type == X86_OP_REG:
            self._set(regs, ins.reg_name(ops[0].reg), None)
        elif ops and ops[0].type == X86_OP_MEM:
            self._store(self._addr(ins, ops[0], regs), None, mem, site)

    def _call(self, ins, idx, regs, mem, site, tail):
        pe = self.pe
        target = None
        kind = "indirect"
        effective = None
        t = pe.branch_imm(ins)
        if t is not None:
            target = pe.resolve_ilt(t)
            if target[0] == "import":
                kind = "import"
            elif target[0] == "dispatch":
                kind = "dispatch"
                effective = regs.get("rax")
            else:
                kind = "direct"
        else:
            op = ins.operands[0] if ins.operands else None
            m = pe.rip_target(ins)
            if m is not None and m in pe.iat:
                target = ("import",) + pe.iat[m]
                kind = "import"
            elif m is not None and pe.guard_dispatch_slot is not None and m == pe.guard_dispatch_slot:
                kind = "dispatch"
                effective = regs.get("rax")
            elif op is not None and op.type == X86_OP_MEM:
                effective = self._load(self._addr(ins, op, regs), mem)
            elif op is not None and op.type == X86_OP_REG:
                effective = self._get(regs, ins.reg_name(op.reg))
        rax = regs.get("rax")
        if rax is not None and rax[0] == "imm" and rax[1] < 0x100000:
            self._probe[site] = rax[1]
            nxt = self._ins_list[idx + 1] if idx + 1 < len(self._ins_list) else None
            if nxt is not None and nxt.mnemonic == "sub" and nxt.op_str == "rsp, rax":
                # __chkstk: preserves every register; not a real call
                return
        sp = regs.get("rsp", ("sp", 0))[1]
        # at a tail jmp the frame is torn down: stack args start at +0x28
        sbase = sp + (0x28 if tail else 0x20)
        args = [regs.get(r) for r in ARGREGS]
        for k in range(6):
            args.append(mem.get(sbase + 8 * k))
        ev = CallEvent(site, target, kind, args, effective, idx, tail)
        self.events.append(ev)
        ret = ("ret", site, target)
        if self.on_call is not None:
            r = self.on_call(self, ev, regs, mem)
            if r is not None:
                ret = r
        # a stack slot whose address was passed may have been written by the
        # callee (out-param): it now holds "the value produced by this call"
        for a in args[:4]:
            if a is not None and a[0] == "sp" and mem.get(a[1], (None,))[0] != "obj":
                mem[a[1]] = ("out", site, target)
        for r in VOLATILE:
            regs.pop(r, None)
        regs["rax"] = ret
