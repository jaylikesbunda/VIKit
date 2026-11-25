# VIKit `presentx-bridge`

This C11 library puts PC D3D12 textures on a Win32 window through a DXGI
flip-discard swap chain, or on an offscreen D3D12 target. It does not intercept
Xbox calls or interpret console structures. The test and demo frames are
self-authored; neither program loads a title or title assets.

**API version 2** adds a bridge-owned window thread with focus / minimise /
suspend state, per-frame receipts (counter, plane metadata, SHA-256,
non-black ratio, automatic PNG + `receipts.jsonl`), a structured trace hook
(compatible with `tools/runtime-trace`), and DRED device-removed diagnostics.
Version-2 fields are appended to `pxb_desc`; zero-initialise the struct.

## Build and repeat the checks

From this directory in PowerShell:

```powershell
.\build.ps1 -Compiler mingw
.\run_tests.ps1 -Compiler mingw -Frames 150 -Demo
.\build.ps1 -Compiler msvc
.\run_tests.ps1 -Compiler msvc -Frames 150
```

The build uses x64 MinGW-w64 GCC on PATH or the x64 MSVC C toolset, and Windows
SDK DXC (`-Dxc` overrides discovery). DXC compiles `shaders/pxb_blit.hlsl` into
embedded SM 6.0 DXIL at build time. No external SDK redistributable or runtime
shader compiler is needed. The outputs are `build/mingw/libpresentx_bridge.a`
and `build/msvc/presentx_bridge.lib`; consumers also link D3D12, DXGI, User32
and GDI32.

Install Windows **Graphics Tools** to run acceptance tests; they fail by
default if the D3D12 debug layer or the device's info queue is missing. Use
`-HeadlessOnly` on CI without an interactive desktop, `-Adapter warp` for
software rendering, or `-GpuValidation` for additional GPU-based validation.
`-Demo` runs a two-second authored animation after the tests and captures the
visible desktop bounds of the demo window, not just the GPU target. Keep the
window unobscured. Tests separately compare actual swap-chain backbuffer bytes
before DXGI Present, independent of desktop capture.

The optional trace library lives next door:

```powershell
cd ..\runtime-trace
.\build.ps1 -Compiler mingw
.\run_tests.ps1 -Compiler mingw
```

## Library and title integration

1. Include `include/presentx_bridge.h` and create one bridge per presentation
   stream with `pxb_create`. Pass the **underlying PC** device and its DIRECT
   queue, not Xbox or proxy interfaces. Initialize `desc.struct_size`, canvas
   dimensions, `format`, `buffer_count`, and flags; supply an HWND or pass
   `NULL` for a bridge-owned window. A caller-owned HWND must be pumped by
   its owner. Use `PXB_DESC_HEADLESS` without an HWND for offscreen rendering.
2. The proxy owns the Xbox ABI: decode PresentX at queue slot 30, validate
   the guest plane record/token/count/resource list, translate the resources
   to their actual PC objects, and map known source and destination rectangles.
   Infer neither the PC resource state nor a rect layout from unconfirmed
   console fields. Map legal blank presents to `pxb_present_planes(b, 0,
   NULL, 0)`. Submit title producers before the bridge on the same queue, or
   order work with PC queue fences. Supply the actual state of subresource 0
   **at execution time**; the bridge restores it. Route Xbox SignalX to the
   PC queue/fence in the proxy; the bridge's fences are private.
3. Planes are processed in order. A zero rect means the whole source or
   canvas; nonzero rects must be strictly in bounds. Same-family 1:1 opaque
   planes copy bits exactly; conversion, scale and optional alpha blending
   use the blit. The bridge retains submitted sources until its GPU fence.
   Call `pxb_wait_idle` if the caller needs explicit completion, and
   `pxb_destroy` before tearing down the queue/stream.
