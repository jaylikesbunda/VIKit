#!/usr/bin/env python3
"""apimap.py -- attach public API names to recovered (GUID, vtable slot)
pairs, only where static evidence supports a name.

Input: the raw JSON written by thunkscan.py.  Output: thunk-abi.json and
thunk-abi.md.

Evidence model
--------------
The public signatures below are transcribed from the Microsoft Learn GDK
reference pages (XAsync.h, XAsyncProvider.h, XTaskQueue.h, XThread.h).  Only
the parameter *shape* is used: count, coarse kind, return class.

  1. A family (CLSID|IID) is evaluated against the table only when it holds
     an *anchor*: a slot whose call sites pin it to one API with properties
     no other table entry has (XAsyncBegin: 5 params, an identity-name string
     or an exported identity function plus a provider code pointer;
     XTaskQueueCreate: two dispatch-mode immediates in 0..3 and an out-param).
  2. Within an anchored family each slot is matched by arity + return class
     (int32 / u8 / void, from how the thunk consumes rax) and every call-site
     argument must be admissible for the parameter kind.
  3. high   = one candidate left AND at least one call-context fact (enum
              immediate, callback code pointer, identity string, HRESULT
              constant, or a handle produced by another mapped slot).
     medium = one candidate left by shape alone (no call sites in any binary),
              after the high-confidence names are removed.
     unknown = anything else.  Families without an anchor stay unknown.
"""
from __future__ import annotations

import argparse
import datetime
import json
import os
import sys
from collections import defaultdict

sys.dont_write_bytecode = True

# name, return class, params  -- Microsoft Learn GDK reference signatures
LEARN = "https://learn.microsoft.com/gaming/gdk/_content/gc/reference/system/"
PUBLIC = [
    ("XAsyncGetStatus", "int32", ["async", "bool"], "xasync/functions/xasyncgetstatus"),
    ("XAsyncGetResultSize", "int32", ["async", "out"], "xasync/functions/xasyncgetresultsize"),
    ("XAsyncCancel", "void", ["async"], "xasync/functions/xasynccancel"),
    ("XAsyncRun", "int32", ["async", "code"], "xasync/functions/xasyncrun"),
    ("XAsyncBegin", "int32", ["async", "ptr", "identity", "str", "code"],
     "xasyncprovider/functions/xasyncbegin"),
    ("XAsyncBeginAlloc", "int32", ["async", "identity", "str", "code", "size", "size", "ptr"],
     "xasyncprovider/functions/xasyncbeginalloc"),
    ("XAsyncSchedule", "int32", ["async", "u32"], "xasyncprovider/functions/xasyncschedule"),
    ("XAsyncComplete", "void", ["async", "hresult", "size"], "xasyncprovider/functions/xasynccomplete"),
    ("XAsyncGetResult", "int32", ["async", "identity", "size", "ptr", "out?"],
     "xasyncprovider/functions/xasyncgetresult"),
    ("XTaskQueueCreate", "int32", ["mode", "mode", "out"], "xtaskqueue/functions/xtaskqueuecreate"),
    ("XTaskQueueGetPort", "int32", ["queue", "port", "out"], "xtaskqueue/functions/xtaskqueuegetport"),
    ("XTaskQueueCreateComposite", "int32", ["porth", "porth", "out"],
     "xtaskqueue/functions/xtaskqueuecreatecomposite"),
    ("XTaskQueueDispatch", "u8", ["queue", "port", "u32"], "xtaskqueue/functions/xtaskqueuedispatch"),
    ("XTaskQueueCloseHandle", "void", ["queue"], "xtaskqueue/functions/xtaskqueueclosehandle"),
    ("XTaskQueueTerminate", "int32", ["queue", "bool", "ptr", "code?"],
     "xtaskqueue/functions/xtaskqueueterminate"),
    ("XTaskQueueSubmitCallback", "int32", ["queue", "port", "ptr", "code"],
     "xtaskqueue/functions/xtaskqueuesubmitcallback"),
    ("XTaskQueueSubmitDelayedCallback", "int32", ["queue", "port", "u32", "ptr", "code"],
     "xtaskqueue/functions/xtaskqueuesubmitdelayedcallback"),
    ("XTaskQueueRegisterWaiter", "int32", ["queue", "port", "handle", "ptr", "code", "out"],
     "xtaskqueue/functions/xtaskqueueregisterwaiter"),
    ("XTaskQueueUnregisterWaiter", "void", ["queue", "token"],
     "xtaskqueue/functions/xtaskqueueunregisterwaiter"),
    ("XTaskQueueDuplicateHandle", "int32", ["queue", "out"],
     "xtaskqueue/functions/xtaskqueueduplicatehandle"),
    ("XTaskQueueRegisterMonitor", "int32", ["queue", "ptr", "code", "out"],
     "xtaskqueue/functions/xtaskqueueregistermonitor"),
    ("XTaskQueueUnregisterMonitor", "void", ["queue", "token"],
     "xtaskqueue/functions/xtaskqueueunregistermonitor"),
    ("XTaskQueueGetCurrentProcessTaskQueue", "u8", ["out"],
     "xtaskqueue/functions/xtaskqueuegetcurrentprocesstaskqueue"),
    ("XTaskQueueSetCurrentProcessTaskQueue", "void", ["queue"],
     "xtaskqueue/functions/xtaskqueuesetcurrentprocesstaskqueue"),
    ("XThreadIsTimeSensitive", "u8", [], "xthread/functions/xthreadistimesensitive"),
    ("XThreadSetTimeSensitive", "int32", ["bool"], "xthread/functions/xthreadsettimesensitive"),
    ("XThreadAssertNotTimeSensitive", "void", [], "xthread/functions/xthreadassertnottimesensitive"),
]
SIG = {n: (r, p, LEARN + u) for n, r, p, u in PUBLIC}
FEATURE_OF = {n: n[:n.index("Queue") + 5] if n.startswith("XTaskQueue") else
              ("XAsync" if n.startswith("XAsync") else "XThread") for n in SIG}


