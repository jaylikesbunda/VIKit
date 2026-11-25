# ABI promotion: proven-exact boot surfaces (passes 1-4)

This note records the audit that turned part of `tools/gdk-host/maps/hosted.json`
from `abi: "source"` into `abi: "exact"` so the guest-loader's ABI gate stops
refusing legitimate core-boot imports. It is a provenance record, not a
fidelity claim about the console.

Pass 1 (2026-11-23) promoted 20 core-boot symbols. Pass 2 promoted
the 9 remaining entries whose ABI can be proven from public Microsoft GDK
documentation, a public Microsoft sample, the observed call sites, and the
GPL-3.0 `xvalkyrie` testbed.

Pass 3 (see [`second-wave-surfaces.md`](second-wave-surfaces.md)) is the
2026-11-24 audit of the entries that stayed `abi: "source"`:

Pass 4 (2026-11-24) closes the last three HOSTED/source entries by demoting
them to REFUSED; after it, no `abi: "source"` entry is HOSTED and the ABI gate
has nothing left to stop at call time.

Pass 5 (2026-11-24) hosts `AcpHal.dll!ApuHeapGetState` — the last named trap
the Psychonauts 2 boot reached — and gives the ABI gate a synthetic negative
control, because after pass 5 there is no real source-ABI entry left to refuse:

* `AcpHal.dll!ApuHeapGetState` is **HOSTED / `abi: "exact"`**. The public page
  is `HRESULT ApuHeapGetState(ApuHeapState* apuHeapState, UINT32 flags =
  APU_ALLOC_CACHED)`; `ApuHeapState` is five `UINT32` (`bytesFree`,
  `bytesAllocated`, `bytesLost`, `maximumBlockSizeAvailable`,
  `allocationCount`) = 0x14 bytes, passed by pointer, so there is no NDA tail.
  The observed Psychonauts 2 call (RVA `0xF7B440`, `RCX` = 20 zeroed stack
  bytes, `EDX` = 1, caller branches on the sign of `EAX`) matches. The host
  reports the selected pool's real accounting, writes exactly the five dwords,
  and creates the default heap when the title skipped `ApuCreateHeap` (the heap
  persists for the process), so the query never fails a title.
* `gdk-selftest.dll!AbiGateProbe` is a **synthetic** `abi: "source"` record.
  No console module and no observed import names it; the guest-loader fixture
  `fx_abi_gate.exe` imports it so the gate keeps a real subject. It is listed
  in `tests/abi_audit.py` as the one remaining HOSTED/source entry and is the
  only such entry in the map.

* `xmem.dll!XMemVirtualQuery` and `xmem.dll!XMemGetWorkingSetStatistics` were
  **promoted to `abi: "exact"`**. The blocker was never the call ABI (both are
  public `BOOL(...)` shapes whose struct is passed by pointer); it was that the
  host wrote more bytes than the console buffer holds. The working-set call
  `memset` 0xC0 bytes into a 0x80-byte guest buffer — a real stack overrun. Both
  entry points now write a strict bound (0x40 and 0x80), read nothing from the
  guest buffer, and expose the host extension only through a bounded `_ex`
  form. Tests keep junk past the bound and assert it survives.
* `XGameRuntime.dll!XGameEvent*` and `XGameRuntime.dll!XGameTelemetry*` were
  **demoted from `HOSTED` to `REFUSED`**. Their wildcard binding guessed
  `(const char* name, const char* json)` and dereferenced the argument
  registers; a caller with any other shape faults. They are now no-argument
  stubs returning `E_NOTIMPL`, which is safe for every arity.
* `xmem.dll!XMemTransferMemory`, `XGameRuntime.dll!XErrorReport` and
  `XGameRuntime.dll!XPackageUnmount` were **demoted from `HOSTED` to
  `REFUSED`** in pass 4. They stay `abi: "source"` because no exact public
  signature exists, but a no-argument `E_NOTIMPL` stub touches no argument
  register, so any arity is safe and the ABI gate no longer stops boot. Their
  host diagnostic forms remain exported (`gdkhost_xmem_transfer_memory`,
  `gdkhost_xerror_report`, `gdkhost_xpackage_unmount`) but are not the import
  binding.
