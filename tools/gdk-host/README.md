# gdk-host

Source-level host layer for the Xbox system modules that Windows does not
provide, the XAudio2 ordinal gap, and the non-boundary `XGameRuntime` /
package-mount plumbing:

| Missing import | gdk-host implementation |
|---|---|
| `xmem.dll!XMemAlloc` / `XMemFree` | VirtualAlloc/VirtualFree arena for CPU words; D3D12-backed registry for console `GRAPHICS_*` words, with alignment, attribute decoding and failure reporting |
| `xmem.dll!XMemVirtualQuery` | `VirtualQuery` plus arena ownership/attribute/GPU-visibility lookup; writes a strict 0x40-byte console prefix (`_ex` for the host extension) |
| `xmem.dll!XMemGetWorkingSetStatistics` | `GetProcessMemoryInfo` / `GetPerformanceInfo` plus arena and GPU counters; the console ABI writes a strict 0x80 bytes (`_ex` for the v2 extension) |
| `d3d12_xs.dll!D3D12SerializeVersionedRootSignature` | lazy forward to System32 `d3d12.dll` |
| `d3d12_xs.dll!D3D12CreateRootSignatureDeserializer` | lazy forward to System32 `d3d12.dll` |
| `XAudio2_9.dll!#1` | resolve ordinal 1, verify it is `XAudio2Create`, forward |
| `XAudio2_9.dll!#2` / `#4` / `#5` / `#6` | resolve the named export from the host `XAudio2_9.dll`; `E_NOTIMPL` when the module is absent |
| `XAudio2_9.dll` `CreateSourceVoice` + XMA2/ADPCM | a registered console decoder (the `tools/audio-voice` seam) is asked for the PCM format; a real PCM source voice is created, so a console format never reaches the PC engine |
| `XCRDAPI.dll!DStorageGetFactory` | a real, never-NULL `IDStorageFactoryX` over Win32 overlapped file IO, with `IDStorageQueueX`/`IDStorageFileX`/status arrays and clean-room zlib + BCPK decode |
| `XInput1_4.dll!XInputGetState` / `SetState` | System32 forwarder; unavailable module is `ERROR_DEVICE_NOT_CONNECTED`, never a fabricated controller |
| `GameInput.dll!GameInputCreate` | returns a host `IGameInput` whose public-GameInput.h `GetCurrentReading` carries live XInput or the keyboard fallback and whose `IGameInputReading::GetGamepadState` maps it to `GameInputGamepadState`; other methods fail closed. Raw System32 forwarding remains `gdkhost_gameinput_create_system` |
| `GameInput.dll!#1` | the same host `IGameInput` factory, after verifying that System32 `GameInput.dll` ordinal 1 is the named `GameInputCreate` export |
| `xapu.dll!XApuConnect` / `Disconnect` / `EnqueueCommand` / `DequeueResult` / `GetResultCount` / `GetUtilization` | a host decoder command queue with the observed packed blocks (0x18/0x1C/0x40/0x50); every command is answered at once, a Process command yields silence, and no pointer is dereferenced without `VirtualQuery` validation |
| `MFPlat.DLL!MF*` (11), `MFReadWrite.dll!MFCreateSourceReader*` (2), `Windows.Media.MediaControl.DLL!CreateRenderAudioStateMonitorForCategoryAndDeviceRole` | standard Windows modules: the guest-loader classifies them `host_native` and forwards every export to System32. Console-only Media Foundation X variants remain a named trap |
| `XNetworkingGetConnectivityHint` / `RegisterConnectivityHintChanged` / `UnregisterConnectivityHintChanged` | instant local offline answer: level None, cost Unrestricted, `networkInitialized = true`, one initial callback and no second one; no socket or service is touched |
| `GameChat2.dll!GameChatFailFastWithInform` | a policy boundary (chat is not hosted). The function is noreturn (observed call sites end in `int3`), so the loader records a named boundary stop instead of pretending to return |
| `XPackageGetMountPathSize` / `XPackageCloseMountHandle` / `XPackageGetUserLocale` / `XPackageEnumerateFeatures` / `XPackageFindChunkAvailability` | exact public ABIs over the local-directory mount |
| `XSystemGetDeviceType` | exact public enum return; host reports `Pc` (1), never a Scarlett value |
| `XUserAddAsync` / `XGameSaveInitializeProviderAsync` / `XStoreCreateContext` | not hosted as imports; an explicit, CLI-gated offline policy returns a synthetic local profile/local save root or a clean offline HRESULT |
| `d3d12_xs.dll!D3D12XboxCreateDevice` / `D3D12XboxSetProcessDebugFlags` | a real PC `ID3D12Device` wrapped in strict Xbox-ABI mode by `tools/devicex-proxy` (compiled unmodified through `src/devicex_bridge.c`); the proxy owns every slot translation and refusal |
| `d3d12_xs.dll!D3D12SerializeRootSignature` / `D3D12SerializeVersionedRootSignature` console-only flag bits | refused in strict mode; `GDKHOST_D3D12_PROBE=1` masks them on a private copy and logs it (probe mode, not a fidelity claim) |
| `xmem.dll!XMemVirtualAlloc` / `XMemAllocatePhysicalPages` / `XMemFreePhysicalPages` / `XMemMapPhysicalPages` / `XMemMapPhysicalPagesScatter` / `XMemQuery` | 64 KiB pagefile-backed physical frames, `VirtualAlloc2` placeholder reservations and `MapViewOfFile3` aliasing, so two mappings of one frame share RAM; the Scatter form maps an array of non-contiguous addresses (two reservations, one call) and a NULL array or zero entry unmaps. `XMemTransferMemory` has no public signature: its import binding is REFUSED (`E_NOTIMPL`), while `gdkhost_xmem_transfer_memory` remains a diagnostic `(kind, bytes)` recorder |
| `AcpHal.dll!ApuCreateHeap` / `ApuAlloc` / `ApuFree` / `ApuMapApuAddress` / `ApuMapVirtualAddress` | a plain committed CPU heap with a biased synthetic "APU address" |
| `AcpHal.dll!AcpHalCreate` / `AcpHalAllocateShapeContexts` / `AcpHalReleaseShapeContexts` | a 0x48-byte host `IAcpHal` client (non-IUnknown vtable: Connect, Disconnect, SubmitCommand, PopMessage, GetNumMessages, release) that acknowledges commands and ticks 2.67 ms audio frames, plus zeroed SHAPE context arrays from the APU heap; no ACP/SHAPE/XMA hardware exists, so nothing is decoded |
| `dxcompiler_xs.dll!DxcCreateInstance` | forwards to a real Windows `dxcompiler.dll` (System32, `%GDKHOST_DXC_PATH%`, or the Windows Kits 10 SDK) and returns DXC's own object unwrapped, so `Release()` runs in DXC's module and allocator (the 0xC0000374 heap-corruption fix); a missing module is `E_HOST_MISSING`, never `E_NOTIMPL` |
| `XTaskQueue*` / `XAsync*` / `XThread*` | clean-room implementation of the public GDK async model plus the recovered runtime-provider protocol (`QueryApiImpl`, slots 3..30) |
| `XGameRuntime.dll!XGameRuntimeInitialize` / `Uninitialize` / `IsInitialized` | ref-counted, thread-safe lifetime; the last reference releases mounts, content root and title id |
| `XGameRuntime.dll!XGameGetXboxTitleId` | port-owned synthetic `0x47443631`; never the retail `0x7952987A` |
| `XGameRuntime.dll!XSystemGetAnalyticsInfo` | host-defined analytics struct: PC, host OS/architecture, `is_scarlett = 0` |
| `XGameRuntime.dll!XErrorReport` | the import binding is REFUSED (`E_NOTIMPL`, no public signature). The diagnostic `gdkhost_xerror_report` still keeps a local 64-entry ring buffer and counters; never uploaded. Its unrecovered context argument is read through a page-walked bounded reader, so a non-string argument is logged as `<unreadable>` instead of faulting |
| `XGameRuntime.dll!XGameEvent*` / `XGameTelemetry*` | **refused**, not guessed: a no-argument stub returns `E_NOTIMPL` (the old wildcard binding dereferenced argument registers as `(const char*, const char*)`). Only `XGameEventWrite` has a public signature and is exact |
| `XGameRuntime.dll!XPersistentLocalStorageGetPathSize` / `GetPath` / `GetSpaceInfo` / `MountForPackage` / `PromptUserForSpaceAsync` / `PromptUserForSpaceResult` | the six exact public PLS calls over a writable local directory that must prove writability and report >= 2 GiB free; a foreign package gets `FILE_NOT_FOUND`, the space prompt completes with `E_ABORT` (PLS is not implemented on PC) |
| `combase.dll!RoGetActivationFactory` / `RoActivateInstance` (C++/CX) | optional all-or-nothing detour: a `vccorlib` / `Microsoft.VCLibs` class resolves through the title's already-loaded `vccorlib140.dll!DllGetActivationFactory`, or fails closed with `CLASS_E_CLASSNOTAVAILABLE`; every other class name is forwarded through a trampoline |
| console title model | `gdkhost_title_profile_*`: Anaconda Advanced, 13.5 GiB title memory, 7 cores / 14 threads, `en-US`, launch chunks 1000..1014 and 3000..3009 (marker 3009) |
| live input | `gdkhost_input_poll`: XInput slots 0..3 first, then a keyboard-to-gamepad fallback (WASD/arrows → D-pad + left stick, Enter → A, Esc → B, Space → X). The host `IGameInput::GetCurrentReading` / `IGameInputReading::GetGamepadState` carry the same state |
| `XGameRuntime.dll!XPackageMount` / `GetMountPath` / `Unmount` | map a validated local directory; no encrypted package, XVC, catalog or entitlement path. `XPackageUnmount` has no public ABI, so its import binding is REFUSED |

