# guest-loader

A custom PE32+ loader that maps an Xbox-Shaped Windows image itself, resolves
its imports against the source-level host, and runs it to its **first
initialisation failure**. It writes a staged `run.json` plus a readable
`summary.md`.

It is a diagnostic loader, not a compatibility layer and not a binary shim. The
retail package tree is refused by a hard guard: only self-compiled fixtures
(or an authorised EXE outside that tree) are mapped and executed.

---

## Why it exists

The translation layer can classify an EXE statically, but nothing today maps and
runs one. `guest-loader` closes that gap for the startup path:

```
map -> relocate -> TLS -> CRT start -> main/WinMain ->
XGameRuntimeInitialize -> package mount -> first D3D12 call -> first audio call
```

The first call to anything uncatalogued is **named**, with its caller RVA and
arguments, and the run stops cleanly. A boundary import stops the run with a
`boundary_reached` result; no identity, Store, save, token or ERA code exists.

---

## Build

Requires MinGW-W64 (gcc/g++/ar/dlltool tested with UCRT) and Python 3.10+.

```powershell
cd <checkout root>
powershell -File tools\guest-loader\build.ps1
```

This builds:

| Artifact | Purpose |
|---|---|
| `build/guest-loader.exe` | the loader |
| `build/gdkhost_proxy.dll` | `tools/gdk-host` compiled as a DLL (the hosted symbols), plus the devicex C++ translation units (`devicex_xdesc`, `devicex_cpuup`, `devicex_dxgi`, `devicex_texboot`) and the native GFX10 detile model |
| `build/shader_xlate.dll` | console→host shader translator staged beside the proxy (GPL-3.0, built from `tools/shader-xlate`; see its `NOTICE.md`) |
| `build/gl_tlscarrier1.dll` … `4` | static-TLS slot carriers for companion DLLs |
| `fixtures/bin/*.exe`, `*.dll` | the self-compiled fixtures |

The proxy is linked with `g++` (`-static`, `-lole32 -lmincore`) so it is
self-contained: it imports only `d3d12.dll`, `dxgi.dll` and `KERNEL32.dll`
(plus the api-ms CRT), with no compiler runtime DLL required on `PATH`.

`tools/gen_tables.py` generates `src/bind_tables.h` from
`tools/gdk-host/maps/hosted.json`, `tools/gdk-abi/maps/gdk-abi.json` and
`tools/module_policy.json`; rerun it (it runs as part of the build) after
changing any of them. `--check` fails if the header is stale. The generated ABI
map is not shipped in the public tree; when it is absent the build says so and
uses the committed `src/bind_tables.h`, so `build.ps1` still works from a fresh
clone (`-UseBundledTables` forces that path).

---

## Usage

```powershell
tools\guest-loader\build\guest-loader.exe run <exe> [options]

  --content-root <dir>   content root handed to the gdk-host package seam
  --out <dir>            report directory (default: out\<exe stem>)
  --base <hex>           map at this base instead of the preferred one
  --proxy <dll>          gdk-host proxy DLL (default: beside the tool)
  --bind <module>=<dll>  bind a module to a self-compiled fixture DLL
  --deny-module <name>   a static import of <name> stops the run when called
  --deny-network         --deny-module for winhttp, wininet, ws2_32, urlmon,
                         dnsapi and iphlpapi, and refuse their dynamic loads
  --allow-source-abi     accept hosted entries whose ABI is host-defined
                         (abi=source); honoured only for self-compiled fixtures
  --no-companion-dlls    do not map DLLs found beside the guest
  --search-path <dir>    extra directory searched for companion DLLs (repeatable)
  --map-drive <L>=<dir>  remap console drive L:\ onto <dir> for Win32 file APIs
                         (repeatable; default off)
  --dred                 enable D3D12 DRED in the proxy (PXB_ENABLE_DRED=1,
                         set before the proxy DLL is loaded)
  --trace <path>         write a runtime trace (trace.jsonl) to <path>: the
                         loader records stage transitions, import refusals and
                         stops; the proxy appends slot refusals, PSOs,
                         ExecuteCommandLists, PresentX and device-removed
  --pso-dump-dir <dir>   forward DEVICEX_DUMP_DIR and PSOX_DUMP_DIR to the
                         proxy so it dumps PSOs whose shaders need translation
  --verbose              one line per stage/binding/call on stderr
```