* The six `XPersistentLocalStorage*` functions were added as `abi: "exact"`
  from the public reference pages (see the same note).

Pass 6 (2026-11-24) clears the remaining pre-menu import traps the
Psychonauts 2 triage reported
(`tools/exe-arrival/out/triage/psy2-final/loader/run.json`):

* `xapu.dll` — `XApuConnect`, `XApuDisconnect`, `XApuEnqueueCommand`,
  `XApuDequeueResult`, `XApuGetResultCount`, `XApuGetUtilization` are
  **HOSTED / `abi: "exact"`**. The blocks are the observed packed layouts
  (`XApuCommand` 0x18, `XApuActivate` 0x1C, `XApuProcess` 0x40,
  `XApuResult` 0x50, `XApuConnectInput` 0x18, `XApuConnectOutput` 0x10),
  asserted in `src/acphal.c`. The implementation is adapted from the
  GPL-3.0 xvalkyrie xapu client (same file/licence as the ACP client) and
  adds VirtualQuery validation of every caller pointer and every length
  clamp. A no-argument refusal was unsafe here: `XApuGetResultCount`
  callers read the count from `EAX`, so `E_NOTIMPL` would have been a huge
  count. `XApuDequeueResult` returns the documented `0x8AC81001` when the
  queue is empty.
* `GameInput.dll!#1` is **HOSTED / `abi: "exact"`** through
  `gdkhost_gameinput_resolve_ordinal1()`. System32 `GameInput.dll`
  (10.0.26300) has ordinal base 1 with ordinal 1 = `GameInputCreate`; the
  resolver verifies pointer equality with the named export before returning
  the host factory, exactly as the XAudio2 ordinal resolvers do. xvalkyrie
  registers `#1` to the same factory.
* `XGameRuntime.dll!XNetworkingGetConnectivityHint`,
  `...RegisterConnectivityHintChanged` and
  `...UnregisterConnectivityHintChanged` are **HOSTED / `abi: "exact"`**.
  The public 16-byte `XNetworkingConnectivityHint` is filled with
  `connectivityLevel = None`, `connectivityCost = Unrestricted`,
  `networkInitialized = true` and no data-limit/roaming flags. Reporting
  `networkInitialized = false` would make the documented wait pattern block
  `INFINITE` before the menu; `true` takes the title straight to its offline
  path. Registration delivers the documented initial notification and never
  produces a second one. No socket, WinHTTP or service is touched.
* `MFPlat.DLL` (the 11 observed `MF*` imports), `MFReadWrite.dll` (the two
  `MFCreateSourceReader*` imports) and `Windows.Media.MediaControl.DLL`
  (`CreateRenderAudioStateMonitorForCategoryAndDeviceRole`) are standard
  Windows modules. They are **not symbol bindings**: the guest-loader's
  `tools/module_policy.json` classifies the modules as `host_native`, so
  every export forwards to System32. The gdk-host overlay records the three
  modules as `HOSTED` / `all_symbols` so the checker agrees. Console-only
  Media Foundation X variants (`MFResetDXGIDeviceManagerX` and the
  `MFCreate*X` family) do not exist on the desktop and would remain a named
  trap; no observed import names one.
* `GameChat2.dll!GameChatFailFastWithInform` is a **policy boundary**, not a
  trap. All 27 observed call sites are `mov ecx, eax` (HRESULT) + `lea rdx,
  [string]` + `call` + `int3`, so the function is noreturn; a returning
  refusal would land on the caller's `int3`. Chat/voice is not hosted, so
  `maps/hosted.json` lists the symbol in `boundaries.symbols` and the loader
  records a named boundary stop if it is ever called.

