"""Reachable-instruction view of the LLVM corpus (follows s_branch / s_cbranch_*; stops at s_endpgm)."""
import json, re

def simm(t):
    v = int(t.split()[1], 0)
    return v - 0x10000 if v & 0x8000 else v

def reachable(listing):
    at = {o: i for i, (o, _, _) in enumerate(listing)}
    seen, work, out, flags = set(), [0], [], set()
    while work:
        o = work.pop()
        while o in at and o not in seen:
            seen.add(o)
            _, hx, t = listing[at[o]]
            out.append(listing[at[o]])
            m = t.split()[0] if t else "?"
            if m == "s_endpgm":
                break
            if m in ("s_setpc_b64", "s_swappc_b64", "s_getpc_b64"):
                flags.add(m)
            if m == "s_setpc_b64":
                break
            nxt = o + len(hx) // 2
            if m.startswith("s_cbranch") or m == "s_branch":
                work.append(nxt + 4 * simm(t))
                if m == "s_branch":
                    break
            o = nxt
    return sorted(out), flags

def mnem(t):
    return t.split()[0] if t else "?"