It is **not** a binary shim. It does not build `xmem.dll`, `d3d12_xs.dll` or
`XGameRuntime.dll`, does not patch imports, and cannot make a prebuilt retail
PE start. It is for relinking clean-room reimplemented code. No ERA, licence, entitlement, Store,
Live or EraOS control is implemented; those remain refused by
`tools/gdk-abi`.

### ABI status (guest-loader ABI gate)

`tools/gdk-host/maps/hosted.json` marks each hosted entry `abi: "exact"` only
when its calling convention and any struct layout match the public GDK header
or document. The guest-loader refuses to bind an `abi: "source"` entry into a
retail PE's IAT. The proven-exact surface is **69 of 90** symbols, including
the core boot chain (`XMemAlloc`, `XMemFree`, `XMemAllocDefault`,
`XMemFreeDefault`, `XMemVirtualAlloc`, `XMemAllocatePhysicalPages`,
`XMemFreePhysicalPages`, `XMemMapPhysicalPages`,
`XMemMapPhysicalPagesScatter`, `XGameRuntimeInitialize`,
`XGameRuntimeUninitialize`, `XGameRuntimeIsInitialized`, `XGameGetXboxTitleId`,
`XPackageMount`, `DStorageGetFactory`, `AcpHalCreate`,
`AcpHalAllocateShapeContexts`, `AcpHalReleaseShapeContexts`,
`DxcCreateInstance`, `D3D12GetDebugInterface`) and the first-call console
surfaces `D3D12XboxCreateDevice`, `D3D12XboxSetProcessDebugFlags`,
`XSystemGetAnalyticsInfo` (by-value/hidden-pointer), `XGameEventWrite`, and all
six `AcpHal` `Apu*` heap calls (`ApuHeapGetState` is `HRESULT(ApuHeapState*,
UINT32 flags)` over a caller-owned 0x14-byte buffer).

