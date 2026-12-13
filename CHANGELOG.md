# Changelog

Changes by release. Within a section, new behaviour is off by default unless a line says otherwise; the Highlights of each release list what it turns on.

## Unreleased

## v0.4.0

### Highlights
- Enabled by default (`defaults.rs`, consistent across `run`, `prepare`, and `warm`):
  - `LARP_DIRECT_TABLE_SLOTS=1` — promotes high-value fixed descriptor-table slots into root constants (`b0`) across compute and graphics stages within the 64-DWORD root-signature budget, omitting `t252` entirely when all table reads are promoted (`=0` or `off` opts out).
  - `LARP_PACKED_HEAP_SHIFTS=1` — packs per-slot descriptor byte-shift metadata into a compact mirror and folds constant shifts (`LARP_CONST_SHIFT_FOLD=1`) to eliminate redundant shift loads (`=0` or `off` opts out).
  - `LARP_LANE_PAIRS_SELECTIVE=1`, `LARP_LANE_PAIRS_LDS=1`, `LARP_LANE_PAIRS_LDS_MAX_GROUP=1024` — selective branch widening and 1024-thread groupshared support for Wave64 paired-lane compute kernels (`=0` or `off` opts out).
  - `LARP_PSO_SHARE=1` — content-keyed pipeline deduplication skipping redundant `SetPipelineState` calls with per-list wrapper caching (`=0` or `off` opts out).
- Hot-path `larp-gpu` CPU fixes:
  - Gated `PackedStrides` updates behind `mirror.stride_changes` so unchanged view writes skip the secondary atomic mirror and WC buffer.
  - Compacted `DirectCache` (`<= 32 B`), removed per-stage `own_cache_pending` zero-initialization, inlined `Source::Own` packed shift lookups, and guarded empty `slot_bits` loops in `stage_lists`.
  - Cached per-list used-pipeline marks so `LARP_PSO_SHARE` skips avoid `HostList::pipelines` mutex contention.
- Additional opt-in switches (off by default): `LARP_FAST_FP`, `LARP_GFX_TABLE_CBVS`, `LARP_CFG_GUARD_REGIONS`, `LARP_FEED_LOCK`, `LARP_FEED_NOALLOC`, and `LARP_VIEW_WRITE_LAZY`.
- Offline shader corpus, GPU differential equivalence (WARP + hardware), and GPU timestamp test harnesses (`larp-shader` `#[ignore]` integration tests).
- The version is `0.4.0` across the launcher and runtime.

## v0.3.0

### Highlights
- Enabled by default (`defaults.rs`):
  - `LARP_RT_KEEP_INDICES=1` — reuses decoded BLAS index buffers across updates, skips redundant compacted-size queries, validates update compatibility, and deduplicates BLAS slab buffers (`=0` or `off` opts out).
  - `LARP_FAST_STAGE=1` — zero-copy standing-table fast path with bloom-aware texture-write checks, per-list `byte_views` and multi-table `own_table_cache`, VB/IB dedup, and cached `DispatchMesh`/`ResolveSubresourceRegion` (`=0` or `off` opts out).
  - `LARP_SPAN_MEMO=1` — SoA 16-entry buffer-span cache (`shadow::find_with_span`), inline 7-slot watch sets, and TLS object-set reuse (`=0` or `off` opts out).
  - `LARP_OPUS=lib` — SIMD-accelerated native `libopus` 1.5.2 (AVX2/SSE4.1/FMA RTCD, BSD-3-Clause) replacing scalar `opus-pure` (`=pure` opts out).
  - `LARP_STREAM_FAST=1` — 128 MiB power-of-two mip read-buffer pool, D3D12MA `INFO_CACHE`, and O(log N) idle-priority driver shader cache scanning (`=0` or `off` opts out).
  - `LARP_WDDM_BATCH=1` — batches closed graphics prelude command lists to reduce `ExecuteCommandLists` overhead (`=0` or `off` opts out).
  - `LARP_ALLOCATOR_TRIM=1` — trims spike command allocators (`>512` lists/reset or `>=96` free per kind) (`=0` or `off` opts out).
  - `LARP_UAV_LIST_SCOPE=1`, `LARP_LAYER_BARRIERS=1`, `LARP_SCOPED_SYNC=1`, `LARP_RT_SCOPED_UAV=1`, `LARP_GPU_DETILE=1`, `LARP_PIPE_AHEAD=1` — scoped compute/copy/RT barriers, GPU BC detiling, and ahead-of-draw pipeline compilation (`=0` or `off` opts out).
- Graphical fidelity fixes: secondary sampler LOD bias for sharper upscaled textures, linear-clamp fallback sampler preservation, SSR `WaveWide` + idle-lane LDS guards, compact sparse color exports (`cb_shader_mask`), bounded scalar buffer reads, `tbuffer_load_format_d16` packing fix, and cross-queue RT read/write ordering.
- Launcher: full local save management (backup, shareable export, `.viksaves` and raw downloaded save-folder import, Recycle Bin delete, and optional pre-launch automatic backups) plus redesigned Settings and Game Properties UI.
- The version is `0.3.0` across the launcher and runtime.

