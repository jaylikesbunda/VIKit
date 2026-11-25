# Stub strategy — per module

This document explains *why* each Xbox module gets the strategy it gets. The
machine-readable version is `../maps/gdk-abi.csv`; the evidence grades there are
`observed` (import/export table), `documented` (public GDK docs),
`opensource` (MIT/Apache upstream) or `inferred` (EXE absent).

Guiding rule: **reimplement only what is a platform service; never reimplement
what is a product.**

---

## 1. `xmem.dll` — REIMPLEMENT

**Observed use**

| Symbol | Importer | Evidence |
|---|---|---|
| `XMemAlloc` | Bink2Scarlett, FidelityFX upscaler | import table |
| `XMemFree` | Bink2Scarlett, FidelityFX upscaler | import table |
| `XMemVirtualQuery` | XboxBvhBuilder | import table |
| `XMemGetWorkingSetStatistics` | FidelityFX upscaler | import table |

**Why it cannot resolve on PC:** the module does not exist. Because these are
*load-time* imports, a PE importing `xmem.dll` fails in the loader before any
entry point runs. This is the first hard stop, independent of graphics support.

**What the stub does**

* `gdkabi_xmem_alloc/free`: a 16-byte-aligned arena with per-block metadata,
  a spin lock, live/peak counters and a magic check on free.
* Attribute words are accepted and stored but treated as hints. Their bit values
  are **not recovered** from these binaries; a port that needs the physical /
  virtual split must define its own policy.
* `gdkabi_xmem_virtual_query` / `..._get_working_set_statistics`: compiled only
  under `GDKABI_ENABLE_UNRECOVERED`; otherwise absent, and the unrecovered-tier
  versions return failure rather than fill a guessed struct.

**Recovered vs guessed**

| Item | Grade |
|---|---|
| symbol names, importer set | observed |
| `XMemAlloc(SIZE_T, DWORD)`, `XMemFree(void*, DWORD)` parameter count/shape | medium (public XDK docs + community headers) |
| attribute bit values | **unrecovered** |
| `XMemVirtualQuery` / working-set struct layout | **unrecovered** |

Do **not** hand `XMEM_ADDRESS_REGION`-shaped buffers to Bink or FSR. Use the
port's own allocator and keep those code paths out of the ported build.

---

## 2. `d3d12_xs.dll` — FORWARD (subset)

**Observed use (2 symbols, both PC-identical)**

| Symbol | Importer | PC target |
|---|---|---|
| `D3D12SerializeVersionedRootSignature` | XboxBvhBuilder | `d3d12.dll!D3D12SerializeVersionedRootSignature` |
| `D3D12CreateRootSignatureDeserializer` | FidelityFX upscaler | `d3d12.dll!D3D12CreateRootSignatureDeserializer` |

Verified on Windows 11 26H2: `d3d12.dll` exports all six forward targets used by
this layer (the two above plus `D3D12CreateDevice`, `D3D12GetDebugInterface`,
`D3D12SerializeRootSignature`, `D3D12GetInterface`).

**What is deliberately not provided**

`ID3D12DeviceX`, `D3D12XBOX_*` memory/queue APIs, Xbox BVH batch descriptors,
Xbox allocation/residency semantics. They have no PC equivalent; a port must use
plain D3D12 + DXGI. If ported engine code `QueryInterface`s an Xbox device
extension, it gets `E_NOINTERFACE` and must take the PC path.

**Tiering:** with host backends off, every call returns `E_NOTIMPL` without
loading `d3d12.dll`. With them on, resolution is lazy and cached.

---

## 3. `XAudio2_9.dll` — FORWARD (ordinal!)

Bink2Scarlett imports this module **by ordinal 1**, not by name. On Windows 11
26H2, ordinal 1 of `XAudio2_9.dll` is `XAudio2Create` (verified with
`GetProcAddress(h, MAKEINTRESOURCE(1))`). Therefore:

* a name-only shim does not satisfy Bink;
* the forwarder resolves ordinal 1 explicitly (`gdkabi_xaudio2_resolve_ordinal1`);
* the PC and console IXAudio2 vtables are the same 2.9 interface.

Xbox-specific creation flags/processor indices may be rejected; the port should
mask unknown bits and log.

---

## 4. `XCurl.dll` — SUBSTITUTE (libcurl)

61 exports: 57 standard `curl_*` names + 4 GDK extensions
(`xcurl_global_init_mem`, `xcurl_global_resume`,
`xcurl_global_set_request_limit`, `xcurl_global_suspend`).

Because the libcurl names and ABI are public and unchanged, the correct answer is
to **link a maintained libcurl** (or the GDK's own PC `XCurl.dll`). The stub layer
therefore exposes only a provider seam (`gdkabi_xcurl_install`) plus no-op
implementations of the four extensions. It does not redeclare libcurl.

Consequence: `XCurl.dll` audits as `CLEAN` — no shim needed on a PC build.

---

## 5. `libHttpClient.GDK.dll` — SUBSTITUTE (upstream MIT source)

129 `HC*` exports. This package's v2.0 build is a pure WinHTTP provider (the
libcurl backend was removed); the source is public under MIT.