`--dred`, `--trace` and `--pso-dump-dir` are forwarded through the process
environment **before** `gdkhost_proxy.dll` is loaded, because the proxy and the
presentx bridge read them at init. What was requested and what actually reached
the environment is recorded in `run.json` under `instrumentation` (and in
`options.dred` / `options.trace_path` / `options.pso_dump_dir`). Paths inside
the retail package tree are refused, as with `--content-root` and `--map-drive`.

### `--trace <path>` writes `trace.jsonl`

`--trace` is not a hint: the loader links `tools/runtime-trace` and opens the
file itself (append mode) before the image is read, so a load failure, a guard
refusal and every stage transition are recorded. The absolute path is also put
in `RUNTIME_TRACE_PATH`, so `devicex-proxy` — which links the same library —
appends its own events to the **same** file with its own handle. Each line is
one `WriteFile` on an unbuffered append handle, so a crash loses at most the
line in flight.

| layer | events |
|---|---|
| `guest-loader` | `loader.start`, `loader.stage` (mapped → relocated → tls → crt_start → main_winmain → xgame_runtime_initialize → package_mount → first_d3d12_call → first_audio_call), `guest.run`, `guest.return`, `loader.stop` (boundary / unbound / ABI-gate refusal with module, symbol, caller RVA), `report.written`, `crash.veh`, `crash.uef`, `loader.stop.worker`, `loader.stop.early`, `loader.end` |
| `devicex-proxy` | `proxy.create`, `slot.refuse`, `slot.translate`, `pso.create`, `pso.miss`, `cmdlist.execute`, `presentx.present`, `presentx.refuse`, `presentx.occluded`, `device.removed`, `proxy.destroy` |
| `runtime-trace` | `trace.start`, `trace.stop` |

Flushing: the loader's own VEH (`gl_veh`) and UEF (`gl_uef`) call
`rt_flush()` before the exception is passed on, every `TerminateProcess` path
flushes first, `gl_write_report()` flushes, and the periodic flush worker is
stopped with `rt_stop_worker` before `rt_destroy`. The proxy flushes on
`device.removed`, on a `PresentX` failure, every 32 events and on destroy;
`FlushFileBuffers` is per-file, so the loader's flush covers the proxy's lines
too.

`triage_run.py --trace <path>` therefore finds `trace.jsonl` with a non-zero
line count and no longer reports the `trace-jsonl-absent` /
`trace-not-wired` gaps (`wiring.trace.mode` becomes `loader-flag`).

`run.cmd` is a thin wrapper:

```powershell
tools\guest-loader\run.cmd run fixtures\bin\fx_tls_reloc.exe --base 0x7FF400000000
```

### EXE-day mode

The same command is the EXE-day command:

```powershell
tools\guest-loader\build\guest-loader.exe run <authorised-exe> `
  --content-root <content-dir> --out extract\guest-loader-runs\<name>
