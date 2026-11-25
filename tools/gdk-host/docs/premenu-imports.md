# Pre-menu imports and the offline boot

This note records pass 6 (2026-11-24): the import traps the Psychonauts 2
triage left open before the menu, and the offline-safety checks around the
identity, save, Store, Live and networking probes. The observed import list is
`tools/exe-arrival/out/triage/psy2-final/loader/run.json` (a read-only testbed
receipt, not target title data).

## What was a trap and what it is now

| Import | Before | After |
|---|---|---|
| `Windows.Media.MediaControl.DLL!CreateRenderAudioStateMonitorForCategoryAndDeviceRole` | trap | `host_native` (System32 forward; public `HRESULT(AUDIO_STREAM_CATEGORY, ERole, IAudioStateMonitor**)`) |
| 11 × `MFPlat.DLL!MF*` (`MFStartup`, `MFPutWorkItem2`, `MFCreateAsyncResult`, `MFllMulDiv`, `MFCreateWaveFormatExFromMFMediaType`, `MFCreateFile`, `MFShutdown`, `MFCreateAttributes`, `MFCreateSourceResolver`, `MFCreateMediaType`, `MFInvokeCallback`) | trap | `host_native` (System32 forward) |
| 2 × `MFReadWrite.dll!MFCreateSourceReader*` (`FromMediaSource`, `FromByteStream`) | trap | `host_native` (System32 forward) |
| `GameInput.dll!#1` | trap | `hosted` / `exact` through `gdkhost_gameinput_resolve_ordinal1()` (verifies ordinal 1 == `GameInputCreate`) |
| `xapu.dll!XApuConnect` / `Disconnect` / `EnqueueCommand` / `DequeueResult` / `GetResultCount` | `XApuConnect` was a REFUSED stub; the rest were traps | `hosted` / `exact` decoder queue (`src/acphal.c`) |
| `xapu.dll!XApuGetUtilization` | absent | `hosted` / `exact` (family completeness) |
| `GameChat2.dll!GameChatFailFastWithInform` | trap | **policy boundary** (noreturn; chat is not hosted) |

The three Windows modules are classified in
`tools/guest-loader/tools/module_policy.json` (`host_native`), so the loader
forwards every export to System32. The gdk-host overlay records the modules as
`HOSTED` / `all_symbols` so the gdk-abi checker agrees. They add no hosted
symbol entries, so the loader's hosted table cannot shadow the forwarder.

A console-only Media Foundation X variant (`MFResetDXGIDeviceManagerX`,
`MFCreateDxvaSampleRendererX`, `MFCreateDXGISurfaceBufferX`,
`MFCreateNV12ToRGB32ConverterX`, `MFCreateRGB32ToNV12ConverterX`) does not exist
in desktop `MFPlat.dll`. No observed import names one; if one appears, the
module is host-native and the export walker finds nothing, so the import stays
a named trap (fail closed, never a fabricated success).

## Why xapu is a real queue, not a refusal

The observed call sites (`callsites-xs/callsites.json`) fix the packed blocks:
`XApuCommand` 0x18 (`context` +0x10), `XApuProcess` 0x40 (`output` +0x38),
`XApuResult` 0x50 (`output` +0x38, `input` +0x48), `XApuConnectInput` 0x18
(`data_bytes` +0x0C, `frames_per_output` +0x10, `options` +0x14),
`XApuConnectOutput` 0x10. `src/acphal.c` asserts every one.

`XApuGetResultCount` is the reason a no-argument refusal is not safe: its
callers read the count from `EAX`, so `E_NOTIMPL` (`0x80004001`) would be a
four-billion-result queue. `XApuDequeueResult` callers pre-zero a 0x50-byte
result and compare the no-results code `0x8AC81001` directly. The host
therefore implements the queue: every command is answered at once, a Process
command yields silence, and every pointer/length read out of a command is
validated with `VirtualQuery` before it is used. The queue is bounded at 4096
results (oldest dropped). The live-client registry rejects a stale handle
without touching freed memory.

## GameChat2 is a boundary, not a trap

All 27 observed `GameChatFailFastWithInform` call sites are:

```
mov ecx, eax        ; HRESULT
lea rdx, [string]   ; inform text
call ...
int3                ; the compiler knows the callee does not return
```