Counts after pass 6: **90** symbols, **69** exact, **21** source (**20**
REFUSED-safe, **1** synthetic gate control — not an import). The three
host-native Windows modules add no symbol entries.

## The gate

`tools/guest-loader` binds a hosted entry into a guest IAT only when the entry
is proven exact. `tools/guest-loader/tools/gen_tables.py` copies the `abi`
field of every `maps/hosted.json` symbol into `src/bind_tables.h`; the loader
refuses any entry that is not `abi: "exact"` unless the target is a
self-compiled fixture and `--allow-source-abi` was passed. A `status: REFUSED`
entry is always safe because it returns a documented HRESULT and never calls
host code.

`src/bind.c` now resolves a hosted entry with an **exact match first**, then a
wildcard. Without that, a concrete promoted symbol such as `XGameEventWrite`
would be shadowed by the `XGameEvent*` wildcard, which sorts before it in the
generated table and is `abi: "source"`.

## Method

Each `abi: "source"` symbol was classified against:

* the declaration and provenance comment in `include/gdkhost/*.h`
  (`SOURCED` = a cited public header/document, `OBSERVED` = call-site shape,
  `ASSUMED` = a choice the evidence does not fix);
* the public Microsoft GDK signature and, where public, the public struct
  layout (docs.xbox.com and learn.microsoft.com `gdk-2510`/`gdk-2604`/
  `gdk-2610`; a page that is access-restricted is treated as NDA, not public);
* public Microsoft GDK samples (`Xbox-ATG-Samples`, `DirectML/DxDispatch`,
  the Walbourn `DeviceResourcesGXDK.cpp`);
* the Psychonauts 2 call-site receipts under
  `<testbed>/psychonauts2/evidence` (testbed evidence only, never target title);
* the GPL-3.0 `xvalkyrie` testbed (`<testbed>/xvalkyrie-src`) as a second
  reference implementation of the same signatures (see the licensing note).

A symbol was promoted only when its parameter list, return type and every
pointed-to struct matched exactly. A struct passed **by pointer** and treated
opaquely by the host (the callee never interprets its fields) does not need its
NDA tail to be known: the call ABI is fixed by the pointer convention. A struct
returned **by value** must be fully exact, because the caller allocates the
result buffer. Anything that passes an unrecovered by-value struct, or has an
unrecovered/assumed signature, stayed `abi: "source"`.

## Promoted to `abi: "exact"` in pass 2

| Module!Symbol | Signature basis |
|---|---|
| `AcpHal.dll!ApuCreateHeap` | docs.xbox.com `HRESULT(UINT32 cachedSizeInBytes, UINT32 nonCachedSizeInBytes = 0)`; 3 observed calls HRESULT-checked; `xvalkyrie` `acphal.cpp` agrees |
| `AcpHal.dll!ApuAlloc` | docs.xbox.com `HRESULT(void**, APU_ADDRESS*, UINT32, UINT32, UINT32)`; `APU_ADDRESS` is 32-bit (observed at 0x23425CA/0x2342678) |
| `AcpHal.dll!ApuFree` | docs.xbox.com `void(void*)` |
| `AcpHal.dll!ApuMapApuAddress` | docs.xbox.com `void*(APU_ADDRESS)`; 32-bit argument at 0x3616CCD |
| `AcpHal.dll!ApuMapVirtualAddress` | docs.xbox.com `APU_ADDRESS(const void*)`; dword result at 0x361480C |
| `d3d12_xs.dll!D3D12XboxCreateDevice` | Microsoft Xbox-ATG / DirectML samples `D3D12XboxCreateDevice(adapter, &params, IID_GRAPHICS_PPV_ARGS(&dev))`; call 0x2F2EF86 (`rcx=0, rdx=&params, r8=&IID_ID3D12Device, r9=&dev`), HRESULT checked. `D3D12XBOX_CREATE_DEVICE_PARAMETERS` is by pointer and opaque; only `Version` +0x00 and `ProcessDebugFlags` +0x04 are read, matching the public samples |
| `d3d12_xs.dll!D3D12XboxSetProcessDebugFlags` | `HRESULT(D3D12XBOX_PROCESS_DEBUG_FLAGS)` (32-bit enum); call 0x2F2EE96 `ecx = flags`, `test eax/jns` = HRESULT; `xvalkyrie` registers the same HRESULT(UINT) stub |
| `XGameRuntime.dll!XSystemGetAnalyticsInfo` | public `XSystemAnalyticsInfo XSystemGetAnalyticsInfo(void)` — **no parameters, returned by value**. Public `XSystemAnalyticsInfo { XVersion osVersion; XVersion hostingOsVersion; char family[64]; char form[64]; }` = 0x90 and `XVersion { uint16 major, minor, build, revision }` = 8. On x64 this is the Microsoft hidden-return-pointer form (result buffer in RCX, returned in RAX); `xvalkyrie` `system.cpp` `analytics_info` returns the hidden pointer the same way |
| `XGameRuntime.dll!XGameEventWrite` | public `HRESULT(XUserHandle, const char* serviceConfigId, const char* playSessionId, const char* eventName, const char* dimensionsJson, const char* measurementsJson)`; `XUserHandle` is an opaque pointer, so the x64 call is six pointer-sized arguments and an HRESULT |

