# Provenance of the adapted modules

This directory records the origin of the source files in `src/` that are not
original to `tools/devicex-proxy`.  It is deliberately kept separate from the
target title evidence trail: nothing here is evidence about target title, and nothing in the
target title analysis cites these files as a measurement.

## GPL-3.0 modules (adapted from psychonauts2 graphics-prep)

| file here | adapted from | upstream licence | status |
|---|---|---|---|
| `src/devicex_xdesc.cpp`, `include/devicex/devicex_xdesc.h` | `<testbed>/psychonauts2/graphics-prep/xdesc/xdesc.{h,cpp}` | GPL-3.0 (`LICENSES/GPL-3.0.txt`) | modified |
| `src/devicex_cpuup.cpp`, `include/devicex/devicex_cpuup.h` | `<testbed>/psychonauts2/graphics-prep/cpu-upload/cpuup.{h,c}` | GPL-3.0 | modified |

Both upstream modules are themselves derived from **xvalkyrie**
`src/runtime/modules/d3d12x/device.cpp`, which is distributed under GPL-3.0.
The GPL-3.0 text is copied verbatim into `LICENSES/GPL-3.0.txt`.  The two new
source files carry a header stating the derivation, the licence, and the list of
modifications ("MODIFIED for devicex-proxy"), as GPL-3.0 section 5 requires.

### Modifications made here

`devicex_xdesc` (descriptor shadow heaps):

- `devicex_` symbol prefix and an `extern "C"` API; the process-wide single
  device registry is kept exactly as upstream;
- `devicex_xdesc_register_buffer` takes an explicit PC GPU base, so a placed
  allocation at an XMem offset decodes to `backing VA + offset`;
- non-buffer T# and sampler S# slots are **traced** (the raw words are recorded
  in a ring) and a null view is written; the upstream xvalkyrie-derived decoders
  are opt-in (`assume_image` / `assume_sampler`, enabled in the PROBE tier);
- `devicex_xdesc_bind_table` deserializes a PC root signature to find a
  descriptor table's ranges, so the proxy does not assume them.

`devicex_cpuup` (CPU-written placed textures):

- `devicex_` prefix and `extern "C"` API; direct C++ interface calls instead of
  `COBJMACROS`;
- `devicex_cpuup_note_state` lets the proxy keep the module's copy-barrier
  `resting` state equal to the proxy's own barrier tracker;
- `devicex_cpuup_entry_get` / `devicex_cpuup_entry_count` expose the tracked
  span, footprint total and resting state for the resource record and tests.

## Non-GPL modules (adapted from psychonauts2 dxgi-prep)

| file here | adapted from | upstream licence | status |
|---|---|---|---|
| `src/devicex_dxgi.cpp`, `include/devicex/devicex_dxgi.h` | `<testbed>/psychonauts2/dxgi-prep/dxgi_from_d3d12.{h,c}` | clean-room, no third-party code | modified |
| `src/devicex_texboot.cpp`, `include/devicex/devicex_texboot.h` | original to devicex-proxy; detile model from `tools/texture-boot` / `tools/detile` | see their `NOTICE.md` | original |
| `tools/texture-boot/native/texboot_native.{h,cpp}` + `texboot_native_patterns.h` (compiled into the proxy, not copied here) | independent C++ port of `tools/detile/gfx10.py`; the pattern table is generated from `gfx10_patterns.json` (AMD AddrLib `gfx10SwizzlePattern.h`) | MIT (AMD AddrLib), reproduced in `tools/texture-boot/NOTICE.md` | original port; generated table |

`devicex_dxgi` wraps the native adapter, factory and outputs (the upstream seam
returned the native adapter unwrapped) and fails closed on unsupported output /
adapter interface levels.  `devicex_texboot` plans the PC footprint and calls
either the host detile callback or the built-in `tools/texture-boot/native`
GFX10 model; the proxy itself does not re-derive the swizzle.

## What is *not* here

- No target title package data, no shipped-binary disassembly, no target title evidence.
- No Microsoft or AMD source.  The proxy still calls only public PC D3D12/DXGI
  through its own thunks and function pointers.