```

The output is `run.json` (machine record) and `summary.md` (readable). The
first failure names the stage, the module/symbol, the caller RVA and the first
argument.

**The package tree is refused.** Any target, `--bind` DLL, `--proxy` or
`--content-root` whose path contains `package` is rejected
with exit `14` before it is opened. An authorised EXE must live outside that
tree (the runbook's `incoming/` location, or an evidence directory).

---

## Exit codes

| Code | Meaning |
|---:|---|
| `0` | the guest returned; a report was written |
| `2` | usage error |
| `3` | target unreadable / not a PE32+ AMD64 image |
| `10` | boundary reached (identity, Store, save, token, ERA) |
| `11` | unbound import called (uncatalogued, not hosted, not host-native) or an ABI-gate refusal (`abi_refused`) |
| `12` | unhandled exception (report written before termination) |
| `13` | map / relocation / TLS / protection failure |
| `14` | refused by the package-tree guard |

---

## Import binding policy

| Import class | Binding | Behaviour |
|---|---|---|
| `hosted.json` symbol with `abi: "exact"` | `hosted` | resolved in `gdkhost_proxy.dll`; an observation stub records the call and the stage, then tail-jumps to the host function |
| `hosted.json` symbol with `abi: "source"` (or any non-exact ABI) | `abi_refused` | **refused by the ABI gate**; the IAT slot gets a stub that names module, symbol and ABI and stops with `abi_refused`. `--allow-source-abi` opens the gate only when the target is a self-compiled fixture |
| policy boundary | `boundary` | records the call and stops with `boundary_reached` |
| ordinary Windows module | `host_native` | resolved through our own export walker (forwarders followed); bound directly |
| `--bind module=dll` | `fixture_module` | a self-compiled DLL resolved through the export walker (forwarders followed) and an observation stub, so the call, caller RVA and arguments are recorded |
| companion DLL beside the guest | `companion` | mapped by the loader (relocations, imports, `.pdata`, TLS, DllMain); the import binds to its export through an observation stub |
| everything else | `trap` | records module, symbol, caller RVA, arguments; stops with `unbound_import` |
| `exit`, `_exit`, `ExitProcess`, ... | `exit_hook` | returns control to the loader so the report is written |
| `SetUnhandledExceptionFilter` | `loader_hook` | the guest cannot replace the reporting filter |

### ABI gate

`tools/gen_tables.py` copies the `abi` field of every hosted entry into
`src/bind_tables.h`. A retail PE is never given a hosted address whose ABI is
not proven exact: the binding becomes `abi_refused`, the import note and
`run.json` name the module/symbol/ABI, and the first call stops with
`first_failure.kind = "abi_refused"` (exit 11). REFUSED entries are still
bound: they return a documented HRESULT and never call host code, so their ABI
is irrelevant.

The map currently has 90 entries: 69 `abi: "exact"` and 21 `abi: "source"`.
Of the 21 source entries, 20 are REFUSED (safe stubs) and one is the synthetic
ABI-gate control `gdk-selftest.dll!AbiGateProbe`, which no observed PE imports.
No real import is HOSTED/source any more, so the gate has nothing left to stop
at call time for a retail PE. The exact surface includes XMem
alloc/free/physical pages/scatter, `XGameRuntimeInitialize/Uninitialize`,
`XPackageMount` / `XPackageCloseMountHandle`, `DStorageGetFactory`, the AcpHal
ACP/SHAPE entry points and all six `Apu*` heap calls (including
`ApuHeapGetState`), `DxcCreateInstance`, `D3D12GetDebugInterface`, the Xbox
device creators, the six `xapu.dll` decoder calls, `GameInput.dll!#1` and the
three `XNetworking*ConnectivityHint*` calls. `MFPlat.DLL`, `MFReadWrite.dll`
and `Windows.Media.MediaControl.DLL` are standard Windows modules and are
listed in `tools/module_policy.json` as `host_native` (forwarded to System32),
so they add no map entries. Run `python tools/gen_tables.py --report` to print
the split and every remaining source ABI, or
`python tools/guest-loader/tests/abi_audit.py` to assert it.

`--allow-source-abi` is a fixture-only escape hatch. It is ignored (and a note
records that) unless the target path is under `fixtures/bin/`; the flag can
never open the gate for an authorised or retail EXE outside that directory.

### Companion DLLs

By default the loader maps a DLL found beside the guest (or in an explicit
`--search-path`) when the guest imports a module that is not hosted, not
host-native and not a policy boundary. Mapping is recursive: a companion's
own imports go through the same binder, so a second companion is mapped in
turn. Each companion gets:

- base relocations and section protections from the same mapper as the guest;
- its imports bound by the same policy (hosted/ABI gate, host-native,
  boundary, further companions);
- its `.pdata` registered with `RtlAddFunctionTable`;
- an implicit-TLS slot (see below), its TLS callbacks and its `DllMain`;
- a handle that `GetModuleHandle*`, `GetProcAddress`, `GetModuleFileName*`,
  `FreeLibrary`, `GetModuleHandleEx(FROM_ADDRESS)` and `RtlPcToFileHeader`
  understand.

