# VIKit Components

| Directory | Description |
|---|---|
| `tools/guest-loader` | PE32+ Xbox Series loader, build scripts (`build.ps1`, `build-fast-proxy.sh`), and generic runners (`run-title.ps1`, `run-title.sh`) |
| `tools/gdk-host` | Clean-room Xbox / GDK host APIs (`XMem`, `DirectStorage` + BCPack/zlib, `AcpHal`, `GameInput`, `XAudio2`, `XTaskQueue`, `XAsync`, `dxcompiler_xs`) |
| `tools/devicex-proxy` | D3D12.X COM proxy over PC Direct3D 12 (`xdesc`, `cpuup`, `dxgi`, `texboot`, logical-HLSL binder, frametime CSV, window-bar telemetry) |
| `tools/presentx-bridge` | DXGI swapchain presentation and frame-pacing bridge |
| `tools/runtime-trace` | Crash-safe JSONL event recorder shared by loader and proxy |
| `tools/texture-boot` | Native GFX10/RDNA2 texture detiler linked by `devicex-proxy` |
| `tools/detile` | AMD AddrLib GFX10 swizzle patterns and detiling utilities |
| `tools/shader-decode` | RDNA2 (`gfx1013`) instruction decoder and LLVM cross-check |
| `tools/shader-translate` | RDNA2 shader translation pipeline |
| `tools/gdk-abi` | GDK ABI inspection scripts |
| `tools/windows-acceptance` | Synthetic Windows / D3D12 acceptance test suites |