Twenty-two entries stay `abi: "source"`: **21 are REFUSED-safe** (the loader
binds a documented-HRESULT stub, so none is a HOSTED gate-blocked call that
stops boot) and the 22nd is the synthetic ABI-gate control
(`gdk-selftest.dll!AbiGateProbe`), which no observed PE imports and which
exists only so the gate keeps a negative control. The last three that used to be HOSTED are
`XMemTransferMemory` (no public signature), `XErrorReport` (no public
signature) and `XPackageUnmount` (not a public GDK name). Each now binds a
no-argument `E_NOTIMPL` refusal that touches no argument register, so any
arity is safe; their host diagnostic forms remain exported but are not the
import binding. `XMemVirtualQuery` and `XMemGetWorkingSetStatistics` were
promoted once their writes were bounded to the console buffer (0x40 and 0x80
bytes) — the working-set call used to `memset` 0xC0 bytes into a 0x80-byte
guest buffer. `XGameEvent*` / `XGameTelemetry*` moved from `HOSTED` to
`REFUSED`. Pass 6 hosts the `xapu.dll` decoder family, the verified
`GameInput.dll!#1` ordinal, the three `XNetworking*ConnectivityHint*` calls
and forwards the Media Foundation / audio-state-monitor modules as
`host_native`; `GameChatFailFastWithInform` becomes an explicit policy
boundary. See [`docs/abi-promotion.md`](docs/abi-promotion.md),
[`docs/premenu-imports.md`](docs/premenu-imports.md) and
[`docs/second-wave-surfaces.md`](docs/second-wave-surfaces.md) for the audits
and per-symbol evidence. `python tools/guest-loader/tools/gen_tables.py
--report` reports the same split, and the guest-loader's `tests/abi_audit.py`
asserts it.


## What "GPU-readable" means on the host

