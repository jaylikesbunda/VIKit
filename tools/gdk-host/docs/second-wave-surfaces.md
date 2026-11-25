# Second-wave host surfaces (passes 3-4)

This note records the 2026-11-24 passes over the surfaces that were either
unsafe, unproven or simply missing. Pass 4 adds the host `IGameInput` live
readings and demotes the last three HOSTED/source entries to REFUSED. It is a
provenance and trap list, not a fidelity claim about the console. Everything
here is covered by `tests/gdkhost_extras_test.c` (173 checks) plus the
assertions added to `tests/hosttest.c`, and by the GPU round-trip in
`tests/xmem_gpu_test.cpp` on hardware and WARP.

## 1. `XMemGetWorkingSetStatistics`: the 0xC0-into-0x80 overrun

**Trap found.** `gdkhost_xmem_get_working_set_statistics()` is the console ABI
(`BOOL(DWORD, PXMEM_WORKING_SET_STATISTICS)`), and the guest buffer is 0x80
bytes: the recovered field set ends at `cpu_pte` (+0x78..+0x7F), which is where
the observed call sites' 0x90-byte stack reservation leaves the NDA tail. The
host struct is 0xC0 bytes, and the old code did `memset(statistics, 0,
sizeof(*statistics))` — 0x40 bytes past the guest buffer, on the guest's stack.

**Fix.**

* `GDKHOST_XMEM_WORKING_SET_CONSOLE_SIZE` = 0x80, asserted at compile time to be
  `offsetof(gdkhost_xmem_working_set_statistics, flags_used)` and to be a
  prefix of the 0xC0-byte host struct.
* `gdkhost_xmem_get_working_set_statistics()` fills a local 0xC0-byte scratch
  and copies exactly 0x80 bytes. It reads **nothing** from the guest buffer, so
  an uninitialised console buffer is accepted (the old tag check could reject a
  guest that never zeroed it).
* New bounded form
  `gdkhost_xmem_get_working_set_statistics_ex(flags, stats, buffer_size)`:
  writes `min(buffer_size, sizeof(struct))`, refuses `buffer_size < 0x80` with
  `GDKHOST_XMEM_ERR_NOT_OWNED`, and only validates `struct_size`/`version` when
  the caller can hold the whole structure (i.e. when the host extension is
  actually written).
* `selftest.c`, `hosttest.c` and `xmem_gpu_test.cpp` now use the `_ex` form
  wherever they read the host extension (`flags_used`, `partitions_available`,
  the v2 GPU fields), which live past 0x80.
* `maps/hosted.json` promotes the symbol to `abi: "exact"`: the call ABI is
  public, the struct is passed by pointer, and the write is now bounded.