4. Map frame-event calls to `pxb_set_frame_interval` (microseconds),
   `pxb_schedule_frame_event` (origin offset), and `pxb_wait_frame_event`
   (timeout in milliseconds, increasing PC token). Use
   `pxb_get_frame_statistics` for bridge counters/QPC timestamps and the
   latest plane-0 token. The proxy still owns Xbox record layouts, timeout
   translation, output and flag validation, flip-event signaling, and any
   per-token history. A PC event ordinal is not a scanout confirmation.
5. For receipts opt in at creation (`PXB_DESC_ENABLE_READBACK`) and on the
   selected presents (`PXB_PRESENT_READBACK`). The synchronous receipt covers
   the raw backbuffer (including alpha), before monitor color management.
   `pxb_get_last_frame_hash` returns SHA-256 of tight rows;
   `pxb_get_last_frame_pixels` retrieves their bytes. For automatic per-frame
   receipts use `PXB_DESC_ENABLE_RECEIPTS` (section below).

## Bridge-owned window thread

When `desc.hwnd` is `NULL`, the bridge creates the window on a private thread
and pumps its message queue there. The guest render/main thread never calls
`GetMessage`/`PeekMessage` for that window and never dispatches its messages.
`pxb_destroy` posts a private shutdown message to the window thread, waits for
`WM_DESTROY`/`WM_QUIT`, and only then releases the swap chain. If the pump does
not stop within the timeout, it posts `WM_QUIT` and finally terminates the
thread with a logged warning. `pxb_present_planes` and `pxb_destroy` must not
be called from the window thread itself (the bridge rejects both with a
logged error instead of deadlocking).

Handled state (all transitions are logged and traced):

| message | effect |
|---|---|
| `WM_SETFOCUS` / `WM_KILLFOCUS` / `WM_ACTIVATE` | `PXB_WINDOW_STATE_FOCUSED`, focus counters |
| `WM_SIZE` (`SIZE_MINIMIZED`) | `PXB_WINDOW_STATE_MINIMIZED`; presents return `PXB_S_OCCLUDED` |
| `WM_POWERBROADCAST` (`PBT_APMSUSPEND` / `PBT_APMRESUMEAUTOMATIC`) | `PXB_WINDOW_STATE_SUSPENDED`; presents return `PXB_S_OCCLUDED` until resume |
| `WM_CLOSE` / `WM_ENDSESSION` | `PXB_WINDOW_STATE_CLOSE_REQUESTED`; presents return `PXB_E_WINDOW_CLOSED` |
| `WM_DISPLAYCHANGE` / `WM_DPICHANGED` | client size refreshed; next present resizes buffers |
| `WM_DESTROY` / `WM_QUIT` | pump exits, `PXB_WINDOW_STATE_THREAD_ALIVE` cleared |

`pxb_get_window_state` returns a snapshot (flags, client size, event counters,
dispatched message count) and is safe from any thread. For a caller-owned HWND
the bridge does not pump; `FOCUSED`/`MINIMIZED` are sampled and
`THREAD_ALIVE` is 0.

## Frame receipts

`PXB_DESC_ENABLE_RECEIPTS` implies `PXB_DESC_ENABLE_READBACK` and makes every
successful present synchronously read the raw backbuffer. It costs a GPU wait
and a full-frame CPU copy per present; enable it for first-run diagnostics,
not for shipping throughput.

`pxb_get_last_frame_receipt` returns:

* `frame_index` / `present_index` (1-based present counter, also
  `pxb_get_frame_counter`);
* target size, format, bytes per pixel;
* per-plane `src_format`, source dimensions, resolved `src_rect`/`dst_rect`,
  plane flags, `token`, and the chosen path (`COPY`, `BLIT`, `SKIPPED`);
* SHA-256 of the tight rows (same bytes as `pxb_get_last_frame_hash`);
* `nonblack_pixels`, `total_pixels` and `nonblack_ratio` over the whole
  target. A pixel is non-black when any RGB channel is non-zero; alpha is
  ignored and letterbox bars count as black;
* `png_written` and `png_path`.

With `desc.receipt_dir` set, the bridge creates the directory and writes:

* `frame-NNNNNN.png` for the first non-black frame and, when
  `receipt_png_every = N > 0`, also for every presented frame whose
  `frame_index % N == 0` and whose content is non-black. Black frames never
  produce a PNG. PNGs are RGBA8, top-down, sRGB-encoded from FP16 targets.
* `receipts.jsonl`, one line per captured frame with the same fields plus the
  PNG path. It is appended and flushed per line.

`pxb_get_last_frame_receipt` is also valid after an explicit
`PXB_PRESENT_READBACK` present even when automatic receipts are off.

## Structured trace hook

`desc.trace_fn` receives `(user, layer, event, caller_address, detail)` for
create/destroy, present/occluded/fail, resize, window focus/minimise/suspend/
resume/close/display-change/thread start+exit, receipt PNG writes, and
device-removed/DRED reports. `caller_address` is the return address of the
public `pxb_*` caller when the compiler provides it. The callback may run on
the render thread and on the window thread, so it must be thread-safe and must
not re-enter the bridge.

`tools/runtime-trace` exposes `rt_pxb_event` with exactly this signature:

```c
d.trace_fn = rt_pxb_event;
d.trace_user = trace;          /* rt_trace* */
```

That yields `trace.jsonl` with timestamp, thread id, layer, event, module and
caller RVA. Destroy the bridge before destroying the trace.

## DRED / device-removed diagnostics

Enable DRED process-wide **before creating the D3D12 device**:

```c
pxb_enable_dred_settings(1 /* auto breadcrumbs */, 1 /* page fault */);
/* create the PC device, then ... */
d.flags |= PXB_DESC_ENABLE_DRED;
```

`PXB_DESC_ENABLE_DRED` makes the bridge query
`ID3D12DeviceRemovedExtendedData` (and `...Data2` when available). On a
device-removal present/fence failure it logs and traces the removed reason,
faulting GPU virtual address, DRED device state, page-fault flags, breadcrumb
nodes (command count, completed count, first/last breadcrumb op, command-list
and queue debug names) and existing/recently-freed allocation nodes.

`pxb_get_dred_report` returns the same data on demand and is safe to call from
a proxy when its own call fails; it returns `PXB_E_NO_DRED` if the bridge was
not created with `PXB_DESC_ENABLE_DRED`, and `available = 0` if the runtime
does not expose the DRED interface. Settings are not retroactive: enabling
them after device creation only affects devices created later.

## Exact PC resource state contract

* `pxb_plane.src_state` is the state of **subresource 0 at execution time**,
  on the same PC DIRECT queue used by the bridge. It is not the state at
  submission time and not an Xbox state value.
* The bridge may transition the source to `COPY_SOURCE` or
  `PIXEL_SHADER_RESOURCE` and always returns it to exactly `src_state` before
  the command list is closed. It never leaves a source in a transient state.
* If `src_state` already contains the needed read bits (`COPY_SOURCE` for a
  copy, `PIXEL_SHADER_RESOURCE` for the blit), the bridge does not add a
  barrier; otherwise it transitions from the supplied state.
* The caller owns all other synchronization: producers must finish before the
  bridge command list executes, and consumers must wait for the bridge's
  queue/fence. The bridge's own fence is private.
* Sources are retained (`AddRef`) until the bridge fence for that frame slot
  completes, so the caller may release its reference after
  `pxb_present_planes` returns.
* A zero rect expands to the whole source/canvas. Nonzero rects must satisfy
  `0 <= left < right <= width` and `0 <= top < bottom <= height`; the bridge
  rejects anything else before recording GPU work.
* Same-family, same-size, opaque planes use `CopyTextureRegion` and are bit
  exact. Scale, cross-family conversion and blending use the blit shader and
  read the source through an SRV. A resource with
  `D3D12_RESOURCE_FLAG_DENY_SHADER_RESOURCE` is therefore rejected when the
  requested operation needs the blit.
* The target/backbuffer is transitioned from `COMMON`/`PRESENT` to
  `RENDER_TARGET`, cleared to opaque black, composed, optionally copied to
  the readback buffer, and returned to `COMMON`/`PRESENT` before Present.