A refusal that returned `E_NOTIMPL` would land on the `int3`. Chat/voice is
not hosted, so `maps/hosted.json` lists the symbol in `boundaries.symbols` and
the loader records a named boundary stop if it is ever called. The 14
`ChatManager*` / `ChatUser*` imports keep the safe `E_NOTIMPL` refusal because
every observed call site checks the HRESULT.

## Offline safety

The host-side policy lives in `src/xoffline.c` and is tested by
`tests/platform_test.c`. Nothing below opens a socket, calls a service or
waits on a sign-in.

| Probe | Behaviour | Test |
|---|---|---|
| `XUserAddAsync` + `XUserAddResult` | silent process-lifetime synthetic local profile; never an Xbox identity; completes locally | `platform_test` asserts the pair completes in < 500 ms |
| `XGameSaveInitializeProviderAsync` + `...Result` | local save root under `%LOCALAPPDATA%\gdkhost\saves`; no cloud sync | path is asserted to be the local save directory and the pair completes in < 500 ms |
| `XStoreCreateContext` | `E_OFFLINE` (`ERROR_NOT_SUPPORTED`) with `*out = NULL`; no Store context in either mode | asserted to fail in < 100 ms |
| `XNetworkingGetConnectivityHint` | 16-byte public struct: level `None`, cost `Unrestricted`, interface 0, `networkInitialized = true`, no data-limit/roaming flags | asserted to return in < 100 ms; struct size/offsets are compile-time assertions |
| `XNetworkingRegisterConnectivityHintChanged` | one initial notification with the offline hint, delivered through the caller's queue (synchronous fallback); no second notification | callback count == 1, callback sees the offline hint |
| `XNetworkingUnregisterConnectivityHintChanged` | never blocks; true for a live token, false for zero | asserted |

`networkInitialized = true` is deliberate. The documented wait pattern is
"if `networkInitialized` is false, register for a change and wait `INFINITE`".
Reporting false would hang a title before the menu; reporting true sends it
straight to its offline path.

`Xbl*` (Xbox Live) is not hosted and has no symbol in the overlay: an import
stops instantly with a named trap rather than attempting a network call.
`XUser*`, `XStore*` and `XGameSave*` are policy boundaries in the guest-loader
(the `XUser*`/`XStore*` globs cover the whole family, not just the four names
the runtime review listed); the host's offline functions are for the port's own
relinked startup path, not for a retail PE's IAT.

## Verification

* gdk-host: `tests/build.ps1 -NoGpu`, then `platform_test.exe` (121 checks),
  `xbox_standins_test.exe --no-gpu --no-audio` (207 checks, 2 GPU skips) and
  the rest of `tests/run_all.ps1`.
* guest-loader: `tools/gen_tables.py --check`, `tests/abi_audit.py` and
  `tests/selftest.py` (which builds and runs `fx_premenu_imports.exe`).
* `fx_premenu_imports.exe` imports all of the above and calls none of them:
  it asserts `host_native` for the Windows modules, `hosted` for
  GameInput/xapu, `boundary` for the GameChat fail-fast, zero traps and zero
  `abi_refused`.

## Remaining traps / policy boundaries after pass 6

* Policy boundaries (never hosted): ERA/GameOS/xvmctrl launch, `XUser*`
  identity and tokens, `XStore*` licensing/catalog, `XGameSave*` cloud saves,
  `Xbl*` Live services, GameChat2 chat/voice
  (`GameChatFailFastWithInform`).
* Safe refusals (`abi: "source"`, documented `E_NOTIMPL`, no out write): the
  14 `GameChat2` `ChatManager*`/`ChatUser*` imports,
  `xg_xs.dll!XGCreateTextureComputer`, the `XGameEvent*` / `XGameTelemetry*`
  wildcards, `xmem.dll!XMemTransferMemory`, `XGameRuntime.dll!XErrorReport`,
  `XGameRuntime.dll!XPackageUnmount`.
* Synthetic control: `gdk-selftest.dll!AbiGateProbe` (never imported by a real
  PE).
* Console-only Media Foundation X variants: absent on the desktop, so an
  unobserved import of one would be a named trap (fail closed).
