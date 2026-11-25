#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
catalog.py -- curated API catalog for the target title (Xbox/Scarlett) GDK/ERA ABI map.

This module is the single source of truth for:

  * the classification of every GDK / ERA / Xbox-specific module,
  * the per-symbol strategy (host-native / forward / substitute / reimplement /
    no-op / boundary / licensed / unrecovered),
  * the "expected but unobserved" import surface of the missing title EXE.

Nothing here executes, loads or patches a package binary.  Observed import and
export data is read statically by build_maps.py (pefile) and merged with the
entries below.

Evidence vocabulary (IMPORTANT -- do not upgrade these silently):

  observed    symbol name appears in a PE import table or export table that is
              present in the package tree.
  documented  symbol/signature is from public Microsoft GDK documentation.
  opensource  symbol/prototype comes from an MIT/Apache upstream project
              (libHttpClient, libcurl, AMD FidelityFX SDK).
  inferred    plausible for the missing title EXE, derived from the package
              composition and the GDK programming model.  NOT evidence.
  unrecovered signature could not be recovered from available artifacts.

Confidence vocabulary: high / medium / low.  Only "high" entries are safe to
use as ABI truth without re-verification against GDK headers.
"""

# ---------------------------------------------------------------------------
# Categories
# ---------------------------------------------------------------------------
# Ordered by "how much work / how much risk" for a PC runtime.  The checker
# uses `rank` to decide whether an import is acceptable.
CATEGORIES = {
    "host-native": dict(
        rank=0,
        label="HOST-NATIVE",
        meaning="Windows already provides this module and symbol; no shim required.",
        action="none",
    ),
    "forward": dict(
        rank=1,
        label="FORWARD",
        meaning="Xbox module name/symbol differs; a public Windows function has the "
                "same ABI and can be forwarded one-to-one.",
        action="link forwarder",
    ),
    "substitute": dict(
        rank=2,
        label="SUBSTITUTE",
        meaning="Replace with an equivalent implementation/library that is legally "
                "usable (open source or vendor PC SDK).",
        action="link substitute",
    ),
    "reimplement": dict(
        rank=3,
        label="REIMPLEMENT",
        meaning="Behaviour must be re-created by the clean-room runtime; there is no "
                "drop-in equivalent.",
        action="implement",
    ),
    "noop-ok": dict(
        rank=4,
        label="NO-OP OK",
        meaning="Safe to return success / do nothing, with a documented behavioural "
                "loss (diagnostics, telemetry, optional features).",
        action="no-op",
    ),
    "licensed": dict(
        rank=5,
        label="LICENSED 3P",
        meaning="Proprietary third-party middleware. Obtain the vendor's PC SDK or "
                "drop the feature; do not reverse-engineer the codec/format.",
        action="license or drop",
    ),
    "unrecovered": dict(
        rank=6,
        label="UNRECOVERED",
        meaning="Not enough information to define the ABI. Treat as unsupported until "
                "matched against real GDK headers.",
        action="verify",
    ),
    "boundary": dict(
        rank=7,
        label="BOUNDARY",
        meaning="Licensing / entitlement / DRM / platform-launch / anti-tamper control. "
                "Must fail closed. Never implement, fake, bypass or patch.",
        action="REFUSE",
    ),
}

# ---------------------------------------------------------------------------
# Module classes
# ---------------------------------------------------------------------------
# key = lowercase module name as it appears in an import table
MODULES = {
    # ---- GDK / Xbox system modules (console-provided) --------------------
    "xmem.dll": dict(
        module_class="xbox-system",
        category="reimplement",
        role="Xbox title memory manager (physical/virtual title memory, working-set "
             "statistics, memory attributes).",
        host_equivalent="VirtualAlloc2 / VirtualAlloc / HeapAlloc + a thin title-memory "
                        "accounting layer.",
        console_only=True,
        notes="Not present on Windows. Imports are load-time, so any PE importing it "
              "fails before DllMain on a PC.",
    ),
    "d3d12_xs.dll": dict(
        module_class="xbox-system",
        category="forward",
        role="Direct3D 12 Xbox ('D3D12.X') for Scarlett: PC D3D12 plus Xbox device "
             "interfaces (ID3D12DeviceX, D3D12XBOX_*), Xbox memory/queue extensions.",
        host_equivalent="d3d12.dll (device, serialization, debug, root-signature helpers) "
                        "+ DXGI; Xbox-only device extensions have no PC equivalent.",
        console_only=True,
        notes="Observed imports are only the two serialization helpers, both of which "
              "exist verbatim in d3d12.dll.",
    ),
    "xaudio2_9.dll": dict(
        module_class="xbox-system",
        category="forward",
        role="XAudio2 2.9 audio engine (console build is OS-provided).",
        host_equivalent="XAudio2_9.dll on Windows 10+ (same public API and ordinal 1 = "
                        "XAudio2Create).",
        console_only=False,
        notes="Present on Windows. Xbox build differs in device enumeration and "
              "XAudio2Create flags, not in the IXAudio2 vtable.",
    ),
    "xgameruntime.dll": dict(
        module_class="xbox-system",
        category="reimplement",
        role="GDK gaming runtime: lifetime, users, title identity, packages, storage, "
             "telemetry, error reporting.",
        host_equivalent="PC GDK XGameRuntime.dll + gaming API sets; the console surface "
                        "also includes services with no PC equivalent.",
        console_only=False,
        notes="On PC, XGameRuntime.dll exports only the ApiImpl entry points; the public "
              "XGame*/XUser*/XPackage* surface is reached through api-ms-win-gaming-* "
              "contracts and the GDK import libraries. Exact per-title import shape is "
              "unknown because the EXE is absent.",
    ),

    # ---- Package components (shipped in chunk 1002) ----------------------
    "xcurl.dll": dict(
        module_class="package-grdk",
        category="substitute",
        role="libcurl-compatible HTTP/TLS shim over WinHTTP; 61 curl_* exports.",
        host_equivalent="libcurl (system or static) or the GDK's own XCurl.dll for PC.",
        console_only=False,
        notes="Observed build is GRDK April 2026 Update 5. On Windows the same product "
              "ships as XCurl.dll; reimplementing it is unnecessary.",
    ),
    "libhttpclient.gdk.dll": dict(
        module_class="package-grdk",
        category="substitute",
        role="Xbox Live / PlayFab HTTP + WebSocket client; 129 HC* exports.",
        host_equivalent="Upstream microsoft/libHttpClient (MIT) built for the target "
                        "platform, or the GDK's PC libHttpClient.GDK.dll.",
        console_only=False,
        notes="v2.0 in this package is a pure WinHTTP provider (the libcurl backend was "
              "removed). Source is public; do not stub it.",
    ),
    "xboxbvhbuilder.dll": dict(
        module_class="package-gxdk",
        category="reimplement",
        role="Ray-tracing BVH4 build / refit / copy / rehydrate helper for Scarlett. "
             "12 C++ mangled exports over ID3D12GraphicsCommandList4/6/8 and "
             "D3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_BATCHED_DESC2.",
        host_equivalent="PC D3D12 raytracing: ID3D12GraphicsCommandList4::"
                        "BuildRaytracingAccelerationStructure + D3D12_BUILD_RAYTRACING_"
                        "ACCELERATION_STRUCTURE_DESC; or DXR-tier vendor helpers.",
        console_only=True,
        notes="Microsoft GDK code compiled by third-party inside the RAGE tree. No PDB. "
              "BVH4 on-disk format (pack/core_bvh4) is an Xbox-specific layout; a PC "
              "port must rebuild or convert it.",
    ),
    "bink2scarlett.dll": dict(
        module_class="package-3p",
        category="licensed",
        role="RAD Game Tools Bink2 video decoder, Scarlett build (74 Bink* exports).",
        host_equivalent="RAD Bink2 PC SDK (commercial licence). No open decoder exists.",
        console_only=True,
        notes="Imports xmem.dll and XAudio2_9.dll ordinal 1. Unsigned, .xbld GXDK "
              "June 2022. Not stub-able at the codec level: either license Bink2 for "
              "PC or replace video playback.",
    ),
    "amd_fidelityfx_loader_xbox.dll": dict(
        module_class="package-3p",
        category="substitute",
        role="FidelityFX dynamic loader: 5 ffx* exports; LoadLibrary's "
             "amd_fidelityfx_upscaler_xbox.dll and amd_fidelityfx_framegeneration_xbox.dll.",
        host_equivalent="AMD FidelityFX SDK for PC (loader pattern is the same).",
        console_only=True,
        notes="Only imports CRT + LoadLibrary/GetProcAddress. Harmless, but the modules "
              "it loads are Xbox builds.",
    ),
    "amd_fidelityfx_upscaler_xbox.dll": dict(
        module_class="package-3p",
        category="substitute",
        role="FidelityFX FSR4 upscaler, Scarlett build (5 ffx* exports, embedded DXBC).",
        host_equivalent="AMD FidelityFX SDK (FSR) PC build, or DLSS/XeSS/FSR via the "
                        "port's own upscaler abstraction.",
        console_only=True,
        notes="Imports d3d12_xs + xmem. Shader blobs are Xbox-targeted.",
    ),

    # ---- CRT / platform baseline ----------------------------------------
    "msvcp140.dll": dict(module_class="crt-onecore", category="host-native",
                         role="VC++ 14.29 OneCore standard library.",
                         host_equivalent="Desktop VC++ 14.x redist (api-ms-win-crt-* resolve "
                                         "on Windows 10+).",
                         console_only=False,
                         notes="Same exports, different flavour. Do not ship the OneCore "
                               "copies beside a PC build; use the desktop redist."),
    "vcruntime140.dll": dict(module_class="crt-onecore", category="host-native",
                             role="VC++ runtime support.",
                             host_equivalent="Desktop VC++ 14.x redist.", console_only=False,
                             notes=""),
    "vcruntime140_1.dll": dict(module_class="crt-onecore", category="host-native",
                               role="C++ EH frame handler v4.",
                               host_equivalent="Desktop VC++ 14.x redist.", console_only=False,
                               notes=""),
    "concrt140.dll": dict(module_class="crt-onecore", category="host-native",
                          role="Concurrency Runtime.",
                          host_equivalent="Desktop VC++ 14.x redist.", console_only=False,
                          notes=""),
    "vcomp140.dll": dict(module_class="crt-onecore", category="host-native",
                         role="OpenMP runtime.",
                         host_equivalent="Desktop VC++ 14.x redist.", console_only=False,
                         notes=""),
    "vccorlib140.dll": dict(module_class="crt-onecore", category="host-native",
                            role="C++/CX runtime (WinRT).",
                            host_equivalent="Desktop VC++ 14.x redist (WinRT API sets present "
                                            "on Windows 10+).",
                            console_only=False, notes=""),
    "msvcp140_1.dll": dict(module_class="crt-onecore", category="host-native",
                           role="std::pmr resources.", host_equivalent="Desktop VC++ redist.",
                           console_only=False, notes=""),
    "msvcp140_2.dll": dict(module_class="crt-onecore", category="host-native",
                           role="std::special math functions.",
                           host_equivalent="Desktop VC++ redist.", console_only=False, notes=""),
    "msvcp140_atomic_wait.dll": dict(module_class="crt-onecore", category="host-native",
                                     role="C++20 atomic wait/notify support.",
                                     host_equivalent="Desktop VC++ redist.", console_only=False,
                                     notes=""),
    "msvcp140_codecvt_ids.dll": dict(module_class="crt-onecore", category="host-native",
                                     role="codecvt locale facet ids.",
                                     host_equivalent="Desktop VC++ redist.", console_only=False,
                                     notes=""),

    # ---- Windows host modules (for completeness / checker) ---------------
    "kernel32.dll": dict(module_class="host", category="host-native",
                         role="Win32 base.", host_equivalent="itself", console_only=False,
                         notes=""),
    "advapi32.dll": dict(module_class="host", category="host-native",
                         role="Registry / crypto legacy.", host_equivalent="itself",
                         console_only=False, notes=""),
    "winhttp.dll": dict(module_class="host", category="host-native",
                        role="WinHTTP.", host_equivalent="itself", console_only=False, notes=""),
    "crypt32.dll": dict(module_class="host", category="host-native",
                        role="Certificate store / encoding.", host_equivalent="itself",
                        console_only=False, notes=""),
    "oleaut32.dll": dict(module_class="host", category="host-native",
                         role="OLE automation.", host_equivalent="itself", console_only=False,
                         notes=""),
    "d3d12.dll": dict(module_class="host", category="host-native",
                      role="Direct3D 12 (PC).", host_equivalent="itself", console_only=False,
                      notes="Target of the d3d12_xs forwards."),
    "dxgi.dll": dict(module_class="host", category="host-native",
                     role="DXGI.", host_equivalent="itself", console_only=False, notes=""),
}

# ---------------------------------------------------------------------------
# ERA / platform-launch boundary
# ---------------------------------------------------------------------------
# These are NOT importable user-mode APIs.  They are documented here so that a
# port does not mistake them for something to stub.  Every entry is boundary.
ERA_BOUNDARY = [
    dict(
        module="GamingProxyApp", symbol="GamingProxyApp.Application.EntryPoint",
        kind="class-activation",
        evidence="observed (appxmanifest.xml:57)",
        purpose="UWP class-activation entry point declared by the package. The class is "
                "implemented by the SystemOS era-proxy app (eraproxyapp.exe / "
                "GamingProxyApp), not by any shipped module.",
        host_equivalent="None. On Windows a port supplies its own process entry point.",
        strategy="Do not emulate activation. A PC build of clean-room code starts as a "
                 "normal Win32 process.",
        if_stubbed="Activation would appear to succeed while no ERA VM exists; any later "
                   "call into the VM fails. Misleading, not useful.",
        boundary=True,
    ),
    dict(
        module="eracontrol", symbol="IEraControlStatic::StartEraVm",
        kind="com",
        evidence="documented (Xbox One Research Wiki, Launching Game OS)",
        purpose="SystemOS ERA control service: allocates and boots a GameOS VM for the "
                "title's era.xvd/gameos.xvd.",
        host_equivalent="None. Requires the Xbox hypervisor, HostOS and a signed EraOS "
                        "image.",
        strategy="REFUSE. Booting an Xbox GameOS VM is platform emulation of the console "
                 "security model.",
        if_stubbed="n/a",
        boundary=True,
    ),
    dict(
        module="xvmctrl.sys", symbol="IOCTL 0x150100 LAUNCH_ERA_VM",
        kind="ioctl",
        evidence="documented (Xbox One Research Wiki, Launching Game OS)",
        purpose="Kernel IOCTL that creates the ERA VM: bootXvdPath, altBootXvdPath "
                "([XUC:]\\era.xvd), packageFullName, AUMID, maxTitleMemory.",
        host_equivalent="None (hypervisor partition creation).",
        strategy="REFUSE. Not a user-mode ABI; cannot be shimmed from a PC process.",
        if_stubbed="n/a",
        boundary=True,
    ),
    dict(
        module="comsrvhost.exe", symbol="IGameOsManager::SetupAndLaunchGame",
        kind="com",
        evidence="documented (Xbox One Research Wiki, Launching Game OS)",
        purpose="Inside GameOS: mounts the title XVD, loads G:\\appdata.bin into "
                "HKLM\\XBOX, creates the game process inactive, then activates it.",
        host_equivalent="None. A port performs its own file I/O and process start.",
        strategy="REFUSE. Reimplementing it means reimplementing the console OS loader.",
        if_stubbed="n/a",
        boundary=True,
    ),
    dict(
        module="comsrvhost.exe", symbol="IEraAppControl::Activate / "
                                        "CompleteLaunchAndActivate",
        kind="com",
        evidence="documented (Xbox One Research Wiki, Launching Game OS)",
        purpose="Hands the created game process to the ERA app lifecycle and makes it "
                "runnable.",
        host_equivalent="None.",
        strategy="REFUSE (same boundary as above).",
        if_stubbed="n/a",
        boundary=True,
    ),
    dict(
        module="xamss.exe", symbol="IXboxSRAManager::Attach",
        kind="com",
        evidence="documented (Xbox One Research Wiki, Launching Game OS)",
        purpose="Attaches the title to the Secure Resource Access Manager, the component "
                "that brokers entitlements / secure resources for the process.",
        host_equivalent="None. This is the licensing/entitlement boundary.",
        strategy="REFUSE. Do not implement, hook or emulate SRAM. A port must obtain its "
                 "own lawful entitlement or ship no such check.",
        if_stubbed="Faking Attach would be licensing circumvention.",
        boundary=True,
    ),
    dict(
        module="Catalog000.bin", symbol="(package catalog)",
        kind="artifact",
        evidence="observed (815,104 B, PE-shaped opaque blob)",
        purpose="Package/licensing catalog referenced by the CodeIntegrity.CatalogOffset "
                "stamp in all 12 Microsoft DLLs.",
        host_equivalent="None for retail content. A port's own binaries are signed by the "
                        "port's own key, or unsigned.",
        strategy="REFUSE to synthesise or patch a catalog. Not needed for clean-room code.",
        if_stubbed="n/a",
        boundary=True,
    ),
    dict(
        module="gameos.xvd", symbol="(EraOS image)",
        kind="artifact",
        evidence="observed (ContentType=3 EraOS, retail ODK, AES-128-XTS)",
        purpose="Per-title GameOS image the title executes on.",
        host_equivalent="None. A port runs on the PC OS.",
        strategy="REFUSE to decrypt/mount. Out of scope and unlawful without keys.",
        if_stubbed="n/a",
        boundary=True,
    ),
]

# ---------------------------------------------------------------------------
# Curated API entries
# ---------------------------------------------------------------------------
# Each entry:
#   module, symbol, category, purpose, signature, evidence, confidence,
#   host, strategy, if_stubbed, boundary (optional), stub (optional C symbol)
#
# Signature strings are C-level, with Microsoft x64 ABI implied.  Where the
# signature is not recoverable the field says so explicitly.

def A(module, symbol, category, purpose, signature, evidence, confidence,
      host="", strategy="", if_stubbed="", boundary=False, stub=""):
    return dict(module=module, symbol=symbol, category=category, purpose=purpose,
                signature=signature, evidence=evidence, confidence=confidence,
                host=host, strategy=strategy, if_stubbed=if_stubbed,
                boundary=boundary, stub=stub)


API = []

# ---- xmem.dll -------------------------------------------------------------
API += [
    A("xmem.dll", "XMemAlloc", "reimplement",
      "Allocate title memory with Xbox memory attributes (physical/virtual pools, "
      "alignment, persistence).",
      "void* XMemAlloc(SIZE_T size, ULONGLONG attributes)",
      "observed: Bink2Scarlett.dll, amd_fidelityfx_upscaler_xbox.dll",
      "high (signature); low (attribute bits)",
      "VirtualAlloc/VirtualAlloc2, or tools/gdk-host's title-memory arena.",
      "Route to a title-memory arena that honours alignment; treat the attribute word as "
      "a hint. gdk-host implements this with GDKHOST_XALLOC_* attributes. The real "
      "XALLOC_ATTRIBUTES bit layout is NOT recovered from these binaries.",
      "Returns host memory without console memory accounting; working-set limits and "
      "physical/virtual split are lost.",
      stub="gdkabi_xmem_alloc"),
    A("xmem.dll", "XMemFree", "reimplement",
      "Free memory previously returned by XMemAlloc, with the same attribute word.",
      "void XMemFree(void* p, ULONGLONG attributes)",
      "observed: Bink2Scarlett.dll, amd_fidelityfx_upscaler_xbox.dll",
      "high (signature); low (attribute bits)",
      "VirtualFree / tools/gdk-host arena free.",
      "Pair with the allocation site; the block header, not the attribute word, is "
      "authoritative in gdk-host.",
      "Leak or mismatch if the port frees with a different allocator.",
      stub="gdkabi_xmem_free"),
    A("xmem.dll", "XMemVirtualQuery", "reimplement",
      "Query the title-memory region containing an address (Xbox analogue of "
      "VirtualQuery, with title-memory attributes).",
      "BOOL XMemVirtualQuery(HANDLE process, PVOID address, PXMEM_BASIC_INFORMATION buffer)",
      "observed: XboxBvhBuilder.dll",
      "medium (signature recovered; structure host-defined)",
      "VirtualQuery + tools/gdk-host arena metadata.",
      "Implement over VirtualQuery for host memory and over the arena's own metadata for "
      "gdk-host allocations. The XMEM_BASIC_INFORMATION layout is NOT recovered; "
      "gdk-host exposes a host-defined struct.",
      "BVH builder may mis-detect buffer residency and take a slow path or assert.",
      stub="gdkabi_xmem_virtual_query"),
    A("xmem.dll", "XMemGetWorkingSetStatistics", "unrecovered",
      "Report title working-set / memory-budget statistics.",
      "BOOL XMemGetWorkingSetStatistics(DWORD flags, PXMEM_WORKING_SET_STATISTICS statistics)",
      "observed: amd_fidelityfx_upscaler_xbox.dll",
      "medium (signature recovered; structure host-defined)",
      "GetProcessMemoryInfo/GetPerformanceInfo + tools/gdk-host arena counters.",
      "gdk-host implements this with a host-defined XMEM_WORKING_SET_STATISTICS analogue. "
      "The real struct layout is NOT recovered; do not hand it to third-party middleware.",
      "FSR may log a warning or disable a heuristic; it does not gate rendering on this.",
      stub="gdkabi_xmem_get_working_set_statistics"),
]

# ---- d3d12_xs.dll ---------------------------------------------------------
API += [
    A("d3d12_xs.dll", "D3D12SerializeVersionedRootSignature", "forward",
      "Serialize a versioned root signature description into a shader blob.",
      "HRESULT D3D12SerializeVersionedRootSignature("
      "const D3D12_VERSIONED_ROOT_SIGNATURE_DESC*, ID3DBlob** blob, ID3DBlob** error)",
      "observed: XboxBvhBuilder.dll", "high",
      "d3d12.dll!D3D12SerializeVersionedRootSignature (identical signature).",
      "Resolve once via GetProcAddress(\"d3d12.dll\", ...) and forward.",
      "n/a (forward is exact).", stub="gdkabi_d3d12_serialize_versioned_root_signature"),
    A("d3d12_xs.dll", "D3D12CreateRootSignatureDeserializer", "forward",
      "Create a root-signature deserializer from a serialized blob.",
      "HRESULT D3D12CreateRootSignatureDeserializer("
      "const void* data, SIZE_T size, const GUID* riid, void** out)",
      "observed: amd_fidelityfx_upscaler_xbox.dll", "high",
      "d3d12.dll!D3D12CreateRootSignatureDeserializer (identical signature).",
      "Forward through GetProcAddress.",
      "n/a.", stub="gdkabi_d3d12_create_root_signature_deserializer"),
    A("d3d12_xs.dll", "D3D12CreateDevice", "forward",
      "Create the D3D12 device. On Xbox this returns an ID3D12DeviceX-capable device.",
      "HRESULT D3D12CreateDevice(IUnknown* adapter, int minimumFeatureLevel, "
      "const GUID* riid, void** out)",
      "inferred (title EXE absent; D3D12.X is the graphics module)", "high",
      "d3d12.dll!D3D12CreateDevice.",
      "Forward. Xbox-only interfaces (ID3D12DeviceX, D3D12XBOX_*) must be absent; code "
      "must fall back to the PC feature set.",
      "Any title path that QueryInterface's an Xbox device extension gets E_NOINTERFACE.",
      stub="gdkabi_d3d12_create_device"),
    A("d3d12_xs.dll", "D3D12GetDebugInterface", "forward",
      "Obtain the D3D12 debug interface.",
      "HRESULT D3D12GetDebugInterface(const GUID* riid, void** out)",
      "inferred", "high", "d3d12.dll!D3D12GetDebugInterface.",
      "Forward; on a non-SDK host it returns E_NOINTERFACE, which is correct.",
      "No debug layer. Fine.", stub="gdkabi_d3d12_get_debug_interface"),
    A("d3d12_xs.dll", "D3D12SerializeRootSignature", "forward",
      "Serialize a v1 root signature (legacy path still used by middleware).",
      "HRESULT D3D12SerializeRootSignature(const D3D12_ROOT_SIGNATURE_DESC*, int version, "
      "ID3DBlob** blob, ID3DBlob** error)",
      "inferred", "high", "d3d12.dll!D3D12SerializeRootSignature.",
      "Forward.", "n/a.", stub="gdkabi_d3d12_serialize_root_signature"),
    A("d3d12_xs.dll", "D3D12GetInterface", "forward",
      "Obtain D3D12 sub-interfaces by CLSID (e.g. SDK configuration).",
      "HRESULT D3D12GetInterface(const GUID* clsid, const GUID* riid, void** out)",
      "inferred", "high", "d3d12.dll!D3D12GetInterface.",
      "Forward; unknown CLSIDs correctly return E_NOINTERFACE.",
      "n/a.", stub="gdkabi_d3d12_get_interface"),
]

# ---- XAudio2_9.dll --------------------------------------------------------
API += [
    A("XAudio2_9.dll", "#1", "forward",
      "Ordinal 1 of XAudio2_9.dll. On both console and PC this ordinal is XAudio2Create.",
      "HRESULT XAudio2Create(IXAudio2** out, uint32_t flags, uint32_t processor)",
      "observed: Bink2Scarlett.dll imports ordinal 1", "high",
      "XAudio2_9.dll ordinal 1 (verified on Windows 11 26H2).",
      "Forward the ordinal, never the name: Bink imports by ordinal, so a name-only shim "
      "would not bind.",
      "n/a.", stub="gdkabi_xaudio2_create"),
    A("XAudio2_9.dll", "XAudio2Create", "forward",
      "Create the XAudio2 engine object.",
      "HRESULT XAudio2Create(IXAudio2** out, uint32_t flags, uint32_t processor)",
      "documented", "high", "XAudio2_9.dll!XAudio2Create.",
      "Forward. Prefer the host's XAudio2_9; do not ship a console copy.",
      "Xbox-specific processor/flag bits may be rejected; mask them and log.",
      stub="gdkabi_xaudio2_create"),
    A("XAudio2_9.dll", "CreateFX", "forward",
      "Create an XAPO effect (reverb, volume meter, custom).",
      "HRESULT CreateFX(const GUID* clsid, void** effect, const void* initData, "
      "uint32_t initDataSize)",
      "documented", "medium", "XAudio2_9.dll!CreateFX / CreateAudioReverb etc.",
      "Forward by name; the PC module exports CreateFX at ordinal 4.",
      "Effects that are Xbox-only fail with E_NOINTERFACE.", stub=""),
]

# ---- XGameRuntime / GDK gaming -------------------------------------------
API += [
    A("XGameRuntime.dll", "XGameRuntimeInitialize", "reimplement",
      "Initialise the GDK runtime (thread pool, apartment, telemetry, service plumbing).",
      "HRESULT XGameRuntimeInitialize(void)",
      "inferred (all GDK titles; string present in XCurl/libHttpClient: "
      "\"XGameRuntimeInitialize must be called before making this call\")", "high",
      "PC GDK XGameRuntime.dll, or a port-owned init that wires logging, async, storage "
      "and user services.",
      "Call the host GDK when available; otherwise initialise the port's own subsystems.",
      "Services that assume Xbox Live (users, store, cloud saves) must degrade, not "
      "pretend.", stub="gdkabi_xgame_runtime_initialize"),
    A("XGameRuntime.dll", "XGameRuntimeUninitialize", "reimplement",
      "Tear down the GDK runtime.",
      "void XGameRuntimeUninitialize(void)",
      "inferred", "high", "PC GDK or port teardown.",
      "Mirror initialisation; tolerate being called without init.",
      "Leaks at exit. Acceptable.", stub="gdkabi_xgame_runtime_uninitialize"),
    A("XGameRuntime.dll", "XGameGetXboxTitleId", "noop-ok",
      "Return the title's Xbox Title ID.",
      "HRESULT XGameGetXboxTitleId(uint32_t* titleId)",
      "inferred", "medium", "Configured constant for the port.",
      "Return a port-owned title id from config, NOT the retail TitleId 0x7952987A, so the "
      "port cannot be mistaken for the licensed product by a service.",
      "Analytics/telemetry grouping differs. No gameplay effect.",
      stub="gdkabi_xgame_get_xbox_title_id"),
    A("XGameRuntime.dll", "XUserAddAsync", "boundary",
      "Add an Xbox user (sign-in) asynchronously.",
      "HRESULT XUserAddAsync(uint32_t options, XAsyncBlock* async)",
      "inferred", "medium",
      "PC GDK XUser, or the port's own local profile system.",
      "REFUSE to synthesise Xbox identities. A port uses local profiles; online identity "
      "must come from a real service the port is entitled to use.",
      "Faking a signed-in user is an auth boundary violation.", boundary=True,
      stub="gdkabi_xuser_add_async"),
    A("XGameRuntime.dll", "XUserGetTokenAndSignatureAsync", "boundary",
      "Mint an Xbox Live token/signature for a user (used for service auth).",
      "HRESULT XUserGetTokenAndSignatureAsync(...)", "inferred", "low",
      "None legitimately.",
      "REFUSE. This is the authentication boundary; a stub returning a token is forgery.",
      "n/a.", boundary=True, stub="gdkabi_xuser_get_token_and_signature_async"),
    A("XGameRuntime.dll", "XStoreQuery* (entitlements, products, licensing)", "boundary",
      "Store/licence queries that authorise content and purchases.",
      "family of XStore* exports (exact set unknown)", "inferred", "low",
      "None. The port's own distribution channel decides entitlements.",
      "REFUSE to emulate entitlements. A port must not report the retail product as "
      "licensed.", "n/a.", boundary=True, stub=""),
    A("XGameRuntime.dll", "XPackageMount", "reimplement",
      "Mount a registered package and return a mount path.",
      "HRESULT XPackageMount(const char* packageIdentifier, XPackageMountHandle* out)",
      "inferred", "medium",
      "The port's own content root / VFS (RPF9 mount, directory mount).",
      "Implement for the port's own content only. Mounting a retail encrypted package is "
      "the DRM boundary and must fail.",
      "Package-relative paths break if the VFS is not wired.",
      stub="gdkabi_xpackage_mount"),
    A("XGameRuntime.dll", "XPackageGetMountPath", "reimplement",
      "Return the filesystem path for a mounted package.",
      "HRESULT XPackageGetMountPath(XPackageMountHandle m, size_t size, char* path, "
      "size_t* used)", "inferred", "medium", "The port's VFS root path.",
      "Return the port's content root.",
      "Path-length assumptions in engine code.",
      stub="gdkabi_xpackage_get_mount_path"),
    A("XGameRuntime.dll", "XPackageUnmount", "reimplement",
      "Unmount a package.",
      "void XPackageUnmount(XPackageMountHandle m)", "inferred", "medium",
      "VFS unmount.", "Mirror mount.", "Handle leak if omitted.",
      stub="gdkabi_xpackage_unmount"),
    A("XGameRuntime.dll", "XSystemGetAnalyticsInfo", "noop-ok",
      "Return console/device analytics metadata (device type, sandbox, OS version).",
      "HRESULT XSystemGetAnalyticsInfo(XSystemAnalyticsInfo* info)", "inferred", "low",
      "Host OS version data.",
      "Fill host data or return a zeroed struct; never claim to be a Scarlett console.",
      "Telemetry dimensions differ. No gameplay effect.",
      stub="gdkabi_xsystem_get_analytics_info"),
    A("XGameRuntime.dll", "XGameTelemetry* / XGameEvent*", "noop-ok",
      "Title telemetry and events.",
      "family", "inferred", "low", "The port's own telemetry, or nothing.",
      "No-op; do not send data to Xbox endpoints.", "No telemetry. Privacy-positive.",
      stub=""),
    A("XGameRuntime.dll", "XErrorReport / XGameErrReport", "noop-ok",
      "Report a fatal error to the platform.",
      "void XErrorReport(...)", "inferred", "low", "Write a crash dump locally.",
      "No-op or local dump; never contact Xbox services.", "No platform crash bucketing.",
      stub=""),
    A("XGameRuntime.dll", "XGameSave* (cloud saves)", "boundary",
      "Cloud save containers and sync.",
      "family", "inferred", "low", "Local save files owned by the port.",
      "REFUSE cloud emulation. Local saves may be implemented independently.",
      "n/a.", boundary=True, stub=""),
]

# ---- GamingProxyApp (only the entry point is public) ---------------------
API += [
    A("GamingProxyApp", "GamingProxyApp.Application.EntryPoint", "boundary",
      "Class-activation string in appxmanifest.xml; resolved by the SystemOS era proxy.",
      "n/a (WinRT class activation, not a function)", "observed (appxmanifest.xml:57)",
      "high", "None. A port has its own main().",
      "Do not emulate. Start clean-room code as a normal process.",
      "n/a.", boundary=True, stub=""),
]

# ---- XCurl ---------------------------------------------------------------
# Every export is a standard libcurl name; mapping is identity.  The four
# xcurl_* extensions are GDK-specific lifecycle knobs.
_XCURL_PURPOSE = {
    "easy": "Easy-handle lifecycle / transfer.",
    "multi": "Multi-handle (event-driven) transfers.",
    "share": "Shared connection/DNS/cookie state.",
    "mime": "MIME multipart form bodies.",
    "form": "Legacy multipart form API.",
    "url": "URL parsing API.",
    "slist": "Singly-linked string list.",
    "global": "Global library init/cleanup.",
    "escape": "URL escaping.",
    "unescape": "URL unescaping.",
    "getdate": "HTTP date parsing.",
    "version": "Version introspection.",
    "free": "Free libcurl-allocated memory.",
}

def _xcurl_category(sym):
    if sym.startswith("xcurl_"):
        # GDK-only lifecycle extensions: safe to no-op / implement as counters.
        return "noop-ok"
    return "substitute"

_XCURL_EXPORTS = """curl_easy_cleanup curl_easy_duphandle curl_easy_escape curl_easy_getinfo
curl_easy_init curl_easy_perform curl_easy_reset curl_easy_setopt curl_easy_strerror
curl_easy_unescape curl_escape curl_formadd curl_formfree curl_formget curl_free
curl_getdate curl_global_cleanup curl_global_init curl_global_init_mem
curl_global_sslset curl_mime_addpart curl_mime_data curl_mime_data_cb curl_mime_encoder
curl_mime_filedata curl_mime_filename curl_mime_free curl_mime_headers curl_mime_init
curl_mime_name curl_mime_subparts curl_mime_type curl_multi_add_handle
curl_multi_cleanup curl_multi_info_read curl_multi_init curl_multi_perform
curl_multi_poll curl_multi_remove_handle curl_multi_setopt curl_multi_strerror
curl_multi_wait curl_multi_wakeup curl_share_cleanup curl_share_init
curl_share_setopt curl_share_strerror curl_slist_append curl_slist_free_all
curl_unescape curl_url curl_url_cleanup curl_url_dup curl_url_get curl_url_set
curl_version curl_version_info xcurl_global_init_mem xcurl_global_resume
xcurl_global_set_request_limit xcurl_global_suspend""".split()

for _s in _XCURL_EXPORTS:
    _p = next((v for k, v in _XCURL_PURPOSE.items() if k in _s), "libcurl API.")
    API.append(A("XCurl.dll", _s, _xcurl_category(_s),
                 _p + (" GDK extension; controls XCurl's global request budget."
                       if _s.startswith("xcurl_") else ""),
                 "identical to the libcurl C API symbol of the same name",
                 "observed export", "high",
                 "libcurl (any maintained build) or the GDK PC XCurl.dll.",
                 "Link libcurl instead of reimplementing; keep curl_global_init/cleanup "
                 "lifetime identical." if not _s.startswith("xcurl_")
                 else "Implement as a counter/limit in the port's HTTP layer; do not "
                      "depend on it for correctness.",
                 "None for the libcurl-named exports. The xcurl_* extensions are advisory.",
                 stub=""))

# ---- libHttpClient.GDK ---------------------------------------------------
_HC_EXPORTS = """HCAddCallRoutedHandler HCAddWebSocketRoutedHandler HCCleanup
HCleanupAsync HCGetHttpCallPerformFunction HCGetLibVersion HCGetWebSocketConnectResult
HCGetWebSocketFunctions HCGetWebSocketSendMessageResult HCHttpCallCloseHandle
HCHttpCallCreate HCHttpCallDuplicateHandle HCHttpCallGetContext HCHttpCallGetId
HCHttpCallGetPerformCount HCHttpCallGetRequestUrl HCHttpCallPerformAsync
HCHttpCallRequestAddDynamicBytesWritten HCHttpCallRequestEnableGzipCompression
HCHttpCallRequestGetDynamicBytesWritten HCHttpCallRequestGetHeader
HCHttpCallRequestGetHeaderAtIndex HCHttpCallRequestGetMaxReceiveBufferSize
HCHttpCallRequestGetNumHeaders HCHttpCallRequestGetRequestBodyBytes
HCHttpCallRequestGetRequestBodyReadFunction HCHttpCallRequestGetRequestBodyString
HCHttpCallRequestGetRetryAllowed HCHttpCallRequestGetRetryCacheId
HCHttpCallRequestGetRetryDelay HCHttpCallRequestGetTimeout
HCHttpCallRequestGetTimeoutWindow HCHttpCallRequestGetUrl
HCHttpCallRequestSetDynamicSize HCHttpCallRequestSetHeader
HCHttpCallRequestSetMaxReceiveBufferSize HCHttpCallRequestSetProgressReportFunction
HCHttpCallRequestSetRequestBodyBytes HCHttpCallRequestSetRequestBodyReadFunction
HCHttpCallRequestSetRequestBodyString HCHttpCallRequestSetRetryAllowed
HCHttpCallRequestSetRetryCacheId HCHttpCallRequestSetRetryDelay
HCHttpCallRequestSetSSLValidation HCHttpCallRequestSetTimeout
HCHttpCallRequestSetTimeoutWindow HCHttpCallRequestSetUrl
HCHttpCallResponseAddDynamicBytesWritten HCHttpCallResponseAppendResponseBodyBytes
HCHttpCallResponseGetDynamicBytesWritten HCHttpCallResponseGetHeader
HCHttpCallResponseGetHeaderAtIndex HCHttpCallResponseGetNetworkErrorCode
HCHttpCallResponseGetNumHeaders HCHttpCallResponseGetPlatformNetworkErrorMessage
HCHttpCallResponseGetResponseBodyBytes HCHttpCallResponseGetResponseBodyBytesSize
HCHttpCallResponseGetResponseBodyWriteFunction HCHttpCallResponseGetResponseString
HCHttpCallResponseGetStatusCode HCHttpCallResponseSetDynamicSize
HCHttpCallResponseSetGzipCompressed HCHttpCallResponseSetHeader
HCHttpCallResponseSetHeaderWithLength HCHttpCallResponseSetNetworkErrorCode
HCHttpCallResponseSetPlatformNetworkErrorMessage HCHttpCallResponseSetResponseBodyBytes
HCHttpCallResponseSetResponseBodyWriteFunction HCHttpCallResponseSetStatusCode
HCHttpCallSetContext HCHttpCallSetTracing
HCDisableAssertsForSSLValidationInDevSandboxes HCInitialize HCIsInitialized
HCMemGetFunctions HCMemSetFunctions HCMockAddMock HCMockCallCloseHandle
HCMockCallCreate HCMockCallDuplicateHandle HCMockClearMocks HCMockRemoveMock
HCMockResponseSetHeader HCMockResponseSetNetworkErrorCode
HCMockResponseSetResponseBodyBytes HCMockResponseSetStatusCode
HCMockSetMockMatchedCallback HCRemoveCallRoutedHandler HCRemoveWebSocketRoutedHandler
HCSetGlobalProxy HCSetHttpCallPerformFunction HCSetWebSocketFunctions
HCSettingsGetTraceLevel HCSettingsSetTraceLevel HCTraceCleanup HCTraceImplMessage
HCTraceImplMessage_v HCTraceImplScopeId HCTraceInit HCTraceSetClientCallback
HCTraceSetEtwEnabled HCTraceSetPlatformCallbacks HCTraceSetTraceToDebugger
HCWebSocketCloseHandle HCWebSocketConnectAsync HCWebSocketCreate HCWebSocketDisconnect
HCWebSocketDisconnectWithStatus HCWebSocketDuplicateHandle
HCWebSocketGetBinaryMessageFragmentEventFunction HCWebSocketGetEventFunctions
HCWebSocketGetHeader HCWebSocketGetHeaderAtIndex HCWebSocketGetNumHeaders
HCWebSocketGetNumResponseHeaders HCWebSocketGetPingInterval HCWebSocketGetProxyUri
HCWebSocketGetResponseHeader HCWebSocketGetResponseHeaderAtIndex
HCWebSocketSendBinaryMessageAsync HCWebSocketSendMessageAsync
HCWebSocketSetBinaryMessageFragmentEventFunction HCWebSocketSetHeader
HCWebSocketSetMaxReceiveBufferSize HCWebSocketSetOptions HCWebSocketSetPingInterval
HCWebSocketSetProxyUri HCWinHttpResume HCWinHttpSuspend""".split()

def _hc_category(s):
    if s.startswith("HCTrace") or s == "HCSetGlobalProxy":
        return "noop-ok"          # diagnostics / proxy hint: safe to stub
    if s.startswith("HCMock"):
        return "noop-ok"          # test-only API; absent in retail use
    if s in ("HCInitialize", "HCCleanup", "HCleanupAsync", "HCIsInitialized",
             "HCGetLibVersion", "HCMemGetFunctions", "HCMemSetFunctions",
             "HCSettingsGetTraceLevel", "HCSettingsSetTraceLevel"):
        return "substitute"       # lifecycle lives in upstream libHttpClient
    return "substitute"

_HC_IMPORTANT = {
    "HCInitialize": "Initialise libHttpClient (global init).",
    "HCCleanup": "Global teardown.",
    "HCGetLibVersion": "Return the library version string.",
    "HCHttpCallCreate": "Create an HTTP call handle.",
    "HCHttpCallRequestSetUrl": "Set method + URL for a call.",
    "HCHttpCallRequestSetHeader": "Add a request header.",
    "HCHttpCallPerformAsync": "Start the call asynchronously.",
    "HCHttpCallResponseGetStatusCode": "Read the HTTP status code.",
    "HCHttpCallResponseGetResponseString": "Read the response body as text.",
    "HCWebSocketCreate": "Create a WebSocket handle.",
    "HCWebSocketConnectAsync": "Connect a WebSocket.",
}

for _s in _HC_EXPORTS:
    API.append(A("libHttpClient.GDK.dll", _s, _hc_category(_s),
                 _HC_IMPORTANT.get(_s, "libHttpClient public API."),
                 "declared by upstream microsoft/libHttpClient (MIT) headers; do not "
                 "hand-declare",
                 "observed export" if _s not in _HC_IMPORTANT else "observed export + opensource",
                 "high",
                 "Upstream libHttpClient source built for the target, or GDK PC "
                 "libHttpClient.GDK.dll.",
                 "Use upstream source/headers. Stubbing HCTrace*/HCMock* is safe; stubbing "
                 "the HTTP path is not (it changes network behaviour).",
                 "Trace/mock stubs: no diagnostics and no test doubles. HTTP stubs: broken "
                 "networking, do not do it.",
                 stub=""))

# ---- AMD FidelityFX ------------------------------------------------------
API += [
    A("amd_fidelityfx_upscaler_xbox.dll", "ffxCreateContext", "substitute",
      "Create an FSR/FrameGen effect context on a backend interface.",
      "FfxErrorCode ffxCreateContext(void* backendInterface, const void* desc, "
      "void* outContextId)",
      "observed export (both loader and upscaler)", "medium",
      "AMD FidelityFX SDK PC build (public source).",
      "Replace module + shaders with the PC SDK; keep the call sites behind the port's "
      "upscaler abstraction. Do not declare SDK structs by hand.",
      "Upscaling unavailable → render at native resolution or use another upscaler.",
      stub=""),
    A("amd_fidelityfx_upscaler_xbox.dll", "ffxDestroyContext", "substitute",
      "Destroy an effect context.",
      "FfxErrorCode ffxDestroyContext(void* contextId)", "observed export", "medium",
      "FidelityFX SDK PC.", "As above.", "Leak on shutdown.", stub=""),
    A("amd_fidelityfx_upscaler_xbox.dll", "ffxConfigure", "substitute",
      "Apply runtime configuration (quality mode, sharpness).",
      "FfxErrorCode ffxConfigure(void* contextId, const void* desc)", "observed export",
      "medium", "FidelityFX SDK PC.", "As above.", "Settings ignored.", stub=""),
    A("amd_fidelityfx_upscaler_xbox.dll", "ffxQuery", "substitute",
      "Query effect capabilities / required resources.",
      "FfxErrorCode ffxQuery(void* contextId, void* desc)", "observed export", "medium",
      "FidelityFX SDK PC.", "As above.", "Capability probing fails → feature disabled.",
      stub=""),
    A("amd_fidelityfx_upscaler_xbox.dll", "ffxDispatch", "substitute",
      "Record the upscale/frame-generation GPU work.",
      "FfxErrorCode ffxDispatch(void* contextId, const void* desc)", "observed export",
      "medium", "FidelityFX SDK PC.", "As above.", "No upscaling.", stub=""),
]

# ---- XboxBvhBuilder ------------------------------------------------------
BVH_PREFIX = ("Microsoft GDK XboxBvhBuilder code compiled into the RAGE tree; "
              "C++ mangled member function.")
API += [
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::XboxBvhBuilder(ID3D12Device11*, bool)",
      "reimplement", "Construct the BVH builder over a D3D12 device.",
      "??0XboxBvhBuilder@@QEAA@PEAUID3D12Device11@@_N@Z", "observed export", "high",
      "Port-owned BVH builder over ID3D12Device (DXR).",
      "Replace with your own builder; do not try to instantiate this class.",
      "No BVH4 building.", stub=""),
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::~XboxBvhBuilder()", "reimplement",
      "Destructor.", "??1XboxBvhBuilder@@QEAA@XZ", "observed export", "high",
      "Port-owned.", "n/a.", "n/a.", stub=""),
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::BuildRaytracingAccelerationStructure",
      "reimplement", "Build a BVH over a D3D12 build desc and post-build info.",
      "?BuildRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@"
      "PEBUD3D12_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_DESC@@IPEBU"
      "D3D12_RAYTRACING_ACCELERATION_STRUCTURE_POSTBUILD_INFO_DESC@@@Z",
      "observed export", "high",
      "ID3D12GraphicsCommandList4::BuildRaytracingAccelerationStructure (PC DXR).",
      "Call the PC DXR API directly; drop the BVH4 compression path.",
      "Larger BVH memory footprint; no Xbox BVH4 compression.", stub=""),
    A("XboxBvhBuilder.dll",
      "XboxBvhBuilder::BuildRaytracingAccelerationStructureBatched2X", "reimplement",
      "Batched (2x) BVH build using D3D12XBOX_BUILD_RAYTRACING_ACCELERATION_STRUCTURE_"
      "BATCHED_DESC2.",
      "mangled (see exports table)", "observed export", "high",
      "Loop over the batch and call the PC DXR build N times.",
      "Emulate the batching at the call site; the Xbox batched desc has no PC equivalent.",
      "More CPU overhead per frame.", stub=""),
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::CopyRaytracingAccelerationStructure",
      "reimplement", "Copy/compact a BVH.",
      "?CopyRaytracingAccelerationStructure@XboxBvhBuilder@@QEAAXPEAUID3D12GraphicsCommandList4@@"
      "_K1W4D3D12_RAYTRACING_ACCELERATION_STRUCTURE_COPY_MODE@@@Z",
      "observed export", "high",
      "ID3D12GraphicsCommandList4::CopyRaytracingAccelerationStructure.",
      "Map to the PC copy modes (clone/compact/serialize/deserialize).",
      "No BVH4-specific modes.", stub=""),
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::CpuValidateResultX", "noop-ok",
      "CPU-side validation of a built BVH (debug path).",
      "mangled", "observed export", "high", "Port's own validation or nothing.",
      "Compile out in release; no-op is acceptable.", "Validation skipped.",
      stub=""),
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::GetRaytracingAccelerationStructurePrebuildInfo",
      "reimplement", "Query prebuild sizes for a build desc + XDXR stream desc.",
      "mangled", "observed export", "high",
      "ID3D12GraphicsCommandList4::GetRaytracingAccelerationStructurePrebuildInfo.",
      "Use the PC API; ignore the Xbox stream descriptor.",
      "Sizes differ from console; allocator must adapt.", stub=""),
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::RehydrateRaytracingAccelerationStructure*",
      "unrecovered", "Restore a prebuilt (on-disk BVH4) acceleration structure.",
      "3 mangled overloads (BatchedX, Batched2X, X)", "observed export", "medium",
      "None. The BVH4 blob format is Xbox-specific and undocumented.",
      "REFUSE to parse the retail BVH4 data. Rebuild BVH from geometry on PC, or obtain a "
      "documented conversion path from the rights holder.",
      "Prebuilt 8.3 GB core_bvh4 data unusable → longer load/build time.",
      stub=""),
    A("XboxBvhBuilder.dll", "XboxBvhBuilder::Set64BitMortonCodes", "reimplement",
      "Select 64-bit Morton codes for BVH4 build.",
      "?Set64BitMortonCodes@XboxBvhBuilder@@QEAAX_N@Z", "observed export", "high",
      "Port builder option.", "n/a.", "n/a.", stub=""),
]

# ---- Bink2 ---------------------------------------------------------------
_BINK_OVERRIDES = {
    "BinkOpen": "Open a .bik2 file.",
    "BinkOpenWithOptions": "Open with explicit options.",
    "BinkOpenXAudio2": "Open and bind XAudio2 for audio tracks.",
    "BinkDoFrame": "Decode the next frame synchronously.",
    "BinkDoFrameAsync": "Decode the next frame asynchronously.",
    "BinkDoFrameAsyncMulti": "Decode multiple frames asynchronously.",
    "BinkDoFrameAsyncWait": "Wait for async decode.",
    "BinkWait": "Query whether decode is still in flight.",
    "BinkCopyToBuffer": "Copy the decoded frame to a CPU buffer.",
    "BinkCopyToBufferRect": "Copy a rectangle of the decoded frame.",
    "BinkRegisterGPUDataBuffers": "Register GPU buffers for direct decode.",
    "BinkGetGPUDataBuffersInfo": "Query GPU buffer requirements.",
    "BinkSetSoundSystem": "Select the audio backend.",
    "BinkSetSoundSystem2": "Select the audio backend (v2).",
    "BinkSetMemory": "Install allocator callbacks.",
    "BinkSetIO": "Install I/O callbacks.",
    "BinkSetOSFileCallbacks": "Install OS file callbacks.",
    "BinkUtilMalloc": "Utility allocation.",
    "BinkUtilFree": "Utility free.",
    "BinkGetError": "Return the last error string.",
    "BinkSetError": "Set the error string.",
}

_BINK_EXPORTS = """BinkAllocateFrameBuffers BinkClose BinkCloseTrack BinkControlBackgroundIO
BinkCopyToBuffer BinkCopyToBufferRect BinkCurrentSubtitle BinkDoFrame BinkDoFrameAsync
BinkDoFrameAsyncMulti BinkDoFrameAsyncWait BinkDoFramePlane BinkFindXAudio2WinDevice
BinkFreeGlobals BinkGetError BinkGetFrameBuffersInfo BinkGetGPUDataBuffersInfo
BinkGetKeyFrame BinkGetPlatformInfo BinkGetRealtime BinkGetRects BinkGetSubtitleByIndex
BinkGetSummary BinkGetTrackData BinkGetTrackID BinkGetTrackMaxSize BinkGetTrackType
BinkGoto BinkLoadSubtitles BinkLogoAddress BinkNextFrame BinkOpen BinkOpenTrack
BinkOpenWithOptions BinkOpenXAudio2 BinkPause BinkRegisterFrameBuffers
BinkRegisterGPUDataBuffers BinkRequestStopAsyncThread BinkRequestStopAsyncThreadsMulti
BinkService BinkSetError BinkSetFileOffset BinkSetFrameRate BinkSetIO BinkSetIOSize
BinkSetMemory BinkSetOSFileCallbacks BinkSetPan BinkSetSimulate BinkSetSoundOnOff
BinkSetSoundSystem BinkSetSoundSystem2 BinkSetSoundTrack BinkSetSpeakerVolumes
BinkSetVideoOnOff BinkSetVolume BinkSetWillLoop BinkShouldSkip BinkStartAsyncThread
BinkUtilCPUs BinkUtilFree BinkUtilMalloc BinkUtilMutexCreate BinkUtilMutexDestroy
BinkUtilMutexLock BinkUtilMutexLockTimeOut BinkUtilMutexUnlock BinkUtilSoundGlobalLock
BinkUtilSoundGlobalUnlock BinkWait BinkWaitStopAsyncThread
BinkWaitStopAsyncThreadsMulti RADTimerRead""".split()

for _s in _BINK_EXPORTS:
    API.append(A("Bink2Scarlett.dll", _s, "licensed",
                 _BINK_OVERRIDES.get(_s, "Bink2 video/audio API."),
                 "declared in RAD's (licensed) bink.h; not reproduced here",
                 "observed export", "high",
                 "RAD Game Tools Bink2 PC SDK (commercial licence).",
                 "License Bink2 for PC and use the vendor header/lib, OR replace video "
                 "playback in the port (e.g. pre-transcoded movie files). Never "
                 "reverse-engineer the codec.",
                 "Without a licence: no Bink video. Ships as a documented feature loss.",
                 stub=""))

# ---------------------------------------------------------------------------
# Expected-but-unobserved title EXE imports
# ---------------------------------------------------------------------------
# The EXE is absent from the snapshot, so these are INFERRED from the package
# composition (chunk 1002) and the GDK programming model.  They are listed so
# the map is actionable, and they are labelled `inferred` everywhere.
EXPECTED_TITLE_IMPORTS = [
    dict(module="d3d12_xs.dll", symbol="D3D12CreateDevice", why="graphics device"),
    dict(module="d3d12_xs.dll", symbol="D3D12GetDebugInterface", why="debug layer"),
    dict(module="d3d12_xs.dll", symbol="D3D12SerializeVersionedRootSignature",
         why="root signatures"),
    dict(module="d3d12_xs.dll", symbol="D3D12CreateRootSignatureDeserializer",
         why="root signatures"),
    dict(module="d3d12_xs.dll", symbol="D3D12GetInterface", why="SDK interfaces"),
    dict(module="xmem.dll", symbol="XMemAlloc", why="title memory"),
    dict(module="xmem.dll", symbol="XMemFree", why="title memory"),
    dict(module="xmem.dll", symbol="XMemVirtualQuery", why="residency queries"),
    dict(module="xmem.dll", symbol="XMemGetWorkingSetStatistics", why="memory budget"),
    dict(module="XAudio2_9.dll", symbol="#1", why="XAudio2Create"),
    dict(module="XGameRuntime.dll", symbol="XGameRuntimeInitialize", why="GDK lifetime"),
    dict(module="XGameRuntime.dll", symbol="XGameRuntimeUninitialize", why="GDK lifetime"),
    dict(module="XGameRuntime.dll", symbol="XGameGetXboxTitleId", why="title identity"),
    dict(module="XGameRuntime.dll", symbol="XUserAddAsync", why="user sign-in"),
    dict(module="XGameRuntime.dll", symbol="XPackageMount", why="content mount"),
    dict(module="XCurl.dll", symbol="curl_easy_init", why="HTTP via XCurl"),
    dict(module="libHttpClient.GDK.dll", symbol="HCInitialize", why="HTTP/WebSocket"),
    dict(module="Bink2Scarlett.dll", symbol="BinkOpen", why="video"),
    dict(module="Bink2Scarlett.dll", symbol="BinkDoFrameAsyncMulti", why="video"),
    dict(module="amd_fidelityfx_loader_xbox.dll", symbol="ffxCreateContext",
         why="upscaling"),
    dict(module="XboxBvhBuilder.dll", symbol="XboxBvhBuilder::BuildRaytracingAccelerationStructure",
         why="ray tracing"),
    dict(module="d3d12.dll", symbol="D3D12CreateDevice", why="unlikely on console; listed "
         "to show the PC counterpart"),
]
