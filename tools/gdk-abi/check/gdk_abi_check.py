#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
gdk_abi_check.py -- static GDK/ERA import auditor for PEs.

Answers one question: if this PE were loaded on a Windows PC, which imports
would resolve, which need the recompilation/stub layer, which are Xbox-only
data formats, and which are platform-boundary controls that must never be
shimmed?

It NEVER loads, maps, patches or executes the file it scans.  PE parsing is
header-only via pefile.  The optional host probe loads *system* modules with
LOAD_LIBRARY_SEARCH_SYSTEM32 (so a file next to the scanned PE can never be
picked up) and immediately frees them.

Usage
    python gdk_abi_check.py FILE_OR_DIR
    python gdk_abi_check.py FILE --json report.json
    python gdk_abi_check.py FILE --no-host          # classification only
    python gdk_abi_check.py FILE --no-hosted        # historical verdicts
    python gdk_abi_check.py FILE --strict           # anything non-native fails
    python gdk_abi_check.py --explain D3D12CreateDevice
    python gdk_abi_check.py --categories

When tools/gdk-host/maps/hosted.json exists, it is applied automatically: the
imports actually implemented by the source-level gdk-host library move from
NEEDS-SHIM/UNKNOWN to HOSTED.  Use --no-hosted for the historical output.  The
overlay is validated so it can never host an ERA, identity, Store, Live or
EraOS boundary; those remain BLOCKED.

Verdicts: CLEAN, NEEDS-SHIM, HOSTED, UNSUPPORTED, BLOCKED.
Exit codes
    0  every import is host-native, covered by the shim layer, or HOSTED
    1  at least one import is missing, unknown, or a boundary control
    2  usage / parse error or an invalid hosted overlay