A console XALLOC word with a `GRAPHICS_*` memory type is backed by a D3D12
buffer. `XMemAlloc` returns a CPU pointer to that buffer (a CPU-visible custom
heap where ReBAR/UMA permits, otherwise a CPU-mapped upload mirror). A
registry maps the CPU range to the `ID3D12Resource` and its GPU VA, so:

* `XMemVirtualQuery` reports `gpu_access = read|write` only when the block
  really has a GPU resource;
* `gdkhost_xmem_gpu_resolve(ptr, &resource, &gpu_va, &offset)` is the D3D-layer
  translation;
* `gdkhost_xmem_gpu_flush()` / `refresh()` copy between the CPU mirror and the
  GPU resource for the staging backend.

```c
/* A D3D layer receiving an XMem pointer: */
void*    resource = NULL;
uint64_t gpu_va = 0, offset = 0;
if (gdkhost_xmem_gpu_resolve(ptr, &resource, &gpu_va, &offset) == GDKHOST_S_OK) {
    /* bind gpu_va as a root UAV/SRV/root constant, or use
       ((ID3D12Resource*)resource) plus offset for placed/copy work */
}
```

Windows assigns GPU virtual addresses. There is no API to request a range
below 4 GiB. `GDKHOST_XMEM_ALLOC_LOW4G` therefore *verifies* the driver's
choice after creation and returns `GDKHOST_XMEM_ERR_NO_LOW4G` if it is not
below 4 GiB; it cannot guarantee one. The observed RTX 3060 result is a low VA
(`0x08250000`), while WARP's VA was exactly `0x100000000`. See
`extract/xmem-2026-11-21/REPORT.md`.

## XGameRuntime and package mounts

`gdkhost/xgameruntime.h` is the non-boundary half of `XGameRuntime.dll`:
lifetime, title identity, host analytics, a local error/event log and
local-directory mounts. It is source-level, not binary-compatible, and it
does not make an import of `XGameRuntime.dll` resolve in a prebuilt PE.

```c
gdkhost_xgame_runtime_initialize();
uint32_t title = 0;
gdkhost_xgame_get_xbox_title_id(&title);          /* 0x47443631, not retail */
gdkhost_xgame_set_content_root("D:\\port-content");
gdkhost_xpackage_mount_handle* mount = NULL;
gdkhost_xpackage_mount("port-content", &mount);
char path[512];
size_t used = 0;
gdkhost_xpackage_get_mount_path(mount, sizeof path, path, &used);
gdkhost_xpackage_unmount(mount);
gdkhost_xgame_runtime_uninitialize();
```

Properties that are tested:

* init is ref-counted; double init, double uninit and init-after-uninit are
  defined; the last uninit unmounts everything and restores the synthetic id;
* an options struct is host-defined (`gdkhost_xgame_runtime_options`), has no
  recovered GDK layout, preserves unknown flags/reserved words and never
  guesses their meaning; a short struct or unknown version is `E_INVALIDARG`;
* title id is never `0`, never `0x7952987A`, and is reset on the last uninit;
* analytics reports a PC with `is_console = 0` and `is_scarlett = 0`, and a
  host-defined struct whose tail is not written;
* errors and events only enter a bounded local ring buffer; counters are
  queryable and there is no upload path;
* a mount is a validated, normalised absolute local directory. Traversal,
  relative/UNC/device roots, remote drives, a final-component reparse point,
  missing roots, absolute/traversal package identifiers and table exhaustion
  fail with stable codes. Double unmount and stale handles are safe;
* every function handles `NULL` without crashing.

### Package ABI audit

The public GDK headers were re-checked against the exported surface.  Two
things changed:

* `XPackageGetMountPath` is **three** arguments
  (`mount, size_t pathSize, char* path`), not four.  The host now provides the
  exact three-argument function plus `XPackageGetMountPathSize`.  The old
  four-argument helper remains as `gdkhost_xpackage_get_mount_path_ex`, a host
  extension that is not emitted as the GDK name.
* `XPackageUnmount` is not a public GDK name.  The exact name is
  `XPackageCloseMountHandle`; `gdkhost_xpackage_unmount` is kept as a host
  diagnostic extension.  The import binding is a no-argument `E_NOTIMPL`
  refusal (`gdkhost_refuse_xpackage_unmount`), because the name has no exact
  public ABI to prove.

