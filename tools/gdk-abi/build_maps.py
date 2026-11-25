#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
build_maps.py -- generate the GDK/ERA ABI maps from static PE metadata + catalog.py.

Reads (read-only):
    .\\package\\*.dll
    catalog.py

Writes:
    maps/gdk-abi.json            full map (modules + APIs + expected surface + ERA)
    maps/gdk-abi.csv             flat API table
    maps/observed-imports.json   raw import tables of the package modules
    maps/observed-exports.json   raw export tables
    maps/host-baseline.json      host resolution probe (optional, Windows only)
    include/gdkabi/generated_symbols.h

No package binary is loaded or executed.  pefile only parses headers.
The optional host probe loads *system* modules by name with
LOAD_LIBRARY_SEARCH_SYSTEM32, which cannot resolve a file in the package tree.

Usage:
    python build_maps.py                 # map only, no host probe
    python build_maps.py --host-probe    # also probe this Windows host
    python build_maps.py --package DIR --out DIR
"""

from __future__ import annotations

import argparse
import csv
import ctypes
import hashlib
import json
import os
import sys
import time
from pathlib import Path

try:
    import pefile
except ImportError:  # pragma: no cover
    sys.stderr.write("error: pefile is required (pip install pefile)\n")
    raise SystemExit(2)

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE))
import catalog  # noqa: E402

DEFAULT_PACKAGE = Path(r".\package")
DEFAULT_OUT = HERE / "maps"
DEFAULT_INCLUDE = HERE / "include" / "gdkabi"

CAT_ORDER = list(catalog.CATEGORIES.keys())

# Modules that must never be probed on the host: they are package components or
# vendor middleware and must not be loaded from anywhere.
NO_PROBE = {
    "xcurl.dll", "libhttpclient.gdk.dll", "bink2scarlett.dll",
    "xboxbvhbuilder.dll", "amd_fidelityfx_loader_xbox.dll",
    "amd_fidelityfx_upscaler_xbox.dll",
}


# ---------------------------------------------------------------------------
# helpers
# ---------------------------------------------------------------------------
def sha256_prefix(path: Path, n: int = 16) -> str:
    h = hashlib.sha256()
    with open(path, "rb") as f:
        for chunk in iter(lambda: f.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()[:n]


def module_key(name: str) -> str:
    return name.strip().lower()


def catalog_module(name: str) -> dict | None:
    return catalog.MODULES.get(module_key(name))


def entry_index():
    """(module_lower, symbol) -> entry, plus module-only fallback."""
    idx = {}
    for e in catalog.API:
        idx[(module_key(e["module"]), e["symbol"])] = e
    return idx


def classify_unknown(module: str, symbol: str | None, mod_meta: dict | None) -> dict:
    """Fallback entry when a symbol is observed but not explicitly catalogued."""
    if mod_meta:
        cat = mod_meta.get("category", "unrecovered")
        role = mod_meta.get("role", "")
        host = mod_meta.get("host_equivalent", "")
        notes = mod_meta.get("notes", "")
    elif module.startswith("api-ms-win-"):
        cat, role = "host-native", "Windows API contract set."
        host, notes = "Windows 10+ API set.", ""
    elif module_key(module) in ("kernel32.dll", "advapi32.dll", "user32.dll",
                                "ole32.dll", "shell32.dll", "bcrypt.dll"):
        cat, role = "host-native", "Windows system DLL."
        host, notes = "itself", ""
    else:
        cat, role = "unrecovered", "Unknown module."
        host, notes = "", "Not present in the catalog; extend catalog.py."

    return dict(
        module=module, symbol=symbol or "(unnamed)", category=cat,
        purpose=role, signature="not catalogued", evidence="observed (import table)",
        confidence="low", host=host,
        strategy=("Resolve on the host; no shim needed." if cat == "host-native"
                  else "Investigate: module/symbol not in the catalog."),
        if_stubbed=notes, boundary=(cat == "boundary"), stub="",
    )


# ---------------------------------------------------------------------------
# PE scanning
# ---------------------------------------------------------------------------
def scan_module(path: Path) -> dict:
    pe = pefile.PE(str(path), fast_load=True)
    pe.parse_data_directories(directories=[
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_IMPORT"],
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_DELAY_IMPORT"],
        pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_EXPORT"],
    ])
    imports, delay = [], []
    for bucket, sink in ((getattr(pe, "DIRECTORY_ENTRY_IMPORT", []), imports),
                         (getattr(pe, "DIRECTORY_ENTRY_DELAY_IMPORT", []), delay)):
        for d in bucket:
            syms = []
            for i in d.imports:
                syms.append({
                    "symbol": i.name.decode("ascii", "replace") if i.name else None,
                    "ordinal": i.ordinal if i.name is None else None,
                    "hint": getattr(i, "hint", None),
                    "iat_rva": hex(i.address) if i.address is not None else None,
                })
            sink.append({"module": d.dll.decode("ascii", "replace"),
                         "count": len(syms), "symbols": syms})

    exports = []
    exp = getattr(pe, "DIRECTORY_ENTRY_EXPORT", None)
    if exp:
        for s in exp.symbols:
            exports.append({
                "name": s.name.decode("ascii", "replace") if s.name else None,
                "ordinal": s.ordinal,
                "rva": hex(s.address) if s.address else None,
                "forwarder": s.forwarder.decode("ascii", "replace") if s.forwarder else None,
            })

    xbld = None
    sect_names = []
    for s in pe.sections:
        nm = s.Name.rstrip(b"\x00").decode("ascii", "replace")
        sect_names.append(nm)
        if nm == ".xbld":
            xbld = {"rva": hex(s.VirtualAddress), "raw_size": s.SizeOfRawData}

    out = {
        "name": path.name,
        "size": path.stat().st_size,
        "sha256_16": sha256_prefix(path),
        "machine": hex(pe.FILE_HEADER.Machine),
        "subsystem": pe.OPTIONAL_HEADER.Subsystem,
        "dll": bool(pe.FILE_HEADER.Characteristics & 0x2000),
        "characteristics": hex(pe.FILE_HEADER.Characteristics),
        "dll_characteristics": hex(pe.OPTIONAL_HEADER.DllCharacteristics),
        "timestamp_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ",
                                       time.gmtime(pe.FILE_HEADER.TimeDateStamp)),
        "sections": sect_names,
        "xbld": xbld,
        "imports": imports,
        "delay_imports": delay,
        "exports": exports,
    }
    pe.close()
    return out


def scan_package(pkg: Path) -> dict:
    if not pkg.is_dir():
        raise SystemExit(f"error: package directory not found: {pkg}")
    mods = {}
    for p in sorted(pkg.glob("*.dll")):
        try:
            mods[p.name] = scan_module(p)
        except Exception as exc:  # pragma: no cover
            sys.stderr.write(f"warn: failed to parse {p.name}: {exc}\n")
    return mods


# ---------------------------------------------------------------------------
# host probe (Windows only)
# ---------------------------------------------------------------------------
def host_probe(observed: dict) -> dict:
    if os.name != "nt":
        return {"available": False, "reason": "not Windows"}

    k32 = ctypes.WinDLL("kernel32", use_last_error=True)
    k32.LoadLibraryExW.restype = ctypes.c_void_p
    k32.LoadLibraryExW.argtypes = [ctypes.c_wchar_p, ctypes.c_void_p, ctypes.c_uint32]
    k32.GetProcAddress.restype = ctypes.c_void_p
    k32.GetProcAddress.argtypes = [ctypes.c_void_p, ctypes.c_void_p]
    k32.FreeLibrary.argtypes = [ctypes.c_void_p]
    LOAD_LIBRARY_SEARCH_SYSTEM32 = 0x0800

    # union of modules/symbols across all scanned package modules
    wanted: dict[str, set] = {}
    for m in observed.values():
        for d in m["imports"]:
            syms = wanted.setdefault(d["module"], set())
            for s in d["symbols"]:
                syms.add(("ord", s["ordinal"]) if s["symbol"] is None else ("name", s["symbol"]))

    result = {"available": True, "os": "Windows", "probe_flags": "LOAD_LIBRARY_SEARCH_SYSTEM32",
              "modules": {}}
    for mod in sorted(wanted, key=str.lower):
        rec = {"status": "unknown", "module_resolved": False, "symbols": {}}
        if module_key(mod) in NO_PROBE:
            rec["status"] = "not-probed (package component)"
            result["modules"][mod] = rec
            continue
        h = k32.LoadLibraryExW(mod, None, LOAD_LIBRARY_SEARCH_SYSTEM32)
        if not h:
            rec["status"] = "missing"
            rec["last_error"] = ctypes.get_last_error()
            result["modules"][mod] = rec
            continue
        rec["module_resolved"] = True
        try:
            for kind, val in sorted(wanted[mod], key=lambda t: str(t[1])):
                if kind == "ord":
                    p = k32.GetProcAddress(h, ctypes.c_void_p(val))
                    key = f"#{val}"
                else:
                    p = k32.GetProcAddress(h, ctypes.c_char_p(val.encode("ascii")))
                    key = val
                rec["symbols"][key] = bool(p)
            missing = [k for k, v in rec["symbols"].items() if not v]
            rec["status"] = "resolved" if not missing else "partial"
            if missing:
                rec["missing_symbols"] = missing[:64]
        finally:
            k32.FreeLibrary(h)
        result["modules"][mod] = rec
    return result


# ---------------------------------------------------------------------------
# generation
# ---------------------------------------------------------------------------
def build(pkg: Path, do_probe: bool) -> dict:
    observed = scan_package(pkg)
    idx = entry_index()

    apis = []
    for m in observed.values():
        for d in m["imports"] + m["delay_imports"]:
            for s in d["symbols"]:
                sym = s["symbol"] if s["symbol"] is not None else f"#{s['ordinal']}"
                e = idx.get((module_key(d["module"]), sym))
                if e is None and s["symbol"] is None:
                    # ordinal imports: try the conventional name mapping
                    if module_key(d["module"]) == "xaudio2_9.dll" and s["ordinal"] == 1:
                        e = idx.get(("xaudio2_9.dll", "#1"))
                if e is None:
                    e = classify_unknown(d["module"], s["symbol"], catalog_module(d["module"]))
                    e = dict(e)
                else:
                    e = dict(e)
                    if "observed" not in e["evidence"].lower():
                        e["evidence"] = e["evidence"] + "; observed import"
                e["importers"] = sorted(set(e.get("importers", []) + [m["name"]]))
                apis.append(e)

    # curated entries that are not observed imports (exports, expected, boundary)
    seen = {(module_key(a["module"]), a["symbol"]) for a in apis}
    for e in catalog.API:
        k = (module_key(e["module"]), e["symbol"])
        if k not in seen:
            apis.append(dict(e))

    # module table
    modules = {}
    for name, meta in catalog.MODULES.items():
        rec = dict(meta)
        rec["name"] = name
        rec["observed"] = False
        rec["shipped"] = False
        rec["observed_importers"] = []
        rec["observed_import_symbols"] = 0
        rec["observed_exports"] = []
        modules[name] = rec
    for m in observed.values():
        key = module_key(m["name"])
        rec = modules.setdefault(key, {"name": m["name"], "module_class": "package",
                                       "category": "unrecovered", "observed": False,
                                       "shipped": False})
        rec["observed"] = True
        rec["shipped"] = True
        rec["file"] = m["name"]
        rec["size"] = m["size"]
        rec["sha256_16"] = m["sha256_16"]
        rec["xbld"] = m["xbld"]
        rec["observed_import_symbols"] = sum(d["count"] for d in m["imports"])
        rec["observed_exports"] = [e["name"] or f"#{e['ordinal']}" for e in m["exports"]]
        for d in m["imports"]:
            imp_key = module_key(d["module"])
            dst = modules.setdefault(imp_key, {"name": d["module"], "module_class": "unknown",
                                               "category": "unrecovered", "observed": False,
                                               "shipped": False, "observed_importers": [],
                                               "observed_import_symbols": 0})
            dst["observed"] = True
            dst["shipped"] = False
            dst.setdefault("observed_importers", []).append(m["name"])
            dst["observed_import_symbols"] = (dst.get("observed_import_symbols", 0)
                                              + d["count"])
    for rec in modules.values():
        if "observed_importers" in rec:
            rec["observed_importers"] = sorted(set(rec["observed_importers"]))

    # expected title surface
    expected = []
    for e in catalog.EXPECTED_TITLE_IMPORTS:
        cat = idx.get((module_key(e["module"]), e["symbol"]))
        mod = catalog_module(e["module"])
        expected.append({
            "module": e["module"], "symbol": e["symbol"], "why": e["why"],
            "category": cat["category"] if cat else (mod or {}).get("category", "unrecovered"),
            "evidence": "inferred (title EXE absent from snapshot)",
            "confidence": (cat or {}).get("confidence", "low"),
        })

    host = host_probe(observed) if do_probe else {"available": False,
                                                  "reason": "not requested"}

    doc = {
        "schema": "gdk-abi/1",
        "generated_utc": time.strftime("%Y-%m-%dT%H:%M:%SZ", time.gmtime()),
        "generator": "tools/gdk-abi/build_maps.py",
        "package": {"path": str(pkg), "modules": len(observed)},
        "scope": "static metadata only; no module was loaded, mapped or executed",
        "categories": catalog.CATEGORIES,
        "modules": modules,
        "apis": apis,
        "expected_title_imports": expected,
        "era_boundary": catalog.ERA_BOUNDARY,
        "host": host,
        "limits": [
            "The title executable (title.exe) is absent; its import table "
            "cannot be enumerated. expected_title_imports is inference, not evidence.",
            "Per-symbol signatures are only 'high' confidence where the symbol exists "
            "unchanged in a public Windows or open-source library.",
            "xmem attribute bit values and XMemVirtualQuery/XMemGetWorkingSetStatistics "
            "structure layouts are not recoverable from these binaries.",
            "BVH4 / prebuilt acceleration-structure formats are undocumented.",
            "No DRM, licence, key or package-signature material was inspected or used.",
        ],
    }
    return {"doc": doc, "observed": observed}


def write_csv(path: Path, apis: list) -> None:
    cols = ["module", "symbol", "category", "rank", "evidence", "confidence",
            "boundary", "purpose", "signature", "host_equivalent", "strategy",
            "if_stubbed", "stub_symbol"]
    with open(path, "w", newline="", encoding="utf-8") as f:
        w = csv.writer(f)
        w.writerow(cols)
        for a in sorted(apis, key=lambda x: (module_key(x["module"]), x["symbol"])):
            cat = catalog.CATEGORIES.get(a["category"], {})
            w.writerow([
                a["module"], a["symbol"], a["category"], cat.get("rank", 99),
                a.get("evidence", ""), a.get("confidence", ""),
                "yes" if a.get("boundary") else "no",
                a.get("purpose", ""), a.get("signature", ""), a.get("host", ""),
                a.get("strategy", ""), a.get("if_stubbed", ""), a.get("stub", ""),
            ])


def c_ident(name: str) -> str:
    out = []
    for ch in name:
        out.append(ch if (ch.isalnum() or ch == "_") else "_")
    s = "".join(out)
    if s and s[0].isdigit():
        s = "_" + s
    return s


def write_generated_header(path: Path, observed: dict) -> None:
    groups = {
        "XCURL": "XCurl.dll",
        "HC": "libHttpClient.GDK.dll",
        "BINK": "Bink2Scarlett.dll",
        "FFX": "amd_fidelityfx_upscaler_xbox.dll",
        "BVH": "XboxBvhBuilder.dll",
    }
    lines = [
        "/* generated by tools/gdk-abi/build_maps.py -- do not edit */",
        "#ifndef GDKABI_GENERATED_SYMBOLS_H",
        "#define GDKABI_GENERATED_SYMBOLS_H",
        "",
        "/* Name tables copied from the export directories of the package modules.",
         " * They exist so the checker and any port-side dispatcher can validate that",
         " * a symbol it is about to resolve really is part of the observed surface.",
         " * Compile with GDKABI_WANT_SYMBOL_TABLES to get the arrays. */",
        "",
    ]
    for tag, fname in groups.items():
        mod = next((m for m in observed.values() if module_key(m["name"]) == module_key(fname)), None)
        names = [e["name"] for e in mod["exports"] if e["name"]] if mod else []
        lines.append(f"#define GDKABI_{tag}_SYMBOL_COUNT {len(names)}")
        if names:
            lines.append("#ifdef GDKABI_WANT_SYMBOL_TABLES")
            lines.append(f"static const char* const gdkabi_{tag.lower()}_symbols"
                         f"[GDKABI_{tag}_SYMBOL_COUNT] = {{")
            for n in names:
                lines.append(f'    "{n}",')
            lines.append("};")
            lines.append("#endif")
        lines.append("")
    lines += ["#endif /* GDKABI_GENERATED_SYMBOLS_H */", ""]
    path.write_text("\n".join(lines), encoding="utf-8")


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__,
                                 formatter_class=argparse.RawDescriptionHelpFormatter)
    ap.add_argument("--package", default=str(DEFAULT_PACKAGE))
    ap.add_argument("--out", default=str(DEFAULT_OUT))
    ap.add_argument("--include", default=str(DEFAULT_INCLUDE))
    ap.add_argument("--host-probe", action="store_true",
                    help="probe this Windows host for module/symbol availability")
    args = ap.parse_args(argv)

    pkg, out, inc = Path(args.package), Path(args.out), Path(args.include)
    out.mkdir(parents=True, exist_ok=True)
    inc.mkdir(parents=True, exist_ok=True)

    built = build(pkg, args.host_probe)
    doc, observed = built["doc"], built["observed"]

    (out / "gdk-abi.json").write_text(json.dumps(doc, indent=2), encoding="utf-8")
    (out / "observed-imports.json").write_text(
        json.dumps({k: {"imports": v["imports"], "delay_imports": v["delay_imports"]}
                    for k, v in observed.items()}, indent=2), encoding="utf-8")
    (out / "observed-exports.json").write_text(
        json.dumps({k: {"exports": v["exports"]} for k, v in observed.items()}, indent=2),
        encoding="utf-8")
    write_csv(out / "gdk-abi.csv", doc["apis"])
    if args.host_probe:
        (out / "host-baseline.json").write_text(json.dumps(doc["host"], indent=2),
                                                encoding="utf-8")
    write_generated_header(inc / "generated_symbols.h", observed)

    # summary
    counts = {}
    for a in doc["apis"]:
        counts[a["category"]] = counts.get(a["category"], 0) + 1
    print(f"package        : {pkg}")
    print(f"modules scanned: {len(observed)}")
    print(f"api entries    : {len(doc['apis'])}")
    for c in CAT_ORDER:
        if c in counts:
            print(f"  {c:<14} {counts[c]}")
    print(f"wrote          : {out / 'gdk-abi.json'}")
    print(f"                 {out / 'gdk-abi.csv'}")
    print(f"                 {inc / 'generated_symbols.h'}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