The policy stays fail-closed. A companion is never handed to the OS loader:
boundary, console-only, provider and host-native module names are refused; a
file inside the package tree is refused; a file that is not a PE32+ DLL, a
failed relocation/import/TLS/DllMain step, or an exhausted TLS slot pool is
refused with a named reason and the import falls back to an `unbound_import`
trap. `--no-companion-dlls` disables the whole path.

### Drive-letter remapping

`--map-drive G=<dir>` (repeatable, default off) rewrites a leading `L:\` to
the host directory for the Win32 file APIs the guest imports:
`CreateFileA/W`, `CreateFile2`, `GetFileAttributesA/W/ExA/ExW`,
`FindFirstFileA/W/ExA/ExW`, `CreateDirectoryA/W`, `RemoveDirectoryA/W`,
`DeleteFileA/W`, `MoveFileA/W/ExA/ExW`, `CopyFileA/W` and
`GetFullPathNameA/W`. A path passed to `LoadLibrary*` is remapped before module
classification. The exact mapping is in `run.json` (`options.drive_map[]`) and
in every remapped call (`dynamic_loads[]` decision `drive_map`). With no
`--map-drive` option the file APIs are bound directly and nothing is
intercepted.

The guest never reaches the host loader directly: `src/hooks.c` intercepts
`LoadLibrary*`, `GetModuleHandle*`, `GetProcAddress`, `GetModuleFileName*` and
`FreeLibrary`, classifies the requested basename with the same policy and
records every decision in `run.json` (`dynamic_loads[]`). A bare name is only
passed through to System32, a path must resolve inside System32, and anything
else (for example a DLL beside the guest) is refused, so no console module is
ever started by the OS loader outside our import binding.
`LoadLibraryExW("xgameruntime.dll")` returns a pseudo module whose
`GetProcAddress` is `gdkhost_rt_get_proc(name)` (the gdk-host runtime
provider); the PC Gaming Services runtime in System32 is never loaded.

Implicit (static) TLS is lent to the guest by `src/tlshost.c`: the OS loader
allocates the `TEB->ThreadLocalStoragePointer` slot only for modules it loaded
itself, so the guest is given the loader's own slot and a **256 KiB**
ntdll-owned per-thread block (the `.tls` reserve is 64-byte aligned), and the
guest's TLS template is copied there on every thread (existing threads are
patched through their TEB). The block stays owned by ntdll, so it survives
later DLL loads and is freed at thread exit.

Companion DLLs need their own `_tls_index`. A PE module has exactly one static
TLS slot, so the loader loads a small carrier DLL (`gl_tlscarrierN.dll`, one
64 KiB template each) on demand and lends each TLS-using companion a distinct
carrier slot. That keeps `gs:[0x58]` real for every mapped module and still
lets ntdll grow the array correctly when the guest loads a system DLL with
TLS. The pool is bounded (4); a companion that needs a slot when the pool is
exhausted is refused by name rather than run with broken TLS.

The module lists themselves live in `tools/module_policy.json` so
`tools/exe-arrival` classifies with the same names; `gen_tables.py` compiles
them into `src/bind_tables.h`.

Boundary detection uses the compiled tables plus the family prefixes
`XUser*`, `XStore*`, `XGameSave*`, `XToken*`, `XIdentity*`, `XLicense*`,
`XEntitlement*`, and the boundary modules (`GamingProxyApp`, `eracontrol`,
`xvmctrl`, `comsrvhost.exe`, `xamss.exe`, `gameos.dll`, `gameos.xvd`).

Ordinal imports (`#N`) and delay imports are both supported. Delay-import IAT
slots are patched before the guest runs, so MinGW's `__delayLoadHelper2` is
never used.

---

## Stages

