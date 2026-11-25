# devicex-proxy integration contract (presentx-bridge v2)

This document is the hand-off for `tools/devicex-proxy`.  Nothing in
`devicex-proxy`, `guest-loader`, `gdk-host`, shader tools or the public tree
was modified.  The proxy keeps owning the Xbox ABI and calls the PC-typed
bridge API below.

## 1. Trace

`tools/runtime-trace` is a separate static library.  Build it first:

```powershell
cd tools\runtime-trace
.\build.ps1 -Compiler mingw      # or msvc
```

Include `runtime_trace.h` and create one trace per process (or per run):

```c
rt_config tc = {0};
tc.struct_size = sizeof tc;
tc.path = "trace.jsonl";
tc.default_layer = "devicex-proxy";
tc.flags = RT_FLAG_INSTALL_VEH | RT_FLAG_INSTALL_UEF | RT_FLAG_APPEND;
tc.flush_interval_ms = 250;
rt_trace* trace = NULL;
rt_create(&tc, &trace);
```

The proxy can emit its own events at any time:

```c
rt_eventf(trace, "devicex-proxy", "presentx.decode",
          "slot=30 token=%llu planes=%u", token, plane_count);
```

and point the bridge at the same file with the signature-compatible adapter:

```c
pxb_desc d = {0};
d.struct_size = sizeof d;
/* ... device, queue, canvas, format, buffers ... */
d.trace_fn = rt_pxb_event;   /* void (*)(void*, const char*, const char*,
                                 uint64_t, const char*) */
d.trace_user = trace;
```

Bridge events use layer `presentx-bridge`: `create`, `create.fail`, `present`,
`present.occluded`, `present.fail`, `present.status`, `resize`,
`window.focus`, `window.activate`, `window.minimize`, `window.suspend`,
`window.resume`, `window.close`, `window.endsession`, `window.displaychange`,
`window.dpi`, `window.thread.start`, `window.thread.exit`, `device.removed`,
`dred.breadcrumb`, `destroy.begin`, `destroy.end`.

`caller_address` is the return address of the public `pxb_*` caller, so the
proxy's own frame (or the guest frame that entered the proxy) appears as
`module` + `rva` in the JSONL line.

Lifetime: destroy every bridge before `rt_destroy(trace)` / `rt_global_shutdown()`;
the trace callback must not run after its trace is freed.

## 2. Window

Pass `d.hwnd = NULL` to let the bridge own and pump the window.  The proxy must
**not** call `PeekMessage`/`GetMessage` for that HWND and must not call
`DestroyWindow` on it.  The bridge window thread handles focus, minimise,
suspend/resume, display changes and clean shutdown.

For diagnostics or input routing, call:

```c
pxb_window_state ws = {0};
ws.struct_size = sizeof ws;
pxb_get_window_state(bridge, &ws);
/* ws.flags: PXB_WINDOW_STATE_FOCUSED | MINIMIZED | SUSPENDED |
             CLOSE_REQUESTED | THREAD_ALIVE
   ws.client_width/height, ws.focus_events, ws.minimize_events,
   ws.suspend_events, ws.resume_events, ws.message_count */
```

`pxb_present_planes` returns `PXB_S_OCCLUDED` while minimized or suspended and
`PXB_E_WINDOW_CLOSED` after `WM_CLOSE`/`WM_ENDSESSION`.  A caller-owned HWND
remains the caller's pump responsibility.

## 3. Present and resource states

The proxy's existing PresentX decode stays authoritative.  For each translated
plane fill:

```c
pxb_plane p = {0};
p.src = pc_resource;                 /* real PC ID3D12Resource* */
p.src_state = state_of_subresource0_at_execution_time;
p.src_rect = mapped_source_rect;     /* zero rect = whole source */
p.dst_rect = mapped_dest_rect;       /* zero rect = whole canvas */
p.flags = 0;                         /* or PREMUL/STRAIGHT/FILTER_LINEAR */
p.token = xbox_plane_token;
```

Requirements (see README "Exact PC resource state contract"):

