# Architecture

VIKit runs Xbox Series (Scarlett) PE32+ x86-64 executables natively on Windows
by mapping the guest image into host virtual memory and redirecting its
console-specific imports to clean-room Windows implementations.

```text
Xbox Series PE32+ executable
  ├─ tools/guest-loader       Native PE32+ mapping, relocations, TLS, .pdata, drive mapping
  ├─ tools/gdk-host           XMem, DirectStorage (zlib + BCPack), AcpHal, GameInput, XAudio2, XTaskQueue
  ├─ tools/devicex-proxy      D3D12.X COM proxy -> PC ID3D12Device (xdesc, cpuup, logical-HLSL, PresentX)
  ├─ tools/presentx-bridge    DXGI swapchain presentation & frame pacing
  ├─ tools/texture-boot       Native GFX10/RDNA2 swizzle detiling (AMD AddrLib MIT)
  ├─ tools/shader-decode      RDNA2 (gfx1013) instruction decoder & LLVM cross-check
  ├─ tools/shader-translate   RDNA2 -> HLSL/DXIL translation pipeline
  └─ tools/runtime-trace      Crash-safe JSONL trace recorder
```

## Design Principles

1. **Read-only package access.** The runtime never modifies, patches, or
   decrypts user-supplied package files.
2. **Native x86-64 execution.** Both Xbox Series and Windows x64 use x86-64
   user-mode code; `guest-loader` maps the PE image and companion DLLs directly
   and binds console imports to `gdkhost_proxy.dll`.
3. **Explicit ABI translation.** Console-specific D3D12.X vtable offsets,
   `+0x600` inline PM4 command-list padding, placed-at-VA resources, shadow
   descriptor heaps (`xdesc`), and GFX10 texture layouts are translated cleanly
   to standard PC Direct3D 12.
4. **Offline boundary.** Online identity, Store, entitlement, and save-sync
   services are never contacted; offline stand-ins exist strictly for local
   single-player compatibility.
5. **Built-in diagnostics.** Structured JSONL tracing (`trace.jsonl`),
   per-frame CSV timing dumps (`frames/frametimes.csv`), and live window-bar
   FPS/CPU/RAM/VRAM/GPU stats make regressions and bottlenecks easy to isolate.

See [Building and Running](building.md) to compile and launch, and
[Scope and Legal](legal.md) for licensing and boundaries.
