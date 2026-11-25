#!/usr/bin/env python3
"""thunkscan.py -- static recovery of the statically linked GDK runtime thunk
layer in a PE (read-only; nothing is mapped, loaded or executed).

For each input DLL it reports:

  * the runtime module the thunk layer loads (LoadLibraryExW argument and
    flags) and the GetProcAddress entry points it resolves, with the globals
    they are cached in;
  * the query wrapper(s): functions that call the cached QueryApiImpl pointer
    and the calling shape of that call (rcx, rdx, r8);
  * every query site: (CLSID-like GUID, IID-like GUID, out-param);
  * every vtable call made on the returned object: slot index, the argument
    sources (which thunk parameters are forwarded), Release/AddRef calls;
  * the callers of each API thunk function, with argument shapes decoded
    (strings, code pointers, immediates, stack out-params, field loads).

API names are attached afterwards by apimap.py, only where evidence
supports them.  Usage:

  python -B thunkscan.py <dll-or-dir> [...] --json out.json
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from collections import defaultdict

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
if HERE not in sys.path:
    sys.path.insert(0, HERE)

from pe_static import PEStatic  # noqa: E402
from flow import Flow  # noqa: E402

RUNTIME_ENTRY_NAMES = (
    "QueryApiImpl", "InitializeApiImpl", "InitializeApiImplEx",
    "InitializeApiImplEx2", "UninitializeApiImpl", "GetApiVersionImpl",
    "RestartApiImpl", "RundownApiImpl", "XErrorReport",
)
LOADERS = ("LoadLibraryExW", "LoadLibraryExA", "LoadLibraryW", "LoadLibraryA",
           "GetModuleHandleW", "GetModuleHandleA", "GetModuleHandleExW")


def hx(v):
    return None if v is None else "0x%x" % v


class Scan:
    def __init__(self, path):
        self.path = path
        self.pe = PEStatic(path)
        self.events = {}      # func start -> [CallEvent]
        self.stores = {}      # func start -> [(site, rva, value)]
        self.callers = defaultdict(list)  # code rva -> [(func, CallEvent)]

    # ------------------------------------------------------------ pass 1
    def pass_all(self):
        pe = self.pe
        for a, z in pe.funcs:
            if a in self.events:
                continue
            fl = Flow(pe, a, z)
            evs = fl.run()
            self.events[a] = evs
            self.stores[a] = fl.stores
            for ev in evs:
                if ev.kind == "direct" and ev.target is not None:
                    self.callers[ev.target[1]].append((a, ev))

    # ------------------------------------------------------------ describe
    def describe(self, v, depth=0):
        pe = self.pe
        if v is None:
            return {"kind": "unknown"}
        k = v[0]
        if k == "imm":
            val = v[1]
            d = {"kind": "imm", "value": val, "hex": hx(val)}
            return d
        if k == "addr":
            rva = v[1]
            sec = pe.section_of(rva)
            d = {"kind": "addr", "rva": hx(rva), "section": sec}
            if pe.is_code(rva):
                d["kind"] = "code"
                tgt = pe.resolve_ilt(rva)
                if tgt[0] == "code":
                    d["resolved"] = hx(tgt[1])
                    if tgt[1] in pe.export_of:
                        d["export"] = pe.export_of[tgt[1]]
                if rva in pe.export_of:
                    d["export"] = pe.export_of[rva]
                return d
            s = pe.cstr(rva)
            if s is not None:
                d["kind"] = "string"
                d["text"] = s
                return d
            w = pe.wstr(rva)
            if w is not None:
                d["kind"] = "wstring"
                d["text"] = w
                return d
            g = pe.guid_at(rva)
            d["guid_if_any"] = g
            return d
        if k == "load":
            d = {"kind": "global", "rva": hx(v[1]), "section": pe.section_of(v[1])}
            return d
        if k == "sp":
            return {"kind": "stack_addr", "offset": v[1]}
        if k == "stk":
            return {"kind": "stack_value", "offset": v[1]}
        if k == "arg":
            return {"kind": "param", "index": v[1]}
        if k == "ret":
            tgt = v[2]
            d = {"kind": "ret", "site": hx(v[1])}
            if tgt is not None:
                if tgt[0] == "import":
                    d["callee"] = "%s!%s" % (tgt[1], tgt[2])
                elif tgt[0] == "code":
                    d["callee"] = hx(tgt[1])
            return d
        if k in ("deref", "lea"):
            if depth > 4:
                return {"kind": k, "offset": v[2]}
            return {"kind": "field_load" if k == "deref" else "field_addr",
                    "base": self.describe(v[1], depth + 1), "offset": v[2]}
        if k == "obj":
            return {"kind": "runtime_object", "query_site": hx(v[1])}
        if k == "out":
            d = {"kind": "out_of_call", "site": hx(v[1])}
            tgt = v[2]
            if tgt is not None and tgt[0] == "code":
                d["callee"] = hx(tgt[1])
            elif tgt is not None and tgt[0] == "import":
                d["callee"] = "%s!%s" % (tgt[1], tgt[2])
            return d
        if k == "u8":
            return {"kind": "u8", "of": self.describe(v[1], depth + 1)}
        return {"kind": str(k)}

    # ------------------------------------------------------------ pass 2
    def find_runtime_loader(self):
        pe = self.pe
        out = {"entry_points": {}, "modules": [], "query_globals": []}
        strings = {}
        for name in RUNTIME_ENTRY_NAMES:
            for r in pe.find_all(name.encode() + b"\0"):
                # exact string start (previous byte NUL or non-printable)
                prev = pe.read(r - 1, 1) if r else b"\0"
                if prev and (prev[0] == 0 or prev[0] < 0x20 or prev[0] >= 0x7f):
                    strings.setdefault(r, name)
        out["entry_strings"] = {n: hx(r) for r, n in strings.items()}
        for f, evs in self.events.items():
            ret_store = {}
            for site, rva, val in self.stores.get(f, []):
                if val is not None and val[0] == "ret":
                    ret_store.setdefault(val[1], []).append((site, rva))
            for ev in evs:
                if ev.kind != "import" or ev.target is None:
                    continue
                api = ev.target[2]
                if api == "GetProcAddress":
                    a1 = ev.args[1]
                    if a1 is not None and a1[0] == "addr" and a1[1] in strings:
                        name = strings[a1[1]]
                        glob = [hx(r) for _s, r in ret_store.get(ev.site, [])]
                        mod = ev.args[0]
                        out["entry_points"].setdefault(name, []).append({
                            "function": hx(f), "call": hx(ev.site),
                            "module_handle": self.describe(mod),
                            "cached_in": glob,
                        })
                        if name == "QueryApiImpl":
                            for _s, r in ret_store.get(ev.site, []):
                                if r not in out["query_globals"]:
                                    out["query_globals"].append(r)
                elif api in LOADERS:
                    a0 = ev.args[0]
                    name = None
                    src = None
                    if a0 is not None and a0[0] == "addr":
                        name = pe.wstr(a0[1]) if api.endswith("W") else pe.cstr(a0[1])
                        src = hx(a0[1])
                    elif a0 is not None and a0[0] == "load":
                        ptr = pe.qword(a0[1])
                        if ptr:
                            prva = ptr - pe.base
                            name = pe.wstr(prva) if api.endswith("W") else pe.cstr(prva)
                            src = "*%s -> %s" % (hx(a0[1]), hx(prva))
                    if name is None:
                        continue
                    flags = ev.args[2] if api.startswith("LoadLibraryEx") else None
                    glob = [hx(r) for _s, r in ret_store.get(ev.site, [])]
                    out["modules"].append({
                        "api": api, "function": hx(f), "call": hx(ev.site),
                        "module": name, "string": src,
                        "flags": hx(flags[1]) if flags and flags[0] == "imm" else None,
                        "cached_in": glob,
                    })
        return out

    def find_wrappers(self, qglobs):
        wrappers = {}
        direct = []
        for f, evs in self.events.items():
            for ev in evs:
                if ev.kind not in ("dispatch", "indirect"):
                    continue
                eff = ev.effective
                if eff is None or eff[0] != "load" or eff[1] not in qglobs:
                    continue
                a = ev.args[:3]
                if a[0] == ("arg", 0) and a[1] == ("arg", 1) and a[2] == ("arg", 2):
                    wrappers[f] = {"function": hx(f), "call": hx(ev.site),
                                   "query_global": hx(eff[1]),
                                   "shape": "QueryApiImpl(rcx=arg0, rdx=arg1, r8=arg2)"}
                else:
                    direct.append((f, ev))
        return wrappers, direct

    def analyse_query_function(self, f, query_targets, qglobs):
        """Re-run a function that contains query sites, tagging the out-param
        object and collecting vtable calls made on it."""
        pe = self.pe
        z = pe.func_starts[f]
        sites = []

        def on_call(fl, ev, regs, mem):
            is_query = False
            if ev.kind == "direct" and ev.target and ev.target[1] in query_targets:
                is_query = True
            if ev.kind in ("dispatch", "indirect") and ev.effective is not None and                     ev.effective[0] == "load" and ev.effective[1] in qglobs:
                is_query = True
            if not is_query:
                return None
            out = ev.args[2]
            tag = ev.site
            if fl.final:
                sites.append({"query_site": ev.site, "clsid": ev.args[0],
                              "iid": ev.args[1], "out": out, "vcalls": []})
            sp = regs.get("rsp", ("sp", 0))[1]
            for k in range(8):
                mem.pop(sp + 0x20 + 8 * k, None)
            if out is not None and out[0] == "sp":
                mem[out[1]] = ("obj", tag)
            elif out is not None and out[0] == "addr":
                fl.obj_globals[out[1]] = ("obj", tag)
            return None

        fl = Flow(pe, f, z, on_call=on_call)
        evs = fl.run()
        by_tag = {s["query_site"]: s for s in sites}
        for ev in evs:
            eff = ev.effective
            if eff is None or eff[0] != "deref":
                continue
            vt = eff[1]
            if vt is None or vt[0] != "deref" or vt[2] != 0:
                continue
            obj = vt[1]
            if obj is None or obj[0] != "obj" or obj[1] not in by_tag:
                continue
            this = ev.args[0]
            by_tag[obj[1]]["vcalls"].append({
                "site": ev.site, "offset": eff[2], "slot": eff[2] // 8,
                "this_ok": this == obj, "args": ev.args[1:],
                "result_use": self.result_use(ev.site, z),
            })
        return sites

    def result_use(self, site, end):
        """How the instruction stream right after a call consumes rax:
        'int32' (mov r32, eax), 'u8' (mov r8, al / movzx / test al),
        'int64' (mov r64, rax) or 'void' (rax overwritten unread)."""
        pe = self.pe
        ins = pe.disasm(site, min(end, site + 64))
        for i in ins[1:5]:
            ops = i.op_str.replace(" ", "").split(",")
            reads = ops[1:] if i.mnemonic in ("mov", "movzx", "movsx", "movsxd", "lea") else ops
            joined = ",".join(reads)
            if i.mnemonic in ("mov",) and len(ops) == 2 and ops[1] in ("eax",):
                return "int32"
            if i.mnemonic in ("mov",) and len(ops) == 2 and ops[1] == "al":
                return "u8"
            if i.mnemonic in ("movzx", "movsx") and len(ops) == 2 and ops[1] == "al":
                return "u8"
            if i.mnemonic == "test" and ops[:1] == ["al"]:
                return "u8"
            if i.mnemonic == "test" and ops[:1] == ["eax"]:
                return "int32"
            if i.mnemonic in ("mov",) and len(ops) == 2 and ops[1] == "rax":
                return "int64"
            if i.mnemonic in ("mov", "lea", "xor") and ops and ops[0] in ("rax", "eax", "al"):
                if "rax" not in joined and "eax" not in joined and "al" != joined:
                    return "void"
            if i.mnemonic in ("call", "ret"):
                return "void"
        return "unknown"

    def scan(self):
        pe = self.pe
        res = {"file": os.path.basename(self.path), "path": self.path,
               "image_base": hx(pe.base), "functions": len(pe.funcs),
               "guard_dispatch_slot": hx(pe.guard_dispatch_slot)}
        self.pass_all()
        loader = self.find_runtime_loader()
        res["runtime_loader"] = {
            "modules": loader["modules"],
            "entry_points": loader["entry_points"],
            "entry_strings": loader["entry_strings"],
            "query_globals": [hx(g) for g in loader["query_globals"]],
        }
        # every call made through a cached runtime entry point
        glob_name = {}
        for name, recs in loader["entry_points"].items():
            for r in recs:
                for g in r["cached_in"]:
                    glob_name[int(g, 16)] = name
        calls = []
        for f, evs in sorted(self.events.items()):
            for ev in evs:
                eff = ev.effective
                if ev.kind in ("dispatch", "indirect") and eff is not None and                         eff[0] == "load" and eff[1] in glob_name:
                    calls.append({"entry": glob_name[eff[1]], "global": hx(eff[1]),
                                  "function": hx(f), "site": hx(ev.site),
                                  "args": [self.describe(a) for a in ev.args[:4]]})
        res["runtime_loader"]["entry_calls"] = calls
        qglobs = set(loader["query_globals"])
        res["thunk_layer"] = bool(qglobs)
        res["query_wrappers"] = []
        res["query_sites"] = []
        if not qglobs:
            res["negative_evidence"] = self.negative_evidence()
            return res
        wrappers, direct = self.find_wrappers(qglobs)
        res["query_wrappers"] = list(wrappers.values())
        # ILT stubs that jump to a wrapper count as the wrapper
        query_targets = set(wrappers)
        funcs_with_sites = set(f for f, _ev in direct)
        for w in wrappers:
            for f, ev in self.callers.get(w, []):
                funcs_with_sites.add(f)
        out_sites = []
        for f in sorted(funcs_with_sites):
            if f in wrappers:
                continue
            for s in self.analyse_query_function(f, query_targets, qglobs):
                out_sites.append((f, s))
        thunk_funcs = {}
        for f, s in out_sites:
            clsid = s["clsid"]
            iid = s["iid"]
            rec = {
                "function": hx(f),
                "function_end": hx(pe.func_starts[f]),
                "query_site": hx(s["query_site"]),
                "clsid": self.guid_of(clsid),
                "iid": self.guid_of(iid),
                "clsid_rva": hx(clsid[1]) if clsid and clsid[0] == "addr" else None,
                "iid_rva": hx(iid[1]) if iid and iid[0] == "addr" else None,
                "out": self.describe(s["out"]),
                "vtable_calls": [],
            }
            api_calls = []
            for vc in s["vcalls"]:
                fwd = []
                for a in vc["args"]:
                    fwd.append(a)
                arity = 0
                for k, a in enumerate(fwd):
                    if a == ("arg", k):
                        arity = k + 1
                    else:
                        break
                d = {"site": hx(vc["site"]), "slot": vc["slot"], "offset": hx(vc["offset"]),
                     "this_is_object": vc["this_ok"], "result_use": vc["result_use"],
                     "role": {0: "QueryInterface", 1: "AddRef", 2: "Release"}.get(vc["slot"], "method"),
                     "forwarded_params": arity,
                     "args": [self.describe(a) for a in fwd[:arity + 2]]}
                rec["vtable_calls"].append(d)
                if d["role"] == "method":
                    api_calls.append(d)
            rec["method_slots"] = [d["slot"] for d in api_calls]
            rec["release_after"] = any(d["role"] == "Release" for d in rec["vtable_calls"])
            res["query_sites"].append(rec)
            thunk_funcs.setdefault(f, []).append(rec)
        # callers of every function that hosts a query site
        res["thunk_functions"] = []
        for f, recs in sorted(thunk_funcs.items()):
            callers = []
            seen = set()
            entries = [f] + self.ilt_aliases(f)
            for t in entries:
                for cf, ev in self.callers.get(t, []):
                    if (cf, ev.site) in seen:
                        continue
                    seen.add((cf, ev.site))
                    callers.append({
                        "caller": hx(cf),
                        "caller_export": pe.export_of.get(cf),
                        "site": hx(ev.site),
                        "tail": ev.tail,
                        "args": [self.describe(a) for a in ev.args[:8]],
                        "caller_strings": self.function_strings(cf, limit=6),
                    })
            arities = [d["forwarded_params"] for r in recs for d in r["vtable_calls"]
                       if d["role"] == "method"]
            results = [d["result_use"] for r in recs for d in r["vtable_calls"]
                       if d["role"] == "method"]
            res["thunk_functions"].append({
                "function": hx(f),
                "export": pe.export_of.get(f),
                "query_sites": [r["query_site"] for r in recs],
                "families": sorted(set("%s|%s" % (r["clsid"], r["iid"]) for r in recs)),
                "method_slots": [s for r in recs for s in r["method_slots"]],
                "forwarded_params": arities,
                "result_use": results,
                "callers": callers,
            })
        return res

    @staticmethod
    def ilt_aliases(_f):
        """Calls through ILT stubs are already resolved to the real target by
        PEStatic.resolve_ilt(), so callers[f] includes them."""
        return []

    def guid_of(self, v):
        if v is None or v[0] != "addr":
            return None
        return self.pe.guid_at(v[1])

    def function_strings(self, f, limit=6):
        pe = self.pe
        z = pe.func_starts.get(f)
        if z is None:
            return []
        out = []
        for ins in pe.disasm(f, z):
            if ins.mnemonic != "lea":
                continue
            t = pe.rip_target(ins)
            if t is None or pe.is_code(t):
                continue
            s = pe.cstr(t) or pe.wstr(t)
            if s and len(s) >= 4 and s not in out:
                out.append(s[:90])
                if len(out) >= limit:
                    break
        return out

    def negative_evidence(self):
        pe = self.pe
        loaders = sorted(set(n for _r, (_d, n) in pe.iat.items()
                             if n in LOADERS or n == "GetProcAddress"))
        hits = {}
        for needle in (b"QueryApiImpl", b"InitializeApiImpl", "xgameruntime".encode("utf-16-le"),
                       b"xgameruntime", "gameplatformservices".encode("utf-16-le"),
                       b"XTaskQueue", b"XAsync"):
            hits[needle.decode("latin1").replace("\0", "")] = len(pe.find_all(needle))
        return {"loader_imports": loaders, "string_hits": hits}


def collect_inputs(paths):
    files = []
    for p in paths:
        if os.path.isdir(p):
            for n in sorted(os.listdir(p)):
                if n.lower().endswith(".dll"):
                    files.append(os.path.join(p, n))
        else:
            files.append(p)
    return files


def main(argv=None):
    ap = argparse.ArgumentParser(description=__doc__.split("\n")[0])
    ap.add_argument("inputs", nargs="+")
    ap.add_argument("--json", help="write raw scan JSON here")
    args = ap.parse_args(argv)
    out = []
    for f in collect_inputs(args.inputs):
        sc = Scan(f)
        r = sc.scan()
        out.append(r)
        print("%-36s funcs=%-5d thunk_layer=%s query_sites=%d" % (
            r["file"], r["functions"], r["thunk_layer"], len(r["query_sites"])))
    if args.json:
        with open(args.json, "w", encoding="utf-8") as fh:
            json.dump(out, fh, indent=1)
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
