# runtime-trace

Crash-safe streaming JSONL trace for first-run and presentation diagnostics.
Clean-room C11; no external code, no COM, no D3D12 dependency.

## Build and test

From this directory in PowerShell:

```powershell
.\build.ps1 -Compiler mingw
.\run_tests.ps1 -Compiler mingw
.\build.ps1 -Compiler msvc
.\run_tests.ps1 -Compiler msvc
```

Outputs: `build/mingw/libruntime_trace.a` and
`build/msvc/runtime_trace.lib`; tests write their JSONL files under
`build/out/` (or `--out DIR`).

## One line per event

```
{"ts":"2026-01-02T03:04:05.678Z","qpc":1234567,"uptime_ms":12.345,
 "tid":4242,"seq":7,"layer":"devicex-proxy","event":"present",
 "module":"guest.exe","rva":"0x1a2b","detail":"..."}
```

* `ts` is UTC with milliseconds; `qpc` and `uptime_ms` come from
  `QueryPerformanceCounter`.
* `tid` is the emitting Win32 thread id.
* `layer` and `event` are short identifiers chosen by the caller.
* `module` + `rva` are present when the caller address resolves inside a
  loaded module (caller return address captured automatically).
* `detail` is an escaped, bounded string.  `rt_event_json` adds a
  `"data":{...}` object whose body the caller must keep valid JSON.
* `seq` is a process-wide monotonic counter for integrity checks.

## Crash safety

* One Win32 append handle (`FILE_APPEND_DATA`) per trace; no CRT buffering.
* Each complete line is written with a single `WriteFile` while holding an
  SRW lock, so a crash loses at most the line in flight.
* `rt_flush` pushes the OS cache to disk.
* `RT_FLAG_FLUSH_EACH_EVENT` flushes after every line.
* A worker thread (`flush_interval_ms` or `rt_start_worker`) flushes
  periodically and once more on `rt_stop_worker` / `rt_destroy`.
* `rt_install_crash_handlers` installs a vectored exception handler (VEH,
  first chance) and an unhandled exception filter (UEF, last chance).  Both
  write a `crash.veh` / `crash.uef` line with the exception code and address,
  flush synchronously, and then continue normal exception processing.  The
  crash path never allocates, never calls the sink, and falls back to a direct
  write if the SRW lock is already held by the faulting thread.
* Only one trace owns the process-wide handlers at a time; installing another
  trace re-points them.

## API

```c
#include "runtime_trace.h"

rt_config c = {0};
c.struct_size = sizeof c;
c.path = "trace.jsonl";
c.default_layer = "devicex-proxy";
c.flags = RT_FLAG_INSTALL_VEH | RT_FLAG_INSTALL_UEF | RT_FLAG_APPEND;
c.flush_interval_ms = 250;

rt_trace* t = NULL;
if (SUCCEEDED(rt_create(&c, &t))) {
    rt_eventf(t, "devicex-proxy", "presentx.decode", "slot=%u token=%llu",
              30u, token);
    /* ... */
    rt_destroy(t);            /* stops the worker, writes trace.stop, flushes */
}
```

Process-wide convenience:

```c
rt_global_init(&c);
rt_geventf("guest-loader", "module.load", "name=%s base=%p", name, base);
rt_global_shutdown();
```

Other helpers: `rt_event`, `rt_event_at`, `rt_eventf_at`, `rt_event_json`,
`rt_flush`, `rt_get_stats`, `rt_module_rva`, `rt_install_crash_handlers`,
`rt_uninstall_crash_handlers`, `rt_crash_handlers_installed`.

## presentx-bridge adapter

`rt_pxb_event` has exactly the signature of `pxb_trace_fn`:

```c
void rt_pxb_event(void* user, const char* layer, const char* event,
                  uint64_t caller_address, const char* detail);
```

so a bridge can be created with:

```c
d.trace_fn = rt_pxb_event;
d.trace_user = trace;
```

and no adapter code is needed.  The bridge passes its public caller's return
address, so `module`/`rva` identify the guest or proxy frame that called
`pxb_present_planes` / `pxb_create`.

## Consumers in this tree

Two layers link this library and both open `RUNTIME_TRACE_PATH` with
`RT_FLAG_APPEND`, so their events interleave in one `trace.jsonl`. Each line is
a single `WriteFile` on a `FILE_APPEND_DATA` handle, so the interleaving is
whole-line.

| consumer | how it is built | events |
|---|---|---|
| `tools/guest-loader` (`src/gltrace.c`) | `build.ps1` compiles `src/runtime_trace.c` into `guest-loader.exe` with `-DGL_HAVE_RUNTIME_TRACE=1` | `loader.start`, `loader.stage`, `guest.run`, `guest.return`, `loader.stop`, `report.written`, `crash.veh`, `crash.uef`, `loader.stop.worker`, `loader.stop.early`, `loader.end` |
| `tools/devicex-proxy` (`src/devicex_proxy.c`) | `-DDEVICEX_HAVE_RUNTIME_TRACE=1`; guest-loader's `build.ps1` compiles it into `gdkhost_proxy.dll`, this tree's `build.ps1` compiles it into the acceptance binary | `proxy.create`, `slot.refuse`, `slot.translate`, `pso.create`, `pso.miss`, `cmdlist.execute`, `presentx.present`, `presentx.refuse`, `presentx.occluded`, `device.removed`, `proxy.destroy` |

`guest-loader --trace <path>` opens the file first (it runs before the proxy
DLL is loaded) and puts the absolute path in `RUNTIME_TRACE_PATH`; the proxy
then appends. The loader owns the process-wide VEH/UEF and calls `rt_flush()`
from both, and every `TerminateProcess` path flushes first; the proxy does not
install handlers, so the loader's report-on-crash chain is untouched.

`runtime_trace.c` is C11 (`_Thread_local`), so a C++ build must compile it as a
separate C object — `tools/devicex-proxy/build.ps1` does exactly that for the
g++ acceptance binary.

## Tests

`rt_tests.exe` covers:

| test | what it proves |
|---|---|
| `trace.concurrent` | 4 threads x 250 events: exact line count, every line is a complete JSON object |
| `trace.worker_flush` | events are visible while the trace is alive (worker flush) |
| `trace.flush_on_stop_and_destroy` | worker stop + destroy leave all lines on disk |
| `trace.escaping` | quotes, backslashes, newlines and tabs stay inside one JSONL line |
| `trace.crash_flush` | a child process raises an exception; VEH and UEF lines are flushed before exit |
| `trace.module_rva` | a code address resolves to a module basename and non-zero RVA |
| `trace.pxb_adapter` | the `pxb_trace_fn`-shaped adapter writes a bridge event |
| `trace.global_api` | `rt_global_init` / `rt_geventf` / `rt_global_shutdown` |
| `trace.bad_struct_size`, `trace.stats_bad_size`, `trace.stats` | argument validation and counters |

## Limits

* JSONL only; no rotation, compression or network sink.
* `detail` and `data` are bounded (512 bytes each); a line that would overflow
  is replaced with a `trace.overflow` fallback line.
* The crash handler writes one line; it does not walk stacks or dump memory.
* `FlushFileBuffers` protects against process crash, not power loss or
  filesystem corruption.