### Runtime
- Off-lock heap creation and drops in `ownedslab`, 5-second cooldown replacing permanent pool refusal in `heaps`, and corrected `LARP_DRAW_TIMES` (×64 sample scaling and 5-second frame-window divisor).
- `LARP_ASYNC_SUBMIT` no longer drains the ordered submission thread at every present or direct fence signal: presents are captured with their textures and queued in submission order at most one frame ahead, and fence values stay monotonic so immediate CPU signals cannot be overwritten. Fence queries flush only to pending signals that can still move the value, and the verify line reports present waits, ordered-queue depth in frames and how much ordered-thread time was spent waiting for lane capture.
- `LARP_TABLE_REUSE` no longer takes the process-wide change and release log locks or allocates their entries on every table bind: the logs are reader rings with early-exit scans, watched-memory and release generation stamps reject unrelated events without scanning, and `=1` runs the report-only content and entry comparisons only on sampled calls. Its line now reports cheap and detailed cost as ms a frame and the measured entry-walk saving of reused entries.
- New `LARP_BARRIER_MERGE=1` (off by default): global barriers of one title call with identical sync masks merge by unioning their access pairs where neither side is no-access and the pair stays one D3D12 takes, an entry covered on both sync and both access slots by another drops out, split-barrier halves are never merged or dropped and survive a full-barrier collapse, and with the switch unset the coalescing is unchanged; `LARP_BARRIER_MERGE=verify` adds a `barriers: merge verify:` line counting globals in and out.
- New `LARP_ALIAS_DIRECT=1` (off when unset, empty, `0` or `off`): compatible aliased textures are copied directly GPU-to-GPU with `CopyResource` instead of through a staging buffer; incompatible pairs keep the staged copy, and the 5 s report counts direct and staged copies.
- The host device is made on the first adapter in high-performance order that has what the layer needs (D3D12 enhanced barriers), skipping software adapters, instead of on Windows' default adapter, which on a laptop with two GPUs is often the integrated one; the startup log names the adapter chosen and any skipped. New `LARP_ADAPTER=<n>` or `LARP_ADAPTER=<name text>` picks an adapter by its place in that order or by name. Offline shader translation uses the same order.
- A destroyed descriptor heap's entries in the buffer-view pass cache and the memory copy-slot runs are dropped with it, so a heap made later at the same address no longer takes their stale slots and base (a possible out-of-range descriptor write in long sessions).
- An in-place ray-tracing structure update is built without compaction and without a compacted-size query, which can hang NVIDIA's driver; the structure keeps the compactability of the build it updates.
- New `LARP_RT_SCOPED_UAV=1` (off by default): ray-tracing structure builds and copies use resource-scoped barriers in place of global UAV ordering where the resources are known, with `=report` counting the scoped batches and any global fallbacks.
- The write-combined commit count subtracts saturating, so a commit the host refused no longer makes it wrap.
- A pipeline created from its saved blob that takes as long as a compile (50 ms or more) now asks the host for its blob and replaces the entry if it differs; the pipeline-blob counts line, said at info level at the end of a run and of a prepare, counts slow loads and replaced entries.
- The pipeline blobs' key index is tagged without the package version, so a release that changes no translation keeps it.
- New `LARP_PIPE_AHEAD=1` (off by default): a host pipeline the title creates in the world, or a list first binds there, starts at the front of the makers' queue and is kept, and a recording lane never makes one itself (it waits for a maker, and the wait is counted); the graphics pipelines first created in play join the next start's warm list. `LARP_PIPE_STALLS=report` (or `verify`) and `LARP_PIPE_AHEAD=verify` say which pipelines are created and waited for in the world, split into the blob found (accepted or refused), read, load and compile, with the maker, a 5 s line and an exit line.
- `LARP_DLSSG_SM86=<dir>` loads the pinned RTX 20/30 DLSS-G proxy by full path before NGX; one startup line records the mode, versions, loaded-file SHA-256s, NGX support and any fallback reason, and with the switch unset nothing is loaded.
- The RTX 20/30 proxy's four DLLs are re-checked against the pinned SHA-256s before `LoadLibraryW`; a mismatch loads nothing and falls back to AMD FSR frame generation.
- In the SM86 backend mode frame generation accepts up to 6x (five pictures between real frames); the native DLSS path keeps its 4x (three pictures) limit.
- A run now ends with one stdout line, `pipelines      in play: N made at first draw (C compiled, B from saved blobs), waited W ms, D draws dropped`, counting pipelines made at their first draw in the world (counted with `LARP_WARM=used`).
- `larp run --warm` names the checkpoint fields that differ when a prepare checkpoint does not match, in one `warm           checkpoint: ...` line.
- `larp prepare` and `larp run --warm` compute the checkpoint's executable digest with one shared function, so a checkpoint made for a title named only by its source path (`--title-source`, `LARP_TITLE_SOURCE_EXE`) matches the run that follows.
- `larp prepare` now makes the quad mask variant of every recipe drawing to a target set a variant was drawn with, as the run does at startup, instead of only the pack's listed keys; checkpoints written before this count as not complete, and the launcher shows them as prepared for an older version.
- `larp prepare` now saves pipelines that use static samplers under the names a run asks for (it named them without the samplers' places, so about a third of the pipelines it made were never loaded); a key counts as done only when the blob under that name is on disk, and the prepare logs how many keys have static samplers and how many of their names carry places. Key-index entries and checkpoints from before are not used, so the next prepare is requested again; old blob files stay on disk.
- `larp warm` applies the same default switches as `larp run` and `larp prepare`, so its translations and blob names match theirs.
- New `LARP_PACE_MS=<ms>` (off by default): a least time between one present and the next, kept before the present with a high-resolution timer and a short spin, so a long frame is not followed by a short one. The frame CSV gets a `pace_wait_ms` column and a `pace:` line is said every 5 s.
- A recording lane that a waiting thread lifts is never lowered by the lift (a lane made above the lift priority stays where it is).
- A title thread that finds its lane's ring full now lifts the lane, looks briefly, yields a few times, then sleeps on the ring's head with a 1 ms timeout, instead of yielding in a loop; `LARP_LANE_FULL_WAIT=spin` restores the loop.
- The lane line is followed by a `lanes: calls queued a frame ...` line with calls queued a frame (mean, most), times the ring was full and for how long, each ring's high-water mark, each lane's priority as made and now, and arena chunks new, reused and freed.
- The `barriers: global causes:` line splits the layer's copy waits (before, between, after), the alias pool's barriers and unreadable title barrier groups out of "other".
- The frame CSV's `sleep_ms`, `sim_ms` and `between_ms` columns (with `LARP_REFLEX_SLEEP`) are filled from the tick's begin, the driver sleep's return and the tick before's end.
- The join wake line no longer lists joins before the main thread was learned among its must-be-zero counts: those are loading-screen joins on any thread, not an error.
- New `LARP_UAV_LIST_SCOPE=1` (off by default): a buffer barrier of compute-written memory keeps only the compute stage before it where the list shows no graphics pipeline that stores to buffers was bound since an earlier barrier of the list ordered that buffer, in place of the process-wide latch that left these barriers full once any such pipeline existed; the `barriers:` line counts those narrowed and the ones left full by reason (first of the buffer, graphics store, unknown stage, after scope, table full).
- New `LARP_ASYNC_SUBMIT=1` (off by default): with lanes on, a command-list submission, and the queue signals and waits the title makes after it, run on one ordered thread instead of the title's; each list's host side is taken on its own lane after its calls, in the title's order across threads and queues. Fence queries and direct fence signals flush that thread only as far as they need, and the present flushes it at the frame boundary. Ray-tracing hooks, upscaler passes, cross-thread handovers and list releases still wait (they need a result or own the list). `LARP_ASYNC_SUBMIT=verify` adds a five-second line: what was queued against what still waited, by reason, the title's wait before and after, fence flushes and an order check.
- New `LARP_BINDLESS_VIEWS=report` (off by default): at every resolved table entry the layer keys the title's 32-byte descriptor record by content and counts whether one permanent, content-keyed host descriptor would serve it, and why not for a constant or placed view, a sampler or a full map; the `permanent descriptors` line of the 5 s report carries the counts, and `LARP_BINDLESS_SLOTS` and `LARP_BINDLESS_KEEP` size the map and its eviction. `=1` is accepted but stays in report mode (the indices are not bound yet); nothing a bind reads changes.
- New `LARP_DRAW_TIMES=report` (off by default): times one call in 64 of a draw's whole bind, table entry resolve, table build, root argument, input and target sections and prints the `draw times:` line every 5 s.
- New `LARP_TABLE_REUSE=report` (off by default): each table build and bind is compared with a per-thread memo of its last build at the same title address and layout, and whether a slot it covers was named since by the title's writes, a release or a host-copy change (or a log overflowed) is counted by reason; the `table reuse:` line every 5 s gives what a reuse would have saved, the tables in another host list that could not be reused there, the memo's size and its cost. Nothing is reused; with the switch unset nothing is read or counted.
- New `LARP_GPU_DETILE=1` (off by default): eligible streamed block-compressed mip levels are detiled by a GPU compute pass instead of the CPU, with every ineligible or unavailable case keeping the CPU path; `LARP_GPU_DETILE=verify` copies back one bounded sample in eight and prints cumulative GPU-versus-CPU mismatch counters.

### Launcher
- HAGS is read from the display driver (`D3DKMTQueryAdapterInfo`, WDDM 2.7 caps); `HwSchMode` is used only when the driver gives no answer, and a missing value no longer counts as off (Windows 11 turns HAGS on by default without writing it).
- Frame generation now lists NVIDIA DLSS FG, NVIDIA DLSS FG (SM86 backend) and AMD FSR FG separately, each greyed with a one-line reason when it cannot run. RTX 30 defaults to the SM86 backend, RTX 20 defaults to it with an experimental label, RTX 40/50 default to native DLSS with the SM86 backend as an alternative, and AMD/Intel/GTX default to FSR.
- The SM86 backend installs from one notice/size/source dialog with a progress bar (Download and enable / Cancel), shows driver and HAGS fixes instead of silently falling back, offers a Remove action, and allows up to 6x. Old `dlss-sm86` settings load as the SM86 choice, and a merged `dlss` setting on RTX 20/30 migrates to it while RTX 40/50 stays native.
- Hardware detection now reads the display driver version and HAGS: the SM86 backend is used only on RTX 20/30 cards with driver branch 580 or newer and HAGS on, while RTX 40/50 keep native DLSS FG and AMD/Intel keep FSR FG.
- New setting "Prepare all shaders before playing" (on by default): Play and the first Prepare run the full tier until it is done for the installed runtime, so fewer shaders compile during play.
- The game page's Preparation panel shows an amber notice when only the essential shaders are prepared, when the preparation predates the installed runtime, or when the last session compiled 20 or more shaders in play; Full warm becomes the primary button meanwhile.
- The launcher keeps the last session's in-play pipeline counts per game.
- Settings is cleaned up: shared form components, consistent rounding and depth on inputs, buttons and panels, a floating unsaved-changes bar, regrouped sections (overlay and controllers on their own tab, storage locations with open buttons) and less repeated text.
- Game properties has a category sidebar with override counts and a per-category reset to global; choices show the current global value, on/off overrides are a three-way control, and the vignette, weather fix and SDL rumble overrides are exposed.
- Game properties gains a Saves category: committed save containers can be inspected, backed up as a validated zip archive, restored, imported, exported for sharing, opened in Explorer, or moved to the Recycle Bin, with replace / keep-both / skip conflict choices and dry-run validation for archives and save folders.
- Optional pre-launch save backups keep the newest chosen number of archives beside the save data (default five), and the launcher can discover saves in legacy runtime, configured, or nested downloaded data folders and copy them into the current location. Save changes are refused while the game is running.

## v0.2.0 (2026-12-11)

### Highlights
- Performance: shorter submit tail, recording lanes (with wake fixes and run-count batching), narrower barriers, mimalloc, a tight carry for unchanged table entries, and one fence per heap-feed announcement.
- New defaults, each with an opt-out: recording lanes are on with `LARP_LANES` unset (2 lanes on machines with 8 or more logical processors; `LARP_LANES=0` or `off` turns them off). Runs start with the shader switches `LARP_F16_SM62`, `LARP_AUTO_ALIKE`, `LARP_FAST_LEGACY_MUL` and the driver shader-cache trim `LARP_DRIVER_CACHE_TRIM` on (`=0` opts out of each; native 16-bit falls back to emulation where the GPU lacks it).
- The shader cache keys on the package version and the effective values of the translation switches (defaults included), so cached translations from `v0.1.0` are not reused: expect a one-time shader re-prepare after updating.
- The version is `0.2.0` across the launcher and runtime.


### Launcher
- Hardware detection now reads CPU name, physical cores and logical processors, prefers `CurrentControlSet`, ignores software/virtual display adapters, rejects implausible VRAM values, and uses integrated-GPU/RAM/thread evidence when suggesting Series S or Series X.
- Settings is split into clearer General, Graphics, Performance, Storage, Runtimes, Advanced, Diagnostics and System pages with editable game metadata in Properties.
- The launcher uses the VI monogram as its app, installer, uninstaller, header/sidebar and favicon artwork, and replaces the native frame with a custom title bar whose minimise, maximise/restore and close buttons drive the Tauri window.
- Mod hardening tests now prove traversal, atomic import, profile, launch and proxy failure cases; existing archive test fixtures use neutral synthetic archive names.
- ScriptHook mod IDs are validated before file operations, and mod file stems reject Windows device names and trailing dots/spaces.
- Archive mod imports validate payload paths and hashes before installation, reject duplicate/case-colliding payload paths, and install through a staging directory so failed imports do not leave partial packages.
- Deleting the active mod profile now applies the replacement profile instead of only changing the active label.
- Launch preparation is fail-closed for missing/failed VIper patching and refuses to launch while an archive transaction is pending.
- Proxy import no longer deploys beside the runtime automatically; proxy enable/disable verifies matching bytes before replacing or deleting runtime-adjacent files.
- Zip mod imports are prevalidated for path traversal, absolute paths, links, duplicate/case-colliding entries, entry-count and uncompressed-size limits, use unique extraction directories, and are checked again after extraction.
- Archive target validation rejects Windows device/trailing-dot names and link components; payload directory links are rejected. Legacy undo restore no longer depends on the original mod package still being installed.
- Rust/TypeScript mod API key and enum parity is checked by a backend test; the preflight conflict section is now a UI-only key rather than a phantom backend issue category.
- Mod file and folder imports, Viper/ScriptHook removal, Viper config writes, and archive package replacement/removal now use the crash-recoverable file transaction journal; multi-file failure rollback is covered by integration tests.
- Viper and ScriptHook enable/disable moves are staged in the same transaction as archive profile changes instead of being applied outside the journal.
- The launcher checks configured games for interrupted mod transactions during startup and recovers or completes them before use.
- First-use game folders can now create transaction metadata correctly; interrupted Viper moves are proven to roll back or finish through the startup recovery path.

### Plugins
- `VICTORY_PLUGIN=<path>[;<path>]` (default off): loads only those explicit plugin DLLs through the public, title-neutral v1 C ABI in `include/victory_plugin.h`. `VICTORY_PLUGIN_VERIFY=1` runs the observational self-check, refuses state-changing services and reports the throttled `plugin:` counters. Native-list submission is declared but returns `VICTORY_E_NOT_YET` in v1.

### Descriptor translation
- `VICTORY_RECORD_SLOT=1` (default off): runtime view records may carry a persistent host descriptor slot, generation and heap cookie in spare words, with epoch validation, deduplication, fence-plus-quarantine retirement and fail-closed verification. `VICTORY_RECORD_SLOT_VERIFY=1` keeps legacy resolution authoritative and compares slot metadata.
- `VICTORY_VIEW_ID_CACHE=1` (default off): descriptors of listed views are kept by view ID across command lists, later uses in a list of a view that needs no coherence work skip it, and a recording takes its table slots in runs. `VICTORY_VIEW_ID_CACHE_VERIFY=1` keeps the ordinary path authoritative and compares.

### Page mappings
- `VICTORY_REMAP_QUEUE_ORDER=1` (default off): a queue's page mapping waits for the queue's earlier submissions to be prepared. `VICTORY_REMAP_QUEUE_ORDER_VERIFY=1` maps at once and counts what it overlapped.

### Observation
- `VICTORY_ACCOUNTING=1` (default off): CPU rows have no catch-all; unnamed threads are grouped by start module (threads with no module are shown as title code), named runtime threads by name, and exited threads in one row. Memory rows carry a base (private, section or card) and reconciliation splits private commit from section commit. Adds `accounting_hud_mem` and `accounting_hud_cpu` table lines.
- `VICTORY_ACCOUNTING=1` memory is measured by a region walk at each dump: committed private and mapped bytes split by title range and protection, with the walk time and the gap to PrivateUsage shown; CPU rows are checked against threads x wall under `_VERIFY=1`.
- `VICTORY_OBSERVE=1` (default off): turns on every observe-only counter at once; a counter's own switch set to `0` leaves it out.
- `VICTORY_RT_JOIN=1` / `VICTORY_RT_JOIN_VERIFY=1` (default off): bounded runtime command-join evidence for thin recordings. Only a gated compute-only cohort of ordinary dispatches emits key-carrying JSONL rows, with ordinal, outcome and per-command translation cost; mixed graphics/indirect/predicated/extended-dispatch recordings are reported as refused meta rows instead. `VICTORY_RT_JOIN_START`, `VICTORY_RT_JOIN_FRAMES`, `VICTORY_RT_JOIN_MAX_EVENTS` and `VICTORY_RT_JOIN_PATH` select the capture window, bound and output file.
- `VICTORY_WRITER_CENSUS=1` (default off): reports which writer wrote each descriptor record the heap scan finds changed. `VICTORY_LISTED_HOOKS` rows may end in `label=<word>`, and two new row kinds exist: `descriptor-store16` and `descriptor-call`.
- `VICTORY_HEAP_CENSUS=1` / `VICTORY_HEAP_CENSUS_VERIFY=1` (default off): live D3D12 heap and resource census by creation site, heap type, page property and pool, every 5 s; verify reconciles CPU-visible write-combined bytes against adapter and process figures. Observe only.
- `VICTORY_CONTENT_KEY=1` (default off): counts how often a descriptor record's bytes come back and how much making time that repeats. Nothing is reused.
- `VICTORY_RECORD_KINDS=1` (default off): counts the descriptor records draws read by kind, with their span and creations per kind; `VICTORY_RECORD_KINDS_VERIFY=1` also checks that the runtime's own records have zero upper words. Observe only.
- `VICTORY_PAGE_SEQUENCE=1` (default off): run lengths of the physical pages behind each page-scatter batch. `VICTORY_ALLOC_CENSUS=1` (default off): copied bytes by allocation class.
- `VICTORY_MEM_BREAKDOWN=1` / `VICTORY_MEM_BREAKDOWN_VERIFY=1` (default off): versioned memory-ownership rows in the memory ledger. The census records module-relative caller keys as opaque family identifiers, logical XMem allocations separately from parent reservations, physical-page allocation generations and free residuals, allocation/VMM boundary counts, windowed byte traffic and refresh/copy-back CPU time where attribution is available. Submission-step CPU time remains an explicit aggregate unless a call site can attribute it without overlap. Caller keys are observational only and never policy input.

### Texture streaming
- `VICTORY_TEXTURE_DROP=<0-2>` (default off): streamed textures are asked for that many levels below the title's own band choice, so the title drops them through its ordinary streaming jobs instead of retrying against a shrunken budget. `VICTORY_TEXTURE_DROP_VERIFY=1` keeps the undropped band authoritative and reports the would-drop census. Both modes need a private `VICTORY_LISTED_HOOKS` `entry-detour` row and report input/output bands plus instantaneous private commit and VRAM.

### Direct memory
- Fed-heap direct path: the per-piece write fence is coalesced into one fence per announcement (default mode, `LARP_HEAPFEED_FENCE_EACH` unset), and the 256 stripe locks are padded to cache lines. Same-block serialisation and `LARP_HEAPFEED_FENCE_EACH=0` behaviour are unchanged.
- `VICTORY_WC_DEMAND_COMMIT=1` (default off): the configured write-combined heap is reserved without committing it whole; pages are committed as its allocator hands memory out, unshared pages are decommitted before reuse, and stray touches are committed in the existing first-priority fault owner after lazy-view handling. `VICTORY_WC_DEMAND_COMMIT_VERIFY=1` keeps the heap committed and reports the same live/shared/would-decommit census. Both modes need private `VICTORY_LISTED_HOOKS` `wc-demand` and `entry-detour` rows; opt-in direct/in-place switches block live activation until their lease plumbing exists.
- `VICTORY_DIRECT_FREE_DEFER=1` (default off): freeing directly backed memory always succeeds; the memory is released once nothing leases it. `VICTORY_DIRECT_FREE_DEFER_VERIFY=1` keeps the old refusal and counts it.
- `VICTORY_STATIC_ARENA_DIRECT=1` / `VICTORY_STATIC_ARENA_DIRECT_VERIFY=1`: a large buffer over physical pages that are never remapped is bound in place, whole or not at all: one host heap, opened through a view of the runtime's own, so the title's views stay free to be guarded and unmapped. Fresh pages of a low reservation get their places in the section in address order, which makes the reservation one run. Memory with scanned descriptor records needs `VICTORY_HEAP_PARTITION=1`. Verify keeps the copy path authoritative and compares bytes. Unmapping an admitted range retires it and trips the breaker.
- Fixed a whole-buffer copy every time a binding crossed two views of a static arena. Static arenas no longer commit whole sections.
- Fixed: large physical-page arenas were never admitted when their views are not in the order of their pages, and a remap count outlived the memory it was about. Each refusal is now counted by reason.

### Submission CPU
- `LARP_BARRIERS_NARROW` (default on, `=0` restores the previous barrier output exactly): barrier SyncBefore is narrowed to the shading stages a list actually recorded since its last draining barrier (every stage after open, reset or a cut); SRV texture barriers carry the copy scope only for alias-copy sources, frame generation or upscalers (each list's first alias copy orders itself); the indirect-argument clamp records its own barrier; depth-twin global barriers are dropped where the twin copy is emitted; compute UAV buffer barriers narrow to compute while no graphics pipeline can store to buffers. Ported from Velox `f960227`, `07c82ec`, `0404bb7`, `bb1b3fa`, `893410f` (GPL-3.0-or-later).
- `LARP_BARRIERS_LAZY` (default now off, `=1` holds): title buffer-only barriers are held past compute dispatches that touch none of their buffers and recorded as one call at the first overlap, unresolvable access, draw, other command, cut, wait or close. Measured on, every held set was one call flushed alone, so nothing was saved. The periodic barrier line's calls saved now counts calls that joined a held set.
- The periodic barrier line also reports barriers recorded with one shading stage dirty or both, and compute-written buffer barriers kept wide by the graphics buffer-store latch (why narrowing stays rare). Stage notes at ray-tracing cut points are now explicit.
- Lane waits: a waiter whose want was met but not yet cleared takes its place and wakes its owners, the runner clears only the want it woke (a second waiter on one list could sleep to the 2 ms backstop), the count is published with a locked exchange so the per-call wake check is exact, and the lane re-lock after a ray-tracing cut publishes before it can block. The lane line splits backstop timeouts into calls already run and calls still to run.
- `VICTORY_HEAP_FEED=1` (default off): privately configured graphics-heap write announcements copy final bytes on the announcing thread and skip later use-driven refresh only for ranges fed to the same host copy. `VICTORY_HEAP_FEED_VERIFY=1` keeps legacy refresh authoritative, compares announced and legacy-copied coverage, attributes guard faults inside the fed span, and checks a frame-flip byte model with a fail-closed breaker. Both modes require all private entry hooks and layout rows.
- `VICTORY_WRITE_DRIVEN=1` (default off): keeps a page-to-host-copy reverse index and refreshes copies from write-watch journal pages instead of proving every used copy unchanged. `VICTORY_WRITE_DRIVEN_VERIFY=1` keeps use-driven refreshes authoritative and counts misses, extra copies and saved checks.
- `VICTORY_RESIDENT_BATCH=1` (default off): internal buffers only later submissions can name are made ordinarily resident and skip their synchronous proof wait; descriptor-visible memory keeps the wait, coalesced by residency generation. `_VERIFY=1` keeps the legacy waits and counts the skips. Empty texture blocks also linger briefly under the live switch before being dropped.
- `VICTORY_FAST_LIST_RESET=1` (default off): resetting a host list reuses its recording tables, moves their retired objects to the burial thread, and keeps allocators attached instead of close/park/reopen churn. `_VERIFY=1` performs the state transition but drops objects on the legacy thread.
- `VICTORY_BUFFER_POOL=1` (default off): size-classed upload, shared and UAV buffers are reused only after fence retirement, including upload buffers held by submitted lists. `VICTORY_BUFFER_POOL_VERIFY=1` keeps direct allocation authoritative and reports request, hit, miss and return counts without retaining pooled COM resources.
- `VICTORY_REFRESH_FRONT_PRUNE=1` (default off): with `VICTORY_SUBMIT_FAST_REFRESH`, `VICTORY_REFRESH_DEDUP` and write generations, written shadows may use the pre-dispatch clean proof, and closed-list refresh summaries feed the front scan. `_VERIFY=1` keeps legacy dispatch authoritative and counts what it would prune.
- `VICTORY_TITLE_CORES_SOFT=1` (default off): with `VICTORY_XLATE_TITLE_CORES`, the title's busiest threads keep their preferred cores but runtime threads are not selected away from them, so idle cycles remain usable. `_VERIFY=1` keeps the legacy exclusion and counts omissions.
- Batch 14 (no new switches): a submission only takes a list's retained lifetimes; the draw state is cleared when the title resets the list, on its recording thread, and any other use of a detached state clears it first.
- Batch 14: a submission takes the idle host lists it needs under one lock (kind matching and byte accounting unchanged), making any shortfall outside the lock.
- Batch 14: clearing a draw state forgets its table slots by generation count instead of walking them (ported from Velox Wave 6B.2 `fad3878`, GPL-3.0-or-later), with a full forget on wrap.
- Batch 14: barrier merging and the compute-list barrier path reuse thread-owned vectors instead of allocating per call; an indirect-draw drop and out-of-range copy warnings no longer format on every occurrence; the texture-event drain looks at its queue with one lock when nothing is queued.
- Batch 16: a recording lane publishes its run count once per burst of one list's calls (at most 16, at a list change, when the ring drains, and before anything that can block) instead of a locked store per call; a waiter that has told its target is still woken at once. Waits that hit the 2 ms backstop are counted in the lane line.
- Batch 16: the release build's allocator is mimalloc under the counting wrapper (cargo feature `mimalloc` of `larp-gpu`, on by default).
- Batch 16: the Opus decoder's output space is kept per thread instead of allocated and cleared per packet.
- Batch 17: `LARP_FAST_STAND` (default on, `=0` restores the per-entry path exactly): when a table list is built from the list before and no count moved, the entries whose 32-byte record is the one their word was found from are carried by a tight run, and only the entries that differ take the full per-entry path. Diagnostics builds still compare each carried entry with a fresh build.

### Shader lowering
- `VICTORY_SHADER_RECORD_INDEX=1` (default off): lowers eligible indexed table-view reads to load a host slot from the copied runtime descriptor record, with a narrow inline constant-record path. `VICTORY_SHADER_RECORD_INDEX_VERIFY=1` compiles/checks the candidate while keeping the legacy translation authoritative. Whole-archive validation passes; host integration remains in progress.
- `VICTORY_SHADER_WAVE32_LOWER=1` (default off) lowers suitable wave64 compute programs with exact split-wave forms before considering folded emulation, applies the conservative wave-split bitcode proofs, and batches paired first-lane exchange values into one synchronization round. `VICTORY_SHADER_WAVE32_LOWER_VERIFY=1` compiles the candidate while retaining the exact shader. Runtime telemetry reports shader, unfolded, native-wave32, removed-exchange/barrier, and fallback counts.

### Pipeline preparation
- Warm markers use the selected pipeline-library namespace for non-default ABIs. Default-ABI runs continue to use existing `warm-done.txt` entries.

### DualSense
- `VICTORY_DUALSENSE=1` (off by default): shows the title's light bar colours and adaptive trigger effects on a DualSense (USB or Bluetooth, found through Win32 HID) and plays its haptic submix on the pad's actuators (channels 3 and 4 of its WASAPI endpoint). The title hook addresses come from `VICTORY_DUALSENSE_HOOKS=<key=value,...>` (module-relative addresses, structure offsets and the mixer function's first bytes as `mixer_prologue=<hex>`, at least 14 bytes; keys listed in `dualsense_hooks.rs`); with any key missing or malformed only the light bar default runs.
- `VICTORY_HAPTICS_GAIN_DB=<n>` (default 8), `VICTORY_HAPTICS_LOG=1`, `VICTORY_PAD_EFFECTS_LOG=1`: haptics gain and logging of haptic levels and of each kind of pad effect seen.

### Memory (Batch A)
- `VICTORY_PAGE_CLASSES=1`: records each allocation's XMem flags and each physical page's flags, for page-home eligibility. Off by default.
- `VICTORY_PAGE_HOME_FLAGS=<list>` (for example `0x380`): the physical-page flag values eligible for page home. Read once; empty means none.
- `VICTORY_PAGE_SOURCES=1` (verify: `VICTORY_PAGE_SOURCES_VERIFY=1`, every page with `VICTORY_PAGE_SOURCES_VERIFY_EVERY=<n>`): per-page DirectStorage source map, capped by `VICTORY_PAGE_SOURCES_MB` (default 64). Verify rebuilds 1 in N pages and counts mismatches.
- `VICTORY_PAGE_HOME=1`: releases RAM of streamed, verified pages once their bytes are in VRAM, and restores them on touch. Refused while `VICTORY_POOL_HEAP=1`. Off by default.
- `VICTORY_TITLE_WORKING_SET=1` (verify: `VICTORY_TITLE_WORKING_SET_VERIFY=1`, which logs both figures): `XMemGetWorkingSetStatistics` reports the title's own committed, physical and heap memory instead of the process commit.
- `VICTORY_TITLE_ARGS=<words>`: appended verbatim to the title's arguments, split at white space (for example `+disableSharedPools`).
- `VICTORY_GPU_BCPACK_TEXTURE=1` (verify: `VICTORY_GPU_BCPACK_TEXTURE_VERIFY=1`): decodes eligible BCPack textures on the GPU into reserved textures. CPU fallback on any ineligible chain.
- `VICTORY_TILES_ALL=1`: admits every eligible texture to the tiles path, whole texture.
- `VICTORY_TILES_EVICT=1` (verify: `VICTORY_TILES_EVICT_VERIFY=1`): evicts idle, unreferenced reserved textures whole.
- `VICTORY_POOL_TEX_EVICT=1` (verify: `VICTORY_POOL_TEX_EVICT_VERIFY=1`) is explicitly opt-in: unset leaves pooled host textures resident as before.
- `VICTORY_TILES_COPIED=1`: the staging-snapshot path that the live BCPack texture decode needs.
- `VICTORY_ALLOCATORS_PER_RECORDING=1`: one command allocator per recording.
- `VICTORY_DS_GPU_DECODE=1` (verify: `VICTORY_DS_GPU_DECODE_VERIFY=1`): file-backed DirectStorage requests into physical pages (zlib, BCPack, or zlib then BCPack) are decoded on the GPU into decoded-page buffers. The request completes only after the decode's fence has passed, from a completion thread, so workers never wait. Whole pages are left without RAM and rebuilt from source on a CPU touch; partly covered pages get their bytes read back. Verify keeps the CPU decode authoritative and compares both page by page (mismatches are counted and must be 0). Takes precedence over `VICTORY_GPU_BCPACK_TEXTURE`; `VICTORY_GPU_BCPACK` is ignored while it is on.
- `VICTORY_DS_GPU_DECODE_MB=<n>` (default 512): cap on decoded-page buffers; `VICTORY_DS_GPU_DECODE_TTL_S=<n>` (default 120): how long an unconsumed buffer is kept.
- `VICTORY_NO_CPU_STAGING_WHEN_GPU=1`: a texture upload served from decoded buffers reads, hashes and detiles no title memory on the CPU; the CPU staging is prepared lazily, with the fallback counted by reason, only if the GPU path fails.
- GPU zlib can write into a GPU buffer (batched, chained into BCPack) with no 64 KiB output or 256-block cap; the per-second line counts requests over the old caps.
- `VICTORY_AUTH_BACKING=1` (verify: `VICTORY_AUTH_BACKING_VERIFY=1`): canonical physical-page registry (generation per page, address aliases, protection and cache class, fence-governed retirement) and a dynamic guest segment directory that backs GPU-owned linear pages with local-heap tiles in reserved buffers. Off by default; verify keeps the legacy path authoritative and trips a per-class breaker on any mismatch. `VICTORY_AUTH_BACKING_C_MAX_MB` caps the directory's heap memory (default 2048).
- `VICTORY_AUTH_BACKING=1` also admits, at birth, write-back direct allocations that are coherent or CPU-readable (class A) and upload-heap direct allocations proven CPU-store, GPU-read (class B, only with GPU upload heap support), and gives every admitted range (A, B and the directory's C) no replica: no shadow, no write-watch, no refresh and no speculative relay fetch. Off by default; with it unset nothing changes.
- `VICTORY_AUTH_BACKING_VERIFY=1`: keeps the legacy path authoritative, counts what would be admitted, checks each class's backing with exact bytes (CPU write then GPU read, and the reverse for A) and trips that class's breaker on any mismatch (logged once with class, length and offset). Off by default.
- `VICTORY_AUTH_BACKING_UPLOAD_RESERVE_MB=<n>` (default 1024): local video memory class B leaves free; below it class B falls back to legacy allocation.
- The registry hooks no longer drop events when a lock is busy (they wait), the directory's heaps are made outside the registry lock, and a released address range forgets its protection.

- With `VICTORY_AUTH_BACKING=1`, shader-visible view descriptor heaps are admitted as class A at birth (write-back, below 40 bits), so guest records are readable by the GPU without a copy.
- `VICTORY_TARGETED_BUFFER_UAV=1` with the guest descriptor path also names the segment buffers in its UAV barriers.
- `VICTORY_STREAM_DIRECT_TEX=1` (verify: `VICTORY_STREAM_DIRECT_TEX_VERIFY=1`): producer-side direct texture streaming. Each compressed page-destination request is classified (whole pages, no CPU alias, one consuming texture with at least one whole level); verify decodes the same bytes on the GPU into scratch, converts each level once (a buffer-to-texture copy when linear rows already match the copy footprint, otherwise a detile) into a private texture, and compares the read-back subresources with the CPU result, tripping a per-codec breaker on any difference. Independent of `VICTORY_TEX_GPU_HOME*`. Live mode only classifies and counts (no write is held back yet). Off by default.

### Title execution
- `VICTORY_LISTED_HOOKS` loads checked hook sites from an external image/RVA list.
- `VICTORY_FENCE_RETRY=1` parks at a listed fence retry. `_VERIFY=1` keeps the original yield and checks the parking decisions.
- `VICTORY_DESCRIPTOR_HOOKS` / `_VERIFY` observe listed descriptor stores and compare their coverage with the legacy scan.
- `VICTORY_RING_CLAIMS` / `_VERIFY` capture listed allocator claims and rotations for write-coverage diagnosis.
- The descriptor hook coverage file can certify exact heap identities for notified-slot sync, with fallback after event loss or remapping.

### Descriptors and binding
- `VICTORY_LIST_POOL=1` (verify: `VICTORY_LIST_POOL_VERIFY=1`): command-allocator pool. Idle host lists are capped at 1.25x the recent peak (floor 32), and preludes are pooled and reused only after their submissions finish. Unset keeps list recycling as before; `0` still turns recycling off.
- `VICTORY_HEAP_PARTITION=1` / `VICTORY_HEAP_PARTITION_VERIFY=1`: a large shader-visible view heap whose guest memory-protection ranges have a strict persistent read-only prefix is mirrored only through that prefix, leaving the remaining host slots to dynamic tables. Live mode keeps writes above the boundary out of the persistent scan/mirror path; verify keeps the legacy full heap authoritative and counts dirty, mirrored, root-table and indexed-access distribution. Indexed access above the persistent prefix trips the fail-closed breaker. Telemetry: `heap_partition: mode=... partitioned_heaps=... persistent_slots=... dynamic_slots=... dirty_pages_below=... dirty_pages_above=... mirrored_below=... mirrored_above=... root_tables_below=... root_tables_above=... indexed_above=... mismatches=... breaker=...`.
- `VICTORY_HEAP_SCAN_PREFIX=1` / `VICTORY_HEAP_SCAN_PREFIX_VERIFY=1`: keeps the legacy unpartitioned host heap layout but stops the submission scan at the same persistent prefix. Draws still make the transient slots they bind; a heap-sync helper sweeps transient slot metadata round-robin, about one full range a second, and unmakes slots whose generationed view key no longer resolves. Verify scans everything and compares the record each submitted list used with the record present at submission. Indexed access above the boundary trips the fail-closed breaker, after which the scan is full again. Whole-heap shader-computed indexing is reported as unknown rather than covered. `VICTORY_HEAP_PARTITION` takes precedence. Telemetry: `heap_scan_prefix: mode=... pages_skipped=... records_skipped=... draw_made_above=... held_not_bound_lately=... sweep_slots=... sweep_unmade=... sweep_freed_objects=... verify_entries=... mismatches=... indexed_above=... whole_heap_indexing=unknown breaker=...`.
- Fixed: the protections of the parts of a split placeholder were not recorded, so heap partitioning never found its boundary. The protections found under each large view heap are logged.
- Fix: `D3D12_RESOURCE_DESC1` is read with its C layout (64 bytes, mip region at byte 52). Resource allocation info for several newer descriptions read every one after the first from the wrong place, and the sampler feedback probe read past the description.
- `VICTORY_XLATE_CBV_RAW=1`: table constant buffers are read as bounded raw views in shaders.
- `VICTORY_XLATE_CBV_MIRROR=1` (with `CBV_RAW`): constant buffer slots hold raw views of their buffer's host copy, so CBV tables bind in place with no per-draw copy.
- Heap-selected constant buffers are read raw under `CBV_MIRROR` whatever ABI the shader's tables use, including descriptors typed at run time; `shader_hazards` counts any left on the old ABI.
- The mirrored CBV line also reports constant slots made again and reused, and their time.
- Mirrored constant buffers are refreshed at submission like buffer views.
- `VICTORY_DYNAMIC_SLOTS_CAPPED=<n>`: dynamic descriptor slots on heaps capped at 1,000,000 views (2^16 to 2^18, default unchanged).
- A log line reports the most dynamic slots held at once and tables refused.
- `VICTORY_XLATE_DESCRIPTORS` / `_VERIFY`: versioned descriptor publication metadata (partial, metadata only).
- `VICTORY_XLATE_HEAP_WINDOW=<start>-<end>` (or `<end>`): on hosts that cap view heaps, a view heap too big for the cap leaves out that hole of title slots; slots past it move down, and the dynamic slots take what is left. Translated shaders apply the same hole (two host root words), and an index in it reads the null slot. The shader cache key changes only while this is on. Tables reaching the hole or past the end are made afresh and counted.
- `VICTORY_XLATE_HEAP_WINDOW_VERIFY=1`: heaps hold every slot as before; each table is checked against what the hole would do, counting gained tables and mismatches (tables held now but not with the hole, and views written in it). Both modes log a census of written slots and table starts by 4,096 slots.
- `VICTORY_XLATE_CBV_REUSE=1` (with `CBV_MIRROR`): raw views of mirrored constant buffers are made once per thread and copied into slots that show the same record again. `_VERIFY` compares the cached range instead. The line also counts why constant buffers are not mirrored; verify counts cached views found as hits.
- `VICTORY_GPU_EXPAND_CENSUS=1`: logs a read-only per-frame census of draw segments, crossable state breaks, descriptor-slot use, and GPU-expansion ABI classes.
- `VICTORY_GPU_MIRROR=1`: experimental descriptor mirroring; guest view slots are published into compact host slots and shaders resolve them through a GPU-patched mirror map. The shader cache key changes only while this is on.
- `VICTORY_GPU_MIRROR_VERIFY=1`: keeps legacy descriptor publication authoritative while mirror allocation, generations, and sampled slot metadata are checked and counted.
- The mirror allocator sweeps at most 8,192 slots per allocation and not again until a fence moves, and counts free slots without locking: a full mirror of young slots made every allocation sweep the whole mirror under one lock and stalled all recording threads.
- `VICTORY_GPU_MIRROR_VERIFY=1` counts slots that show a view awaiting its flip as pending instead of mismatches; the line's mirror cap is the largest of the heaps'.
- `VICTORY_ROOT_SRV_LIMIT=1`: root SRVs are bound as root descriptors on 16 bytes below their address, and shaders bound every read by a host-computed limit (zeros past it), instead of one-view tables in per-list dynamic slots. Shaders with a root SRV read the limit does not cover keep the tables, as do pipelines whose root signature would pass 64 dwords. The shader cache key changes only while it is on.
- `VICTORY_ROOT_SRV_LIMIT_VERIFY=1`: root SRVs stay tables; each new one is checked against the descriptor and limit the live mode would bind (limits past the host buffer must be zero).
- A translation ABI line counts shaders that kept legacy table CBVs (ambiguous provenance under the raw ABI) and shaders that kept root SRV tables, while the GPU mirror or its census is on.
- `VICTORY_SLOTS_FOR_INDEXED=1`: heap slots the title copied or wrote that wait for a draw's table (or were left to one) are made, with their buffers brought up to date, before any shader that picks heap slots by an index it computes runs; later such lists of the frame refresh the same spans. `_VERIFY=1` only counts null or stale slots such a shader could read.
- `VICTORY_TABLE_SCOPE=1`: read-only SRV table groups whose entries are buffers or title-filled textures get a certificate (per-64-slot publication epochs, record words); later draws replay its readiness once per list and skip the entry walk. Off while the GPU mirror is active. `_VERIFY=1` keeps the walk and compares resource sets at submission.
- `VICTORY_TEXTURE_PRELUDE=1` (with `VICTORY_TABLE_SCOPE=1` and `VICTORY_PRELUDE_UPLOADS=1`): certified groups' title-filled textures are uploaded at submission instead of per list replay. `_VERIFY=1` counts uploads the walks made that the prelude would not have.
- Descriptor heaps keep per-64-slot publication epochs (bumped only while table scope is on).

### Memory sync
- `VICTORY_WATCH_INDEXED_ASK=1` indexes successful write-watch query ranges and skips constructing redundant flush queries while a submission's answer is held.
- `VICTORY_LIST_REFRESH_PLAN=1` compiles compressed refresh summaries at command-list close for submission planning.
- `VICTORY_CLEAN_REFRESH_BATCH=1` reuses clean-range proofs in groups at the refresh frontier. Writes or an expired proof fall back to the regular refresh check.
- `VICTORY_CARD_PACK_BEFORE_LOCK=1` prepares eligible read-only card sends before acquiring the shared card-state lock. Each switch has a `_VERIFY` mode that keeps the legacy result authoritative.
- `VIKIT_DIRECT_TEXTURE_UPLOADS=1` routes direct-backed textures through the GPU upload prelude, including linear layouts. CPU staging and the copy-ahead worker no longer supply their texture rows.
- `VICTORY_RESERVED_TEXTURE_ALLOCATION=1` sends eligible on-demand allocations to `CreateReservedResource` before trying any pooled fallback.
- `VICTORY_TEXTURE_BUDGET_PRESSURE=1` blocks speculative texture admission at the DXGI texture budget line and uses resident bytes in the idle sweep.
- The opt-in memory ledger includes owned shadow buffers, windows, and the main and staging sides of card copies.
- `VICTORY_REFRESH_PREFILTER` / `_VERIFY` plan buffer write-watch asks around published ranges.
- The prefilter also checks held write-watch answers before rebuilding a texture refresh.
- `VICTORY_ASK_PIPELINE` merges early write-watch results from closed-list hints before the final ask. `_VERIFY` samples without resetting.
- `VICTORY_QUEUE_KIND_CENSUS` counts real title submissions by queue type.
- `VICTORY_CARD_PACK_AHEAD` packs CPU-side sends during sync-list setup. `_VERIFY` compares the packed bytes and offsets.
- `VICTORY_CARD_PACK_DEFERRED` sends immutable short runs to a worker and gates GPU consumption on its completion fence. `_VERIFY` compares the resulting payload with the original packer.
- `VICTORY_CARD_PACK_NO_WAIT=1` packs on the calling thread when the shared copy workers are occupied. `VICTORY_CARD_PREP_PROFILE=1` reports card preparation phases and pack joins in release builds.
- `VICTORY_QUEUE_PUBLICATION` lets relay fetches stamp the last queued send while the next is prepared. `_VERIFY` audits the legacy publication order.
- `VICTORY_GUARD_STRIPES` opens supported physical views outside the global guards lock and invalidates all aliases. `_VERIFY` checks routing with the legacy fault path.
- `VICTORY_POOL_COMMIT=1`: physical-page sections are made committed whole, so they can be opened as host heaps; a refused section falls back to reserved.
- `VICTORY_INPLACE_PROBE=2` also opens the biggest committed physical-page section as a heap for a moment and reports its cost, the largest placed buffer and a GPU read check.
- The in-place census runs a third time, at 330 seconds.
- `VICTORY_POOL_HEAP=1`: committed physical-page sections are held open as host heaps with one buffer over each, and the line reports pinning cost.
- `VICTORY_POOL_CENSUS=1`: counts how landed and refreshed ranges split into runs of committed sections.
- `VICTORY_POOL_HEAP=1` now opens section extents on demand rather than from the reporting sweep, with close/reopen serialized and real `Arc` leases held through GPU use. `VIKIT_SECTION_SUBRANGE=1` maps only the 64 KiB-aligned enclosing demand span (at most 16 MiB), refuses uncommitted or partially overlapping spans, and caps live plus pending-unmap pinned bytes at 256 MiB.
- `VICTORY_CARD_BOUNDED_STAGING=1`: eligible unwritten card-send packs use a 64 MiB fence-retired upload ring; full or oversized rings fall back to legacy per-flight staging, which remains for correctness. `_VERIFY=1` keeps legacy staging authoritative and compares the ring probe.
- `VICTORY_MEM_LEDGER=1`: opt-in accounting of selected runtime backings (direct XMem, page-pool extents, tile heaps, texture/staging pool blocks, and the bounded upload ring); ownership is not yet complete for every shadow or individually committed texture.
- `VICTORY_POOL_HEAP=1` now opens a committed view of its own of each section (`OpenExistingHeapFromAddress1`) and no longer needs `POOL_COMMIT`. A heap opened from a section's handle left the section's whole commit charge behind after the process exited; that path is refused unless `VICTORY_POOL_FROM_MAPPING=1` is set.
- `examples/pool_commit_leak.rs`: measures, in child processes, whether a section's commit charge outlives the process for each way of opening it as a heap.
- With `VICTORY_FETCH_STEPDOWN=1`, a host list that cannot be made is asked for again after 5, 50 and 250 ms, and the refusal is logged with the commit state; a state prelude list that failed once is no longer kept as missing.
- `VICTORY_GPU_LAND=1` (with `POOL_HEAP` and the relay): a scatter pass after the card's compare writes changed bytes of flagged windows straight into held sections, using a VRAM snapshot ring (`VICTORY_GPU_LAND_RING_MB`, 256) and per-piece page tables. The landing then updates only the CPU side for those pieces.
- `VICTORY_GPU_LAND_VERIFY=1`: the landing checks that title memory holds what the CPU merge would have put, and counts agreeing, explained and other pages.
- `VICTORY_GPU_LAND_VERIFY=1`: pages explained by a CPU write since the snapshot or a pre-snapshot difference are counted apart, and such a piece goes back to the CPU merge; warnings give address, piece and flight.
- `VICTORY_GPU_UPLOAD=1`: refreshed ranges of card copies in held sections or opened private memory are copied into the CPU side by a copy queue while the submission is prepared (waited for), not by the CPU; they go up as before.
- `VICTORY_GPU_UPLOAD_VERIFY=1`: keeps the CPU copies and compares them with the copy queue's, counting bytes newer in title memory apart from wrong ones.
- `VICTORY_GPU_UPLOAD_VERIFY=1` classifies each compared range as stable (published and unwritten since the refresh), racing or unprovable, and counts wrong bytes per class (stable must be 0).
- `VICTORY_GPU_UPLOAD_STABLE_ONLY=1`: with `VICTORY_GPU_UPLOAD=1`, only stable ranges are taken by the copy queue; others are copied on the CPU.
- `VICTORY_GPU_UPLOAD_GATHER=1`: refreshed ranges are packed by one compute pass per submission (4 KiB runs from up to 8 sources) on a queue of their own, with per-submission upload batches; unaligned edges stay on copy commands. Implies stable-only; ranges not stable after the read are copied on the CPU. `_VERIFY=1` compares the packed bytes with copy commands.
- Private title memory opened as heaps for uploads uses one heap per copy, leased while read; a free closes admission and drains reads first. Private sources stay off until the native free path reports frees (`VICTORY_GPU_UPLOAD=1` then refreshes private copies on the CPU).
- `VICTORY_GPU_LAND_VERIFY=1` keys snapshot counts by flight and re-reads a disagreeing page (and asks the write watch) before calling it unexplained.
- `VICTORY_GPU_LAND_NO_FETCH=1`: owned landed pieces whose title memory is published and unchanged since the snapshot take their CPU-side bytes from title memory instead of fetching them from the card. `_VERIFY=1` fetches all and counts what would be avoided.
- `VICTORY_M6_CENSUS=1`: logs card copies by read frequency (hot, warm, cold, never), placement and GPU writes, and the VRAM held by cold read-only copies in held sections.
- The card's scatter looks at whole flagged pieces, cut to the copy: a second declared range in the same piece was left unlanded once the first range's compare stored the piece's hashes.
- `VICTORY_FETCH_STEPDOWN=1`: fetch buffers step down in size and a fetch with no memory is skipped and logged instead of ending the run.
- `VICTORY_LAZY_COMPARE_VERIFY_MB=<MiB>`: counts the written pieces of big card copies that comparing only recently written pieces would miss; compares are unchanged.
- `VICTORY_LAZY_LAND_VERIFY=1`: checks owned landing deltas against eager merges and tracks sampled lifetimes for the selected protection.
- `VICTORY_CARD_PASS_TIMING=1`: reports GPU hash and compare time.
- `VICTORY_CARD_MASK_PLAN` / `_VERIFY`: indexes the existing compare results and checks piece selection.
- `VICTORY_COHERENCE` / `_VERIFY`: checks stable shared-clean blocks against the write journal.
- `VICTORY_SPARSE_SNAPSHOTS` / `_VERIFY`: commits snapshot pages on demand and checks prepared reads.
- `VICTORY_RELAY_COALESCE` / `_VERIFY`: indexes ready relay copies and checks grouping and order.
- `VICTORY_RING_VERIFY=1`: compares advancing upload ranges with journaled dirty bytes.
- `VICTORY_REFRESH_PLAN_AHEAD_VERIFY=1` compares pre-lock refresh spans with the unchanged submit-time plan.
- `VICTORY_COHERENCE_PROFILE=<path>`: exports allocation size and usage observations.
- `VICTORY_SIZED_PLACEMENT` / `_VERIFY`: reads size-bucket rules from the placement policy.
- `VICTORY_LAND_PAGES=1`: the card's compare also marks changed 4 KiB windows; landing fetches and merges only those.
- `VICTORY_LAND_PAGES_VERIFY=1`: fetches whole pieces and counts changed windows the mask missed.
- `VICTORY_WRITE_GEN=1`: a refresh check of fully guarded memory unchanged since it was last clean returns at once.
- `VICTORY_WRITE_GEN_VERIFY=1`: runs both checks and counts wrong "clean" answers.
- Write generations are bumped after every guard-bit change, including bits set beside a guard.
- `VICTORY_WRITE_GEN_WATCHED=1`: write-watched ranges keep a clean check for the rest of the submission's asking.
- `VICTORY_REFRESH_JOIN=1`: a refresh joins an earlier one of the same copy that it touches, across up to 32 refreshes of other copies.
- Flights whose shaders may write remapped pages land before the remap (`VICTORY_LAND_BEFORE_REMAP=0` turns it off; on by default).
- A submission's write-watch askings hold only the pages they ask about (`VICTORY_ASK_HOLD_ALL=1` restores the old hold).
- A late lock-free fault no longer undoes a guard taken since.
- Small textures placed back to back no longer make each other stale.
- Small unordered-access textures get their host copies with their views.
- A view without a length no longer reads past its window.
- `send::take` copies are split into tasks across the landing threads; card "before" buffers are read without a lock.
- `VICTORY_PROT_MAP=1`: per-protection-class counts of faults, refreshes, checks and copies (measurement only).
- `VICTORY_LAZY_CENSUS=1`: counts landed pages the CPU touches before the next frame line (measurement only).
- Count touches by protection class at the first frame line and before re-landing with `VICTORY_LAZY_CENSUS_CLASSES=1`.
- Check those first-line counts against the original census with `VICTORY_LAZY_CENSUS_VERIFY=1`.
- `VICTORY_INDIRECT_SAFE` (default on, `=0` restores the old rules): a list's indirect budget saturates once a record does not fit, and dispatch records with more than 65,535 groups in y or z run empty.

### Translation and recording
- `VICTORY_GPU_EXPAND=1`: consecutive draws or dispatches of one list that differ only in root constants and arguments are recorded as one `ExecuteIndirect` over CPU-packed records. `_VERIFY=1` records as before and checks the packing against the calls actually issued.
- `VICTORY_LIST_STATE_MEMO=1`: redundant vertex/index buffer, topology, viewport, scissor, blend factor, stencil reference and root view sets on a list are skipped. `_VERIFY=1` counts them.
- State sets, descriptor tables, barriers and markers no longer end a packed segment's staged root constants (they close only the open segment), so the expansion and the state memo apply with DRED markers on.
- `VICTORY_XLATE_LIST_RECYCLE=1`: host lists whose submissions have run are reset on a thread of their own and only then go back to the idle pool. `_VERIFY` resets them in place and counts what would move.
- `VICTORY_XLATE_TITLE_CORES=1`: every two seconds the title's busiest threads (2, or `_N`) each get a physical core, and our own threads are kept off those cores. `_VERIFY` only logs the placement. Nothing is placed while `VICTORY_CCD` or `VICTORY_FAST_CORES` place our threads.
- Per-present diagnostics lines for the heap window, constant view reuse, list recycling and thread placement.
- Thread placement logs each busy thread's start module and skips its first look; a thread keeps its core while it stays among the busiest.
- `VICTORY_ROOT_TAILS=1`: a root SRV table's refresh of a host copy's tail leaves out what the list already asked of that copy since its last change. `_VERIFY` asks in full and counts.
- `VICTORY_SHARED_TABLES=1`: fresh tables without constant views are shared by a frame's lists and given back with the last one. `_VERIFY` counts what would be shared.
- The refresh of mirrored constant buffers per table entry has its own timeline span.
- Per-draw recording avoids heap allocations and COM reference traffic (stack table selection, borrowed slot lookups, cached command signatures).
- A dispatch waits for its compute pipeline until it is made instead of being dropped (its test follows, `923e38c`).
- A panicking pipeline build is refused and its worker carries on.
- The pipeline library is not saved again mid-burst or under memory pressure.
- `VICTORY_CLOSE_GUARD=1` (default off): checks the copy, upload, indirect and dispatch arguments before a command list closes and clips or skips a bad one; `VICTORY_CLOSE_GUARD_VERIFY=1` only counts and logs. A list that fails to close names its purpose and the last bad argument.

### Textures
- `VIKIT_TILES_RECLAIM=1`: widens reserved-texture admission to eligible read-only regenerable textures; reserved resources no longer narrow their base mip, and live NULL unmapping remains disabled because stale descriptor publications are not yet proven drained.
- `VIKIT_TILES_DROP_EMPTY_HEAPS=1`: permits dropping the last fully free tile heap; exact heap destruction and submitted-release bytes are counted (not claimed as measured DXGI budget reduction).
- Every pipe and bank XOR tiling mode is addressed on both consoles, once the texture's start is block-aligned.

### Shaders
- `VICTORY_BARRIER_UNIFORM=1`: a compute group barrier waits only where every thread of the host group reaches it (no lane-divergent flow, no loop a lane can leave at the iteration limit); elsewhere it is a fence. A wait no thread can leave no longer hangs the GPU.
- `VICTORY_SHADER_WATCHDOG=<n>` (`1`: 65,536): every loop back edge and meeting poll of a compute program counts on one per-thread counter; at the limit the thread leaves as at the loop limit.
- `VICTORY_LOOP_LATCH_SAFE=1` classifies divergent loop-closing branches before choosing group waits. Barrier and watchdog settings also key shader translations.
- `VICTORY_LDS_BOUNDS_EXEMPT=<hash>[,..]`: programs that use shared memory past their header size keep it (none by default).
- `calculateLOD` leaves an array's slice coordinate undefined.
- `VICTORY_SHADER_GUEST_SRD=1` (verify: `VICTORY_SHADER_GUEST_SRD_VERIFY=1`): lifted shaders read raw and structured buffers straight from the guest view-heap records, with bounds checks; shaders that cannot are translated the old way and counted by reason. Off by default; keys pipeline libraries and translations. Translation stays held until `VICTORY_AUTH_BACKING=1` is on, the segment table exists and every view heap's records are readable in place (class A). Class C ranges are read through a segment view band: 4,096 raw UAV slots at the top of the dynamic band of every shader-visible view heap, with a 2 MiB-page directory and segment rows bound as a root SRV, updated in queue order with generations; a row newer than the draw's epoch is not trusted and the shader takes the old path. Verify also compares the directory's translation with the legacy view and trips the breaker on a difference.
- With `VICTORY_SHADER_GUEST_SRD=1` live (and no verify), a fresh table can omit the host buffer view and its table-plan entry when a direct allocation lease keeps the whole access range mapped through the list's fence. Sparse Class C slots keep their host views while remapping is possible. Unrelated remaps leave the skipped ranges valid. Off by default.
- `VICTORY_SHADER_GUEST_SRD=1` with `VICTORY_AUTH_BACKING=1` now releases translation as soon as one shader-visible view heap has its records in place (class A write-back or class B upload memory, whether the runtime made the heap or the title placed it); the segment band is also carved from view heaps with a window hole or raw twins (and, fixed, from a heap capped at the host limit, where it used to land past the heap), the line reports `mode=live|partial|held` with `held_reason=`, class A and B allocations get band slots and directory rows for their whole 2 MiB pages and their slots can skip host views too, and the descriptor scan leaves matured constant-buffer records unmade while no legacy pipeline reads the heap (a full buffer pass runs before the first one that does). Off by default.
- `VICTORY_DIRECT_RECORD=1` (verify: `VICTORY_DIRECT_RECORD_VERIFY=1`): counts which written-down lists are eligible for direct recording (only ordinary draws, dispatches, state, barriers and copies; indirect executions, mesh work, queries, predication, memory-value waits and writes, syncs and our own work fall back, counted by reason) and logs `direct_record:`. Live recording itself is held. Verify decodes each stream command from the stream's words and compares it with what the legacy method received; a difference trips the breaker. Off by default.
- Raw-ABI shader cache entries have their own header, so a damaged entry never loads as the other ABI.
- `VICTORY_LICM_CBUF=1|2`: constant buffer rows at constant indices (2: also descriptor handles) leave loops even from blocks that run only some rounds. Off by default; keys shader translations and the pipeline library namespace when on.
- `VICTORY_LEGACY_FINITE=<mask>` (for example `31`): the legacy multiply `0 * x = 0` becomes a plain multiply where both factors come from constant buffers, textures or buffers (or sums, products, selects, minima, maxima, loop phis of them). Off by default; keyed when on.
- `VICTORY_MOVREL_WATERFALL=1`: waterfall loops over an M0 register index (`v_movrels` / `v_movreld`) run once per lane instead of once per distinct index. Off by default; keyed when on.
- `VICTORY_SHADER_LOOP_LIMIT_OF=<16-hex hash>:<limit>[,..]`: a loop limit of its own for the named programs; empty by default, malformed entries are logged once and ignored. Keys only the named programs.

### Rendering
- Ambient stand-ins read depth in a valid state and type.
- Rays that find nothing get no sky in opaque and transparent passes.

### Streaming
- GPU BCPack decoder (`gpu_stream::bcpack::BcpackPipeline`): BC1/3/4/5/6H/7 streams decode batched on the GPU, byte-identical to the CPU decoder. Standalone; not yet wired to DirectStorage.
- DirectStorage: `EnqueueSignal`, error event and record, `Query`, the legacy `CreateQueue` and `QueryInterface`.

### Diagnostics
- `VICTORY_PAGE_CENSUS=1`: physical page census (pages shown, streamed by codec, CPU and GPU touches, read/write, working set, re-streams), every 10 s; `VICTORY_MEM_LEDGER=1` adds command allocator counts. A second line, `page census, consumers:`, splits the P1 and touched-after-stream cohorts and the address-destination streams by the texture, buffer, window or card copy covering them.
- The device-removed listing gives, for a null heap slot a draw binds, the title's record there and whether the slot is waiting for a draw's table.
- `VICTORY_XLATE_SPANS=1`: translation attribution spans in the timeline.
- `VICTORY_XLATE_SEQUENCE_CENSUS`, `VICTORY_XLATE_DESCRIPTOR_CENSUS`, `VICTORY_XLATE_FRESH_CAUSES`: translation censuses.
- Timeline capture windows (`VICTORY_TIMELINE=<s>+<s>,<frames>,<path>`).
- "refresh check: …" sub-spans and a per-frame line of refresh steps against host copies.
- Per-frame lines for windowed landing, write generations and mirrored CBV tables.
- `VICTORY_FAULT_CLASSES=1`: per-frame split of write faults on guarded memory (first since guarded, repeats, duplicates in flight, found open, top sections), and `VICTORY_GUARD_STRIPES_VERIFY=1`: a per-frame guard-stripe projection (alias consistency, imbalance). Diagnostics builds only.
- `VICTORY_TITLE_GPU_TIMING=1` / `_VERIFY=1` (aliases `VICTORY_PHASE0_TIMING` / `_VERIFY`): the per-frame `critical_path:` line joins direct, compute and copy queue busy intervals (each converted with its own clock calibration), cross-queue waits, idle gaps, missing-pipeline drops and omitted indirect commands to the frame token and names the edge that bounds the frame. Off by default; verify adds the delta against the earlier direct-queue aggregation.
- `VICTORY_SCOPED_INDIRECT_BARRIER=1` (verify: `VICTORY_SCOPED_INDIRECT_BARRIER_VERIFY=1`): the post-clamp UAV barrier names the clamp's own scratch and budget buffers instead of every resource, only for buffers the list made itself and nothing aliases; any alias or unknown ownership keeps the global barrier, and a bound buffer outside the set trips a breaker. Off by default.
- `VICTORY_DIRECT_INDIRECT=1` (verify: `VICTORY_DIRECT_INDIRECT_VERIFY=1`): an indirect execution may read its producer's argument bytes in place, with no clamp pass and no scratch copy, but only for bytes proven in range against a model of the clamp; no GPU producer can be proven, so live use falls back (counted `unproven`). Verify keeps the clamp and notes on the GPU how many records it wrote equal to the producer's bytes and how many it changed; a changed record is a mismatch and trips the breaker. Logs `direct_indirect:`. Off by default.
- `VICTORY_NATIVE_QUEUE_SYNC=1` (verify: `VICTORY_NATIVE_QUEUE_SYNC_VERIFY=1`): classifies the host's cross-queue boundaries (eligible only when no guest memory value and no CPU read, map, remap or present crosses them) and has the `Signal`/`Wait` and buffer-barrier handoff for an eligible one; the host's current boundaries are all CPU-visible, so they stay on the CPU relay and are counted. Verify checks the fence value was reached when the relay finished. Logs `native_queue_sync:`. Off by default.
- `VICTORY_COPY_FOOTPRINT=1` (verify: `VICTORY_COPY_FOOTPRINT_VERIFY=1`): per host copy, the bytes asked in each window (`VICTORY_COPY_FOOTPRINT_WINDOW_S`, default 30 s) and since creation, and the bytes copied into it; one `copy_footprint:` line per kind and place each window, rows also appended to `copy_footprint.jsonl`. Off by default.

### Ported
- NVIDIA-targeted placement, submission and shader patches: `0a68f4a`, `0f0c2ad`, `e80187f`, `3055afd`, `843f9de`, `906f656`, `71add4c`, `cfa18bf`, `8d5f456`, `4f5ae57`, `a162ae7`, `a45bea7`, `e2d7854`, `041d0ee`, `8c062df`, `923e38c`, `d802607` (patterns from AMD addrlib, MIT).
- `calculateLOD` fix (`a30a228`, upstream `18df163`).

## victory-shader mesh-output-count probe (2026-12-04, incomplete)

- Added the default-off `VICTORY_SHADER_MESH_OUTPUT_COUNTS` live switch and `_VERIFY` sibling. Live mode is included through the translation-lever cache/ABI key; verify mode is included in the shader-cache key and returns the exact legacy shader after compiling the candidate.
- Added mesh allocation-request qualification counters and `mesh_count_census`/shader-stats reporting. Offline census of the 6,685 mesh containers in `known-shaders.bin` found 6,685 with one allocation request, but zero whose request dominates every mesh output write, so the strict rollout condition currently covers no archived program.
- Implemented a conservative entry-block re-evaluation path for small pure scalar/uniform count expressions, with 12-bit decode, first-lane uniformization, and clamping to the post-32-KiB maxima. Memory, phis, lane-dependent values, multi-request programs, and non-dominating requests fall back to the fixed maxima.
- Wave32 round-2 exchange/barrier rotation is not implemented yet. Validation of the full archive was started but not finished in this session; do not treat this entry as a completed rollout.

## Darner CPU-port experiment switches (2026-12-04)

- `VICTORY_FIND_INDEX=1` (verify: `VICTORY_FIND_INDEX_VERIFY=1`): buffer-cover lookups use a max-end index preserving the legacy 64-row bounded answer exactly. Off by default.
- `VICTORY_READABLE_NO_QUERY=1` (verify: `VICTORY_READABLE_NO_QUERY_VERIFY=1`): page-mapping copies gather contiguous unmapping notifications before the mapping system calls instead of fanning out one notification per page. Off by default.
- `VICTORY_FAST_GUARD=1` (verify: `VICTORY_FAST_GUARD_VERIFY=1`): clean-or-held guard ranges can use the lock-free published bits before the guards lock; a verify disagreement stops the live path. Off by default.
- `VICTORY_SUBMIT_SPLIT=1` (verify: `VICTORY_SUBMIT_SPLIT_VERIFY=1`): the independent refresh-planning part of submission preparation runs before the submission lock; sending order and fence mutations stay serialized. Off by default.
- `VICTORY_RETIRE_SHARDS=1` (verify: `VICTORY_RETIRE_SHARDS_VERIFY=1`): retirement queues are producer-sharded and ready entries may pass unrelated future entries without releasing anything before its submission fence and generation. Off by default.
- `VICTORY_BIND_REPEAT_SKIP=1` (verify: `VICTORY_BIND_REPEAT_SKIP_VERIFY=1`): repeated graphics root-view and one-view-table host binds already present in the list are skipped; state is forgotten at root-signature changes, replay and indirect execution. Off by default.

## Console-binding phase D memory/draw slices (2026-12-05, interim)

- `VICTORY_CONSOLE_BIND=1` (verify: `VICTORY_CONSOLE_BIND_VERIFY=1`): added the default-off console batch-descriptor-arena admission and draw fast-path slice. The exact-shape 8 MiB arena can be admitted in place from production-shaped section-backed physical-page memory (or ordinary committed private memory as an additional host form), with generationed invalidation on memory lifecycle changes. Fully record-index-lifted pipelines can bind admitted batch tables by arena offset without the legacy per-draw table hash/host-table copy; verify mode only counts exact would-use admission and never publishes memory or alters legacy output.
- This is explicitly interim: no live admission, semantic legacy comparison, end-to-end fast draw, fence/chunk-retirement proof, or CPU microbenchmark is claimed.

## Console-binding phase D verify oracle slice (2026-12-05, interim)

- `VICTORY_CONSOLE_BIND_VERIFY=1` now compares admitted batch-table records with authoritative legacy host tables at resolved `View`-content level, records exact legacy dynamic-slot materialization, counts the former silent heap/index/alignment/sampler skips, and reports copied-token validation risk. Added an ignored census-shaped CPU cost-model benchmark; debug smoke showed 3.39x for only the hash/read table-walk portion, not a whole-draw gate. Phase D remains default-off and incomplete.

## Console-binding phase D copied-token/verify-gate slice (2026-12-05, interim)

- Copied batch-table persistent-slot tokens now use recording-scoped pins: source-key retirement is immediate for new allocations, but the pinned generation row remains valid until every recording holding that byte snapshot resets after execution completion; final release returns to fence-plus-quarantine reuse. Verify mode models the same lifetime without changing authoritative legacy output.
- Batch fast admission now conservatively excludes any group containing sampler declarations; static decompilation evidence shows the batch copier's three lanes copy only complete 32-byte records, not separate 16-byte type-1 sampler records.
- The verify oracle token line now includes `inline` for exact accounting. Fixed pass/inconclusive/fail thresholds for the next `VICTORY_CONSOLE_BIND_VERIFY=1` run are documented in `trace/console-binding/d-verify-gate.md`. Phase D remains default-off and incomplete: live oracle evidence, live bias proof, and the frame-replay whole-draw benchmark are still missing.