**Remaining trap.** The NDA tail past +0x7F is never written, and the exact
meaning of unknown flag bits (bit 29 in FSR4's 0x20000001) is still unknown;
they are preserved in `flags_used` and otherwise ignored.

## 2. The audited unrecovered entry points

| Entry | Verdict | What changed |
|---|---|---|
| `XMemVirtualQuery` | **safe, promoted to `exact`** | Already wrote a strict 0x40-byte prefix; the host extension is only written when `buffer_size >= sizeof(struct)`. Added a test for a 0x50-byte buffer (still stops at 0x40). The NDA tail (`TagFourCC`/`TagCode`) reads as zero |
| `XMemTransferMemory` | **demoted `HOSTED` → `REFUSED`** | No public signature: `UINT` vs `SIZE_T` and the return type are unknown. The import binding is now `gdkhost_refuse_xmem_transfer_memory(void)`, a no-argument `E_NOTIMPL` stub safe for any arity. `gdkhost_xmem_transfer_memory` stays a diagnostic `(kind, bytes)` recorder and is still tested with `(0, 0x4000000)` and `(0xFFFFFFFF, 0xFFFFFFFFFFFFFFFF)` |
| `XErrorReport` | **demoted `HOSTED` → `REFUSED`** | The second parameter is an unrecovered shape. The import binding is now `gdkhost_refuse_xerror_report(void)` (`E_NOTIMPL`, no argument touched). The diagnostic `gdkhost_xerror_report` still reads its context through `gdkhost__safe_string()`, which walks readable pages with `VirtualQuery` and stops at the first non-readable page, so a non-string argument is logged as `<unreadable>` instead of faulting. Tests pass `NULL`, `0x10` and a `PAGE_NOACCESS` reservation |
| `XPackageUnmount` | **demoted `HOSTED` → `REFUSED`** | Not a public GDK name. The import binding is now `gdkhost_refuse_xpackage_unmount(void)` (`E_NOTIMPL`, no argument touched). The diagnostic `gdkhost_xpackage_unmount` only compares the handle against its own table (`handle_index` range check) — a foreign pointer is a no-op. Tested with `NULL`, a stack address and `0x1234` |
| `XGameEvent*` | **demoted `HOSTED` → `REFUSED`** | The wildcard binding guessed `(const char*, const char*)` and dereferenced the argument registers. Replaced by `gdkhost_refuse_xgame_event_family(void)`, a no-argument `E_NOTIMPL` stub that is safe for any arity |
| `XGameTelemetry*` | **demoted `HOSTED` → `REFUSED`** | Same hazard, same no-argument `E_NOTIMPL` stub |

`gdkhost_xgame_event_emit()` / `gdkhost_xgame_telemetry_event()` remain as
documented *host* diagnostics (not import bindings) and are now bounded too, as
is `gdkhost_xgame_event_write()`'s JSON summary.

## 3. XMem GPU staging amplification, lazy readback, dirty pages

**Trap found.** The staging backend allocated three full-size resources per
allocation (DEFAULT-heap resource + upload mirror + readback mirror) and mapped
the upload and readback resources permanently for the lifetime of the block:
3x the requested bytes, resident forever.

**Fix.**

* The CPU pointer is now a private `VirtualAlloc(MEM_COMMIT|MEM_RESERVE|
  MEM_WRITE_WATCH)` region. The per-allocation upload and readback resources are
  gone.
* One **shared** upload buffer and one **shared** readback buffer live in the
  device state, grow on demand (64 KiB granularity) and are mapped only while a
  flush/refresh runs (`scratch_ensure_locked` / `scratch_unmap_locked`). No
  permanent mapping is kept.
* Resident cost is therefore `resource + CPU mirror` = **2x** instead of 3x;
  `committed_bytes` reports it and a test asserts
  `2x <= delta < 3x`.
* `gdkhost_xmem_gpu_flush()` copies only the pages the CPU dirtied:
  `GetWriteWatch(WRITE_WATCH_FLAG_RESET)` yields 4 KiB page runs, which are
  trimmed to the user range, merged into contiguous runs, aligned to the 512-byte
  `CopyBufferRegion` requirement and staged one by one. An idle flush copies
  nothing.
* Whole-resource fallback: when `MEM_WRITE_WATCH` was refused by the OS, or
  `GetWriteWatch` fails, the flush copies the whole allocation and bumps
  `whole_resource_flushes`.
* `gdkhost_xmem_gpu_flush_dirty_all()` is the **ExecuteCommandLists commit
  point**: it flushes every staging allocation whose resource is in `COMMON` or
  `COPY_DEST`. `gdkhost_xmem_gpu_resolve()` also flushes the allocation it
  resolves (that is the moment a D3D layer records the resource), and never
  touches a resource the caller left in a UAV/RT state.
* `gdkhost_xmem_gpu_refresh()` copies into the CPU mirror through the shared
  readback scratch and then `ResetWriteWatch`es the refreshed range, so GPU data
  is not echoed back as a CPU write on the next flush.
* A fresh staging allocation `memset`s its CPU mirror to zero and then
  `ResetWriteWatch`es the whole mirror. The `VirtualAlloc` pages and the
  committed D3D12 resource are already zero, so the first flush does not
  upload zero pages the CPU never really changed.
* `gdkhost_xmem_gpu_info.staging_resource` / `staging_size` are now `NULL` / 0
  for the staging backend: there is no per-allocation mirror to report.
* `gdkhost_xmem_gpu_dirty_stats()` exposes (dirty flushes, 4 KiB pages copied,
  whole-allocation flushes) for tests and diagnostics.

`xmem_gpu_test` stays green on the RTX 3060 and on WARP (57 / 56 checks).

**Remaining trap.** A partial `gdkhost_xmem_gpu_flush(ptr, n)` still flushes
*all* dirty pages of that allocation (resetting the watch for a subset would
silently drop the other pages). The range arguments are advisory for the staging
backend. A CPU-visible custom heap (ReBAR) is unaffected — it needs no copy.

## 4. `XPersistentLocalStorage*` — six exact functions

SOURCED from `learn.microsoft.com/gaming/gdk` reference
`system/xpersistentlocalstorage` (gdk-2510 / gdk-2604 / gdk-2610):

```c
HRESULT XPersistentLocalStorageGetPathSize(size_t* pathSize);
HRESULT XPersistentLocalStorageGetPath(size_t pathSize, char* path, size_t* pathUsed);
HRESULT XPersistentLocalStorageGetSpaceInfo(XPersistentLocalStorageSpaceInfo* info);
HRESULT XPersistentLocalStorageMountForPackage(const char* packageIdentifier,
                                               XPackageMountHandle* mountHandle);
HRESULT XPersistentLocalStoragePromptUserForSpaceAsync(uint64_t requestedBytes,
                                                       XAsyncBlock* asyncBlock);
HRESULT XPersistentLocalStoragePromptUserForSpaceResult(XAsyncBlock* asyncBlock);
```

`XPersistentLocalStorageSpaceInfo` is public: four `uint64_t`
(`availableFreeBytes`, `totalFreeBytes`, `usedBytes`, `totalBytes`) = 32 bytes.

Backing (`src/xpersistentlocalstorage.c`):

* Root: `%LOCALAPPDATA%\gdkhost\pls`, overridable with `GDKHOST_PLS_ROOT` or
  `gdkhost_pls_set_root()`.
* Provisioning is **checked, not assumed**: the directory must exist or be
  creatable, a probe file must be written, read back and deleted (so a read-only
  or policy-blocked location is refused), and `GetDiskFreeSpaceExW` must report
  **>= 2 GiB** free (`GDKHOST_PLS_MIN_FREE_BYTES`), else
  `HRESULT_FROM_WIN32(ERROR_DISK_FULL)`.
* `GetPath` on a short buffer returns
  `HRESULT_FROM_WIN32(ERROR_INSUFFICIENT_BUFFER)` — the documented PC behaviour.
* `GetSpaceInfo`: `usedBytes` is the recursive size under the root,
  `totalFreeBytes` is the volume free space, `availableFreeBytes` is
  `min(total - used, volume free)`.
* `MountForPackage`: only the local title's PLS exists, so a foreign identifier
  gets `HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND)` (the documented "no PLS for
  that title"); the local identifier mounts the PLS directory through the normal
  `XPackageMount` path so `XPackageCloseMountHandle` releases it.
* `PromptUserForSpaceAsync/Result`: PLS is documented as not implemented on PC
  and the prompt always returns `E_ABORT` on streaming servers. The host
  completes the XAsync block immediately with `E_ABORT`; no shell UI is opened.

**Lost:** console encryption, tamper resistance, the guaranteed provisioning
(the 2 GiB check can still fail later), and cross-title shareable PLS.

## 5. Anaconda Advanced title profile

`src/xtitleprofile.c` + `gdkhost/xtitleprofile.h` record the console model
explicitly instead of inheriting the PC's:

| Field | Value |
|---|---|
| name | `Anaconda-Advanced` |
| memory class | Advanced, **13.5 GiB** (`13824 MiB = 14495514624` bytes) |
| CPU view | **7 cores / 14 SMT threads** |
| locale | `en-US` |
| launch chunks | **1000..1014** and **3000..3009**, launch marker **3009** |

Applying it (`gdkhost_title_profile_apply(NULL)` for the default) wires it in:

* `gdkhost_get_xbox_topology()` reports the profile's cores/threads, still
  **clamped to what the host really has** (`profile_applied` is set, and a
  6-core/12-thread PC reports 6c/12t — never a claim it cannot honour).
  `gdkhost_cpu_topology` grew a `profile_applied` field (version 2).
* `gdkhost_xpackage_get_user_locale()` returns `en-US`.
* `gdkhost_xpackage_find_chunk_availability()` marks chunk selectors inside the
  launch set Ready and everything else `UNAVAILABLE`. Without a profile a
  complete local mount is Ready for every chunk (the old behaviour).
* `gdkhost_xmem_set_title_budget()` caps the CPU arena at 13.5 GiB
  (`GDKHOST_XMEM_ERR_BUDGET` past it); clearing the profile lifts the cap.
  `gdkhost_xmem_get_title_budget()` reports used/limit.

**Remaining trap.** The 13.5 GiB cap is a title-memory model, not a
console-accurate allocator: the host arena is one VirtualAlloc per block, so
fragmentation and the GPU pool are not modelled. The CPU view cannot exceed the
host's real cores/threads.

## 6. Live input: XInput + keyboard fallback

`src/xinput_bridge.c` gains a live poll:

1. XInput slots 0..3 in order; the first slot returning `ERROR_SUCCESS` wins
   (`source = XINPUT`, with its packet number and full pad state).
2. Otherwise, if the fallback is enabled, `GetAsyncKeyState` samples only the
   mapped keys and translates them (`source = KEYBOARD`):
   `W`/`Up` → D-pad up + `thumb_ly = +32767`, `S`/`Down` → down,
   `A`/`Left` → left, `D`/`Right` → right, `Enter` → A, `Esc` → B,
   `Space` → X.
3. Otherwise `source = NONE`, `connected = 0` — no state is invented.

`gdkhost_input_translate_keys()` is a pure function and is unit-tested for every
key; `gdkhost_input_force_keyboard_for_test()` lets the suite assert the
fallback without a physical keyboard; `gdkhost_input_set_keyboard_fallback()`
turns it off.

`src/gameinput_host.c` now builds the public `IGameInput` /
`IGameInputReading` vtables (GameInput.h slot order and IIDs). `GameInputCreate`
returns that host object:

* `IGameInput::GetCurrentReading()` calls the same `gdkhost_input_poll()` and
  returns a reading tagged `Gamepad` (XInput) or `Keyboard|Gamepad` (fallback).
* `IGameInputReading::GetGamepadState()` maps the polled pad to the public
  `GameInputGamepadState`: XInput bits to `GameInputGamepadButtons`, triggers
  to 0..1 and sticks to -1..1.
* With no controller and no held key the reading reports kind 0 and
  `GetGamepadState()` returns false; nothing is invented.
* Every other method returns `E_NOTIMPL` / false / 0 and never writes through a
  caller pointer. Raw System32 forwarding stays
  `gdkhost_gameinput_create_system()`.

**Remaining trap.** GameInput device enumeration, callbacks, raw reports,
mouse/keyboard/motion arrays and temporal/next/previous readings are not
implemented. The keyboard mapping is a fixed convenience table, not a console
pad, and `GetCurrentReading` does not filter by the requested `GameInputKind`
(it reports what the poll actually produced).

## 7. combase `RoGetActivationFactory` / `RoActivateInstance` for vccorlib140

`src/roactivation.c` installs an all-or-nothing detour on both combase entry
points:

* Class names containing `vccorlib` or `Microsoft.VCLibs` (case-insensitive) are
  answered by the host.
* If the title has **already loaded** `vccorlib140.dll` and it exports
  `DllGetActivationFactory`, that real factory is called and returned unchanged
  ("resolve cleanly"). The module is never loaded by the host: injecting a C++/CX
  runtime the title did not ask for, and calling an uninitialised copy's
  factory, is not safe.
* Otherwise `*factory = NULL` and `CLASS_E_CLASSNOTAVAILABLE` ("fail closed").
  `RoActivateInstance` then uses the real `IActivationFactory::ActivateInstance`
  (vtable slot 6) only when a real factory was obtained.
* Every other class name is forwarded to the original combase code through a
  trampoline.

Installation is deliberately conservative:

* Only `%SystemRoot%\System32\combase.dll` is touched.
* A target is patched only when every instruction in its first >= 12 bytes is a
  whitelisted, relocatable form; a RIP-relative `mov` is rebased into a
  trampoline allocated within +/-2 GiB of the target. Anything else refuses with
  `E_NOTIMPL` and leaves combase byte-for-byte untouched.
* Both targets must patch, or the first is rolled back: a half-installed detour
  never exists.
* `gdkhost_ro_activation_uninstall()` restores the saved prologue;
  `gdkhost_ro_activation_get_stats()` exposes hook/call counters.

On this host both prologues are patchable (`40 53 55 56 57 41 56 48 83 EC 70 48
8B 05 ...` and `48 89 5C 24 18 48 89 74 24 20 57 48 83 EC 40 ...`), so the
detour installs, fails closed for an unregistered vccorlib class, and
uninstalls cleanly.

The detour is opt-in: `gdkhost_ro_activation_install()` can be called directly,
or `XGameRuntimeInitialize()` installs it when `GDKHOST_RO_ACTIVATION=1` is set
in the environment (and the final `XGameRuntimeUninitialize()` removes it).
Patching combase is process-wide and invasive, so it never happens implicitly.

**Remaining trap.** The detour owns only the two combase entry points; an
in-process `RoGetActivationFactory` copy elsewhere, or `RoOriginateError`-style
paths, are untouched. A class the real vccorlib140 factory rejects is still a
hard `CLASS_E_CLASSNOTAVAILABLE` for the title.