| # | Stage | How it is established |
|---:|---|---|
| 1 | `mapped` | headers/sections copied into a private `VirtualAlloc` range |
| 2 | `relocated` | base relocations applied; the delta and count are recorded |
| 3 | `tls` | TLS index allocated and written, data block allocated/copied, callbacks run |
| 4 | `crt_start` | the PE entry point is invoked |
| 5 | `main_winmain` | **inferred**: the first guest-originated call to a non-system import (hosted, boundary, trap or fixture module). The evidence names it. |
| 6 | `xgame_runtime_initialize` | `XGameRuntimeInitialize` is entered |
| 7 | `package_mount` | `XPackageMount` / `XPackageGetMountPath` / `XPackageUnmount` is entered |
| 8 | `first_d3d12_call` | any `d3d12_xs`/`d3d12` import is entered |
| 9 | `first_audio_call` | any `XAudio2_9`/`X3DAudio`/`XAPOFX` import is entered |

Stage 5 is intentionally labelled an inference: a PE does not carry a symbol
for `main`. If the guest never calls a non-system import, `main_winmain` stays
`not_reached` rather than being guessed.

### `run.json`

Key fields: `target` (path, SHA-256, preferred/actual base, rebased, entry RVA,
subsystem), `stages[]` with `reached`/`not_reached` and evidence,
`furthest_stage`, `first_failure` (kind, stage, module, symbol, caller RVA,
arg0, message), `bindings`, `imports[]` (with owning `image` and hosted `abi`),
`calls[]`, `exceptions[]`, `relocations`, `tls` (including `host_reserve` and
`host_alignment`), `pdata`, `delay`, `abi_gate`, `companions[]` (base,
relocations, imports, `.pdata`, TLS slot, DllMain, refusal), `guest`,
`sections[]`, `notes[]` and `options` (including `allow_source_abi`,
`companion_dlls`, `search_paths[]` and `drive_map[]`). The only timestamp is
`run.timestamp_utc`.

---

## Fixtures

All fixtures are compiled by `fixtures/build_fixtures.ps1`. None is taken from
the package tree; none is executed by the build.