# Curated call context from the MIT-licensed libHttpClient source (oracle
# checkout under extract/vice-parity/runtime-thunks/oracle, commit c5007fd9).
# Keyed by the libHttpClient export that hosts the call site; lists the
# public APIs that export's body calls.  Used only to break ties between
# shape-identical candidates; never as the sole evidence for a name.
SOURCE_CONTEXT = {
    "HCCleanup": (["XTaskQueueCreate", "XAsyncGetStatus",
                   "XTaskQueueTerminate", "XTaskQueueCloseHandle"],
                  "Source/Global/global_publics.cpp:41-63"),
    "HCGetWebSocketConnectResult": (["XAsyncGetResult"], "Source/WebSocket/websocket_publics.cpp:436-447"),
    "HCGetWebSocketSendMessageResult": (["XAsyncGetResult"], "Source/WebSocket/websocket_publics.cpp:453-464"),
}

QUEUE_PRODUCERS = {"XTaskQueueCreate": 2, "XTaskQueueCreateComposite": 2,
                   "XTaskQueueDuplicateHandle": 1}
PORT_PRODUCERS = {"XTaskQueueGetPort": 2}


class Ctx:
    """Typing context shared by the family evaluations."""

    def __init__(self, raw):
        self.providers = set()      # (dll, function) passed as XAsyncBegin provider
        self.thunk_slot = {}        # (dll, thunk function) -> (family, slot)
        self.mapped = {}            # (family, slot) -> name
        self.calls_by_caller = defaultdict(list)  # (dll, caller) -> [(fam, slot, args)]
        for dll in raw:
            for t in dll.get("thunk_functions", []):
                if len(t["method_slots"]) != 1 or not t["families"]:
                    continue
                key = (t["families"][0], t["method_slots"][0])
                self.thunk_slot[(dll["file"], t["function"])] = key
                for c in t["callers"]:
                    self.calls_by_caller[(dll["file"], c["caller"])].append(key + (c["args"],))

    def producer_type(self, dll, callee):
        key = self.thunk_slot.get((dll, callee))
        if key is None:
            return None
        name = self.mapped.get(key)
        if name in QUEUE_PRODUCERS:
            return "queue"
        if name in PORT_PRODUCERS:
            return "porth"
        return None

    def vtype(self, dll, caller, a):
        """Coarse value type from public layouts and mapped producers."""
        k = a.get("kind")
        if k == "out_of_call":
            return self.producer_type(dll, a.get("callee"))
        in_provider = (dll, caller) in self.providers
        if in_provider and k == "field_load" and a.get("offset") == 0:
            b = a["base"]
            # XAsyncProviderData* is the provider's 2nd parameter; .async at +0
            if b.get("kind") == "param" and b.get("index") == 1:
                return "async"
            # data->async->queue: XAsyncBlock.queue at +0
            if b.get("kind") == "field_load" and b.get("offset") == 0 and \
                    b["base"].get("kind") == "param" and b["base"].get("index") == 1:
                return "queue"
        if k in ("stack_addr", "field_addr"):
            return "address"
        return None