`XPackageGetUserLocale(size_t, char*)`, `XPackageEnumerateFeatures(const char*,
void*, callback*)` and `XPackageFindChunkAvailability(const char*, uint32_t,
selector*, availability*)` are implemented with the public layouts of
`XPackageFeature`, `XPackageChunkSelector` and `XPackageChunkAvailability`.  A
local-directory mount has no `layout.xml`, so it enumerates zero features; it
is a complete local directory, so every valid chunk selector is `Ready`.  An
unknown selector type or a NULL selector value is `E_INVALIDARG` and writes
nothing.  No layout, chunk map or locale is guessed.

## DStorage factory (XCRDAPI.dll!DStorageGetFactory)

The observed call sites do not test the `DStorageGetFactory` HRESULT and then
dereference the factory, so the old `E_NOINTERFACE` refusal was a crash.
`gdkhost_dstorage_get_factory` returns a live singleton for a writable out
pointer.  An unknown IID is logged and still returns the host factory, never
NULL.

`gdkhost/xcrdapi.h` uses the public `dstorage.h` method order and IIDs for
`IDStorageFactory`, `IDStorageQueue`, `IDStorageFile` and
`IDStorageStatusArray` (the `*X` names are source-level aliases).  The request
structures are the memory/file subset the host can service:

* `IDStorageQueueX` executes file or memory sources into
  `DSTORAGE_REQUEST_DESTINATION_MEMORY` on a worker thread using
  `FILE_FLAG_OVERLAPPED` + `ReadFile`/`GetOverlappedResult`.
* Status arrays, `EnqueueSetEvent`, `Submit`, `Close`, `Query`,
  `RetrieveErrorRecord` and `CancelRequestsWithTag` are implemented.
* GPU destinations (`BUFFER`, `TEXTURE_REGION`, multiple subresources) are
  served into a *registered CPU-visible host resource* (a staging upload plus
  `CopyBufferRegion`/`CopyTextureRegion`) because the host has no
  `ID3D12Device`; an unregistered resource pointer and `TILES` are refused
  `E_NOTIMPL`.  A tiled destination needs a registered detile service and is
  never written as if it were linear.  `EnqueueSignal(ID3D12Fence*)` stays
  refused `E_NOTIMPL`; no fence is dereferenced.  See
  [`docs/dstorage-gpu-destinations.md`](docs/dstorage-gpu-destinations.md).
* Decompression: a clean-room RFC 1950/1951 zlib decoder, a small `BCPK` host
  container, and the BCPack layers `tools/bcpack` proves (48-byte main header,
  main states, lane-1 constant rANS state for `S = min(N, 65536)`, lookahead,
  the four `0x9a` index records).  A real BCPack chunk is verified layer by
  layer and then refused `E_NOTIMPL` with a named reason because the successor
  symbol model is not recovered; GDeflate/custom codecs are `E_NOTIMPL`.  See
  [`docs/bcpack-dstorage.md`](docs/bcpack-dstorage.md).

## Console audio source formats

`gdkhost_xaudio2_create_source_voice` forwards PCM/float/extensible formats to
the real engine (rebuilding a real `WAVEFORMATEX` + extension bytes).  XMA2
and ADPCM are treated as console formats: with no decoder registered they
return `GDKHOST_E_CONSOLE_FORMAT` (`ERROR_NOT_SUPPORTED`) and never call the
engine.  `gdkhost_xaudio2_create_console_voice` asks a registered
`gdkhost_console_decoder` for the PCM output format, creates a real PCM source
voice, and exposes `gdkhost_xaudio2_console_voice_decode` returning s16 PCM for
the port to submit normally.  The decoder contract is the same s16 output that
`tools/audio-voice`'s `av_decode_stream` produces; `audio_voice_test.exe` uses
a synthetic decoder and proves the XMA2 path becomes a PCM voice.

## Input, topology and timing

* `gdkhost_xinput_get_state` / `set_state` forward to System32
  `xinput1_4.dll` (fallback `xinput1_3.dll`).  Index >= 4 or a NULL state is
  `ERROR_BAD_ARGUMENTS`; an absent module or disconnected pad is
  `ERROR_DEVICE_NOT_CONNECTED`.
* `gdkhost_gameinput_create` returns a host `IGameInput` object whose vtable
  order and IIDs are the public `GameInput.h` ones.  `GetCurrentReading`
  polls XInput slots 0..3 first, then the keyboard fallback, and returns an
  `IGameInputReading`; `IGameInputReading::GetGamepadState` maps that state
  to `GameInputGamepadState` (XInput bits to `GameInputGamepadButtons`,
  triggers to 0..1, sticks to -1..1).  With no controller and no held key the
  reading reports kind 0 and `GetGamepadState` returns false.  Every other
  GameInput method fails closed with `E_NOTIMPL`/false/0 and writes nothing
  through a caller pointer.  The raw System32 forwarder remains
  `gdkhost_gameinput_create_system`.