**Do not stub the HTTP path.** Stubbing `HCHttpCallPerformAsync` would silently
break Xbox Live / PlayFab traffic. Use upstream source and its headers; hand
declaring 129 prototypes is an ABI hazard.

Safe to stub (and stubbed here): `HCTrace*` diagnostics, `HCMock*` test doubles,
`HCSetGlobalProxy` (a hint).

Consequence: audits as `CLEAN`.

---

## 6. `Bink2Scarlett.dll` — LICENSED (or drop video)

74 `Bink*` exports, imports `xmem` + `XAudio2_9!#1`. Proprietary RAD codec; there
is no lawful reimplementation and the console build cannot be shipped on PC.

The layer defines **our own** provider vtable (`gdkabi_bink_provider`), not RAD's
API. Options for a port:

1. licence Bink2 for PC and back the provider with RAD's SDK;
2. transcode the movie assets the port is entitled to use and play them through
   another decoder;
3. ship without video (documented feature loss).

---

## 7. AMD FidelityFX — SUBSTITUTE (SDK) / one UNRECOVERED symbol

`ffxCreateContext`, `ffxDestroyContext`, `ffxConfigure`, `ffxQuery`,
`ffxDispatch` — the public FidelityFX entry points. AMD publishes a PC SDK; the
Xbox modules carry Scarlett shader blobs and import `d3d12_xs` + `xmem`.

The stub layer provides only a provider seam. Signatures are `void*`-typed
because the Ffx structs change between SDK versions; use AMD's headers for real
work.

`XMemGetWorkingSetStatistics` (imported by the upscaler) is the **one ABI in the
whole package that could not be recovered**. That is why the upscaler audits as
`UNSUPPORTED` rather than `NEEDS-SHIM` — an honest result, not a tool defect.

---

## 8. `XboxBvhBuilder.dll` — REIMPLEMENT over PC DXR

12 C++ mangled members. The class is Microsoft GDK code compiled inside the RAGE
tree (`X:\americas\...`), built against `ID3D12GraphicsCommandList4/6/8` and
`D3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2`.

Port mapping:

| Xbox method | PC replacement |
|---|---|
| `GetRaytracingAccelerationStructurePrebuildInfo` | same call on `ID3D12GraphicsCommandList4` |
| `BuildRaytracingAccelerationStructure` | same call, PC `D3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC` |
| `BuildRaytracingAccelerationStructureBatched2X` | loop the PC build |
| `CopyRaytracingAccelerationStructure` | same call, PC copy modes |
| `CpuValidateResultX` | compile out / port-owned validation |
| `Set64BitMortonCodes` | port option (no effect unless implemented) |
| `RehydrateRaytracingAccelerationStructure*` | **unsupported** — BVH4 on-disk format is Xbox-specific |

The 8.3 GB `pack/core_bvh4` payload is prebuilt BVH4 and cannot be consumed on
PC without a documented conversion path. A port rebuilds from geometry.

---

## 9. XGameRuntime — MIXED

Two very different surfaces share this name.

**Reimplement (port-owned):** `XGameRuntimeInitialize/Uninitialize`,
`XGameGetXboxTitleId`, `XPackageMount/GetMountPath/Unmount` for the port's own
content, telemetry no-ops, local error report.

**Boundary (fail closed):** `XUserAddAsync`, `XUserGetTokenAndSignatureAsync`,
`XStore*` entitlements, `XGameSave*` cloud. These are declared so the surface is
documented and the refusal is testable.

Note: on PC, `XGameRuntime.dll` exports only `ApiImpl*` thunks; the public surface
is reached through `api-ms-win-gaming-*` contracts and GDK import libraries. The
title's real import shape is unknown because its EXE is absent, so these entries
are `inferred`.

`XGameGetXboxTitleId` never defaults to the retail `0x7952987A`; a port must
configure its own id so it cannot be mistaken for the licensed product.

---

## 10. VC++ 14.29 OneCore CRT — HOST-NATIVE

The ten CRT DLLs import only `api-ms-win-core-*` / `api-ms-win-crt-*`. A
symbol-by-symbol probe on Windows 11 26H2 resolved **every** imported CRT and
core symbol, including the ones that looked console-ish:

* `api-ms-win-core-psm-appnotify-l1-1-0!RegisterAppStateChangeNotification` (XCurl)
* `api-ms-win-core-processtopology-obsolete-l1-1-0!SetThreadAffinityMask` (Bink)
* `api-ms-win-core-winrt-*` (vccorlib140)

So the OneCore CRT layer is **not** a portability problem on a current Windows
desktop. Use the desktop redist rather than shipping the console copies.