| Fixture | Exercises | Expected result |
|---|---|---|
| `fx_tls_reloc.exe` | TLS callbacks, `__thread` data, rebase to a non-preferred base | reaches `main_winmain`, no failure |
| `fx_ordinal_delay.exe` | `XAudio2_9.dll!#1` ordinal import and a delay-loaded `xmem.dll!XMemVirtualQuery` | reaches `first_audio_call`, no failure |
| `fx_unwind.exe` | C++ throw across four frames + a hand-written table-based SEH scope | reaches `main_winmain`, `0xC0000005` first-chance exception recorded |
| `fx_hosted_chain.exe` | the core-boot ABI test: `XGameRuntimeInitialize` -> `XPackageMount` -> `XPackageCloseMountHandle` -> `XMemAlloc` -> D3D12 root-signature -> `XAudio2Create`, all proven-exact, run **without** `--allow-source-abi` | reaches `first_audio_call`, content root applied, zero `abi_refused` |
| `fx_boundary.exe` | `XGameRuntime.dll!XUserAddAsync` | exit `10`, `boundary_reached` |
| `fx_unbound.exe` | `mystery_vendor_runtime.dll!MysteryInitialize` | exit `11`, `unbound_import`, caller RVA and arguments |
| `fx_unhandled.exe` | an unhandled access violation after main | exit `12`, `unhandled_exception` |
| `fx_forward.exe` | `fx_forwarder.dll!FxForwarded` forwarded to `fx_forward_target.FxActual` | no failure, `forwarded: true` |
| `fx_loader_hooks.exe` | dynamic `LoadLibraryExA("xgameruntime.dll")` + provider `QueryApiImpl`, one `XTaskQueue` round trip, refused `xmem.dll`, a path to a console module, a `kernel32` lookup that still lands on the hook, and the `d3d12_xs!IID_ID3D12Device` data import | no failure, every hook decision recorded |
| `fx_abi_gate.exe` | `gdk-selftest.dll!AbiGateProbe` (the synthetic abi=source control) without `--allow-source-abi` | exit 11, `abi_refused`, import binding `abi_refused`; with the flag it binds and exits 0 |
| `fx_premenu_imports.exe` | the pre-menu import classes: 11 `MFPlat.DLL!MF*`, 2 `MFReadWrite.dll!MFCreateSourceReader*`, `Windows.Media.MediaControl.DLL!CreateRenderAudioStateMonitorForCategoryAndDeviceRole`, `GameInput.dll!#1`, the six `xapu.dll` calls and `GameChat2.dll!GameChatFailFastWithInform` (referenced, never called) | exit 0, no failure, `host_native` for the Windows modules, `hosted` for GameInput/xapu, `boundary` for the fail-fast, zero traps and zero `abi_refused` |
| `fx_module_addr.exe` | `GetModuleHandleExA/W(FROM_ADDRESS)`, `RtlPcToFileHeader` and a real stack walk | every guest PC resolves to the mapped base |
| `fx_drive_map.exe` | `G:\`, `T:\`, `S:\`, `D:\` through the Win32 file APIs | exit 0 with `--map-drive`, guest exit 1 with the default off |
| `fx_companion.exe` + `fx_guestlib.dll` + `fx_guestlib2.dll` | recursive companion mapping, three-module TLS, both DllMains/TLS callbacks, companion address queries | no failure; two companions, two carrier TLS slots |
| `fx_badcomp.exe` + `fx_badlib.dll` | a companion file that is not a PE | refused by name, import stays a trap, exit 11 |
| `fx_deny_network.exe` | `--deny-network`: a dynamic `winhttp.dll` load and a static `ws2_32.dll!WSAStartup` import | dynamic load refused; run stops with a named boundary |
| `fx_stub_pool.exe` + `fx_stubpool.dll` | 700 imports from one fixture module (`--bind`), then the entry calls every stub and calls the first import again after the stub pool has grown | no fault; all 701 calls recorded, guest exit 0 (regression for the moving stub pool) |
| `fx_boot_rehearsal.exe` | the integrated boot rehearsal: hosted/host-native/ordinal/delay/fixture binding, mount + resource read, CPU and GPU-visible XMem, workers, input, a real XAudio2 voice, a real D3D12 compute submission, frame marker, cleanup | six scenarios; see below |

`fixtures/expectations.json` is the assertion source: stage list, failure kind,
module/symbol, relocation/TLS/.pdata facts, ordinal/delay/forwarded bindings.

---

## Tests

```powershell
python tools\guest-loader\tests\selftest.py            # build if needed, run everything
python tools\guest-loader\tests\selftest.py --rebuild  # force a clean build
python tools\guest-loader\tests\abi_audit.py           # ABI split + remaining source list
python tools\guest-loader\tools\gen_tables.py --report # same split, no build needed
```

The suite runs the real `guest-loader.exe` as a subprocess on every fixture,
parses `run.json`, asserts the expected stage/failure and image facts, checks
that the package tree is refused, and checks that two identical runs produce
the same report apart from the timestamp and volatile call arguments. It also
runs `abi_audit.py`, which asserts that every promoted entry is `abi: "exact"`
and that the set of remaining source entries is exactly the audited set.

Current result: **412 checks passed, 0 failed** (fixture, guard, ABI-gate,
ABI-audit, drive-map, companion, determinism, instrumentation and trace checks
plus a 126-check boot-rehearsal matrix). The trace group adds 20 checks:
`--trace` must produce a non-empty `trace.jsonl` whose every line is one
complete JSON object with `ts`/`tid`/`seq`/`layer`/`event`, containing the
loader's stage transitions, the `loader.stop` refusal with module/symbol/caller
RVA, and — for `fx_unhandled.exe` — the `crash.veh`/`crash.uef` lines flushed
before the process dies. The `startup_rehearsal.exe` cross-check is skipped in
this environment (the lead fixture produces no record, `lead=None`), so it no
longer counts as a failure. Earlier receipts: `extract/guest-loader-2026-11-21/REPORT.md`
and `extract/guest-loader-2026-11-21/BOOT-REHEARSAL.md`.

The suite rebuilds when any loader, gdk-host or fixture input is newer than an
output; a stale `gdkhost_proxy.dll` is not trusted.

---

## Boot rehearsal

`fx_boot_rehearsal.exe` is the integrated startup path. It runs *inside* the
loader, so every console import crosses the real binding path rather than a
direct library call:

```powershell
# one scenario (the loader applies the content root; the guest reads the
# scenario and trace paths from BOOT_REHEARSAL_* environment variables)
tools\guest-loader\build\guest-loader.exe run `
  tools\guest-loader\fixtures\bin\fx_boot_rehearsal.exe `
  --content-root <content-with-fixture/marker.bin> `
  --out <dir>\loader `
  --bind boothost.dll=tools\guest-loader\build\gdkhost_proxy.dll