Implementation changes that went with the promotion:

* `include/gdkhost/xgameruntime.h` / `src/xgameruntime.c` /
  `src/gdk_names.c`: new `gdkhost_xversion` and
  `gdkhost_xsystem_analytics_info_exact` (layout-identical to the public
  structs) and `gdkhost_xsystem_get_analytics_info_exact(void)` returning by
  value; new `gdkhost_xgame_event_write(...)` with the six public arguments.
  The host-defined `gdkhost_xsystem_analytics_info` diagnostic stays separate
  and is not the import binding.
* `src/xbox_refusals.c`: provenance rows updated to `SOURCED+OBSERVED`.
* `tests/xgameruntime_test.c` and `tests/xbox_standins_test.c`: ABI-shape
  tests for every promoted entry (`sizeof`/`offsetof` of the public structs, a
  call through a function pointer declared with the public prototype, and for
  `XSystemGetAnalyticsInfo` an explicit hidden-return-pointer call that checks
  `RAX == RCX`).

Counts after pass 2: **73** symbols, **50** exact, **23** source (16
REFUSED-safe, **7** HOSTED gate-blocked).

Counts after pass 3: **79** symbols, **58** exact, **21** source (18
REFUSED-safe, 3 HOSTED gate-blocked).

Counts after pass 4: **79** symbols, **58** exact, **21** source (**21**
REFUSED-safe, **0** HOSTED gate-blocked).

Counts after pass 5: **81** symbols, **59** exact, **22** source (**21**
REFUSED-safe, **1** synthetic gate control — not an import). `XMemTransferMemory`,
`XErrorReport` and `XPackageUnmount` are now REFUSED; no `abi: "source"`
entry is HOSTED any more.

## Still `abi: "source"` — all REFUSED-safe, none stops a retail EXE

| Module!Symbol | Why it cannot be promoted |
|---|---|
| `xmem.dll!XMemTransferMemory` | No public signature. The single observed call (tail jump 0x24399C, `ecx=0`, `rdx=0x4000000`) fixes neither the parameter widths (`UINT` vs `SIZE_T`) nor the return type; the caller 0x244BA5 ignores the result. Pass 4 binds a no-argument `E_NOTIMPL` stub (`gdkhost_refuse_xmem_transfer_memory`) instead of guessing the call |
| `XGameRuntime.dll!XErrorReport` | A real `xgameruntime.dll` export, but no public GDK documentation page. `xvalkyrie` models `void(HRESULT, const char*)`; a single reference implementation is not enough to prove the exact ABI. Pass 4 binds a no-argument `E_NOTIMPL` stub (`gdkhost_refuse_xerror_report`); the diagnostic host form keeps the page-walked bounded reader |
| `XGameRuntime.dll!XPackageUnmount` | Not a public GDK name (the public unmount is `XPackageCloseMountHandle`, already exact) and no reference implementation. Pass 4 binds a no-argument `E_NOTIMPL` stub (`gdkhost_refuse_xpackage_unmount`); the diagnostic host form only compares the handle against its own table |