def kind_ok(kind, a, t=None):
    """Is call-site argument descriptor `a` (typed `t`) admissible?"""
    k = a.get("kind")
    if t is not None:
        if kind == "queue":
            return t == "queue"
        if kind == "porth":
            return t == "porth"
        if kind == "async":
            return t in ("async", "address")
        if kind in ("out", "out?"):
            return t == "address"
        if kind in ("identity", "ptr"):
            return True
        return t not in ("queue", "porth", "async", "address")
    if k in ("unknown", "param", "global", "stack_value", "ret", "out_of_call",
             "field_load", "u8"):
        return True
    imm = a.get("value") if k == "imm" else None
    if kind == "mode":
        return k == "imm" and 0 <= imm <= 3
    if kind in ("port", "bool"):
        return k == "imm" and imm in (0, 1)
    if kind == "code":
        return k == "code"
    if kind == "code?":
        return k == "code" or (k == "imm" and imm == 0)
    if kind == "str":
        return k == "string" or (k == "imm" and imm == 0)
    if kind == "identity":
        return k in ("code", "string", "addr") or (k == "imm" and imm == 0)
    if kind == "out":
        return k in ("stack_addr", "field_addr")
    if kind == "out?":
        return k in ("stack_addr", "field_addr") or (k == "imm" and imm == 0)
    if kind == "async":
        return k in ("stack_addr", "field_addr")
    if kind == "queue":
        return k == "imm" and imm == 0
    if kind == "porth":
        return False
    if kind == "hresult":
        return k == "imm" and imm <= 0xFFFFFFFF and (imm in (0, 1) or (imm & 0x80000000) != 0)
    if kind in ("u32", "size", "handle", "token"):
        return k == "imm"
    if kind == "ptr":
        return True
    return False


def admissible(name, callers, ctx):
    _ret, params, _url = SIG[name]
    for c in callers:
        for kind, a in zip(params, c["args"][:len(params)]):
            if not kind_ok(kind, a, ctx.vtype(c["dll"], c["caller"], a)):
                return False
    return True


def describe_short(a):
    k = a.get("kind")
    if k == "stack_addr":
        return "&stack%+d" % a["offset"]
    if k == "field_addr":
        return "&(...+%d)" % a["offset"]
    return k