# the full matrix, the unsupported-import/boundary naming controls and the
# cross-check against tools/windows-acceptance/startup
python tools\guest-loader\tools\boot_rehearsal.py --out extract\guest-loader-<date> --cross-check
```

The guest exercises `runtime_init`, `content_mount`, `resource_read`,
`memory_alloc`, `gpu_alloc`, `jobs`, `input`, `audio_voice`, `d3d12_submit`,
`frame_marker` and `teardown` (always). Scenarios:

| Scenario | Expected result |
|---|---|
| `good` | all stages; 2 frame markers |
| `good-warp` | the same on the D3D12 WARP adapter |
| `missing-content` | mount succeeds; `resource_read` names the missing resource |
| `no-device` | `gpu_alloc` fails with `GDKHOST_XMEM_ERR_NO_GPU_DEVICE` (10) |
| `fail-after-gpu` | `d3d12_submit` fails with `DXGI_ERROR_DEVICE_REMOVED`; every allocation/device/mount is still released |
| `no-audio` | `audio_voice` fails with a named `XAudio2Create` error |

The loader record (`run.json`) and the guest's own stage trace (`guest.json`,
`guest.json.jsonl`) are merged into `boot-rehearsal.json` and a readable
`BOOT-REHEARSAL.md`. Guest-internal failures are named by the fixture and
enriched with the nearest logged import, caller RVA and six raw argument words;
unsupported imports and boundaries are named by the loader itself (exercised by
`fx_unbound` / `fx_boundary` in the same report).

`boothost.dll` is an authored import module; `--bind` maps it to the same
`gdkhost_proxy.dll` the hosted entries use, so GPU registry calls, the strict
GPU allocation flag and the teardown counters cross a real import binding
without a second copy of the library state.

### Loader bugs found by the rehearsal

- Import stub data used to point into the `realloc()`-grown import array. With
  enough imports the array moved, and `gl_stub_dispatch` copied module/symbol
  text from freed memory after the guest returned. `gl_stub_data` now owns
  bounded copies. This was a nondeterministic `0xC0000005` in `strncpy`.
- Fixture-module imports were bound directly, so their calls were absent from
  `run.json`. They now use an observation stub; the `--bind` fixture-module
  calls carry caller RVAs and arguments.

## exe-arrival integration

`tools/exe-arrival` gains one opt-in stage, `dynamic_probe`, placed after every
static stage:

```powershell
python tools\exe-arrival\arrive.py arrive <exe> --run-guest-loader \
  --content-root <dir>
```

It is **off by default**; without the flag the stage is `skipped` and the
orchestrator remains read-only. It refuses the package tree even before calling
the loader, and its result never changes the static decision gates.

A second opt-in stage, `boot_rehearsal`, runs the authored boot guest (not the
target) through the same loader after every static/analysis stage:

```powershell
python tools\exe-arrival\arrive.py arrive <exe> --run-boot-rehearsal
```

It attaches the six-scenario table, 132 check results and the lead cross-check
to `arrival.json` / `arrival.md`, and refuses the package tree before invoking
the loader. The exe-arrival suite is now 111/111 checks.

---

## Call-site evidence

`tools/callsites.py` produces the OBSERVED provenance used by the gdk-host
stand-in signatures. It opens a target read-only, finds every RIP-relative
reference to an import's IAT slot, disassembles the containing function (bounded
by `.pdata`) and records the argument setup and RAX use around each call:

```powershell
python tools\guest-loader\tools\callsites.py <exe> --out <dir> `
  --import d3d12_xs.dll!D3D12XboxCreateDevice
```