* `gdkhost_get_xbox_topology` reports the host truth and the clamped Xbox
  Series view: at most 7 cores and 14 logical processors.
  `gdkhost_apply_xbox_affinity` applies a mask inside that view on processor
  group 0.
* `gdkhost_timing_query` audits QPC (wall clock) and RDTSC.  RDTSC is only
  reported usable when CPUID says the TSC exists and is invariant; otherwise
  `gdkhost_rdtsc_ticks()` returns 0 instead of a fabricated time.

## Offline-only startup policy

`gdkhost/xoffline.h` gates the four startup probes from the runtime review.
The policy is **off by default** and enabled only by `--offline`,
`--offline=1` or `GDKHOST_OFFLINE=1`; every gated call is logged.

| Probe | Policy off | Policy on |
|---|---|---|
| `XUserAddAsync` default user | `E_ACCESSDENIED` | synthetic local profile (never an Xbox identity) |
| `XSystemGetDeviceType` | `Pc` (1) | `Pc` (1) |
| `XGameSaveInitializeProviderAsync` | `E_ACCESSDENIED` | local save root provider; no cloud sync |
| `XStoreCreateContext` | `E_ACCESSDENIED` | `E_OFFLINE` (`ERROR_NOT_SUPPORTED`) |
| `XNetworkingGetConnectivityHint` | offline hint (always) | offline hint (always) |
| `XNetworkingRegisterConnectivityHintChanged` | one initial offline callback | one initial offline callback |

`XNetworkingGetConnectivityHint` is deliberately not gated by the offline
flag: it is a local status query, and it always reports
`networkInitialized = true` with `connectivityLevel = None`. The documented
wait pattern blocks `INFINITE` while `networkInitialized` is false, so
reporting false would hang a title before the menu; `true` sends it straight
to its offline path. Registration delivers the documented initial
notification and never a second one, so nothing waits for a change. The
host-side tests assert the call returns in under 100 ms and that no socket,
WinHTTP or service is touched.

`XStoreCreateContext` never returns a Store context in either mode.  No
licence, entitlement, token, Live identity, DRM or XVC path exists here.

`GDKHOST_HAS_XTASKQUEUE` is `1`. `gdkhost/xtaskqueue.h` implements the public
`XTaskQueue`/`XAsync`/`XThread` model (manual, thread-pool, serialized and
immediate dispatch) from the Microsoft Learn reference pages; layouts are
checked by `tests/xtaskqueue_layout_check.cpp` and behaviour is compared
against a libHttpClient black-box oracle by `tests/xtaskqueue_diff.py` (nothing
from libHttpClient is compiled in). `gdkhost/xgameruntime_provider.h` serves
the recovered `QueryApiImpl` interface `{073B7DCB-1FCF-4030-94BE-E3C9EB623428}`,
slots 3..30, which is how `libHttpClient.GDK.dll` and `XCurl.dll` reach
`XAsync`/`XTaskQueue`. Unrecovered slots 6/8/28 return `E_NOTIMPL` and every
other CLSID/IID returns `E_NOINTERFACE`. `XUser*`, `XStore*`, `XGameSave*`,
token/signature, achievements, Live identity, ERA/GameOS/xvmctrl/SRAM/catalog/CIK
and encrypted packages are not declared and remain `BLOCKED` in the checker.

## Xbox stand-ins and their provenance

`gdkhost/xbox_standins.h` covers the console-only imports a loader cannot
resolve on Windows (`d3d12_xs`, the `xmem` physical-page surface, the
`XAudio2_9` ordinals, the `AcpHal` APU heap and the refusal stubs). Every entry
point carries a provenance label, repeated in `maps/hosted.json` and returned
by `gdkhost_standin_provenance()`:

| Label | Meaning |
|---|---|
| `SOURCED` | signature taken from a cited public header or public document |
| `OBSERVED` | argument shape recovered from a read-only testbed's own call sites, with the caller RVA cited |
| `ASSUMED` | a choice the evidence does not fix, named so it can be revisited |

A stand-in maps the call onto a PC facility, refuses it with a documented
HRESULT, or stays unbound, in which case the loader stops with a named trap.
A refusal is only bound where every observed call site tests the HRESULT.
Nothing here is a fidelity claim about the console.

### Licensing of adapted sources