def facts_for(name, callers, ctx):
    """Positive call-context facts supporting `name` at these call sites."""
    _ret, params, _url = SIG[name]
    facts = []
    for c in callers:
        args = c["args"][:len(params)]
        exp = c.get("caller_export")
        if exp in SOURCE_CONTEXT and name in SOURCE_CONTEXT[exp][0]:
            facts.append(("source-context", "%s@%s is export %s; libHttpClient %s calls %s" % (
                c["caller"], c["site"], exp, SOURCE_CONTEXT[exp][1], name)))
        for i, (kind, a) in enumerate(zip(params, args)):
            k = a.get("kind")
            t = ctx.vtype(c["dll"], c["caller"], a)
            where = "%s:%s@%s arg%d" % (c["dll"].split(".")[0], c["caller"], c["site"], i)
            if kind in ("mode", "port", "bool") and k == "imm":
                facts.append(("enum", "%s = %d (%s)" % (where, a["value"], kind)))
            elif kind in ("code", "code?") and k == "code":
                facts.append(("callback", "%s = code %s" % (where, a.get("resolved", a.get("rva")))))
            elif kind == "str" and k == "string":
                facts.append(("identity-name", '%s = "%s"' % (where, a["text"])))
            elif kind == "identity" and k == "code" and a.get("export"):
                facts.append(("identity-export", "%s = &%s" % (where, a["export"])))
            elif kind == "hresult" and k == "imm" and a["value"] & 0x80000000:
                facts.append(("hresult", "%s = 0x%08x" % (where, a["value"])))
            elif kind in ("queue", "porth") and k == "out_of_call" and t == kind:
                facts.append(("handle-flow", "%s = %s handle written by %s at %s" % (
                    where, kind, a.get("callee"), a.get("site"))))
            elif kind == "queue" and t == "queue" and k == "field_load":
                facts.append(("public-layout", "%s = data->async->queue "
                              "(XAsyncProviderData.async@0, XAsyncBlock.queue@0)" % where))
            elif kind == "async" and t == "async":
                facts.append(("public-layout", "%s = data->async (XAsyncProviderData.async@0) "
                              "inside an XAsyncBegin provider" % where))
            elif kind == "async" and t == "address":
                for fam, slot, pargs in ctx.calls_by_caller.get((c["dll"], c["caller"]), []):
                    pname = ctx.mapped.get((fam, slot))
                    if pname in QUEUE_PRODUCERS and pargs[QUEUE_PRODUCERS[pname]] == a:
                        facts.append(("public-layout", "%s = %s, the address %s wrote a queue "
                                      "handle to (XAsyncBlock.queue@0)" % (where, describe_short(a), pname)))
                        break
    return facts


def anchor(slotrec):
    """Return an API name if this slot is an anchor, else None."""
    ar = slotrec["arity"]
    ret = slotrec["ret"]
    callers = slotrec["callers"]
    if ar == 5 and ret == "int32":
        for c in callers:
            a = c["args"]
            if len(a) >= 5 and a[4].get("kind") == "code" and (
                    a[3].get("kind") == "string" or
                    (a[2].get("kind") == "code" and a[2].get("export"))):
                return "XAsyncBegin"
    if ar == 3 and ret == "int32":
        for c in callers:
            a = c["args"]
            if all(x.get("kind") == "imm" and 0 <= x["value"] <= 3 for x in a[:2]) and \
                    a[2].get("kind") in ("stack_addr", "field_addr"):
                return "XTaskQueueCreate"
    return None


def collect(raw):
    """Group thunk functions by (family, slot) across all binaries."""
    slots = defaultdict(lambda: {"thunks": [], "callers": [], "arity": None, "ret": None,
                                 "arities": set(), "rets": set()})
    for dll in raw:
        for t in dll.get("thunk_functions", []):
            if len(t["method_slots"]) != 1:
                continue
            fam = t["families"][0] if t["families"] else "?"
            slot = t["method_slots"][0]
            rec = slots[(fam, slot)]
            rec["thunks"].append({"dll": dll["file"], "function": t["function"],
                                  "query_sites": t["query_sites"]})
            rec["arities"].add(t["forwarded_params"][0])
            rec["rets"].add(t["result_use"][0])
            for c in t["callers"]:
                c = dict(c)
                c["dll"] = dll["file"]
                rec["callers"].append(c)
    for rec in slots.values():
        rec["arity"] = max(rec["arities"]) if rec["arities"] else None
        rec["ret"] = sorted(rec["rets"])[0] if len(rec["rets"]) == 1 else "/".join(sorted(rec["rets"]))
    return slots


