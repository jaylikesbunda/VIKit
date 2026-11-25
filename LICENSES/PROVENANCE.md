# Licensing and Provenance

VIKit is distributed under **GPL-3.0** (see the top-level `LICENSE`). Adapted
runtime modules remain **GPL-3.0-or-later**. This file records the origin of
every non-original file in the public source tree and the modification notices
required by GPL-3.0 section 5(a).

## 1. Integrated GPL-3.0 Component: XValkyrie

[XValkyrie](https://github.com/sammwyy/xvalkyrie) is distributed under GPL-3.0.
The files below are adapted from it. They remain **GPL-3.0-or-later**, carry a
prominent header stating their derivation and license, and must not be
relicensed under a permissive license.

| File in this tree | Upstream origin | Status |
|---|---|---|
| `tools/gdk-host/src/acphal.c` | XValkyrie `src/runtime/modules/acphal.cpp` (commit `3958bf4`) | modified |
| `tools/devicex-proxy/src/devicex_xdesc.cpp`, `tools/devicex-proxy/include/devicex/devicex_xdesc.h` | XValkyrie `src/runtime/modules/d3d12x/device.cpp` | modified |
| `tools/devicex-proxy/src/devicex_cpuup.cpp`, `tools/devicex-proxy/include/devicex/devicex_cpuup.h` | XValkyrie `src/runtime/modules/d3d12x/device.cpp` | modified |

Provenance notes carrying the notice text:
`tools/gdk-host/docs/acphal-provenance.md`,
`tools/gdk-host/docs/abi-promotion.md`,
`tools/devicex-proxy/LICENSES/PROVENANCE.md`.

## 2. MIT / Permissive Components

| Component | Files | Upstream license | Status |
|---|---|---|---|
| **AMD AddrLib** (`gfx10SwizzlePattern.h`, `gfx10addrlib.cpp`) | `tools/detile/gfx10.py`, `tools/detile/gfx10_patterns.json`, `tools/texture-boot/*` | MIT | ported / adapted |
| **Mesa3D** GFX10 format tables | GFX10 resource-descriptor format reference data | MIT | reference data |
| **LLVM / AMDGPU** | external disassembler used for cross-checks (`tools/shader-decode`) | Apache-2.0 with LLVM exceptions | external tool, not linked |

The AMD AddrLib MIT license text is reproduced in `tools/detile/NOTICE.md` and
`tools/texture-boot/NOTICE.md`.

## 3. GPL-3.0 §5(a) Modification Notice

For each adapted file in sections 1 and 2:

> This file is a modified version of the upstream file named above. It was
> modified in 2026 for VIKit. Modifications include `devicex_`/`gdkhost_`
> symbol prefixing and `extern "C"` interfaces where applicable; explicit PC
> GPU base handling for placed resources; structured tracing; and header
> provenance notices. This file is released under GPL-3.0 (or GPL-3.0-or-later)
> and is distributed without any warranty. See the top-level `LICENSE`.

## 4. Prior Art & ABI References (No Code Integrated)

The following projects were read for published Xbox Series / GDK ABI facts,
structure layouts, and shader semantics. **No source code from these projects
is copied or redistributed here.**

| Project | License | Use |
|---|---|---|
| [Marvisak/VIctory](https://github.com/Marvisak/VIctory) | GPL-3.0-or-later | Consulted for `QueryApiImpl` GUIDs, offline `XUser`/`XNetworking`/`GameInput`/`DirectStorage` layouts, and deferred PSO compilation patterns (§4.1) |
| [ivall/xcl](https://github.com/ivall/xcl) | GPL-2.0-only | Console device/command-list layout documentation |
| [Freminet/ScarlettX](https://github.com/Freminet/ScarlettX) | none stated | Published `QueryApiImpl` / `d3d12_xs` ABI documentation |

### 4.1 VIctory ABI Facts Reimplemented (GPL-3.0-or-later)

No VIctory source file is copied; the files below are original C written for
VIKit that implement matching console ABI layouts and offline stand-in values,
so they are treated as **GPL-3.0-or-later**:

- `tools/gdk-host/src/xgameruntime_provider.c` — offline `XUser` / `XNetworking` / `XSystem` / speech / HDR provider GUIDs and slot maps (no network/auth/entitlement).
- `tools/gdk-host/src/gameinput_host.c` — fallback gamepad device arrival and reading layout.
- `tools/gdk-host/src/xmem_xbox.c` — `__XMemAllocationHooks__` routing.
- `tools/gdk-host/src/xcrdapi.c` — Xbox X2 `DSTORAGE_REQUEST` and queue descriptor layouts.
- `tools/devicex-proxy/src/devicex_proxy.c` — `ExecuteCommandLists` shape and lazy first-use PSO compilation.

## 5. Not Included

- No third-party software executables, assets, audio, video, textures, or keys.
- No Microsoft GDK binaries, headers, or keys.
- No AMD proprietary binaries or shader compiler blobs.
- No DRM, entitlement, identity, Store, or ERA/GameOS bypass.
