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

## 1b. Vendorized GPL-3.0-or-later Runtime Core (`core/`)

`core/` is a vendorized GPL-3.0-or-later Rust workspace derived from the
[VIctory](https://github.com/Marvisak/VIctory) Xbox Series compatibility runtime
and its GPL-3.0-or-later community forks:

| Upstream project | License | What is integrated |
|---|---|---|
| **VIctory** ([Marvisak/VIctory](https://github.com/Marvisak/VIctory)) | GPL-3.0-or-later | Base `victory`, `victory-gpu`, `victory-hle`, `victory-loader`, `victory-shader`, `victory-formats` workspace (including open-source `bcpack-tables.bin` decoding tables) |
| **foxhound** ([readmet3xt-lab/foxhound](https://github.com/readmet3xt-lab/foxhound), commits `454ffea` & `9f8838b`) | GPL-3.0-or-later | NVIDIA-tuned D3D12 translation core (`victory-gpu`, `victory-hle`, `victory-shader`, `victory-formats`), `ahead.rs` background 64 KiB buffer pool, `VICTORY_VRAM_BUDGET_MB`, `VICTORY_SAMPLER_ORDER` (`pipeline/samplers.rs`), `VICTORY_LDS_LOOP_ATOMICS` & `VICTORY_LDS_BOUNDS` (`emit/lower.rs`), `VICTORY_PLACED_READS` (`card_steps.rs`), folder-path executable detection, and diagnostics-only `PLACED_RAW` gating |
| **VIctory-NVIDIA-RT** ([Kemerd/VIctory-NVIDIA-RT](https://github.com/Kemerd/VIctory-NVIDIA-RT)) | GPL-3.0-or-later | Pipelines from precompiled pieces, device methods `0x1c8` / `0x218` (`VICTORY_PIPELINE_PIECES`; `pipeline/pieces.rs`, `victory-shader` `native/pieces.rs`, `emit/lower.rs`, `native.rs`, `dxbc.rs`, `io.rs`, `resource.rs`, `root.rs`, `pipeline/known.rs`, `Shader::is` matching; commits `cb33680`, `8823e15`, `0fae809`, `9449ec9`, `89bfaf0`, `c6a4b60`, and the pieces parts of `e994b90`). Ray-tracing structure builder interposer and its GPU side (`VICTORY_RT_NATIVE`; `victory-hle` `bvh_builder.rs`, `memory.rs` structure extents and copies, builder pipelines made ahead on workers in `pipeline.rs` / `pipeline/make.rs`, `draw.rs` timing, `VICTORY_PIPELINE_DUMP` in `device.rs`; commits `685f4c0` (ray-tracing parts only), `d0c074b`, `fa9c489`, `67d9598`). Display, aspect, frame-rate and interface-composite changes of those commits are not included |
| **VIctory-NVIDIA** ([trustno1-coder/VIctory-NVIDIA](https://github.com/trustno1-coder/VIctory-NVIDIA)) / **victory-8gb** (CuteBooty) / **fxceless/victory-fork** / **VIctory-Belobug-AMD** | GPL-3.0-or-later | Targeted fixes: BC7 rotation bits only in modes 4 & 5 (`bcpack.rs`, fxceless), violet/magenta probe filter (`ambient.rs`, Ahyildiz/Belobug), dynamic descriptor heap identity (`NEXT_ID`, fxceless#1324), raw buffer view clamping (`VICTORY_RAW_VIEW_CLAMP`, lichenlang89 / fxceless#1266), `VICTORY_THREAD_TICKET` 2-D compute wave group counter (`854f57f` / `2dc3df1`, regiumlepidi / Vice-Tay `c125c0c`) |

The sampler-table portions of VIctory-NVIDIA-RT commit
`42c41ef` are adapted in `victory-gpu/src/pipeline/host.rs`,
`pipeline/library.rs`, `draw.rs`, and `descriptor/host.rs`.
`VICTORY_PIPELINE_SAMPLER_TABLE` replaces static samplers with per-stage
descriptor tables so those pipelines can use the host pipeline library.

**VIKit modifications to `core/` (2026, GPL-3.0-or-later §5(a) notice):**
- Dynamic depth bias (`D3D12_PIPELINE_STATE_FLAG_DYNAMIC_DEPTH_BIAS` + `RSSetDepthBias`)
- Tiered XMem placement policy engine (`vikit_placement.rs`, `vikit_regions.rs`, `placement.json`) with T0 write-watch skip, guarded T1 `GPU_UPLOAD` BAR, T3 coherent in-place heaps, `DEFAULT`-heap no-back guard, selective copy-back promotion, and `CacheCoherentUMA` auto-detection
- Direct `GPU_UPLOAD` BAR `XMemVirtualAlloc` support (`vikit_bar.rs`)
- Console-exact VRAM management: size-classed 4 MiB / 32 MiB texture pools with best-fit block packing (`pool.rs` with `is_pooled` barrier guard), unmapped bindless slot retirement (`descriptor/host.rs` + `watch.rs`), dynamic `tiles.rs` mip-tile unmapping, `D3D12_RESOURCE_DESC1` SFS probe, and lossless RAM working-set release
- Content-hashed pipeline warm cache (`VIKIT_WARM_BY_CONTENT` in `shader_cache.rs`, `pipeline/known.rs`, `apps/victory/src/warm.rs`) so translator edits only re-warm pipelines whose translated DXIL changed
- Title-neutral framing and generic `-Exe` / `VIKIT_GAME_EXE` / `VICTORY_GAME_DIR` launcher (`scripts/play-vikit.ps1`)
- Render-target reserve settle floor (`resource.rs` `settled_floor`, `VICTORY_CARD_ROOM_FOR_TARGETS_SETTLED_MB`): the texture queue's reserve for render targets is released once targets settle at a third of the reserve rather than half, so lower-resolution sessions no longer keep it for the whole run
- Console-native texture release (`resource.rs` `let_go_unmapped`, `watch.rs`, `VIKIT_RELEASE_ON_UNMAP=1`): host copies of placed textures are let go when the title unmaps their memory, using the idle sweep's own safety test
- Render-target title-memory overlap census (`vikit_rt_alias.rs`, `VIKIT_RT_CENSUS`) measuring how much host VRAM aliasing targets as the title aliases them could recover
- DirectStorage BCPack / zlib decode-time counters (`victory-hle` `dstorage.rs`)
- Shader translation for addresses with two computed terms and additional scalar and vector instructions (`victory-shader` `resource.rs`, `emit/lower.rs`)
- Same-page BVH node reads (`VICTORY_BVH_SAME_PAGE`, `emit/intersect.rs`) and an opt-in title-memory aperture (`VICTORY_BVH_APERTURE`) using reserved D3D12 buffer windows, mapped arena pages, and directory fallback, with mapping counters and a hardware probe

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