def prologue_slots(raw):
    """(family, slot) of 0-arg void thunks invoked as a prologue by other
    thunks: the XThreadAssertNotTimeSensitive pattern."""
    out = defaultdict(set)
    for dll in raw:
        tf = {t["function"]: t for t in dll.get("thunk_functions", [])}
        for t in tf.values():
            if t["forwarded_params"] != [0] or t["result_use"] != ["void"]:
                continue
            for c in t["callers"]:
                if c["caller"] in tf and c["caller"] != t["function"]:
                    out[(t["families"][0], t["method_slots"][0])].add(
                        "%s:%s" % (dll["file"], c["caller"]))
    return out


def map_family(fam, famslots, prologues, ctx):
    """Iterative assignment: high-confidence names first (unique admissible
    candidate with a call-context fact, or the only candidate with any fact),
    re-typing values after every assignment; then shape-unique leftovers."""
    final = {}
    detail = {}
    for slot, rec in famslots.items():
        if anchor(rec) == "XAsyncBegin":
            for c in rec["callers"]:
                a = c["args"]
                if len(a) >= 5 and a[4].get("kind") == "code":
                    ctx.providers.add((c["dll"], a[4].get("resolved", a[4].get("rva"))))

    def evaluate(slot):
        rec = famslots[slot]
        used = set(v[0] for s2, v in final.items() if s2 != slot)
        cands = [n for n, (ret, params, _u) in SIG.items()
                 if len(params) == rec["arity"] and ret == rec["ret"] and n not in used
                 and admissible(n, rec["callers"], ctx)]
        facts = {n: facts_for(n, rec["callers"], ctx) for n in cands}
        if (fam, slot) in prologues and "XThreadAssertNotTimeSensitive" in cands:
            facts["XThreadAssertNotTimeSensitive"].append(
                ("prologue", "0-arg void slot invoked first by %d other thunk(s), e.g. %s" % (
                    len(prologues[(fam, slot)]), ", ".join(sorted(prologues[(fam, slot)])[:4]))))
        return cands, facts

    for _round in range(60):
        progress = False
        for slot in sorted(famslots):
            if slot in final:
                continue
            cands, facts = evaluate(slot)
            strong = [n for n in cands if facts[n]]
            if len(cands) == 1 and strong:
                final[slot] = (cands[0], "high")
            elif len(strong) == 1 and len(cands) > 1:
                final[slot] = (strong[0], "high-context")
            elif len(strong) > 1 and len([n for n in strong if any(
                    f[0] == "source-context" for f in facts[n])]) == 1:
                # tie broken by the source body of the calling export
                final[slot] = ([n for n in strong if any(
                    f[0] == "source-context" for f in facts[n])][0], "high-context")
            else:
                continue
            ctx.mapped[(fam, slot)] = final[slot][0]
            progress = True
        if progress:
            continue
        for slot in sorted(famslots):
            if slot in final:
                continue
            cands, facts = evaluate(slot)
            if len(cands) == 1:
                final[slot] = (cands[0], "medium")
                ctx.mapped[(fam, slot)] = cands[0]
                progress = True
                break
        if not progress:
            break
    for slot in famslots:
        cands, facts = evaluate(slot)
        detail[slot] = {"candidates": cands, "facts": facts}
    return final, detail


XASYNC_H_ORDER = ["XAsyncGetStatus", "XAsyncGetResultSize", "XAsyncCancel", "XAsyncRun"]


def order_hint(slot, final, cands):
    """Declaration-order / adjacency hint for an unresolved slot.  Reported
    as a hint only; it never produces a mapping."""
    names = {s: v[0] for s, v in final.items()}
    prev = names.get(slot - 1, "")
    if prev.startswith("XTaskQueueRegister"):
        want = prev.replace("Register", "Unregister")
        if want in cands:
            return "slot %d is %s; adjacency suggests %s" % (slot - 1, prev, want)
    for i, n in enumerate(XASYNC_H_ORDER):
        if n in cands:
            # anchor on a mapped XAsync.h neighbour with the same distance
            for s2, n2 in names.items():
                if n2 in XASYNC_H_ORDER and s2 - slot == XASYNC_H_ORDER.index(n2) - i:
                    return ("XAsync.h declares %s; slot %d is %s, so declaration order "
                            "suggests %s" % (", ".join(XASYNC_H_ORDER), s2, n2, n))
    return None