* Readback (`PXB_PRESENT_READBACK` or receipts) waits for the frame fence and
  maps the READBACK heap; the returned pixels are the raw target format,
  tight rows, before monitor color management.
* Mip 0 of single-sample non-array `TEXTURE2D` resources only. No MSAA
  resolve, arrays, multi-view, cross-adapter or cross-queue state tracking.

## Color, test tolerance and limits

- Source formats: RGBA8 and BGRA8 UNORM and sRGB, RGB10A2 UNORM, and RGBA16F
  (corresponding typeless families use the documented default interpretation).
  Targets: RGBA8/BGRA8 UNORM, RGB10A2 UNORM, RGBA16F. The SDR integer formats
  carry sRGB-encoded display values and FP16 carries linear values. The shader
  applies the sRGB transfer only on integer/FP16 boundaries; HDR10/PQ, HDR
  metadata and tone mapping are not implemented. Integer-target blend and
  bilinear filtering operate on signal values, not linear light.
- Exact comparisons for copies, same-depth opaque swizzles and blank
  (opaque black). Cross-depth UNORM comparisons permit 1 LSB, including 1
  step for 2-bit destination alpha. FP16→UNORM permits 1 step for 8-bit or
  2 steps for 10-bit RGB (1 for 2-bit alpha). UNORM→FP16 permits
  `0.002 * max(1, abs(expected))`. Blended/filtered tests use up to 2 integer
  steps (1 for 2-bit alpha), or `0.003 * max(1, abs(expected))` for FP16.
  The RTX and WARP hardware rounding of 2-bit alpha can differ near a
  quantization boundary; copy comparisons still permit no difference.
- Up to eight planes, mip 0 of single-sample non-array textures, same PC
  device. No MSAA resolve, arbitrary resource formats, multi-view, cross-node
  queue support or console ABI parsing. Caller owns resource synchronization
  and state tracking, including cross-queue work.
- Windowed output aspect-fits the original canvas. Client resize is applied on
  the next present; minimized/suspended windows return an occlusion status.
  Recreate after a fatal resize/GPU submission failure. Attempted presentation
  and GPU composition are not proof of monitor scanout.
- QPC pacing is advisory, not a hard real-time deadline or display-derived
  clock. It measures software events and host present-call timestamps. Vsync
  and OS scheduling affect the measured intervals.
- Receipt PNGs use stored (uncompressed) deflate to avoid a zlib dependency;
  they are diagnostics, not a shipping capture path. Receipts add one GPU
  wait and one full-frame copy per present.
- DRED settings must be enabled before device creation. The bridge reads DRED
  output; it cannot retroactively enable it.

## Tests added for diagnostics

`pxb_tests.exe` (headless unless noted):

| test | what it proves |
|---|---|
| `diag.receipt.basic` | frame counter, plane format/rect/path, SHA-256 equality with `pxb_get_last_frame_hash`, first non-black PNG, `receipts.jsonl` |
| `diag.receipt.every_n` | PNG at frame 1 and every Nth non-black frame only; black frames never write |
| `diag.receipt.black_negative` | blank presents and a fully black source give ratio 0 and no PNG; a later non-black frame does write |
| `diag.trace.events` | create/present/destroy events, non-zero caller address, receipt fields in `detail` |
| `diag.dred.report` | DRED report query, removed reason, page-fault VA field, bad `struct_size` |
| `diag.dred.device_removed` | a child process creates a private device, removes it with `ID3D12Device5::RemoveDevice`, and verifies the report shows the removed reason and page-fault VA field (breadcrumbs describe outstanding work, so zero nodes after a completed frame is expected) |
| `diag.dred.not_enabled` | `PXB_E_NO_DRED` without the flag |
| `diag.window.pump` | window thread id differs from the test thread, `SendMessageTimeout(WM_NULL)` is answered, focus/minimise/suspend/resume state, occlusion returns, window destroyed |
| `diag.window.shutdown` | `WM_ENDSESSION` sets the close flag, presents stop, `pxb_destroy` from another thread stops the pump and destroys the window |
