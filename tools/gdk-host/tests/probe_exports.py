#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""probe_exports.py -- read-only export-table evidence for gdk-host.

Parses the Host System32 XAudio2_9.dll and D3D12.dll export directories with
pefile.  It does not load, map, execute or modify either module.

Asserts:
  * XAudio2_9.dll ordinal 1 is named XAudio2Create
  * D3D12.dll exports D3D12SerializeVersionedRootSignature and
    D3D12CreateRootSignatureDeserializer
"""
from __future__ import annotations

import argparse
import json
import os
import sys
from pathlib import Path

try:
    import pefile
except ImportError:
    sys.stderr.write("error: pefile is required (pip install pefile)\n")
    raise SystemExit(2)


def system32(name: str) -> Path:
    root = os.environ.get("SystemRoot", r"C:\Windows")
    return Path(root) / "System32" / name


def exports(path: Path):
    pe = pefile.PE(str(path), fast_load=True)
    try:
        pe.parse_data_directories(
            directories=[pefile.DIRECTORY_ENTRY["IMAGE_DIRECTORY_ENTRY_EXPORT"]])
        directory = getattr(pe, "DIRECTORY_ENTRY_EXPORT", None)
        if directory is None:
            return []
        return [(e.ordinal,
                 e.name.decode("ascii", "replace") if e.name else None,
                 int(e.address))
                for e in directory.symbols]
    finally:
        pe.close()


def main(argv=None) -> int:
    ap = argparse.ArgumentParser(description=__doc__)
    ap.add_argument("--json", help="write the probe result as JSON")
    args = ap.parse_args(argv)

    xaudio_path = system32("XAudio2_9.dll")
    d3d12_path = system32("D3D12.dll")
    failures = []

    print("=== XAudio2_9.dll export table (read-only) ===")
    print(f"path: {xaudio_path}")
    xaudio = exports(xaudio_path)
    for ordinal, name, rva in xaudio:
        print(f"  {ordinal:>3}  {name or '(none)':<32} RVA 0x{rva:X}")

    by_ord = {o: (n, r) for o, n, r in xaudio}
    if 1 not in by_ord:
        failures.append("XAudio2_9 ordinal 1 missing")
    elif by_ord[1][0] != "XAudio2Create":
        failures.append(
            f"XAudio2_9 ordinal 1 is {by_ord[1][0]!r}, expected 'XAudio2Create'")
    if 1 in by_ord and 8 in by_ord and by_ord[1][1] != by_ord[8][1]:
        failures.append("ordinal 1 and ordinal 8 do not share an RVA")

    print("\n=== D3D12.dll export table (read-only) ===")
    print(f"path: {d3d12_path}")
    d3d12 = exports(d3d12_path)
    names = {n for _, n, _ in d3d12 if n}
    for need in ("D3D12SerializeVersionedRootSignature",
                 "D3D12CreateRootSignatureDeserializer",
                 "D3D12CreateDevice",
                 "D3D12GetDebugInterface",
                 "D3D12GetInterface"):
        found = need in names
        print(f"  {'ok ' if found else 'MISSING'}  {need}")
        if not found:
            failures.append(f"D3D12.dll missing {need}")

    if failures:
        print("\nFAIL")
        for f in failures:
            print(f"  - {f}")
        return 1

    print("\nPASS: XAudio2_9!#1 -> XAudio2Create; D3D12 forwards present")
    if args.json:
        Path(args.json).write_text(json.dumps({
            "xaudio2_9": {
                "path": str(xaudio_path),
                "ordinal1": by_ord.get(1, (None, None))[0],
                "ordinal1_rva": by_ord.get(1, (None, None))[1],
                "ordinal8_rva": by_ord.get(8, (None, None))[1],
            },
            "d3d12": {
                "path": str(d3d12_path),
                "required_exports_present": sorted(
                    n for n in names
                    if n in {"D3D12SerializeVersionedRootSignature",
                             "D3D12CreateRootSignatureDeserializer",
                             "D3D12CreateDevice",
                             "D3D12GetDebugInterface",
                             "D3D12GetInterface"}),
            },
        }, indent=2), encoding="utf-8")
        print(f"json: {args.json}")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