def family_hint(famslots):
    """API-name-like tokens in the strings of the functions that call this
    family's thunks (excluding XAsync/XTaskQueue, which every caller uses)."""
    import re
    from collections import Counter
    cnt = Counter()
    for rec in famslots.values():
        for c in rec["callers"]:
            for st in c.get("caller_strings", []):
                for tok in re.findall(r"\bX[A-Z][a-z]+[A-Za-z0-9]*", st):
                    if tok.startswith(("XAsync", "XTaskQueue")):
                        continue
                    m = re.match(r"X[A-Z][a-z]+", tok)
                    cnt[m.group(0)] += 1
    return ["%s (%d string refs in callers)" % kv for kv in cnt.most_common(3)]


def build(raw, out_json, out_md, raw_path):
    slots = collect(raw)
    prologues = prologue_slots(raw)
    ctx = Ctx(raw)
    families = defaultdict(dict)
    for (fam, slot), rec in slots.items():
        families[fam][slot] = rec
    fam_out = []
    total_slots = mapped_high = mapped_medium = 0
    for fam, famslots in sorted(families.items(), key=lambda kv: (-len(kv[1]), kv[0])):
        anchors = {s: anchor(r) for s, r in famslots.items()}
        anchors = {s: a for s, a in anchors.items() if a}
        clsid, iid = (fam.split("|") + ["?"])[:2]
        entry = {"clsid": clsid, "iid": iid, "clsid_equals_iid": clsid == iid,
                 "anchors": {str(s): a for s, a in sorted(anchors.items())},
                 "feature": None, "slots": []}
        final, detail = ({}, {})
        if len(set(anchors.values())) >= 2:
            final, detail = map_family(fam, famslots, prologues, ctx)
            entry["feature"] = "XAsync + XTaskQueue + XThread (combined runtime interface)"
            entry["feature_evidence"] = (
                "anchors %s: XAsyncBegin (identity-name strings + provider code pointer) "
                "and XTaskQueueCreate (dispatch-mode immediates + out handle)" %
                ", ".join("slot %d=%s" % (s, a) for s, a in sorted(anchors.items())))
        else:
            entry["feature_evidence"] = "no anchor: not evaluated against the XAsync/XTaskQueue/XThread table"
            fh = family_hint(famslots)
            if fh:
                entry["feature_hint_not_evidence"] = fh
        lo = min(famslots)
        hi = max(famslots)
        for slot in range(lo, hi + 1):
            rec = famslots.get(slot)
            if rec is None:
                entry["slots"].append({"slot": slot, "status": "absent",
                                       "note": "no thunk with this slot in any scanned binary"})
                continue
            total_slots += 1
            name, conf = final.get(slot, (None, "unknown"))
            d = {"slot": slot, "vtable_offset": "0x%x" % (slot * 8),
                 "params": rec["arity"], "result": rec["ret"],
                 "thunks": rec["thunks"], "call_sites": len(rec["callers"]),
                 "api": name or "unknown", "confidence": conf}
            if name:
                d["learn"] = SIG[name][2]
                d["public_signature_shape"] = {"return": SIG[name][0], "params": SIG[name][1]}
                d["evidence"] = ["shape: %d params, %s result == public signature" % (
                    rec["arity"], rec["ret"])] + [
                    "%s: %s" % f for f in detail[slot]["facts"][name][:8]]
                others = [n for n in detail[slot]["candidates"] if n != name]
                if others:
                    d["other_shape_candidates"] = others
                if conf == "high":
                    mapped_high += 1
                elif conf == "high-context":
                    mapped_high += 1
                else:
                    mapped_medium += 1
            elif slot in detail:
                d["shape_candidates"] = detail[slot]["candidates"]
                h = order_hint(slot, final, detail[slot]["candidates"])
                if h:
                    d["hint_not_evidence"] = h
            d["sample_call_sites"] = [
                {"dll": c["dll"], "caller": c["caller"], "site": c["site"],
                 "args": c["args"][:max(rec["arity"] or 0, 1)],
                 "caller_strings": c["caller_strings"][:3]}
                for c in rec["callers"][:4]]
            entry["slots"].append(d)
        fam_out.append(entry)

    dll_out = []
    thunk_sites = 0
    for dll in raw:
        thunk_sites += len(dll.get("query_sites", []))
        dll_out.append({
            "file": dll["file"], "functions": dll["functions"],
            "thunk_layer": dll["thunk_layer"],
            "runtime_modules": [m for m in dll["runtime_loader"]["modules"]
                                if m["module"].lower() in ("xgameruntime.dll",
                                                           "gameplatformservices.dll")],
            "entry_points": {k: [{"function": r["function"], "call": r["call"],
                                  "cached_in": r["cached_in"]} for r in v]
                             for k, v in dll["runtime_loader"]["entry_points"].items()},
            "entry_calls": dll["runtime_loader"].get("entry_calls", []),
            "query_globals": dll["runtime_loader"].get("query_globals", []),
            "query_wrappers": dll.get("query_wrappers", []),
            "query_sites": len(dll.get("query_sites", [])),
            "thunk_functions": len(dll.get("thunk_functions", [])),
            "negative_evidence": dll.get("negative_evidence"),
        })
    guids = set()
    for f in fam_out:
        guids.add(f["clsid"])
        guids.add(f["iid"])
    counts = {
        "dlls_scanned": len(raw),
        "dlls_with_thunk_layer": sum(1 for d in raw if d["thunk_layer"]),
        "thunk_sites": thunk_sites,
        "thunk_functions": sum(len(d.get("thunk_functions", [])) for d in raw),
        "families": len(fam_out),
        "distinct_guids": len(guids),
        "distinct_family_slots": total_slots,
        "mapped": mapped_high + mapped_medium,
        "mapped_high": mapped_high,
        "mapped_medium": mapped_medium,
        "unknown": total_slots - mapped_high - mapped_medium,
    }
    doc = {
        "schema": "vikit/thunk-abi/1",
        "generated": datetime.date.today().isoformat(),
        "generator": "tools/gdk-abi/thunks (thunkscan.py + apimap.py); static, read-only",
        "raw_scan": raw_path,
        "protocol": protocol_summary(raw),
        "counts": counts,
        "dlls": dll_out,
        "families": fam_out,
    }
    with open(out_json, "w", encoding="utf-8") as fh:
        json.dump(doc, fh, indent=1)
    write_md(doc, out_md)
    return doc