"""

from __future__ import annotations

import argparse
import ctypes
import fnmatch
import json
import os
import sys
from pathlib import Path

try:
    import pefile
except ImportError:  # pragma: no cover
    sys.stderr.write("error: pefile is required (pip install pefile)\n")
    raise SystemExit(2)

HERE = Path(__file__).resolve().parent
DEFAULT_MAP = HERE.parent / "maps" / "gdk-abi.json"
# gdk-host lives beside gdk-abi: tools/gdk-host/maps/hosted.json.
DEFAULT_HOSTED_MAP = HERE.parents[1] / "gdk-host" / "maps" / "hosted.json"

# Never probe these names: they are package components or vendor middleware.
NO_PROBE = {
    "xcurl.dll", "libhttpclient.gdk.dll", "bink2scarlett.dll",
    "xboxbvhbuilder.dll", "amd_fidelityfx_loader_xbox.dll",
    "amd_fidelityfx_upscaler_xbox.dll",
}

# A module that is expected to be absent on a PC and supplied by the shim layer.
XBOX_ONLY = {"xmem.dll", "d3d12_xs.dll"}

CAT_LABEL = {
    "host-native": "HOST",
    "forward": "FORWARD",
    "substitute": "SUBSTITUTE",
    "reimplement": "REIMPLEMENT",
    "noop-ok": "NO-OP",
    "licensed": "LICENSED",
    "unrecovered": "UNRECOVERED",
    "boundary": "BOUNDARY",
}
CAT_RANK = {"host-native": 0, "forward": 1, "substitute": 2, "reimplement": 3,
            "noop-ok": 4, "licensed": 5, "unrecovered": 6, "boundary": 7}


# ---------------------------------------------------------------------------
# map
# ---------------------------------------------------------------------------
class AbiMap:
    def __init__(self, path: Path):
        self.path = path
        raw = json.loads(path.read_text(encoding="utf-8"))
        self.raw = raw
        self.modules = {k.lower(): v for k, v in raw.get("modules", {}).items()}
        self.symbols = {}
        for e in raw.get("apis", []):
            self.symbols[(e["module"].lower(), e["symbol"])] = e
        self.categories = raw.get("categories", {})

    def module(self, name: str) -> dict | None:
        return self.modules.get(name.lower())

    def symbol(self, module: str, symbol: str | None) -> dict | None:
        if symbol is None:
            return None
        return self.symbols.get((module.lower(), symbol))

    def classify(self, module: str, symbol: str | None) -> dict:
        e = self.symbol(module, symbol)
        if e:
            return {
                "category": e.get("category", "unrecovered"),
                "evidence": e.get("evidence", ""),
                "confidence": e.get("confidence", ""),
                "purpose": e.get("purpose", ""),
                "strategy": e.get("strategy", ""),
                "stub": e.get("stub", ""),
                "known": True,
            }
        m = self.module(module)
        if m:
            return {"category": m.get("category", "unrecovered"),
                    "evidence": "module-level classification",
                    "confidence": "medium", "purpose": m.get("role", ""),
                    "strategy": m.get("host_equivalent", ""), "stub": "",
                    "known": False}
        if module.lower().startswith("api-ms-win-"):
            return {"category": "host-native", "evidence": "API-set convention",
                    "confidence": "high", "purpose": "Windows API contract set.",
                    "strategy": "resolve on host", "stub": "", "known": False}
        return {"category": "unrecovered", "evidence": "not in map",
                "confidence": "low", "purpose": "Unknown module.",
                "strategy": "extend maps/gdk-abi.json", "stub": "", "known": False}


class HostedMap:
    """Optional source-level coverage overlay produced by tools/gdk-host.

    An overlay entry may only downgrade a NEEDS-SHIM / UNKNOWN import to
    HOSTED.  It may never touch a boundary entry; validate() enforces that and
    main() refuses to run with an invalid overlay.
    """

    def __init__(self, path: Path):
        self.path = path
        raw = json.loads(path.read_text(encoding="utf-8"))
        if raw.get("schema") != "gdk-host/hosted-map/1":
            raise ValueError(f"unsupported hosted-map schema in {path}")
        self.raw = raw
        self.library = raw.get("library", "gdk-host")
        self.modules = {k.lower(): v for k, v in raw.get("modules", {}).items()}
        self.symbols = {}
        for e in raw.get("symbols", []):
            if e.get("status", "HOSTED") != "HOSTED":
                continue
            self.symbols[(e["module"].lower(), e["symbol"])] = e
        # Wildcard entries explicitly describe a symbol family (for example
        # XGameEvent*).  They are accepted only through fnmatch, never as a
        # literal export name.
        self.patterns = [(module, pattern, rec)
                         for (module, pattern), rec in self.symbols.items()
                         if any(ch in pattern for ch in "*?[")]

    def lookup(self, module: str, symbol: str | None,
               category: str) -> dict | None:
        if category == "boundary" or symbol is None:
            return None
        modkey = module.lower()
        rec = self.symbols.get((modkey, symbol))
        if rec:
            return rec
        for pat_module, pattern, rec in self.patterns:
            if pat_module == modkey and fnmatch.fnmatchcase(symbol, pattern):
                return rec
        mod = self.modules.get(modkey)
        if mod and mod.get("status") == "HOSTED" and mod.get("all_symbols"):
            return mod
        return None

    def validate(self, amap: "AbiMap") -> list[str]:
        errors = []
        for (module, symbol) in self.symbols:
            if any(ch in symbol for ch in "*?["):
                # A pattern may not cover any concrete boundary symbol.
                for (cmod, csym), entry in amap.symbols.items():
                    if cmod == module and fnmatch.fnmatchcase(csym, symbol) \
                            and (entry.get("boundary") or
                                 entry.get("category") == "boundary"):
                        errors.append(f"overlay pattern {module}!{symbol} "
                                      f"covers boundary {cmod}!{csym}")
                continue
            entry = amap.symbol(module, symbol)
            if entry and (entry.get("boundary") or
                          entry.get("category") == "boundary"):
                errors.append(f"overlay attempts to host boundary "
                              f"{module}!{symbol}")
        for module in self.modules:
            entry = amap.module(module)
            if entry and entry.get("category") == "boundary":
                errors.append(f"overlay attempts to host boundary module "
                              f"{module}")
        for text in self.raw.get("boundaries", {}).get("symbols", []):
            if "!" in text:
                module, symbol = text.split("!", 1)
                if (module.lower(), symbol) in self.symbols:
                    errors.append(f"boundaries list duplicates hosted symbol "
                                  f"{text}")
        return errors


# ---------------------------------------------------------------------------
# host probe
# ---------------------------------------------------------------------------
class HostProbe:
    """Resolve modules/symbols on the local Windows host without touching the
    scanned file's directory.  Cached; safe for repeated queries."""

    def __init__(self, local_dir: Path | None, enabled: bool = True):
        self.enabled = enabled and os.name == "nt"
        self.cache = {}
        self.local_dir = local_dir
        if not self.enabled:
            return
        k = ctypes.WinDLL("kernel32", use_last_error=True)
        k.LoadLibraryExW.restype = ctypes.c_void_p
        k.LoadLibraryExW.argtypes = [ctypes.c_wchar_p, ctypes.c_void_p,
                                     ctypes.c_uint32]
        k.GetProcAddress.restype = ctypes.c_void_p
        k.GetProcAddress.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
        k.FreeLibrary.argtypes = [ctypes.c_void_p]
        self.k = k

    def _local_shadow(self, module: str) -> bool:
        if not self.local_dir:
            return False
        # System32 is the system search path itself; files there are the real
        # host modules, not shadows.
        sysdir = (Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32")
        try:
            if self.local_dir.resolve() == sysdir.resolve():
                return False
        except OSError:
            pass
        return (self.local_dir / module).exists()

    def module(self, module: str) -> dict:
        key = module.lower()
        if key in self.cache:
            return self.cache[key]
        rec = {"probed": False, "resolved": None, "symbols": {}}
        if not self.enabled:
            rec["reason"] = "host probe disabled"
            self.cache[key] = rec
            return rec
        if key in NO_PROBE:
            rec["reason"] = "package component (not probed)"
            self.cache[key] = rec
            return rec
        if self._local_shadow(module):
            rec["reason"] = "a file with this name sits beside the scanned PE; refused"
            self.cache[key] = rec
            return rec
        rec["probed"] = True
        h = self.k.LoadLibraryExW(module, None, 0x0800)  # SEARCH_SYSTEM32
        if not h:
            rec["resolved"] = False
            rec["last_error"] = ctypes.get_last_error()
        else:
            rec["resolved"] = True
            rec["_handle"] = h
        self.cache[key] = rec
        return rec

    def symbol(self, module: str, name: str | None, ordinal: int | None) -> bool | None:
        rec = self.module(module)
        if not rec.get("probed"):
            return None
        if not rec.get("resolved"):
            return False
        key = name if name is not None else f"#{ordinal}"
        if key in rec["symbols"]:
            return rec["symbols"][key]
        h = rec["_handle"]
        if name is not None:
            p = self.k.GetProcAddress(h, ctypes.c_char_p(name.encode("ascii")))
        else:
            p = self.k.GetProcAddress(h, ctypes.c_void_p(ordinal))
        rec["symbols"][key] = bool(p)
        return bool(p)

    def close(self):
        for rec in self.cache.values():
            if rec.get("_handle"):
                self.k.FreeLibrary(rec["_handle"])
                rec["_handle"] = None


# ---------------------------------------------------------------------------
# scanning
# ---------------------------------------------------------------------------
def scan(path: Path, amap: AbiMap, host: HostProbe, strict: bool,
         hosted: HostedMap | None = None) -> dict:
    pe = pefile.PE(str(path), fast_load=True)
    pe.parse_data_directories(directories=[
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_IMPORT"],
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT"],
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_EXPORT"],
    ])

    sections = [s.Name.rstrip(b"\x00").decode("ascii", "replace") for s in pe.sections]
    xbld = next((s for s in pe.sections
                 if s.Name.rstrip(b"\x00") == b".xbld"), None)

    findings = []
    for bucket_kind, bucket in (("import", getattr(pe, "DIRECTORY_ENTRY_IMPORT", [])),
                                ("delay", getattr(pe, "DIRECTORY_ENTRY_DELAY_IMPORT", []))):
        for d in bucket:
            module = d.dll.decode("ascii", "replace")
            mod_rec = host.module(module)
            for imp in d.imports:
                name = imp.name.decode("ascii", "replace") if imp.name else None
                ordinal = imp.ordinal if imp.name is None else None
                cls = amap.classify(module, name)
                cat = cls["category"]

                if mod_rec.get("probed"):
                    mod_ok = mod_rec.get("resolved")
                else:
                    mod_ok = None

                # Conservative default: if Windows resolves the module and the
                # map has no Xbox-specific evidence about it, treat it as
                # host-native rather than "unknown".
                if cat == "unrecovered" and mod_ok is True:
                    cat = "host-native"
                    cls = dict(cls)
                    cls["category"] = cat
                    cls["evidence"] = "host-resolved; not in the Xbox-specific map"

                sym_key = name if name is not None else f"#{ordinal}"
                hosted_rec = (hosted.lookup(module, sym_key, cat)
                              if hosted else None)
                sym_ok = host.symbol(module, name, ordinal) if mod_ok else None
                if cat == "boundary":
                    status = "BLOCKED"
                elif hosted_rec is not None:
                    status = "HOSTED"
                elif cat == "unrecovered":
                    status = "UNKNOWN"
                elif mod_ok is False:
                    status = ("NEEDS-SHIM" if cat != "host-native" else "MISSING")
                elif mod_ok is True and sym_ok is False:
                    status = "SYMBOL-MISSING"
                elif cat == "host-native":
                    status = "ok"
                elif cat == "noop-ok":
                    status = "no-op"
                else:
                    status = "shim"

                findings.append({
                    "kind": bucket_kind,
                    "module": module,
                    "symbol": sym_key,
                    "ordinal": ordinal,
                    "category": cat,
                    "label": CAT_LABEL.get(cat, cat),
                    "status": status,
                    "host_module_resolved": mod_ok,
                    "host_module_reason": mod_rec.get("reason", ""),
                    "host_symbol_resolved": sym_ok,
                    "hosted": hosted_rec is not None,
                    "hosted_api": (hosted_rec.get("api", "")
                                   if hosted_rec else ""),
                    "hosted_abi": (hosted_rec.get("abi", "")
                                   if hosted_rec else ""),
                    "hosted_confidence": (hosted_rec.get("confidence", "")
                                          if hosted_rec else ""),
                    "hosted_notes": (hosted_rec.get("notes", "")
                                     if hosted_rec else ""),
                    "purpose": cls["purpose"],
                    "strategy": cls["strategy"],
                    "stub": cls["stub"],
                    "iat_rva": hex(imp.address) if imp.address is not None else None,
                })

    exports = []
    exp = getattr(pe, "DIRECTORY_ENTRY_EXPORT", None)
    if exp:
        exports = [e.name.decode("ascii", "replace") if e.name else f"#{e.ordinal}"
                   for e in exp.symbols]

    bad = [f for f in findings if f["status"] in
           ("BLOCKED", "UNKNOWN", "MISSING", "SYMBOL-MISSING")]
    if strict:
        bad += [f for f in findings if f["category"] != "host-native"
                and f["status"] not in ("BLOCKED", "UNKNOWN", "MISSING", "SYMBOL-MISSING")]
    statuses = {f["status"] for f in findings}
    if "BLOCKED" in statuses:
        verdict = "BLOCKED"
    elif bad:
        verdict = "UNSUPPORTED"
    elif "NEEDS-SHIM" in statuses or "shim" in statuses:
        verdict = "NEEDS-SHIM"
    elif "HOSTED" in statuses:
        verdict = "HOSTED"
    else:
        verdict = "CLEAN"

    result = {
        "file": path.name,
        "path": str(path),
        "machine": hex(pe.FILE_HEADER.Machine),
        "subsystem": pe.OPTIONAL_HEADER.Subsystem,
        "is_dll": bool(pe.FILE_HEADER.Characteristics & 0x2000),
        "xbld": bool(xbld),
        "sections": sections,
        "verdict": verdict,
        "counts": {
            "imports": len(findings),
            "modules": len({f["module"] for f in findings}),
            "exports": len(exports),
            "blocked": sum(1 for f in findings if f["status"] == "BLOCKED"),
            "unsupported": len(bad),
            "needs_shim": sum(1 for f in findings
                              if f["status"] in ("shim", "NEEDS-SHIM")),
            "hosted": sum(1 for f in findings if f["status"] == "HOSTED"),
        },
        "findings": findings,
        "exports_sample": exports[:20],
    }
    pe.close()
    return result


# ---------------------------------------------------------------------------
# reporting
# ---------------------------------------------------------------------------
def print_report(res: dict, verbose: bool) -> None:
    c = res["counts"]
    print(f"\n=== {res['file']} ===")
    print(f"machine {res['machine']}  subsystem {res['subsystem']}  "
          f"dll={res['is_dll']}  .xbld={res['xbld']}")
    print(f"imports {c['imports']} across {c['modules']} modules, "
          f"{c['exports']} exports")
    print(f"verdict: {res['verdict']}   "
          f"(blocked {c['blocked']}, unsupported {c['unsupported']}, "
          f"needs-shim {c['needs_shim']}, hosted {c['hosted']})")

    by_mod = {}
    for f in res["findings"]:
        by_mod.setdefault(f["module"], []).append(f)

    for mod in sorted(by_mod, key=str.lower):
        rows = by_mod[mod]
        worst = max(rows, key=lambda r: CAT_RANK.get(r["category"], 99))
        hosted_rows = [r for r in rows if r["status"] == "HOSTED"]
        host_state = rows[0]["host_module_resolved"]
        if hosted_rows:
            host_txt = f"hosted by gdk-host ({len(hosted_rows)} symbol(s))"
        else:
            host_txt = {True: "host-ok", False: "host-missing",
                        None: "not-probed"}[host_state]
        reason = rows[0].get("host_module_reason") or ""
        if reason and not hosted_rows:
            host_txt += f" ({reason})"
        print(f"\n  {mod:<42} {worst['label']:<12} {host_txt}")
        interesting = rows if verbose else [
            r for r in rows
            if r["status"] not in ("ok", "shim", "no-op", "HOSTED")]
        if verbose:
            print(f"    {len(rows)} symbol(s)")
        for r in interesting:
            mark = {"BLOCKED": "!!", "UNKNOWN": "??", "MISSING": "??",
                    "SYMBOL-MISSING": "??", "shim": "->", "no-op": "--",
                    "HOSTED": "==", "ok": "  "}.get(r["status"], "  ")
            print(f"    {mark} {r['symbol']:<58} {r['status']}")
            if r["status"] == "HOSTED" and r["hosted_api"]:
                abi = f" [{r['hosted_abi']} ABI]" if r["hosted_abi"] else ""
                print(f"       gdk-host: {r['hosted_api']}{abi}")
            if r["status"] in ("BLOCKED", "UNKNOWN", "SYMBOL-MISSING", "MISSING") \
                    and r["purpose"]:
                print(f"       {r['purpose']}")
                if r["strategy"]:
                    print(f"       strategy: {r['strategy']}")
        if not interesting:
            names = ", ".join(r["symbol"] for r in rows[:6])
            more = "" if len(rows) <= 6 else f", +{len(rows) - 6}"
            if hosted_rows:
                print(f"    gdk-host: {names}{more}")
            else:
                print(f"    all resolvable: {names}{more}")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(
        description="Static GDK/ERA import auditor (read-only, no execution).",
        formatter_class=argparse.RawDescriptionHelpFormatter,
        epilog=__doc__)
    ap.add_argument("target", nargs="?", help="PE file or directory")
    ap.add_argument("--map", default=str(DEFAULT_MAP), help="ABI map JSON")
    ap.add_argument("--json", help="write the full result as JSON")
    ap.add_argument("--no-host", action="store_true",
                    help="skip host resolution (classification only)")
    ap.add_argument("--strict", action="store_true",
                    help="fail on any non-host-native import")
    ap.add_argument("--verbose", "-v", action="store_true",
                    help="list every imported symbol")
    ap.add_argument("--explain", metavar="SYMBOL",
                    help="look a symbol up in the map and exit")
    ap.add_argument("--categories", action="store_true",
                    help="print the category definitions and exit")
    ap.add_argument("--hosted", action="store_true",
                    help="apply the gdk-host overlay (default when the overlay "
                         "exists); covered imports become HOSTED")
    ap.add_argument("--hosted-map", default=None,
                    help=f"gdk-host overlay JSON (default: {DEFAULT_HOSTED_MAP})")
    ap.add_argument("--no-hosted", action="store_true",
                    help="disable the gdk-host overlay and print historical "
                         "NEEDS-SHIM/UNSUPPORTED verdicts")
    args = ap.parse_args(argv)

    map_path = Path(args.map)
    if not map_path.exists():
        sys.stderr.write(f"error: map not found: {map_path}\n"
                         f"       run build_maps.py first\n")
        return 2
    amap = AbiMap(map_path)

    hosted_map = None
    hosted_path = None
    explicit_hosted = args.hosted or args.hosted_map is not None
    candidate = (Path(args.hosted_map) if args.hosted_map
                 else DEFAULT_HOSTED_MAP)
    if not args.no_hosted and (explicit_hosted or candidate.exists()):
        if not candidate.exists():
            sys.stderr.write(f"error: hosted map not found: {candidate}\n")
            return 2
        hosted_path = candidate
        try:
            hosted_map = HostedMap(hosted_path)
        except Exception as exc:
            sys.stderr.write(f"error: cannot load hosted map: {exc}\n")
            return 2
        errors = hosted_map.validate(amap)
        if errors:
            for err in errors:
                sys.stderr.write(f"error: {err}\n")
            return 2
        print(f"hosted overlay: {hosted_path} "
              f"({len(hosted_map.symbols)} symbol(s), "
              f"{hosted_map.library})")

    if args.categories:
        for k, v in amap.categories.items():
            print(f"{k:<14} rank={v.get('rank')}  {v.get('meaning')}")
            print(f"{'':<14} action: {v.get('action')}")
        return 0

    if args.explain:
        hits = [e for (m, s), e in amap.symbols.items() if s == args.explain]
        if not hits:
            hits = [e for (m, s), e in amap.symbols.items()
                    if s and args.explain.lower() in s.lower()]
        if not hits:
            print(f"no entry for {args.explain!r} in {map_path}")
            return 1
        for e in hits[:20]:
            print(f"\n{e['module']}!{e['symbol']}")
            print(f"  category   : {e['category']}")
            print(f"  evidence   : {e['evidence']}")
            print(f"  confidence : {e['confidence']}")
            print(f"  purpose    : {e['purpose']}")
            print(f"  signature  : {e['signature']}")
            print(f"  host       : {e['host']}")
            print(f"  strategy   : {e['strategy']}")
            print(f"  if stubbed : {e['if_stubbed']}")
            if hosted_map:
                rec = hosted_map.symbols.get(
                    (e["module"].lower(), e["symbol"]))
                if rec:
                    abi = f" [{rec.get('abi')} ABI]" if rec.get("abi") else ""
                    print(f"  gdk-host   : {rec.get('status', 'HOSTED')} "
                          f"via {rec.get('api', '?')}{abi}")
                    if rec.get("notes"):
                        print(f"  hosted note: {rec['notes']}")
        return 0

    if not args.target:
        ap.print_help()
        return 2

    target = Path(args.target)
    if not target.exists():
        sys.stderr.write(f"error: no such file or directory: {target}\n")
        return 2

    files = ([target] if target.is_file()
             else sorted(p for p in target.iterdir()
                         if p.suffix.lower() in (".exe", ".dll", ".sys")))
    if not files:
        sys.stderr.write("error: no PE files found\n")
        return 2

    host = HostProbe(files[0].parent, enabled=not args.no_host)
    results = []
    try:
        for f in files:
            try:
                results.append(scan(f, amap, host, args.strict, hosted_map))
            except Exception as exc:
                sys.stderr.write(f"warn: {f.name}: {exc}\n")
    finally:
        host.close()

    for r in results:
        print_report(r, args.verbose)

    blocked = [r for r in results if r["verdict"] == "BLOCKED"]
    unsupported = [r for r in results if r["verdict"] == "UNSUPPORTED"]
    shim = [r for r in results if r["verdict"] == "NEEDS-SHIM"]
    hosted_results = [r for r in results if r["verdict"] == "HOSTED"]

    print("\n--- summary ---")
    print(f"  clean        : {sum(1 for r in results if r['verdict'] == 'CLEAN')}")
    print(f"  needs shim   : {len(shim)}")
    print(f"  hosted       : {len(hosted_results)}")
    print(f"  unsupported  : {len(unsupported)}")
    print(f"  blocked      : {len(blocked)}")
    for r in blocked:
        print(f"    !! {r['file']}: platform-boundary imports present")
    for r in unsupported:
        print(f"    ?? {r['file']}: "
              f"{r['counts']['unsupported']} unresolvable import(s)")

    if args.json:
        Path(args.json).write_text(json.dumps(
            {"map": str(map_path),
             "hosted_map": str(hosted_path) if hosted_map else None,
             "results": results}, indent=2), encoding="utf-8")
        print(f"  json         : {args.json}")

    if blocked:
        return 1
    if unsupported:
        return 1
    if args.strict and shim:
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