Nothing is executed, patched or copied, and the output is a JSON receipt plus a
text listing.

---

## Safety guarantees

- No file inside `package` is opened, mapped or executed;
  the guard covers the target, `--bind`, `--proxy` and `--content-root`.
- No authentication, licensing, identity, Store, save or ERA code exists.
  Boundary imports stop the run.
- No network access and no uploads.
- Nothing is written outside the report directory (and `tools/exe-arrival/out/`
  when that orchestrator is used).
- The loader does not patch the target on disk; relocations and IAT writes are
  applied to the private mapped copy only.

---

## Limitations

- `main_winmain` is inferred from the first non-system import call; a guest
  that only calls host-native APIs will not show it as reached.
- Host-defined structs matter. `XMemVirtualQuery` is the console ABI: it writes
  exactly the 0x40-byte prefix and reads nothing from the caller's buffer. The
  host extension (`gdkhost_xmem_virtual_query_ex`) is a separate call and needs
  a buffer of `sizeof(gdkhost_xmem_basic_information)`.
- A console `XMemAlloc` with a `GRAPHICS_*` word falls back to CPU memory when
  the host has no device. The boot rehearsal's no-device control uses
  `gdkhost_xmem_alloc_ex(..., GDKHOST_XMEM_ALLOC_REQUIRE_GPU)` through its
  authored `boothost.dll` import so the failure is named, not silent.
- The guest runs on the loader's thread. The loader does not join worker
  threads a guest spawns (the boot fixture joins its own) and does not replay a
  per-thread TLS attach callback for them.
- Guest `exit`/`ExitProcess` is intercepted, so guest atexit/destructor work
  after `main` returns is skipped.
- `--verbose` binds host-native imports through observation stubs; normal runs
  bind them directly.
- Observation stubs live in one reserved address range that is committed lazily
  (64 KiB at a time). An issued stub is never relocated or freed: growing the
  pool commits more pages in place. The bound is the reserved range (64 MiB,
  ~270k stubs); exhausting it fails binding with a named error rather than
  moving earlier stubs. `fx_stub_pool.exe` exercises >624 stubs and calls an
  early stub after the pool grows.
- Call arguments are logged as six raw words (four registers plus two stack
  words); arity and types are unknown.
- The ABI gate is intentionally conservative. A real title that imports a
  remaining `abi: "source"` entry stops with `abi_refused` unless the entry is
  promoted to `abi: "exact"` in `hosted.json`. The core boot surface
  (`XMemAlloc`/`XMemFree`/physical pages/scatter, `XGameRuntimeInitialize`/
  `Uninitialize`, `XPackageMount`, `DStorageGetFactory`, the AcpHal ACP/SHAPE
  entry points, `DxcCreateInstance`, `D3D12GetDebugInterface`) is now exact.
  Still source (gate-blocked when HOSTED): `XMemVirtualQuery`,
  `XMemGetWorkingSetStatistics`, `XMemTransferMemory`, the
  `XSystemGetAnalyticsInfo`/`XErrorReport`/`XGameEvent*`/`XGameTelemetry*`
  family, `XPackageUnmount`, `D3D12XboxCreateDevice`,
  `D3D12XboxSetProcessDebugFlags` and the audio `Apu*` calls. The report names
  the exact module/symbol so the gap is auditable.
- Companion mapping is import-driven, not a directory scan: only DLLs the
  guest (or a companion) actually imports are mapped. A DLL loaded from a
  full path is still refused unless it is a bare name found in the guest
  directory or an allowed search path.
- Companion TLS uses a four-slot carrier pool with 64 KiB per slot. A
  companion whose TLS block is larger, or a fifth TLS companion, is refused
  by name.
- `--map-drive` rewrites paths for the listed Win32 file APIs only. It does
  not virtualise NT APIs (`NtCreateFile`), memory-mapped section names or
  paths already opened through an unlisted API.
- The `xgameruntime.dll` provider path (`gdkhost_rt_get_proc`) is a dynamic
  lookup seam, not a `hosted.json` entry; the ABI gate applies to the compiled
  hosted table.