* `src_state` is the **actual PC state on the same DIRECT queue at execution
  time**, not a console state value.
* The bridge returns the source to exactly `src_state` before closing its
  command list; it adds a barrier only when the state lacks the read bits.
* Submit title producers before the bridge or synchronize with a PC fence; the
  bridge's fence is private.
* Map legal blank presents to `pxb_present_planes(bridge, 0, NULL, 0)`.
* Reject/infer nothing from unconfirmed console fields; invalid planes are
  rejected before GPU submission.

## 4. Receipts

Enable once for first-run diagnostics:

```c
d.flags |= PXB_DESC_ENABLE_RECEIPTS;   /* implies ENABLE_READBACK */
d.receipt_dir = L"logs\\presentx";
d.receipt_png_every = 60;              /* 0 = first non-black only */
```

Every successful present then fills a receipt:

```c
pxb_frame_receipt r = {0};
r.struct_size = sizeof r;
if (SUCCEEDED(pxb_get_last_frame_receipt(bridge, &r))) {
    /* r.frame_index, r.width/height/format, r.plane_count,
       r.planes[i].{src_format,src_rect,dst_rect,flags,path,token},
       r.sha256, r.nonblack_pixels, r.total_pixels, r.nonblack_ratio,
       r.png_written, r.png_path */
}
uint64_t n = pxb_get_frame_counter(bridge);
```

Output files: `<receipt_dir>\frame-NNNNNN.png` (first non-black frame and
every Nth non-black frame) and `<receipt_dir>\receipts.jsonl` (one line per
frame, flushed).  Receipts cost one GPU wait plus one full-frame CPU copy per
present, so keep them opt-in for shipping.

Without automatic receipts, the older opt-in still works:
`PXB_DESC_ENABLE_READBACK` + `PXB_PRESENT_READBACK` on selected presents, then
`pxb_get_last_frame_hash` / `pxb_get_last_frame_pixels`.

## 5. DRED

DRED settings are process-wide and not retroactive.  Before the proxy creates
or first uses the PC device, call:

```c
HRESULT hr = pxb_enable_dred_settings(1 /* auto breadcrumbs */,
                                      1 /* page fault */);
/* E_NOINTERFACE: debug/DRED layer unavailable; continue without DRED */
```

Then create the bridge with `d.flags |= PXB_DESC_ENABLE_DRED`.  On a
device-removed failure the bridge logs and traces:

* removed reason and DRED device state,
* faulting GPU virtual address and page-fault flags,
* breadcrumb nodes (command count, completed count, first/last op, command
  list/queue names),
* existing and recently-freed allocation nodes.

The proxy can also query on its own failure path:

```c
pxb_dred_report rep = {0};
rep.struct_size = sizeof rep;
HRESULT hr = pxb_get_dred_report(bridge, &rep);
/* PXB_E_NO_DRED if the bridge was not created with PXB_DESC_ENABLE_DRED;
   rep.available == 0 if the runtime has no DRED interface. */
```

## 6. Order of operations

1. `rt_create` (optional) before the first diagnostic event.
2. `pxb_enable_dred_settings` before creating the PC device.
3. Create the PC device/queue, then `pxb_create` with `d.trace_fn` and
   `d.trace_user`.
4. On each translated PresentX: submit producers, then
   `pxb_present_planes`; use `PXB_PRESENT_READBACK` only for selected frames.
5. On shutdown: `pxb_destroy` (stops the window thread, flushes receipts),
   then `rt_destroy`/`rt_global_shutdown`.
6. Map `PXB_E_WINDOW_CLOSED`, `PXB_S_OCCLUDED`, `PXB_E_NO_DRED` and DRED
   reports to proxy-level diagnostics; do not infer scanout from a successful
   Present.

## 7. Build linkage

The bridge is a C static library; the proxy links it plus
`d3d12.lib dxgi.lib user32.lib gdi32.lib`.  If the proxy uses the trace
adapter, link `runtime_trace` as well.  No proxy source change is required for
the bridge-only path; only the calls above are new.