Everything in this tree is MIT **except `src/acphal.c`**, which is adapted from
the GPL-3.0 `xvalkyrie` ACP client and stays GPL-3.0-or-later with its notice
intact. An archive or binary that links it is a GPL-3.0 combined work. The
details, the exact source revision and the list of files touched by the
2026-11-23 RAGE-on-Scarlett ABI change are in
[`docs/acphal-provenance.md`](docs/acphal-provenance.md).

### 2026-11-23 additions (platform/RAGE ABI preparation)

* `xmem.dll!XMemMapPhysicalPagesScatter` -- documented BOOL form with an array
  of virtual addresses (any reservations, any order), a parallel PFN array, a
  zero entry that unmaps one address, and a NULL array that unmaps all of them.
  A rejected request maps nothing; the return is the documented BOOL and
  `GetLastError` carries the host diagnostic.
* `AcpHalCreate` / `AcpHalAllocateShapeContexts` / `AcpHalReleaseShapeContexts`
  -- real host implementations replacing the `E_NOTIMPL` stubs. The refusal
  helpers stay exported only as diagnostic negative controls.
* `dxcompiler_xs.dll!DxcCreateInstance` -- real forward to the host compiler,
  replacing the `E_NOTIMPL` stub.

These come from public Xbox documentation, the xvalkyrie/Psychonauts 2 testbeds
and the console title Series X Enhanced boot findings. They are **not** target title
evidence; see `docs/acphal-provenance.md`.

## Layout

```
include/gdkhost/   public headers (no windows.h): xmem, d3d12_xs, xaudio2_9,
                   xgameruntime, xcrdapi, xinput_bridge, xtopology, xoffline
src/               C11 implementation (xmem.c, xmem_gpu.c, xtaskqueue*.c,
                   xcrdapi.c, decompress.c, xaudio2_voice.c, xinput_bridge.c,
                   xtopology.c, xoffline.c, ...)
maps/hosted.json   overlay applied by gdk-abi/check/gdk_abi_check.py
tests/             hosttest, xgameruntime_test, xtaskqueue_test,
                   dstorage_test, platform_test, audio_voice_test,
                   xbox_standins_test, C++17 consumer, export probe,
                   synthetic PEs, xmem_gpu_test (D3D12 round-trip)
build/             library, tests, shader blob, verification.txt
```

`src/devicex_bridge.c` compiles `tools/devicex-proxy/src/devicex_proxy.c`
unmodified, so `d3d12_xbox.c` can hand out a strict Xbox-ABI device; the build
adds `-I tools/devicex-proxy/include`. Both directories must sit side by side
under `tools/`.

## Build

MinGW-W64 UCRT (gcc/g++/ar/dlltool) is the tested toolchain:

```powershell
cd tools\gdk-host
powershell -File tests\build.ps1
.\build\hosttest.exe
.\build\xgameruntime_test.exe
.\build\xtaskqueue_test.exe
.\build\dstorage_test.exe
.\build\platform_test.exe
.\build\audio_voice_test.exe
.\build\xbox_standins_test.exe
.\build\cpp_consumer.exe
.\build\xmem_gpu_test.exe          # RTX 3060
.\build\xmem_gpu_test.exe --warp   # WARP
python tests\probe_exports.py
```

`platform_test.exe` exercises the offline policy with the explicit setter and
`--offline` parser; a port can call
`gdkhost_offline_parse_cli(argc, argv)` during startup.  With no flag, every
synthetic profile/provider probe fails closed.

Options:

```powershell
# hermetic: make every d3d12/XAudio2/GPU forward return E_NOTIMPL (119 checks)
powershell -File tests\build.ps1 -NoHostBackends
.\build\hosttest.exe

# skip the dxc/D3D12 round-trip test
powershell -File tests\build.ps1 -NoGpu

# also define unmangled XMemAlloc/XMemFree/... and the recovered
# XGameRuntime/XPackage plumbing names for relinked code
powershell -File tests\build.ps1 -GdkNames

# full verification, including the GPU tests and the gdk-abi checker overlay
powershell -File tests\run_all.ps1
```

`xbox_standins_test.exe` takes `--no-gpu` (skip `D3D12XboxCreateDevice`) and
`--no-audio` (no audio device). The XTaskQueue differential
(`python tests\xtaskqueue_diff.py`) skips itself when the local oracle is
absent, and `tests\xtaskqueue_layout_check.cpp` compares `sizeof`/`offsetof`
and enum values against the public GDK headers when they are installed.

`tests\run_all.ps1` writes `build\verification.txt`, the Xbox stand-in log
`build\xbox-standins-test.txt` and the GPU logs `build\gpu-test-hardware.txt` /
`build\gpu-test-warp.txt`.

