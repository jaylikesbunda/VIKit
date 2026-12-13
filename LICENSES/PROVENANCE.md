# Licensing and Provenance

VIKit is distributed under GPL-3.0-or-later (see the top-level `LICENSE`);
adapted files remain GPL-3.0-or-later. This file records the origin of
non-original code and the modification notices GPL-3.0 section 5(a) requires.
See `NOTICE` for the summary.

## Adapted components

- **BCPack AVX2 lanes** (GPL-3.0-or-later): `lanes_slice_avx2`,
  `ModelTable`, and `decode_symbol_model` originate in
  `readmet3xt-lab/foxhound` (Texbirds, commit `2262afb`, GPL-3.0).
  Ported via DropItLikeItsHot commit `e4d8ad75c`
  (`DILIH_BCPACK_AVX2`) and `larp-dilih 1.2` / `larp-nerr v2`; see
  upstream `CREDITS.md:215-218`. Modified 2026-12-08 to integrate the
  decoder and a testable scalar override into `larp-core`.
- **XValkyrie** (GPL-3.0, upstream commit `3958bf4`). Adapted into
  `tools/gdk-host` (the ACP client) and `tools/devicex-proxy` (descriptor and
  CPU-upload modules). These files stay GPL-3.0-or-later and carry the
  modification notice below in their headers.
- **larp** (GPL-3.0-or-later). Detour hooks, demand-committed heap accounting,
  streamed-texture handling and the graphics-heap feed, adapted into the
  runtime core under `core/`.
- **DLSS history reset** (GPL-3.0-or-later): dispatch-skip history tracking
  adapted from `larp 1.1.11` by gamingwithhomie into
  `larp-core/crates/larp-gpu/src/dlss.rs`, modified in 2026.
- **larp-core and the extras additions** (GPL-3.0-or-later). `larp-core/` is
  the open compatibility layer built as `larp.exe` and embedded by the
  launcher. The smoothness and stability additions recorded in the `extras`
  patch and notes modify the upstream `67a25de` source drop; they are part of
  that GPL-3.0-or-later tree and keep upstream copyright and licence notices.
- **Runtime core** (GPL-3.0-or-later). `core/` vendors a community Xbox Series
  compatibility runtime plus targeted fixes from its community forks, with
  VIKit's own changes covered by the modification notice below. Upstream
  licence terms and copyright continue to apply; those projects are no longer
  publicly hosted.

## Reference data (MIT / Apache-2.0)

- **AMD AddrLib** (MIT): GFX10 swizzle patterns, ported in `tools/detile` and
  `tools/texture-boot`; the MIT text is in their `NOTICE.md` files.
- **Mesa3D** (MIT): GFX10 descriptor format reference data.
- **LLVM / AMDGPU** (Apache-2.0 with LLVM exceptions): external disassembler
  used for decoder cross-checks; not linked.

## Additional adaptations

- Global-barrier merge (same-sync union, subsumption, split/`NO_ACCESS` preservation) in `larp-core/crates/larp-gpu/src/barriers.rs`: skuza-oss/vodka commit `505b2e62`, `crates/larp-gpu/src/barriers.rs`, GPL-3.0-or-later.
- Ray-tracing scoped UAV barriers and copied-barrier narrowing: skuza-oss/vodka commits `505b2e62` and `05788f5e`, `crates/larp-gpu/src/rt.rs`, adapted into `larp-core/crates/larp-gpu/src/rt.rs`, GPL-3.0-or-later.
- Compatible-aliased-texture direct copies: `skuza-oss/vodka` commit `fb9c548d`, especially `crates/larp-gpu/src/texture.rs`, GPL-3.0.
- Static sampler priming: DelusionFix 1.5.2, TrustNo1/Darner, and
  larpcity/larp #1008, GPL-3.0-or-later.
- Settings policy floors: larp-dilih 1.2 and larp-nerr v2,
  GPL-3.0-or-later.
- Dynamic depth-bias shadow pipeline sharing: larp-nerr v2, via
  DelusionFix 1.5.2 (`CREDITS.md:281-284`), GPL-3.0-or-later.
- DirectStorage circular cache, in-flight destination tracking and stage
  timing: DropItLikeItsHot v1.2.4, GPL-3.0-or-later. Duplicate-write
  suppression is adapted from its `same.rs`, via readmet3xt-lab/foxhound.
- XAPU conversion streams from DropItLikeItsHot commit `1250552dd`, DSP
  ordering and convolution from `fba29a4a9`, and native BFE lowering from
  DropItLikeItsHot v1.2.4, GPL-3.0-or-later.
- CPU, copy and residency changes adapted from larpcity/larp commits
  `7d96eac`, `0402057`, `73c684b`, `d964563`, `54bf91a`, `77e4810`,
  `6308c71`, `45ea36c` and `3bf768c`, GPL-3.0-or-later.
