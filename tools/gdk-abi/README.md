# gdk-abi — GDK / ERA ABI map + recompilation stub layer

Static, read-only ABI analysis of the Xbox/Scarlett GDK surface used by the target title
package tree, plus a **source-level stub layer** for a clean-room PC
reimplementation.

This directory does **not** contain, and must not be used to build:

* a loader, injector, patcher or import hook for the retail executable,
* an ERA VM / GameOS emulator,
* XVD/XVC decryption, CIK unwrapping or package-catalog synthesis,
* licence, entitlement, token or achievement emulation,
* a copy of Microsoft's console binaries for use on PC.

It answers three questions:

1. **What ABI does this package actually depend on?** → `maps/gdk-abi.json`,
   `maps/gdk-abi.csv`, `maps/observed-*.json`.
2. **What would a port have to provide for each symbol?** → the `category`,
   `host_equivalent` and `strategy` columns, plus `include/gdkabi/*.h`.
3. **Does a given PE import anything we cannot honestly satisfy?** →
   `check/gdk_abi_check.py`.

---

## Layout

```
tools/gdk-abi/
  catalog.py                  curated source of truth for the map
  build_maps.py               static PE scan + map generator
  maps/
    gdk-abi.json              full map (modules, APIs, expected EXE surface, ERA)
    gdk-abi.csv               flat API table (one row per symbol)
    observed-imports.json     raw import tables of the 16 package DLLs
    observed-exports.json     raw export tables
    host-baseline.json        symbol-level host resolution on Win11 26H2
  include/gdkabi/
    types.h                   base types, HRESULT codes, tier switches
    xmem.h                    xmem.dll replacement surface
    d3d12_xs.h                D3D12.X → d3d12.dll forwards
    xaudio2_9.h               XAudio2 2.9 (ordinal 1!) forwarding
    xgameruntime.h            GDK runtime plumbing + fail-closed identity
    xcurl.h                   libcurl seam
    libhttpclient.h           upstream libHttpClient seam
    fidelityfx.h              AMD FidelityFX seam
    bink2.h                   clean-room Bink2 provider seam (licensed)
    bvh.h                     PC DXR BVH seam (BVH4 rehydrate unsupported)
    era_boundary.h            ERA / launch / licensing refusals
    gdkabi.h                  umbrella + selftest
    generated_symbols.h       export-name tables (generated)
  src/                        implementation of the hermetic stub tier
  check/gdk_abi_check.py      PE import auditor (no execution)
  tests/
    sample_consumer.c/.cpp    benign consumers (compile + link + run proof)
    build.ps1                 gcc/g++ build, MSVC fallback
    run_all.ps1               end-to-end verification
  build/                      compiled test binaries + verification log
  docs/
    STUB-STRATEGY.md          per-module strategy in depth
    BOUNDARIES.md             legal/technical boundary
    CHECKLIST.md              PC-runtime implementation checklist
```

---

## Quick start

```powershell
# 1. regenerate the maps from the package (read-only; headers only)
python build_maps.py --host-probe

# 2. build and run the hermetic stub self-tests
powershell -File tests\build.ps1 -Clean
build\stub_selftest.exe
build\stub_selftest_cpp.exe

# 3. audit a PE (never loads it)
python check\gdk_abi_check.py ".\package\Bink2Scarlett.dll"
python check\gdk_abi_check.py "C:\Windows\System32\notepad.exe"      # negative control
python check\gdk_abi_check.py --explain XMemAlloc
python check\gdk_abi_check.py --categories

# 3b. the gdk-host source-level coverage overlay is applied automatically
#     when tools/gdk-host/maps/hosted.json exists; use --no-hosted for legacy
python check\gdk_abi_check.py `
  ".\package\Bink2Scarlett.dll"
python check\gdk_abi_check.py --no-hosted `
  ".\package\Bink2Scarlett.dll"

# 4. everything, with expected verdicts
powershell -File tests\run_all.ps1
```

---

## The category model

| Category | Meaning | Action for a port |
|---|---|---|
| `host-native` | Windows provides it | none |
| `forward` | public PC function with the same ABI | thin forwarder |
| `substitute` | equivalent library exists (libcurl, MIT libHttpClient, FidelityFX SDK) | link it |
| `reimplement` | behaviour must be re-created | implement |
| `noop-ok` | safe to do nothing | document the loss |
| `licensed` | proprietary middleware (Bink2) | licence it or drop the feature |
| `unrecovered` | ABI unknown | verify against real GDK headers |
| `boundary` | licence / DRM / launch control | **refuse** |

The checker's verdicts:

* `CLEAN` — every import is host-native (or no-op).
* `NEEDS-SHIM` — at least one Xbox-only import, all covered by the strategy above.
* `HOSTED` — the import is implemented by the source-level `tools/gdk-host`
  library. The overlay is applied automatically when
  `tools/gdk-host/maps/hosted.json` exists; `--no-hosted` restores the
  historical output. It is a source-layer result, not a promise that a
  prebuilt retail PE will load.
* `UNSUPPORTED` — a symbol whose ABI is unrecovered, or a host symbol that is absent.
* `BLOCKED` — a platform-boundary import is present. Exit code 1. The
  gdk-host overlay can never change this.

---

## Two tiers

`GDKABI_ENABLE_HOST_BACKENDS=0` (default) — no GPU or audio device is touched.
`D3D12CreateDevice` and `XAudio2Create` return `E_NOTIMPL`. This is the tier used
by the tests, so the deliverable is hermetic.

`GDKABI_ENABLE_HOST_BACKENDS=1` — `d3d12.dll` and `XAudio2_9.dll` are resolved
with `LoadLibraryExA(..., LOAD_LIBRARY_SEARCH_SYSTEM32)` and calls are forwarded.
Still nothing Xbox-specific is emulated.

`GDKABI_ENABLE_UNRECOVERED=1` — opt-in declarations whose argument shapes could
not be recovered (`XMemVirtualQuery`, `XMemGetWorkingSetStatistics`). Off by
default; do not pass those buffers to third-party middleware.

---

## Adding a symbol

1. Add an entry in `catalog.py` (`API` or `MODULES`).
2. `python build_maps.py --host-probe`.
3. `python check\gdk_abi_check.py --explain <symbol>` to confirm.

Never mark something `host-native` without a host probe or a documented PC
equivalent, and never mark a boundary control as `noop-ok`.

---

## Verification summary

`build/verification.txt` records a full run:

```
stub selftest (C)     : 30 internal checks, 0 failed; 21 consumer checks pass
stub selftest (C++)   : pass
XCurl.dll             : CLEAN
libHttpClient.GDK.dll : CLEAN
fidelityfx loader     : CLEAN
XboxBvhBuilder.dll    : NEEDS-SHIM   (d3d12_xs, xmem)
Bink2Scarlett.dll     : NEEDS-SHIM   (xmem, XAudio2_9!#1)
fidelityfx upscaler   : UNSUPPORTED  (XMemGetWorkingSetStatistics ABI unrecovered)
notepad.exe           : CLEAN        (negative control)
```

See `../extract/gdk-abi.md` for the full report and `docs/BOUNDARIES.md` for the
legal boundary.