## Checker integration

The gdk-abi checker applies this overlay automatically when
`tools/gdk-host/maps/hosted.json` exists:

```powershell
python tools\gdk-abi\check\gdk_abi_check.py `
  <your-package>\Bink2Scarlett.dll --no-host
```

Result: `HOSTED` (was `NEEDS-SHIM`). The same overlay reports
`amd_fidelityfx_upscaler_xbox.dll` as `HOSTED` (was `UNSUPPORTED`).

Use `--no-hosted` for the historical verdicts. A synthetic PE importing
`XGameRuntime.dll!XUserAddAsync` remains `BLOCKED` even with the overlay; the
loader validates that no hosted entry is a boundary and refuses to run if one
is.

## Boundaries

`gdk-host` is deliberately small. It does not contain:

* ERA VM launch, `GamingProxyApp`, `xvmctrl`, GameOS, CIK or `gameos.xvd`
* `XUser` identity/token APIs (the offline policy returns a synthetic *local*
  profile only, never an Xbox identity)
* `XStore` licensing, entitlements or catalog (the offline policy returns
  `E_OFFLINE`/`E_ACCESSDENIED`, never a context)
* `XGameSave` cloud saves (the offline policy returns a local save root; no
  sync)
* Xbox Live (`Xbl*`) identity, presence and service calls, and GameChat2
  chat/voice. `GameChatFailFastWithInform` is an explicit policy boundary
  because it is noreturn; the rest of the GameChat2 family is a safe
  `E_NOTIMPL` refusal. No Xbl* symbol is hosted or emulated, so an import
  stops instantly rather than attempting a network call.
* encrypted package / XVC / block-map / CIK support (a mount is a local
  directory only)
* DStorage GPU *decompression on a device*, real `ID3D12Resource` writes,
  `DSTORAGE_REQUEST_DESTINATION_TILES`, BCPack symbol models and
  `ID3D12Fence` signalling (the factory services CPU-memory destinations and
  registered CPU-visible host resources only; a tiled destination needs a
  registered detile service)
* console GPU hardware or console GPU behaviour: `D3D12XboxCreateDevice`
  returns a PC device wrapped by `tools/devicex-proxy`, which only applies
  evidence-backed call shapes and refuses the rest. No title-validated
  resource layout, command encoding or BVH4 blob is provided
* ERA, `XUser`, `XStore`, `XGameSave`, networking and every other boundary
  service

A port that needs those must supply its own lawful service or use the PC
feature set. The checker keeps every such import `BLOCKED`.

## License

MIT. See `LICENSE`.

## Standalone Windows D3D12 queue-copy witness

`tests/queue_copy.cpp` uses only public Windows D3D12/DXGI APIs. It has no
package input or dependency on `gdk-host`, and makes no claim about Xbox ABI,
console graphics behavior, or title execution.

From the checkout root in an x64 Native Tools Command Prompt for VS 2022,
build in a fresh output directory:

```bat
set "VICE_SOURCE=%CD%"
mkdir "%TEMP%\vice-queue-copy"
cd /d "%TEMP%\vice-queue-copy"
cl.exe /nologo /W4 /WX /O2 /EHsc /std:c++17 "%VICE_SOURCE%\tools\gdk-host\tests\queue_copy.cpp" /Fe:queue_copy.exe /link d3d12.lib dxgi.lib

queue_copy.exe
queue_copy.exe --partial-copy
queue_copy.exe --warp
queue_copy.exe --warp --partial-copy
```

By default the witness selects a non-software DXGI adapter that can create a
D3D12 device; `--warp` explicitly selects WARP. The JSON `software` field
comes from the selected adapter's DXGI descriptor. If the requested device
cannot be created, the test fails and does not substitute another mode.

The direct queue clears 16x8 `DXGI_FORMAT_R8G8B8A8_UNORM` render targets to red
(source) and blue (destination), transitions both back to `COMMON`, then
signals its producer fence at `1`. The copy queue waits for that value on the
GPU, transitions both textures to their copy states, copies source to
destination, transitions destination to `COPY_SOURCE`, and copies it into a
row-pitched readback buffer before signaling its own fence at `1`. The CPU
waits up to 10 seconds for the copy fence and checks both fence values and
device health before counting valid texels only, not the readback row padding.

A full copy prints one JSON result and exits `0` for 128 red texels and zero
mismatches. `--partial-copy` copies only the left eight columns. The unchanged
all-red oracle must reject it: 64 red, 64 blue, 64 mismatches and exit `1`.
API or usage failures report the stage and HRESULT on stderr and exit `2`.