The other 17 source entries are already REFUSED (the 14 GameChat2
ChatManager*/ChatUser* imports, `xg_xs.dll!XGCreateTextureComputer`, and the
`XGameEvent*` / `XGameTelemetry*` wildcards). The synthetic
`gdk-selftest.dll!AbiGateProbe` record is the one HOSTED/source entry and is
never imported by a real PE. `xapu.dll!XApuConnect` moved to HOSTED/exact in
pass 6, together with the rest of the xapu family.

`XTaskQueue`/`XAsync` are intentionally absent: the catalog has no recoverable
`XTaskQueue` ABI and `xgameruntime.h` defines no `XTaskQueue` function
(`GDKHOST_HAS_XTASKQUEUE` is 1 but the surface is reached through the runtime
provider protocol, not import names), so there is nothing to promote.

## Verifying the gate opens

```powershell
python tools\guest-loader\tools\gen_tables.py --report   # counts + remaining source ABIs
python tools\guest-loader\tests\abi_audit.py             # asserts the split + header freshness
```

**Pass 4 follow-up (guest-loader owner).** `tools/guest-loader/tests/abi_audit.py`
still hardcodes the pass-3 expected set (`XMemVirtualQuery` as source and the
three now-REFUSED entries as HOSTED). It therefore reports four stale failures
until its `REMAINING_SOURCE_HOSTED` / promoted lists are refreshed; the
gdk-host map, the regenerated `src/bind_tables.h`, and `gen_tables.py --report`
are current. The ABI-gate negative control also needs a new shape: with no
HOSTED/source entry left, `fx_abi_gate.exe` cannot demonstrate an `abi_refused`
stop by importing one of the three — a REFUSED entry is bound as a safe
`E_NOTIMPL` stub by design, not refused. Do not weaken the gate to recreate
that control.

The core-boot test is `tools/guest-loader/fixtures/src/fx_hosted_chain.c`: it
imports only promoted/exact symbols and runs **without** `--allow-source-abi`;
`fixtures/expectations.json` asserts it reaches `first_audio_call` with zero
`abi_refused`. The old negative control imported the still-source
`xmem.dll!XMemVirtualQuery`; that symbol is now `abi: "exact"`, so the fixture
needs the guest-loader owner's refresh described above.

A pass-2 end-to-end check was run with a purpose-built fixture importing all
nine promoted entries: the loader bound every one as `hosted` / `abi="exact"`
with `abi_gate.refused = 0` and `source_abi_allowed = false`, and
`XGameEventWrite` resolved to `gdkhost_xgame_event_write` (not the
`XGameEvent*` wildcard), proving the exact-first lookup.

## Licensing (GPL-3.0)

The `AcpHal` implementation `src/acphal.c` is a derivative of
`<testbed>/xvalkyrie-src/src/runtime/modules/acphal.cpp` (GPL-3.0) and stays
**GPL-3.0-or-later** with its notice intact; see
[`acphal-provenance.md`](acphal-provenance.md). The `xvalkyrie` tree was also
consulted in pass 2 for the `Apu*`, `D3D12XboxCreateDevice` and
`XSystemGetAnalyticsInfo` signatures/layouts (only signature and layout facts
were used to confirm the public declarations); no new file is derived from it,
and `src/xmem*.c`, `src/d3d12_xbox.c` and `src/xgameruntime.c` remain MIT
original work. No target title package, binary or receipt is used here.