- Shader, ray-tracing and stability changes adapted from larpcity/larp commits
  `1903165`, `eae4837`, `11db1ac`, `d6fd4bf`, `7fbcda4`, `4fc21bd`,
  `235cae5`, `3782be1`, `d30dae3`, `e94d3ce`, `6e1c82a`, `365b248`,
  `0cf2a35`, `9adc437`, `101e63b` and `5cb4487`, GPL-3.0-or-later.
- GPU compute BC texture detiling in `larp-core/crates/larp-gpu/src/detile_gpu.rs`
  (with integration in `host.rs`, `lib.rs` and `mips.rs`): skuza-oss/vodka commit
  `682ed12c`, itself described as ported from upstream larpcity/larp `#5479`,
  GPL-3.0-or-later.
- Ray-tracing decoded-index reuse (`#6364`, `245c7f9d`), BLAS slab deduplication
  (`#6124`, `559c45bc`), update compatibility checks (`#5464`), cross-queue RT
  ordering (`#5507`), and off-lock owned-slab heap creation/drops (`#6276`) in
  `larp-core/crates/larp-gpu/src/{rt.rs,host.rs,ownedslab.rs}`: adapted from
  larpcity/larp and skuza-oss/vodka, GPL-3.0-or-later.
- Fast standing-table staging, `byte_views` and `own_table_cache`, SoA 16-entry
  span memo (`shadow::find_with_span`), inline `WatchSlots`, O(log N) driver
  cache VAS scan, mip read-buffer pool, and D3D12MA allocation info cache in
  `larp-core/crates/larp-gpu/{src/{draw.rs,list.rs,shadow.rs,drivercache.rs,mips.rs,texheap.rs},d3d12ma/shim.cpp}`:
  adapted from skuza-oss/vodka v0.6–v0.7 (`ad61e45`), GPL-3.0-or-later.
- **libopus 1.5.2** (BSD-3-Clause, Xiph.Org Foundation): vendored under
  `larp-core/third-party/opus-1.5.2/` (with its `COPYING`) and wrapped by
  `larp-core/crates/larp-opus/` (adapted from skuza-oss/vodka, GPL-3.0-or-later)
  for optional SIMD-accelerated Opus audio decoding (`LARP_OPUS=lib`).
- Graphics prelude WDDM batching (`LARP_WDDM_BATCH`, Loom C63 / Atlas v2.2),
  command-allocator spike trim (`LARP_ALLOCATOR_TRIM`, LarpCeption v2 Wave 5A-1),
  placed-buffer heap refusal cooldown (`heaps.rs`, Legend `012b41d`), secondary
  sampler LOD bias (`sampler.rs`, `6d88d32`), sampler-heap linear fallback fill
  (`descriptor/host.rs`, larp `#4133`), SSR 32-lane wave-wide & idle-LDS guards
  (larp `#4059`), compact sparse color export routing & bounded scalar reads
  (SFL-Larp / larp `#3259`–`#3261`), and `tbuffer_load_format_d16` packing
  (Legend `e0d3a88`): adapted via `cuddlyblanket/larp-frontier`, GPL-3.0-or-later.

## Launcher dependencies

- **zip 2.6.1** (MIT): reads and writes the save-backup archives created by
  the launcher. The MIT licence text is in `LICENSES/zip-2.6.1-LICENSE.txt`.

## Modification notice (GPL-3.0 section 5(a))

For every adapted file in this repository:

> This file is a modified version of upstream code named in this document or
> in the file header. It was modified in 2026 for VIKit: symbol prefixes and
> C interfaces where applicable, explicit PC GPU handling for placed
> resources, structured tracing, and the header changes that record this
> provenance. It is released under GPL-3.0 (or GPL-3.0-or-later) and is
> distributed without any warranty. See the top-level `LICENSE`.

## Title Pack source tree

- **`packs/b99f876b74d4a77f/shader-src/`** (GPL-3.0-or-later). Reconstructed
  interoperability shader sources, sidecars and pipeline recipe metadata.
  They contain no game bytecode, containers, textures or other game assets.
  The `.dxil` files used at runtime are compiled from these sources by pinned
  Microsoft DXC in CI and are never committed. Rights review for the
  reconstructed metadata remains required before public distribution.

## Bundled redistributables (release artifacts only)

The launcher executable embeds two third-party runtime DLLs at build time;
neither is committed to the repository.

- `D3D12Core.dll` from the NuGet package `Microsoft.Direct3D.D3D12` 1.620.2
  (Agility SDK 620; the package states the runtime is redistributable).
- `SDL3.dll` from the official SDL release 3.4.22 archive, under the licence
  terms shipped in that archive.

## Not included

No game executables, assets, audio, video, keys or dumps. No console SDK
binaries or headers. No DRM, entitlement, identity or store bypasses.