def protocol_summary(raw):
    out = {}
    for dll in raw:
        if not dll["thunk_layer"]:
            continue
        mods = dll["runtime_loader"]["modules"]
        out[dll["file"]] = {
            "modules": ["%s via %s(flags=%s) cached in %s" % (
                m["module"], m["api"], m["flags"], ",".join(m["cached_in"]))
                for m in mods if m["module"].lower() in ("xgameruntime.dll", "gameplatformservices.dll")],
            "entry_points": sorted(dll["runtime_loader"]["entry_points"]),
            "query_call_shape": [w["shape"] for w in dll.get("query_wrappers", [])],
        }
    return out


def write_md(doc, path):
    c = doc["counts"]
    L = []
    L.append("# Runtime thunk ABI (static recovery)\n")
    L.append("Generated %s by `%s`. Raw scan: `%s`.\n" % (doc["generated"], doc["generator"], doc["raw_scan"]))
    L.append("Nothing was mapped, loaded or executed; every input was opened `rb` and parsed with pefile/capstone.\n")
    L.append("## Counts\n")
    L.append("| metric | value |\n|---|---|")
    for k in ("dlls_scanned", "dlls_with_thunk_layer", "thunk_sites", "thunk_functions", "families",
              "distinct_guids", "distinct_family_slots", "mapped", "mapped_high", "mapped_medium", "unknown"):
        L.append("| %s | %s |" % (k, c[k]))
    L.append("")
    L.append("## Per DLL\n")
    L.append("| DLL | funcs | thunk layer | runtime module(s) | entry points | query sites |\n|---|---|---|---|---|---|")
    for d in doc["dlls"]:
        mods = "; ".join("%s (%s flags=%s)" % (m["module"], m["api"], m["flags"]) for m in d["runtime_modules"])
        L.append("| %s | %d | %s | %s | %s | %d |" % (
            d["file"], d["functions"], "yes" if d["thunk_layer"] else "no", mods or "-",
            ", ".join(sorted(d["entry_points"])) or "-", d["query_sites"]))
    L.append("")
    L.append("## Protocol\n")
    for dll, p in doc["protocol"].items():
        L.append("* **%s**: %s; entry points %s; query shape %s" % (
            dll, "; ".join(p["modules"]), ", ".join(p["entry_points"]), "; ".join(p["query_call_shape"])))
    L.append("")
    L.append("## Top unknowns (by call sites)\n")
    unk = []
    for f in doc["families"]:
        n_sites = sum(s.get("call_sites", 0) for s in f["slots"] if s.get("api") == "unknown")
        n_slots = sum(1 for s in f["slots"] if s.get("api") == "unknown")
        if n_slots:
            unk.append((n_sites, n_slots, f))
    L.append("| CLSID / IID | unknown slots | call sites into them | hint (not evidence) |\n|---|---|---|---|")
    for n_sites, n_slots, f in sorted(unk, key=lambda t: (-t[0], -t[1]))[:12]:
        hint = "; ".join(f.get("feature_hint_not_evidence", [])) or "-"
        L.append("| %s / %s | %d | %d | %s |" % (f["clsid"], f["iid"], n_slots, n_sites, hint))
    L.append("")
    L.append("## Runtime entry-point calls\n")
    for d in doc["dlls"]:
        for c in d.get("entry_calls", []):
            args = []
            for a in c["args"]:
                k = a.get("kind")
                args.append(a.get("hex") if k == "imm" else ('"%s"' % a["text"][:40] if k == "string" else k))
            L.append("* %s %s @%s (%s)" % (d["file"], c["entry"], c["site"], ", ".join(args)))
    L.append("")
    L.append("## Families\n")
    for f in doc["families"]:
        mapped = [s for s in f["slots"] if s.get("api") not in (None, "unknown")]
        L.append("### %s | %s\n" % (f["clsid"], f["iid"]))
        L.append("feature: %s  \nevidence: %s\n" % (f["feature"] or "unknown", f["feature_evidence"]))
        L.append("| slot | params | result | api | confidence | call sites | evidence (first) |\n|---|---|---|---|---|---|---|")
        for s in f["slots"]:
            if s.get("status") == "absent":
                L.append("| %d | - | - | (no thunk) | - | - | %s |" % (s["slot"], s["note"]))
                continue
            ev = s.get("evidence", [])
            first = ev[1] if len(ev) > 1 else (ev[0] if ev else
                    ("candidates: " + ", ".join(s.get("shape_candidates", [])) if s.get("shape_candidates") else ""))
            L.append("| %d | %s | %s | %s | %s | %d | %s |" % (
                s["slot"], s["params"], s["result"], s["api"], s["confidence"], s["call_sites"],
                first.replace("|", "/")[:150]))
        L.append("")
    with open(path, "w", encoding="utf-8", newline="\n") as fh:
        fh.write("\n".join(L) + "\n")


def main(argv=None):
    ap = argparse.ArgumentParser(description="map thunk slots to public API names")
    ap.add_argument("raw", help="thunkscan.py --json output")
    ap.add_argument("--json", required=True)
    ap.add_argument("--md", required=True)
    args = ap.parse_args(argv)
    with open(args.raw, encoding="utf-8") as fh:
        raw = json.load(fh)
    doc = build(raw, args.json, args.md, os.path.basename(args.raw))
    print(json.dumps(doc["counts"], indent=1))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
