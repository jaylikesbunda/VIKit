//! The title's barrier groups and the layer's own waits on host lists.
//!
//! The title records its orderings as barrier groups only (`BarrierX`,
//! `crate::list` `barrier_groups`): PC `D3D12_BARRIER_GROUP`s of buffer and
//! texture barriers, the values PC sync, access and layout constants.
//! Each call goes to the host as one `Barrier` call: its buffer
//! entries as global barriers, one per entry with its four values
//! unchanged (those that order nothing on the host, SyncBefore or
//! SyncAfter NONE, are dropped), and its texture entries as texture
//! barriers on the host textures ([`Read::texture`]). A buffer barrier's
//! resource has no host counterpart: a title buffer's bytes are served by
//! whichever host buffer holds their address (its host copy,
//! `crate::shadow`; the graphics heap's one buffer, `crate::heapfeed`; a
//! piece's buffer, `crate::pieces`), so no one host
//! resource stands for it. The layer's own waits become global barriers
//! that name what follows them ([`Wait`]).
//!
//! # Textures
//!
//! A title texture's host texture is in the layout the title's records
//! state, subresource by subresource, at every point of the order in which
//! the lists are submitted. The title makes that true by itself: it creates
//! the texture with its initial layout (the host texture is made in it,
//! `crate::resource` `hosted`, at its first use or at the first barrier
//! that names it, so that none is recorded without it), records a barrier
//! wherever a use needs another layout, and states a list's first use of a
//! texture in a list of its own that it submits ahead.
//! The layer changes no title texture's
//! layout for a use that mirrors a title command (a draw's targets, a
//! table's views, a copy, a clear, a resolve): the title recorded the
//! layout each needs. A host texture named by enhanced barriers is named by
//! no legacy `ResourceBarrier` (the specification allows the two on one
//! texture only through the common state): a legacy transition of the
//! title's is recorded as the texture barrier it stands for
//! ([`title_transition`]), its other legacy barriers of a texture name no
//! resource (`crate::list` `host_barrier`). The layer's own textures (a
//! depth texture's twins, an object at a loaded handle,
//! `crate::resource::HostTexture::rest`) keep legacy states, and an entry
//! of the title's that names one is not passed.
//!
//! An entry is translated by itself, so the layout before one entry is the
//! layout after the entry before it without the layer keeping any
//! ([`side`]):
//! - SHADER_RESOURCE becomes GENERIC_READ, and an access SHADER_RESOURCE
//!   in a read layout also has COPY_SOURCE, its sync COPY: a texture the
//!   title's shaders read is one the layer's copies read too (frame
//!   generation's copies of the upscaler's inputs, a cast view's copy),
//!   with no barrier of the layer's. A list cannot bracket such a read: it
//!   does not know the layout a texture has at its start.
//! - Layout 31, the back buffer handed to the display (state 22), becomes
//!   the common layout with any access: the layer reads the frame from it
//!   there (`crate::host` `present`).
//! - UNORDERED_ACCESS on a depth texture becomes the common layout with
//!   any access. The host gives a depth texture no unordered access: the
//!   shaders write its colour twin (`crate::resource::Twin`), and the
//!   common layout holds the reads and writes of the copies between the
//!   two, which stand at these entries: behind one that enters the layout
//!   the depth texture is copied to the twin, ahead of one that leaves it
//!   the twin to the depth texture ([`Read::twins`]). The entry's sync
//!   and access are also passed as a global barrier, which orders the
//!   twin's writes and reads: the texture barrier does not name the twin.
//! - Everything else, the subresource range and the flags, is the title's.
//!
//! What the layer records of its own on a title texture outside these: at
//! a submission, ahead of or behind its lists (uploads, the copy back of
//! written textures, the capture, the present), bracketed from and to the
//! layout each subresource has there ([`bracket`]), which each list's
//! entries are applied to when the list is submitted
//! (`crate::host::HostList::layouts_submitted`).
//!
//! An indirect record is ordered before its fetch by the title's barriers
//! alone, passed through, wherever they stand on the one host queue, and by
//! its waits for memory values, which need no barrier: the write a queue
//! waits for ends its `ExecuteCommandLists` call
//! (`crate::host::Host::send_groups`), the waiter's list is sent after it,
//! and D3D12 finishes and flushes a call's work at its completion
//! (DirectX-Specs `D3D12EnhancedBarriers.md`). The layer orders only what it
//! writes itself, the clamp's scratch ([`Wait::ClampAfter`]).
//!
//! With diagnostics each call and each wait of the layer's own is a line of
//! the frame dump's ops file, and the diagnostics report counts them.

use windows::Win32::Graphics::Direct3D12::{
    D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ, D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE, D3D12_BARRIER_ACCESS_INDEX_BUFFER,
    D3D12_BARRIER_ACCESS_NO_ACCESS, D3D12_BARRIER_ACCESS_RENDER_TARGET, D3D12_BARRIER_ACCESS_RESOLVE_DEST,
    D3D12_BARRIER_ACCESS_RESOLVE_SOURCE, D3D12_BARRIER_ACCESS_SHADING_RATE_SOURCE, D3D12_BARRIER_ACCESS_STREAM_OUTPUT,
    D3D12_BARRIER_ACCESS_VERTEX_BUFFER, D3D12_BARRIER_LAYOUT_COMMON, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COMMON,
    D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_DEST, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_SOURCE,
    D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_GENERIC_READ, D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_SHADER_RESOURCE,
    D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_UNORDERED_ACCESS, D3D12_BARRIER_LAYOUT_COPY_DEST, D3D12_BARRIER_LAYOUT_COPY_SOURCE,
    D3D12_BARRIER_LAYOUT_GENERIC_READ, D3D12_BARRIER_LAYOUT_SHADER_RESOURCE, D3D12_BARRIER_LAYOUT_UNDEFINED,
    D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS, D3D12_BARRIER_SYNC_ALL, D3D12_BARRIER_SYNC_ALL_SHADING,
    D3D12_BARRIER_SYNC_COMPUTE_SHADING, D3D12_BARRIER_SYNC_DEPTH_STENCIL, D3D12_BARRIER_SYNC_DRAW,
    D3D12_BARRIER_SYNC_INDEX_INPUT, D3D12_BARRIER_SYNC_NON_PIXEL_SHADING, D3D12_BARRIER_SYNC_PIXEL_SHADING,
    D3D12_BARRIER_SYNC_RENDER_TARGET, D3D12_BARRIER_SYNC_RESOLVE, D3D12_BARRIER_SYNC_VERTEX_SHADING,
    D3D12_COMMAND_LIST_TYPE_COMPUTE, D3D12_BARRIER_GROUP, D3D12_BARRIER_GROUP_0, D3D12_BARRIER_TYPE_BUFFER,
    D3D12_BARRIER_TYPE_GLOBAL, D3D12_BARRIER_TYPE_TEXTURE, D3D12_BUFFER_BARRIER,
    D3D12_GLOBAL_BARRIER, D3D12_TEXTURE_BARRIER, ID3D12GraphicsCommandList, ID3D12GraphicsCommandList7, ID3D12Resource,
};
use windows::core::Interface;

use crate::host::HostList;

pub(crate) mod layerbarriers;
mod scopedsync;

static TWIN_COUNTS: [std::sync::atomic::AtomicU64; 4] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 4];

fn report_depth_twins() {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::info!(
        twin_in = TWIN_COUNTS[0].load(Relaxed),
        twin_out = TWIN_COUNTS[1].load(Relaxed),
        skipped_in = TWIN_COUNTS[2].load(Relaxed),
        skipped_out = TWIN_COUNTS[3].load(Relaxed),
        "depth twin copies"
    );
}

pub(crate) fn periodic_depth_twins() {
    use std::sync::atomic::Ordering::Relaxed;
    if !TWIN_COUNTS.iter().any(|v| v.load(Relaxed) != 0) { return; }
    static LAST: std::sync::OnceLock<std::sync::Mutex<std::time::Instant>> = std::sync::OnceLock::new();
    let mut last = LAST.get_or_init(|| std::sync::Mutex::new(std::time::Instant::now()))
        .lock().unwrap_or_else(|e| e.into_inner());
    if last.elapsed() >= std::time::Duration::from_secs(10) {
        *last = std::time::Instant::now();
        drop(last);
        report_depth_twins();
    }
}

fn copy_depth_twin(flags: u32, force: bool) -> bool {
    force || flags & 1 == 0
}

fn count_depth_twin(input: bool, flags: u32) -> bool {
    use std::sync::atomic::Ordering::Relaxed;
    static FORCE: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    static REPORT: std::sync::Once = std::sync::Once::new();
    let force = *FORCE.get_or_init(|| {
        std::env::var("LARP_DEPTH_TWINS").is_ok_and(|v| v.trim().eq_ignore_ascii_case("force"))
    });
    REPORT.call_once(|| {
        crate::stall::on_exit(report_depth_twins);
    });
    let copy = copy_depth_twin(flags, force);
    TWIN_COUNTS[usize::from(!input) + if copy { 0 } else { 2 }].fetch_add(1, Relaxed);
    copy
}

// D3D12_BARRIER_SYNC bits.
pub(crate) const SYNC_NONE: u32 = 0;
pub(crate) const SYNC_ALL: u32 = 0x1;
const SYNC_DEPTH_STENCIL: u32 = 0x20;
const SYNC_COMPUTE_SHADING: u32 = 0x80;
const SYNC_INDEX_INPUT: u32 = 0x4;
pub(crate) const SYNC_COPY: u32 = 0x200;
pub(crate) const SYNC_EXECUTE_INDIRECT: u32 = 0x800;
pub(crate) const SYNC_ALL_SHADING: u32 = 0x1000;
// D3D12_BARRIER_ACCESS bits.
pub(crate) const ACCESS_COMMON: u32 = 0;
const ACCESS_VERTEX_BUFFER: u32 = 0x1;
const ACCESS_CONSTANT_BUFFER: u32 = 0x2;
const ACCESS_INDEX_BUFFER: u32 = 0x4;
pub(crate) const ACCESS_UNORDERED_ACCESS: u32 = 0x10;
const ACCESS_DEPTH_STENCIL_WRITE: u32 = 0x20;
pub(crate) const ACCESS_SHADER_RESOURCE: u32 = 0x80;
pub(crate) const ACCESS_INDIRECT_ARGUMENT: u32 = 0x200;
pub(crate) const ACCESS_COPY_DEST: u32 = 0x400;
pub(crate) const ACCESS_COPY_SOURCE: u32 = 0x800;
const ACCESS_NO_ACCESS: u32 = 0x8000_0000;
// D3D12_BARRIER_LAYOUT values; 31 is the console's for a back buffer handed
// to the display.
pub(crate) const LAYOUT_UNDEFINED: u32 = u32::MAX;
pub(crate) const LAYOUT_COMMON: u32 = 0;
const LAYOUT_GENERIC_READ: u32 = 1;
const LAYOUT_RENDER_TARGET: u32 = 2;
pub(crate) const LAYOUT_UNORDERED_ACCESS: u32 = 3;
const LAYOUT_DEPTH_STENCIL_WRITE: u32 = 4;
const LAYOUT_DEPTH_STENCIL_READ: u32 = 5;
const LAYOUT_SHADER_RESOURCE: u32 = 6;
pub(crate) const LAYOUT_COPY_SOURCE: u32 = 7;
pub(crate) const LAYOUT_COPY_DEST: u32 = 8;
const LAYOUT_RESOLVE_SOURCE: u32 = 9;
const LAYOUT_RESOLVE_DEST: u32 = 10;
const LAYOUT_SHADING_RATE_SOURCE: u32 = 11;
const LAYOUT_DIRECT_GENERIC_READ: u32 = 19;
const LAYOUT_DISPLAYED: u32 = 31;

// More bits the scope narrowing names.
const SYNC_DRAW: u32 = 0x2;
const SYNC_VERTEX_SHADING: u32 = 0x8;
const SYNC_PIXEL_SHADING: u32 = 0x10;
const SYNC_RENDER_TARGET: u32 = 0x40;
const SYNC_RAYTRACING: u32 = 0x100;
const SYNC_RESOLVE: u32 = 0x400;
const SYNC_NON_PIXEL_SHADING: u32 = 0x2000;
const SYNC_EMIT_RTAS_POSTBUILD_INFO: u32 = 0x4000;
const SYNC_CLEAR_UAV: u32 = 0x8000;
const SYNC_BUILD_RTAS: u32 = 0x80_0000;
const SYNC_COPY_RTAS: u32 = 0x100_0000;
const ACCESS_RENDER_TARGET: u32 = 0x8;
const ACCESS_DEPTH_STENCIL_READ: u32 = 0x40;
const ACCESS_STREAM_OUTPUT: u32 = 0x100;
const ACCESS_RESOLVE_DEST: u32 = 0x1000;
const ACCESS_RESOLVE_SOURCE: u32 = 0x2000;
const ACCESS_RTAS_READ: u32 = 0x4000;
const ACCESS_RTAS_WRITE: u32 = 0x8000;
const ACCESS_SHADING_RATE_SOURCE: u32 = 0x1_0000;

/// Stages of work a host list recorded since its last barrier that drained
/// them (`HostList::dirty_stages`). Only shading work is told apart: a
/// narrowed SyncBefore never names anything else.
pub(crate) const STAGE_COMPUTE: u8 = 1 << 0;
pub(crate) const STAGE_DRAW: u8 = 1 << 1;
pub(crate) const STAGE_ALL: u8 = STAGE_COMPUTE | STAGE_DRAW;

/// The stage a bind (a draw, mesh dispatch, dispatch or indirect execution)
/// records work of: what `HostList::note_stage` is told. Everything else a
/// host list records that is shading work (a vendor pass, a ray-tracing build or
/// trace) of no known stage notes [`STAGE_ALL`]; copies, clears, resolves, queries
/// and state setters are no shading stage (the narrowing only touches the
/// shading bits of a SyncBefore, and keeps any other bit of it).
pub(crate) const fn bind_stage(compute: bool) -> u8 {
    if compute { STAGE_COMPUTE } else { STAGE_DRAW }
}

fn switch_off(name: &str) -> bool {
    matches!(std::env::var(name).ok().as_deref().map(str::trim), Some("0" | "off"))
}

/// `LARP_BARRIERS_NARROW=0|off`: every scope narrowing off (stage-narrowed
/// SyncBefore, SRV copy scope by alias source, the clamp's own barrier in
/// place of the widened title barrier, the depth twins' omitted globals,
/// compute-only buffer UAV SyncBefore). Off, the barriers recorded are
/// today's exactly.
pub(crate) fn narrow_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| !switch_off("LARP_BARRIERS_NARROW"))
}

/// `LARP_BARRIERS_LAZY=1|on` (default off): title buffer barriers held past
/// compute dispatches that touch none of their buffers
/// (`crate::barrierhold`). Measured on: every held set was one call that the
/// next dispatch (the consumer the barrier was made for) or the next command
/// flushed alone, so no call was saved and the hold was overhead.
pub(crate) fn lazy_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| lazy_setting(std::env::var("LARP_BARRIERS_LAZY").ok().as_deref()))
}

fn lazy_setting(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1" | "on"))
}

/// How `LARP_BARRIER_MERGE` was set. Read once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Merge {
    /// Unset, empty, `0` or `off`: the globals' coalescing is today's
    /// exactly ([`coalesce_globals`]).
    Off,
    /// `1` or `on`: the ported same-sync merge and subsumption run
    /// ([`merge_globals`]).
    On,
    /// `verify`: as `On`, and the globals in and out of each title barrier
    /// call are counted into a line of [`periodic_scope`].
    Verify,
}

/// The mode for a raw `LARP_BARRIER_MERGE` value: unset, empty, `0` and
/// `off` (any casing) are today's exact behaviour, `1`/`on` the merge,
/// `verify` the merge with the counts line.
fn merge_setting(value: Option<&str>) -> Merge {
    match value.map(str::trim) {
        Some("verify") => Merge::Verify,
        Some(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("on") => Merge::On,
        _ => Merge::Off,
    }
}

fn merge_mode() -> Merge {
    static MODE: std::sync::OnceLock<Merge> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = merge_setting(std::env::var("LARP_BARRIER_MERGE").ok().as_deref());
        match mode {
            Merge::Verify => {
                tracing::warn!("LARP_BARRIER_MERGE=verify: global barriers merged, with input/output counts in the barriers line");
            }
            Merge::On => {
                tracing::warn!("LARP_BARRIER_MERGE: global barriers merged (same-sync union, subsumption)");
            }
            Merge::Off => {}
        }
        mode
    })
}

// Counters of the verify line: globals offered to and left by the merge,
// and the title barrier calls it ran on (all relaxed).
static MERGE_IN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MERGE_OUT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static MERGE_CALLS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn count_merge(input: usize, output: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    MERGE_IN.fetch_add(input as u64, Relaxed);
    MERGE_OUT.fetch_add(output as u64, Relaxed);
    MERGE_CALLS.fetch_add(1, Relaxed);
}

/// Counters of what the narrowing and the deferral did, reported with the
/// depth twins' line ([`periodic_scope`]).
pub(crate) static SCOPE: [std::sync::atomic::AtomicU64; 18] = [const { std::sync::atomic::AtomicU64::new(0) }; 18];
pub(crate) const SC_NARROWED: usize = 0;
pub(crate) const SC_LAZY_HELD: usize = 1;
pub(crate) const SC_FLUSH_OVERLAP: usize = 2;
pub(crate) const SC_FLUSH_OTHER: usize = 3;
pub(crate) const SC_SRV_COPY_OMITTED: usize = 4;
pub(crate) const SC_TWIN_GLOBALS_OMITTED: usize = 5;
pub(crate) const SC_CLAMP_OWN: usize = 6;
pub(crate) const SC_UAV_NARROWED: usize = 7;
/// Title calls that joined a held set (each took no `Barrier` call of its own).
pub(crate) const SC_LAZY_MERGED: usize = 8;
/// Barriers recorded on a direct list with one shading stage dirty / with both
/// (narrowing is possible only in the first case).
pub(crate) const SC_DIRTY_ONE: usize = 9;
pub(crate) const SC_DIRTY_BOTH: usize = 10;
/// Buffer barriers a compute-only UAV narrowing would have taken, but a
/// graphics pipeline that stores to buffers exists.
pub(crate) const SC_UAV_LATCHED: usize = 11;
/// `LARP_UAV_LIST_SCOPE`: buffer barriers narrowed to compute by the list's own
/// state (a graphics pipeline that stores to buffers exists, but this list
/// recorded none since the barrier that ordered the buffer), and the ones
/// that stayed full by reason ([`Fallback`]).
pub(crate) const SC_UAV_LIST_NARROWED: usize = 12;
pub(crate) const SC_UAV_LIST_FALLBACK: usize = 13;

pub(crate) fn count_scope(i: usize, n: u64) {
    if n != 0 {
        SCOPE[i].fetch_add(n, std::sync::atomic::Ordering::Relaxed);
    }
}

/// Why the global barriers were recorded, since the last report: one count a
/// barrier that a title call, a title sync wait or a wait of the layer's
/// makes. A drain (one global barrier) is the unit; a call that keeps several
/// entries counts each. Every count is one relaxed atomic add on a path that
/// records a barrier anyway (no branch and no switch of its own).
static GLOBAL_CAUSES: [std::sync::atomic::AtomicU64; 11] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 11];
pub(crate) const GC_TITLE_SYNC: usize = 0;
pub(crate) const GC_BUFFER_ENTRY: usize = 1;
pub(crate) const GC_DEPTH_TWIN: usize = 2;
pub(crate) const GC_ALIAS_COPY: usize = 3;
pub(crate) const GC_CLAMP: usize = 4;
/// What is left: the diagnostics dump's wait (a build with `diagnostics`).
pub(crate) const GC_OTHER: usize = 5;
/// The copy-owned waits (`Wait::CopyBefore`, `CopyBetween`, `CopyAfter`) of
/// `crate::list`'s copies of memory the GPU owns.
pub(crate) const GC_COPY_BEFORE: usize = 6;
pub(crate) const GC_COPY_BETWEEN: usize = 7;
pub(crate) const GC_COPY_AFTER: usize = 8;
/// The FULL globals of the alias pool's work (`record_layer`, `crate::poolheap::bytes`).
pub(crate) const GC_POOL_LAYER: usize = 9;
/// A title barrier call whose groups the layer cannot read: kept as a full barrier.
pub(crate) const GC_UNREAD_GROUP: usize = 10;

#[inline]
fn count_global(cause: usize) {
    GLOBAL_CAUSES[cause].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
}

fn count_globals(cause: usize, n: usize) {
    if n != 0 {
        GLOBAL_CAUSES[cause].fetch_add(n as u64, std::sync::atomic::Ordering::Relaxed);
    }
}

/// The line of what the barrier scope work did, every ten seconds once any
/// of it happened.
pub(crate) fn periodic_scope() {
    use std::sync::atomic::Ordering::Relaxed;
    let merging = merge_mode() == Merge::Verify && MERGE_CALLS.load(Relaxed) != 0;
    if !merging && !SCOPE.iter().chain(GLOBAL_CAUSES.iter()).any(|v| v.load(Relaxed) != 0) {
        return;
    }
    static LAST: std::sync::OnceLock<std::sync::Mutex<std::time::Instant>> = std::sync::OnceLock::new();
    let mut last = LAST
        .get_or_init(|| std::sync::Mutex::new(std::time::Instant::now()))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if last.elapsed() < std::time::Duration::from_secs(10) {
        return;
    }
    *last = std::time::Instant::now();
    drop(last);
    let v = |i: usize| SCOPE[i].load(Relaxed);
    tracing::info!(
        "barriers: narrowed {}, uav narrowed {}, lazy held {}, lazy flushed-overlap {}, lazy flushed-other {}, calls saved {}, \
         srv copy omitted {}, twin globals omitted {}, clamp own {}, dirty one stage {}, dirty both {}, uav latched {}, \
         uav list narrowed {}, uav list full: first {}, graphics store {}, unknown stage {}, after scope {}, table full {}",
        v(SC_NARROWED),
        v(SC_UAV_NARROWED),
        v(SC_LAZY_HELD),
        v(SC_FLUSH_OVERLAP),
        v(SC_FLUSH_OTHER),
        v(SC_LAZY_MERGED),
        v(SC_SRV_COPY_OMITTED),
        v(SC_TWIN_GLOBALS_OMITTED),
        v(SC_CLAMP_OWN),
        v(SC_DIRTY_ONE),
        v(SC_DIRTY_BOTH),
        v(SC_UAV_LATCHED),
        v(SC_UAV_LIST_NARROWED),
        v(SC_UAV_LIST_FALLBACK),
        v(SC_UAV_LIST_FALLBACK + 1),
        v(SC_UAV_LIST_FALLBACK + 2),
        v(SC_UAV_LIST_FALLBACK + 3),
        v(SC_UAV_LIST_FALLBACK + 4),
    );
    let c = |i: usize| GLOBAL_CAUSES[i].load(Relaxed);
    tracing::info!(
        "barriers: global causes: title sync {}, buffer entry {}, depth twin {}, alias copy {}, clamp {}, copy before {}, copy between {}, \
         copy after {}, pool layer {}, unread group {}, other {}",
        c(GC_TITLE_SYNC),
        c(GC_BUFFER_ENTRY),
        c(GC_DEPTH_TWIN),
        c(GC_ALIAS_COPY),
        c(GC_CLAMP),
        c(GC_COPY_BEFORE),
        c(GC_COPY_BETWEEN),
        c(GC_COPY_AFTER),
        c(GC_POOL_LAYER),
        c(GC_UNREAD_GROUP),
        c(GC_OTHER),
    );
    scopedsync::report();
    layerbarriers::report();
    if merging {
        let (calls, input, output) =
            (MERGE_CALLS.load(Relaxed), MERGE_IN.load(Relaxed), MERGE_OUT.load(Relaxed));
        tracing::info!(
            "barriers: merge verify: {calls} title barrier calls, {input} global barriers in, {output} out ({} merged away)",
            input.saturating_sub(output),
        );
    }
}

/// Set for good once any graphics or mesh pipeline whose shaders can store
/// to buffer memory is made (`crate::pipeline::host`), before any list can
/// bind it.
static GFX_BUFFER_STORE_PSO: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub(crate) fn note_gfx_buffer_store_pso() {
    GFX_BUFFER_STORE_PSO.store(true, std::sync::atomic::Ordering::Relaxed);
}

pub(crate) fn any_gfx_buffer_store_pso() -> bool {
    GFX_BUFFER_STORE_PSO.load(std::sync::atomic::Ordering::Relaxed)
}

/// The accesses each sync scope may name (for [`narrow_before_sync`]).
fn sync_allows(sync: u32) -> u32 {
    if sync & SYNC_ALL != 0 {
        return ACCESS_IMAGE | ACCESS_STREAM_OUTPUT | ACCESS_RTAS_READ | ACCESS_RTAS_WRITE;
    }
    let mut a = 0;
    if sync & SYNC_DRAW != 0 {
        a |= ACCESS_VERTEX_BUFFER
            | ACCESS_CONSTANT_BUFFER
            | ACCESS_INDEX_BUFFER
            | ACCESS_RENDER_TARGET
            | ACCESS_UNORDERED_ACCESS
            | ACCESS_DEPTH_STENCIL_WRITE
            | ACCESS_DEPTH_STENCIL_READ
            | ACCESS_SHADER_RESOURCE
            | ACCESS_STREAM_OUTPUT
            | ACCESS_SHADING_RATE_SOURCE
            | ACCESS_RTAS_READ;
    }
    if sync & SYNC_INDEX_INPUT != 0 {
        a |= ACCESS_INDEX_BUFFER;
    }
    if sync & SYNC_VERTEX_SHADING != 0 {
        a |= ACCESS_VERTEX_BUFFER | ACCESS_CONSTANT_BUFFER | ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE | ACCESS_RTAS_READ;
    }
    if sync & SYNC_PIXEL_SHADING != 0 {
        a |= ACCESS_CONSTANT_BUFFER
            | ACCESS_UNORDERED_ACCESS
            | ACCESS_SHADER_RESOURCE
            | ACCESS_SHADING_RATE_SOURCE
            | ACCESS_RTAS_READ;
    }
    if sync & SYNC_DEPTH_STENCIL != 0 {
        a |= ACCESS_DEPTH_STENCIL_WRITE | ACCESS_DEPTH_STENCIL_READ;
    }
    if sync & SYNC_RENDER_TARGET != 0 {
        a |= ACCESS_RENDER_TARGET;
    }
    if sync & (SYNC_COMPUTE_SHADING | SYNC_RAYTRACING) != 0 {
        a |= ACCESS_CONSTANT_BUFFER | ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE | ACCESS_RTAS_READ;
    }
    if sync & SYNC_COPY != 0 {
        a |= ACCESS_COPY_DEST | ACCESS_COPY_SOURCE;
    }
    if sync & SYNC_RESOLVE != 0 {
        a |= ACCESS_RESOLVE_DEST | ACCESS_RESOLVE_SOURCE;
    }
    if sync & SYNC_EXECUTE_INDIRECT != 0 {
        a |= ACCESS_INDIRECT_ARGUMENT;
    }
    if sync & SYNC_ALL_SHADING != 0 {
        a |= ACCESS_VERTEX_BUFFER
            | ACCESS_CONSTANT_BUFFER
            | ACCESS_UNORDERED_ACCESS
            | ACCESS_SHADER_RESOURCE
            | ACCESS_SHADING_RATE_SOURCE
            | ACCESS_RTAS_READ;
    }
    if sync & SYNC_NON_PIXEL_SHADING != 0 {
        a |= ACCESS_VERTEX_BUFFER | ACCESS_CONSTANT_BUFFER | ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE | ACCESS_RTAS_READ;
    }
    if sync & SYNC_EMIT_RTAS_POSTBUILD_INFO != 0 {
        a |= ACCESS_UNORDERED_ACCESS | ACCESS_RTAS_READ;
    }
    if sync & SYNC_CLEAR_UAV != 0 {
        a |= ACCESS_UNORDERED_ACCESS;
    }
    if sync & SYNC_BUILD_RTAS != 0 {
        a |= ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS | ACCESS_RTAS_READ | ACCESS_RTAS_WRITE;
    }
    if sync & SYNC_COPY_RTAS != 0 {
        a |= ACCESS_RTAS_READ | ACCESS_RTAS_WRITE | ACCESS_COPY_SOURCE | ACCESS_COPY_DEST;
    }
    a
}

/// A SyncBefore with ALL_SHADING / NON_PIXEL_SHADING narrowed to the shading
/// stage that ran (`dirty`: [`STAGE_COMPUTE`] xor [`STAGE_DRAW`] since the
/// list's last full drain; ported from Velox `f960227`, GPL-3.0-or-later).
/// SYNC_ALL, NONE and any set that would not allow `access_before` stay as
/// they are; any other bit of the sync is kept.
fn narrow_before_sync(sync_before: u32, access_before: u32, dirty: u8) -> u32 {
    if sync_before == SYNC_NONE || sync_before & SYNC_ALL != 0 {
        return sync_before;
    }
    let has_c = dirty & STAGE_COMPUTE != 0;
    let has_d = dirty & STAGE_DRAW != 0;
    if has_c == has_d {
        return sync_before;
    }
    let ok = |cand: u32| {
        cand != 0
            && (access_before == ACCESS_COMMON
                || access_before == ACCESS_NO_ACCESS
                || access_before & !sync_allows(cand) == 0)
    };
    let mut s = sync_before;
    if s & SYNC_ALL_SHADING != 0 {
        let repl = if has_c { SYNC_COMPUTE_SHADING | SYNC_RAYTRACING } else { SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING };
        let cand = (s & !SYNC_ALL_SHADING) | repl;
        if ok(cand) {
            s = cand;
        }
    }
    if s & SYNC_NON_PIXEL_SHADING != 0 {
        let repl = if has_c { SYNC_COMPUTE_SHADING | SYNC_RAYTRACING } else { SYNC_VERTEX_SHADING };
        let cand = (s & !SYNC_NON_PIXEL_SHADING) | repl;
        if ok(cand) {
            s = cand;
        }
    }
    s
}

fn rtas_access(access: [u32; 2]) -> bool {
    (access[0] | access[1]) & (ACCESS_RTAS_READ | ACCESS_RTAS_WRITE) != 0
}

/// Narrows the SyncBefore of `globals` and `buffers` by the stages `dirty`
/// (entries that name ray-tracing structures stay). Returns how many changed.
fn narrow_for_stages(dirty: u8, globals: &mut [Global], buffers: &mut [Buffer]) -> u64 {
    if (dirty & STAGE_COMPUTE != 0) == (dirty & STAGE_DRAW != 0) {
        return 0;
    }
    let mut n = 0;
    for g in globals.iter_mut().filter(|g| !rtas_access(g.access)) {
        let s = narrow_before_sync(g.sync[0], g.access[0], dirty);
        n += u64::from(s != g.sync[0]);
        g.sync[0] = s;
    }
    for b in buffers.iter_mut().filter(|b| !rtas_access(b.access)) {
        let s = narrow_before_sync(b.sync[0], b.access[0], dirty);
        n += u64::from(s != b.sync[0]);
        b.sync[0] = s;
    }
    n
}

/// A buffer barrier whose writers can only be compute dispatches (the
/// barrier's AccessBefore is UNORDERED_ACCESS alone) has its SyncBefore
/// narrowed to compute while no graphics or mesh pipeline that can store to
/// buffers exists (`guard`: [`any_gfx_buffer_store_pso`], a process-wide
/// latch: no frame window, which would not hold for a list recorded
/// meanwhile). Returns how many changed.
fn narrow_compute_uav(guard: bool, buffers: &mut [Buffer]) -> u64 {
    if guard {
        return 0;
    }
    let mut n = 0;
    for b in buffers.iter_mut().filter(|b| !rtas_access(b.access)) {
        if b.access[0] == ACCESS_UNORDERED_ACCESS && b.sync[0] & SYNC_ALL == 0 {
            let s = narrow_before_sync(b.sync[0], b.access[0], STAGE_COMPUTE);
            n += u64::from(s != b.sync[0]);
            b.sync[0] = s;
        }
    }
    n
}

/// `LARP_UAV_LIST_SCOPE=1|on` (default off): with a graphics pipeline that
/// stores to buffers in the process (which leaves [`narrow_compute_uav`]
/// inert for good), a buffer barrier of compute-written memory is still
/// narrowed to compute where the list itself shows it safe ([`UavScope`]).
pub(crate) fn uav_list_scope_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| lazy_setting(std::env::var("LARP_UAV_LIST_SCOPE").ok().as_deref()))
}

const SYNC_SPLIT: u32 = 0x8000_0000;
/// The shading stages a store to buffer memory can come from.
const SHADING_STAGES: u32 = SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_COMPUTE_SHADING;

/// Why a barrier [`UavScope`] looked at stayed full (the index from
/// `SC_UAV_LIST_FALLBACK`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Fallback {
    /// No barrier of the list has ordered this buffer yet: writes of earlier
    /// lists are unknown (list start, a cut, a reset).
    First = 0,
    /// A graphics pipeline that stores to buffers was bound after the barrier
    /// that ordered the buffer.
    GraphicsStore = 1,
    /// Shading work of no known stage (a vendor pass, a build, a trace) was
    /// recorded after it.
    UnknownStage = 2,
    /// The barrier's readers (sync or access after) are not all ones the
    /// earlier barrier ordered the writes before.
    AfterScope = 3,
    /// More buffers than the table holds.
    TableFull = 4,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum UavDecision {
    Narrow,
    Full(Fallback),
}

/// One thing a barrier ordered writes before: the sync scope and the accesses
/// that follow it (sets of bits; `u32::MAX` is every one).
type After = (u32, u32);

const MOST_ENTRIES: usize = 48;
const PAIRS: usize = 2;

#[derive(Clone, Copy)]
struct Entry {
    /// The host buffer; 0 for a global barrier (every buffer).
    resource: usize,
    /// [`UavScope::epoch`] when it was recorded.
    epoch: u32,
    pairs: [After; PAIRS],
    next: u8,
}

/// What one host list knows of the stages that wrote buffers before its
/// barriers, to narrow a UAV buffer barrier's SyncBefore to compute without
/// the process-wide latch ([`any_gfx_buffer_store_pso`]).
///
/// A barrier's buffer is `X`. Its writes by earlier lists are not known, so
/// the first barrier of the list that orders `X` stays as the title made it
/// (and one that names every shading stage before it, UAV access, orders all
/// writes of `X` made before it, by any stage, before the commands its sync
/// after and access after name). A later barrier on `X` drops the graphics
/// stages only while (a) no graphics pipeline that stores to buffers was
/// bound and no work of no known stage was recorded since that earlier
/// barrier (`epoch`), and (b) its sync after and access after are within
/// what the earlier barrier ordered. Then every write the barrier must cover
/// is either compute (kept) or was ordered before the barrier's readers
/// already. Bundles do not exist for the layer (nothing is recorded behind a
/// list's back); anything a list cannot say (cut, reset, reopened) starts it
/// empty, which is the full barrier.
#[derive(Default)]
pub(crate) struct UavScope {
    epoch: u32,
    cause: Option<Fallback>,
    entries: Vec<Entry>,
}

/// A sync after as the set it names (`u32::MAX` for ALL); `None` for a split
/// barrier's, which is never narrowed against.
fn after_sync(sync: u32) -> Option<u32> {
    if sync & SYNC_SPLIT != 0 || sync == SYNC_NONE {
        None
    } else if sync & SYNC_ALL != 0 {
        Some(u32::MAX)
    } else {
        Some(sync_expand(sync))
    }
}

fn after_access(access: u32) -> u32 {
    if access == ACCESS_COMMON {
        u32::MAX
    } else if access == ACCESS_NO_ACCESS {
        0
    } else {
        access
    }
}

impl UavScope {
    /// The list opens, resets, is reopened or cut.
    pub(crate) fn reset(&mut self) {
        self.epoch = 0;
        self.cause = None;
        self.entries.clear();
    }

    /// A graphics pipeline that stores to buffers was bound.
    pub(crate) fn graphics_store(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.cause = Some(Fallback::GraphicsStore);
    }

    /// Shading work of no known stage was recorded.
    pub(crate) fn unknown_stage(&mut self) {
        self.epoch = self.epoch.wrapping_add(1);
        self.cause = Some(Fallback::UnknownStage);
    }

    /// Whether the SyncBefore of a UAV buffer barrier on `resource` with sync
    /// after `sync_after` and access after `access_after` may drop the
    /// graphics stages.
    pub(crate) fn decide(&self, resource: usize, sync_after: u32, access_after: u32) -> UavDecision {
        let Some(want_sync) = after_sync(sync_after) else {
            return UavDecision::Full(Fallback::AfterScope);
        };
        let want_access = after_access(access_after);
        let mut seen = None;
        for e in self.entries.iter().filter(|e| e.resource == resource || e.resource == 0) {
            if e.epoch != self.epoch {
                seen.get_or_insert(self.cause.unwrap_or(Fallback::GraphicsStore));
                continue;
            }
            if e.pairs.iter().any(|&(s, a)| want_sync & !s == 0 && want_access & !a == 0) {
                return UavDecision::Narrow;
            }
            seen = Some(Fallback::AfterScope);
        }
        UavDecision::Full(seen.unwrap_or(Fallback::First))
    }

    /// A barrier with `sync` and `access` (before, after) on `resource` (0:
    /// a global barrier) was recorded as given. Only one whose sync before
    /// names every shading stage and whose access before flushes UAV writes
    /// orders what is before it.
    pub(crate) fn recorded(&mut self, resource: usize, sync: [u32; 2], access: [u32; 2]) {
        if sync[0] & SYNC_SPLIT != 0 || sync[0] == SYNC_NONE {
            return;
        }
        let before = if sync[0] & SYNC_ALL != 0 { u32::MAX } else { sync_expand(sync[0]) };
        if before & SHADING_STAGES != SHADING_STAGES {
            return;
        }
        if access[0] != ACCESS_COMMON && access[0] & ACCESS_UNORDERED_ACCESS == 0 {
            return;
        }
        let Some(s) = after_sync(sync[1]) else { return };
        let pair = (s, after_access(access[1]));
        if let Some(e) = self.entries.iter_mut().find(|e| e.resource == resource) {
            if e.epoch == self.epoch {
                if !e.pairs.contains(&pair) {
                    e.pairs[usize::from(e.next) % PAIRS] = pair;
                    e.next = e.next.wrapping_add(1);
                }
            } else {
                *e = Entry { resource, epoch: self.epoch, pairs: [pair; PAIRS], next: 1 };
            }
        } else if self.entries.len() < MOST_ENTRIES {
            self.entries.push(Entry { resource, epoch: self.epoch, pairs: [pair; PAIRS], next: 1 });
        }
    }

    /// Whether `resource` has no room in the table.
    fn full_for(&self, resource: usize) -> bool {
        self.entries.len() >= MOST_ENTRIES && !self.entries.iter().any(|e| e.resource == resource)
    }
}

/// [`narrow_compute_uav`] with the list's own state in place of the latch
/// (`LARP_UAV_LIST_SCOPE`): counts what narrowed and what stayed full, by
/// reason. Returns how many changed.
fn narrow_uav_by_list(scope: &UavScope, buffers: &mut [Buffer]) -> u64 {
    let mut n = 0;
    for b in buffers.iter_mut().filter(|b| !rtas_access(b.access)) {
        if b.access[0] != ACCESS_UNORDERED_ACCESS || b.sync[0] & SYNC_ALL != 0 {
            continue;
        }
        match scope.decide(b.resource(), b.sync[1], b.access[1]) {
            UavDecision::Narrow => {
                let s = narrow_before_sync(b.sync[0], b.access[0], STAGE_COMPUTE);
                if s != b.sync[0] {
                    n += 1;
                    b.sync[0] = s;
                    count_scope(SC_UAV_LIST_NARROWED, 1);
                }
            }
            UavDecision::Full(why) => {
                let why = if why == Fallback::First && scope.full_for(b.resource()) { Fallback::TableFull } else { why };
                count_scope(SC_UAV_LIST_FALLBACK + why as usize, 1);
            }
        }
    }
    n
}

/// The stages a recorded set of globals drained: only a global with SyncAfter
/// ALL and AccessAfter COMMON drains (a narrower after leaves writes
/// unordered for the other stages).
fn drained_stages(globals: &[Global]) -> u8 {
    let mut drained = 0;
    for g in globals {
        if g.sync[1] != SYNC_ALL || g.access[1] != ACCESS_COMMON {
            continue;
        }
        let flushes = g.access[0] == ACCESS_COMMON || g.access[0] & ACCESS_UNORDERED_ACCESS != 0;
        if !flushes {
            continue;
        }
        if g.sync[0] == SYNC_ALL {
            return STAGE_ALL;
        }
        let s0 = sync_expand(g.sync[0]);
        if s0 & SYNC_COMPUTE_SHADING != 0 {
            drained |= STAGE_COMPUTE;
        }
        if s0 & SYNC_VERTEX_SHADING != 0 && s0 & SYNC_PIXEL_SHADING != 0 {
            drained |= STAGE_DRAW;
        }
    }
    drained
}

/// Whether an SRV texture barrier carries the copy scope (SYNC_COPY and
/// ACCESS_COPY_SOURCE): the texture's layout is widened (`widen`, today's
/// test), and with narrowing on also something that copies from SRV-layout
/// textures runs (`always`: frame generation or an upscaler) or the texture
/// is a source of an alias copy (`alias_source`).
pub(crate) fn srv_copy_scope(widen: bool, narrow: bool, always: bool, alias_source: bool) -> bool {
    widen && (!narrow || always || alias_source)
}

/// Whether a depth texture's title entry also passes its sync and access as
/// a global barrier (which orders the twin, a texture it does not name).
/// `copied`: the twin copy for the entry is counted (`count_depth_twin`);
/// `partial_skipped`: that copy is not emitted for a range of a texture
/// with a stencil plane (`HostList::twin_copy`); `uav_access`: an access of
/// the entry is UNORDERED_ACCESS. With narrowing, an emitted copy orders the
/// twin itself (the twin is moved to the copy's state and back, legacy
/// transitions), so the global stays only where no copy is emitted.
fn twin_global_needed(narrow: bool, copied: bool, partial_skipped: bool, uav_access: bool) -> bool {
    if narrow && copied && !partial_skipped {
        return false;
    }
    copied || uav_access
}

/// The sync bits the title's sync mapping gives (`gctx_state_code_to_barrier_sync`
/// 0x144E3A780; the title's global barrier ORs pending ones): ALL,
/// INDEX_INPUT, VERTEX_SHADING, PIXEL_SHADING, DEPTH_STENCIL, RENDER_TARGET,
/// COMPUTE_SHADING, COPY, RESOLVE, EXECUTE_INDIRECT, ALL_SHADING.
const SYNC_IMAGE: u32 = 0x1 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000;
/// The access bits its access mapping gives (`gctx_state_code_to_barrier_access`
/// 0x144E3A820); NO_ACCESS only alone.
const ACCESS_IMAGE: u32 =
    0x1 | 0x2 | 0x4 | 0x8 | 0x10 | 0x20 | 0x40 | 0x80 | 0x200 | 0x400 | 0x800 | 0x1000 | 0x2000 | 0x10000;
const BUFFER_ACCESS: u32 = 0x1 | 0x2 | 0x4 | 0x10 | 0x80 | 0x100 | 0x200 | 0x400 | 0x800 | 0x4000 | 0x8000;

/// The accesses each texture layout allows, for the layouts no other
/// contains (the specification's "Layout Access Compatibility", a direct
/// queue's): COMMON (SHADER_RESOURCE, COPY_DEST, COPY_SOURCE,
/// UNORDERED_ACCESS), GENERIC_READ (SHADER_RESOURCE, COPY_SOURCE,
/// DEPTH_STENCIL_READ, RESOLVE_SOURCE, SHADING_RATE_SOURCE), RENDER_TARGET,
/// DEPTH_STENCIL_WRITE (with DEPTH_STENCIL_READ), RESOLVE_DEST. The other
/// access bits are a buffer's, which has no layout.
const LAYOUTS: [u32; 5] = [0x80 | 0x400 | 0x800 | 0x10, 0x80 | 0x800 | 0x40 | 0x2000 | 0x10000, 0x8, 0x20 | 0x40, 0x1000];

/// The most groups a title call has (its batch holds 256), and records of
/// one kind (1,024).
const MOST_GROUPS: u32 = 256;
const MOST_RECORDS: u32 = 1024;

const GROUP_TEXTURE: u32 = 1;
const GROUP_BUFFER: u32 = 2;

/// `D3D12_BARRIER_GROUP` as the title builds it.
#[repr(C)]
struct Group {
    kind: u32,
    count: u32,
    records: *const u8,
}

/// `D3D12_BUFFER_BARRIER`.
#[repr(C)]
struct BufferRecord {
    sync: [u32; 2],
    access: [u32; 2],
    resource: usize,
    offset: u64,
    size: u64,
}

/// `D3D12_TEXTURE_BARRIER`, with its `D3D12_BARRIER_SUBRESOURCE_RANGE`
/// (first mip, mips, first slice, slices, first plane, planes).
#[repr(C)]
struct TextureRecord {
    sync: [u32; 2],
    access: [u32; 2],
    layout: [u32; 2],
    resource: usize,
    sub: [u32; 6],
    flags: u32,
    _pad: u32,
}
/// A texture barrier's first mip level when it names every subresource.
const ALL_SUBRESOURCES: u32 = u32::MAX;
const _: () = assert!(size_of::<Group>() == 16);
const _: () = assert!(size_of::<BufferRecord>() == 40);
const _: () = assert!(size_of::<Buffer>() == size_of::<D3D12_BUFFER_BARRIER>());
const _: () = assert!(size_of::<TextureRecord>() == 64);
const _: () = assert!(size_of::<Global>() == size_of::<D3D12_GLOBAL_BARRIER>());
const _: () = assert!(size_of::<Texture>() == size_of::<D3D12_TEXTURE_BARRIER>());
const _: () = assert!(size_of::<Texture>() == size_of::<TextureRecord>());

/// A texture barrier on a host texture (`D3D12_TEXTURE_BARRIER`'s layout):
/// sync, access and layout before and after, the texture (borrowed: whoever
/// records the barrier holds it), the subresource range (an index with no
/// mip count, all of them for `u32::MAX`; or first mip, mips, first slice,
/// slices, first plane, planes) and the flags (1: discard).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Texture {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
    pub(crate) layout: [u32; 2],
    resource: *mut core::ffi::c_void,
    pub(crate) sub: [u32; 6],
    flags: u32,
}

/// Every subresource of a texture, as a barrier's range.
pub(crate) const WHOLE: [u32; 6] = [ALL_SUBRESOURCES, 0, 0, 0, 0, 0];

/// The title layouts in which the title writes a texture (target,
/// unordered access, depth write, copy and resolve destination, the direct
/// queue's of these): a list whose entry takes a texture to one names it
/// as written for the order between the host queues
/// (`crate::host::HostList::stated`).
fn written_layout(layout: u32) -> bool {
    matches!(layout, 2 | 3 | 4 | 8 | 10 | 20 | 23)
}

/// One side of a title texture entry on the host: the layout, access and
/// sync of the title's `(layout, access, sync)` (the module's notes say why
/// each). `depth_unordered`: the texture is a depth texture the title also
/// asks unordered access for.
static FG_WIDENED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();

pub(crate) fn fg_widening_latched() -> Option<bool> {
    FG_WIDENED.get().copied()
}

pub(crate) fn fg_widened() -> bool {
    *FG_WIDENED.get_or_init(|| match std::env::var("LARP_SRV_WIDEN").ok().as_deref().map(str::trim) {
        Some("1" | "on") => true,
        Some("0" | "off") => false,
        _ => crate::dlssfg::active(),
    })
}

fn side(layout: u32, access: u32, sync: u32, depth_unordered: bool, widen_srv: bool, copy_scope: bool) -> (u32, u32, u32) {
    // (ALL names every stage: no other bit goes with it. NONE goes with no
    // access.)
    let with_copy = |sync: u32| if sync & SYNC_ALL != 0 || sync == SYNC_NONE { sync } else { sync | SYNC_COPY };
    let (layout, access, sync) = match layout {
        LAYOUT_DISPLAYED => (LAYOUT_COMMON, ACCESS_COMMON, SYNC_ALL),
        LAYOUT_UNORDERED_ACCESS if depth_unordered => {
            if access == ACCESS_NO_ACCESS {
                (LAYOUT_COMMON, access, sync)
            } else {
                (LAYOUT_COMMON, ACCESS_COMMON, with_copy(sync))
            }
        }
        LAYOUT_SHADER_RESOURCE | LAYOUT_GENERIC_READ | LAYOUT_DIRECT_GENERIC_READ if widen_srv => {
            let layout = if layout == LAYOUT_SHADER_RESOURCE { LAYOUT_GENERIC_READ } else { layout };
            // The layout is widened whenever a copy may read the texture;
            // the copy's sync and access only where one is known to
            // (`srv_copy_scope`).
            if copy_scope && access != ACCESS_NO_ACCESS && access & ACCESS_SHADER_RESOURCE != 0 {
                (layout, access | ACCESS_COPY_SOURCE, with_copy(sync))
            } else {
                (layout, access, sync)
            }
        }
        _ => (layout, access, sync),
    };
    let sync = if sync & SYNC_ALL != 0 {
        SYNC_ALL
    } else if sync == SYNC_NONE && access != ACCESS_NO_ACCESS {
        SYNC_ALL
    } else {
        sync
    };
    (layout, access, sync)
}

/// The layout a title texture's host texture is made in for the layout the
/// title creates it with ([`side`]'s; a texture the title creates in no
/// layout, a member of its alias pool, in the common one: the first
/// barrier that names it leaves UNDEFINED, which any layout may be left
/// as).
pub(crate) fn made_in(layout: u32, depth_unordered: bool, widen_srv: bool) -> u32 {
    match side(layout, ACCESS_COMMON, SYNC_ALL, depth_unordered, widen_srv, true).0 {
        LAYOUT_UNDEFINED => LAYOUT_COMMON,
        layout => layout,
    }
}

/// A legacy resource state the title creates a texture in, as the layout
/// the enhanced barriers specification gives a texture created in it.
pub(crate) fn state_layout(state: u32) -> u32 {
    match crate::host::texture_state(state) {
        0 => LAYOUT_COMMON,
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        0x20 => LAYOUT_DEPTH_STENCIL_READ,
        0x40 | 0x80 | 0xc0 => LAYOUT_SHADER_RESOURCE,
        0x400 => LAYOUT_COPY_DEST,
        0x800 => LAYOUT_COPY_SOURCE,
        0x1000 => LAYOUT_RESOLVE_DEST,
        0x2000 => LAYOUT_RESOLVE_SOURCE,
        0x100_0000 => LAYOUT_SHADING_RATE_SOURCE,
        // Several read states together: with the depth read, the direct
        // queue's (every host queue is one), which holds it.
        state if state & 0x20 != 0 => LAYOUT_DIRECT_GENERIC_READ,
        _ => LAYOUT_GENERIC_READ,
    }
}

/// Narrowed SRV barriers (`srv_copy_scope`) leave a texture of a widened layout
/// (GENERIC_READ) without the copy scope until an alias copy reads it, and a
/// layer copy from it at a submission would be ordered by nothing: such a
/// copy is bracketed like one from a layout that does not hold the read.
fn copy_scope_lacks(texture: &crate::resource::HostTexture, layout: u32, access: u32, narrow: bool, always: bool) -> bool {
    narrow
        && !always
        && access == ACCESS_COPY_SOURCE
        && matches!(layout, LAYOUT_GENERIC_READ | LAYOUT_DIRECT_GENERIC_READ)
        && !texture.is_alias_source()
}

/// Whether a texture in host layout `layout` may be used with `access`
/// (one of COPY_SOURCE, COPY_DEST, SHADER_RESOURCE) with no change of
/// layout, by the specification's table of the accesses each layout is
/// compatible with.
fn holds(layout: u32, access: u32) -> bool {
    match access {
        ACCESS_SHADER_RESOURCE => matches!(layout, 0 | 1 | 6 | 18 | 19 | 21),
        ACCESS_COPY_SOURCE => matches!(layout, 0 | 1 | 7 | 18 | 19 | 22),
        ACCESS_COPY_DEST => matches!(layout, 0 | 8 | 18 | 23),
        _ => false,
    }
}

/// The texture barriers that take host texture `texture` of a title
/// texture, at a submission (ahead of or behind its lists: the layouts it
/// has are those of the lists submitted, `HostTexture::layouts`), to a
/// layout in which a list of the layer's may use it with `access`
/// ([`ACCESS_COPY_SOURCE`], [`ACCESS_COPY_DEST`] or, for a shader of the
/// layer's that reads it, [`ACCESS_SHADER_RESOURCE`]), and those that take
/// it back: none for a subresource whose layout holds the access. One in
/// no layout (the title's last barrier left it UNDEFINED) is taken from
/// and back to UNDEFINED with no access, as the specification asks.
pub(crate) fn bracket(texture: &crate::resource::HostTexture, access: u32) -> (Vec<Texture>, Vec<Texture>) {
    let mut there = Vec::new();
    let mut back = Vec::new();
    for (sub, layout) in texture.layouts() {
        if holds(layout, access) && !copy_scope_lacks(texture, layout, access, narrow_on(), fg_widened() || crate::dlss::on()) {
            continue;
        }
        let [to, from] = around(&texture.texture, sub, layout, access);
        there.push(to);
        back.push(from);
    }
    #[cfg(feature = "diagnostics")]
    stats::add(stats::BRACKETS, there.len() as u64);
    (there, back)
}

/// The two barriers that take the subresources `sub` of `texture` from
/// `layout` to the layout of `access` ([`ACCESS_COPY_SOURCE`],
/// [`ACCESS_COPY_DEST`] or [`ACCESS_SHADER_RESOURCE`]) and back.
pub(crate) fn around(texture: &ID3D12Resource, sub: [u32; 6], layout: u32, access: u32) -> [Texture; 2] {
    use windows::core::Interface;
    let (to, used) = match access {
        ACCESS_COPY_DEST => (LAYOUT_COPY_DEST, SYNC_COPY),
        ACCESS_SHADER_RESOURCE => (LAYOUT_SHADER_RESOURCE, SYNC_ALL_SHADING),
        _ => (LAYOUT_COPY_SOURCE, SYNC_COPY),
    };
    let resource = texture.as_raw();
    // (UNDEFINED holds no access, and is left and entered with no sync.)
    let (sync, held) = if layout == LAYOUT_UNDEFINED { (SYNC_NONE, ACCESS_NO_ACCESS) } else { (SYNC_ALL, ACCESS_COMMON) };
    [
        Texture { sync: [sync, used], access: [held, access], layout: [layout, to], resource, sub, flags: 0 },
        Texture { sync: [used, sync], access: [access, held], layout: [to, layout], resource, sub, flags: 0 },
    ]
}

/// Diagnostics (the pass recorder's and the capture's copies inside a
/// title list): the two barriers around a copy out of the first
/// subresource of title texture `texture` where a command of the title's
/// in the list just used it with legacy state `last`
/// (`crate::host::HostList::last_use`), by the layout that use needs: a
/// target's, an unordered access view's, a written depth plane's. None
/// where the layout holds the copy's read: any use that reads the texture
/// through a shader's view ([`side`]), and unordered access to a depth
/// texture, which is its twin's. (Not told apart: a depth view that
/// writes the stencil plane alone, which has the depth plane in a read
/// layout; a depth view that writes no plane and is not sampled, whose
/// layout, DEPTH_STENCIL_READ, does not hold the copy's read.)
#[cfg(feature = "diagnostics")]
pub(crate) fn read_first(texture: &ID3D12Resource, last: u32, depth: bool) -> Option<[Texture; 2]> {
    let layout = match last {
        0x4 => LAYOUT_RENDER_TARGET,
        0x8 if !depth => LAYOUT_UNORDERED_ACCESS,
        0x10 => LAYOUT_DEPTH_STENCIL_WRITE,
        _ => return None,
    };
    Some(around(texture, [0, 0, 0, 0, 0, 0], layout, ACCESS_COPY_SOURCE))
}

/// For `crate::poolheap::bytes`: a barrier on every subresource of
/// `texture`, a texture of the layer's (the flags: 1, discard).
pub(crate) fn layer_whole(texture: &ID3D12Resource, sync: [u32; 2], access: [u32; 2], layout: [u32; 2], flags: u32) -> Texture {
    Texture { sync, access, layout, resource: texture.as_raw(), sub: WHOLE, flags }
}

/// For `crate::poolheap::bytes`: one `Barrier` call of global barriers
/// `globals` and texture barriers `textures` into `list`, a list of the
/// layer's own (nothing for none).
pub(crate) fn record_layer(list: &ID3D12GraphicsCommandList, globals: &[Global], textures: &[Texture]) {
    if globals.is_empty() && textures.is_empty() {
        return;
    }
    count_globals(GC_POOL_LAYER, globals.len());
    match list.cast::<ID3D12GraphicsCommandList7>() {
        Ok(list7) => record(&list7, globals, textures),
        Err(e) => crate::host::fail(format_args!("a host list is no ID3D12GraphicsCommandList7 ({e})")),
    }
}

/// One `Barrier` call of the texture barriers `barriers` into `list`, a
/// list of the layer's own (nothing for none).
pub(crate) fn record_textures(list: &ID3D12GraphicsCommandList, barriers: &[Texture]) {
    if barriers.is_empty() {
        return;
    }
    match list.cast::<ID3D12GraphicsCommandList7>() {
        Ok(list7) => record(&list7, &[], barriers),
        Err(e) => crate::host::fail(format_args!("a host list is no ID3D12GraphicsCommandList7 ({e})")),
    }
}

/// The barriers that take the whole of a depth texture from the common
/// layout to DEPTH_STENCIL_WRITE and back: around the pass that draws a
/// depth plane's twin into the plane (`crate::host::HostList::twin_out`),
/// where an entry takes the whole texture out of UNORDERED_ACCESS.
pub(crate) fn depth_written(texture: &crate::resource::HostTexture) -> [Texture; 2] {
    use windows::core::Interface;
    let resource = texture.texture.as_raw();
    let (common, write) = (LAYOUT_COMMON, LAYOUT_DEPTH_STENCIL_WRITE);
    [
        Texture {
            sync: [SYNC_ALL, SYNC_DEPTH_STENCIL],
            access: [ACCESS_COMMON, ACCESS_DEPTH_STENCIL_WRITE],
            layout: [common, write],
            resource,
            sub: WHOLE,
            flags: 0,
        },
        Texture {
            sync: [SYNC_DEPTH_STENCIL, SYNC_ALL],
            access: [ACCESS_DEPTH_STENCIL_WRITE, ACCESS_COMMON],
            layout: [write, common],
            resource,
            sub: WHOLE,
            flags: 0,
        },
    ]
}

/// A global barrier: sync before and after, access before and after
/// (`D3D12_GLOBAL_BARRIER`'s layout).
#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Global {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Buffer {
    pub(crate) sync: [u32; 2],
    pub(crate) access: [u32; 2],
    resource: *mut core::ffi::c_void,
    offset: u64,
    size: u64,
}

// SAFETY: a borrowed resource pointer; whoever holds a `Buffer` across
// threads (`crate::barrierhold`) also holds the resource (`HostList::keep`).
unsafe impl Send for Buffer {}

impl Buffer {
    /// The resource's address, to tell two barriers' buffers apart.
    pub(crate) fn resource(&self) -> usize {
        self.resource as usize
    }

    #[cfg(test)]
    pub(crate) fn test(id: usize, sync: [u32; 2], access: [u32; 2]) -> Buffer {
        Buffer { sync, access, resource: id as *mut core::ffi::c_void, offset: 0, size: u64::MAX }
    }

    /// A whole-buffer barrier on `resource`.
    pub(crate) fn whole(resource: &ID3D12Resource, sync: [u32; 2], access: [u32; 2]) -> Buffer {
        Buffer { sync, access, resource: resource.as_raw(), offset: 0, size: u64::MAX }
    }
}

fn buffer_barriers_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| !matches!(
        std::env::var("LARP_BUFFER_BARRIERS").ok().as_deref().map(str::trim), Some("0" | "off")
    ))
}

/// What a group of an unknown type or an entry with a value outside the
/// title's mappings becomes: everything before, everything after.
pub(crate) const FULL: Global = Global { sync: [SYNC_ALL, SYNC_ALL], access: [ACCESS_COMMON, ACCESS_COMMON] };

impl Global {
    /// Whether what follows it reads indirect arguments behind it: SyncAfter
    /// covers execute-indirect and AccessAfter names indirect arguments or
    /// any access (the test vkd3d-proton makes,
    /// `d3d12_barrier_invalidates_indirect_arguments`).
    pub(crate) fn orders_indirect(&self) -> bool {
        self.sync[1] & (SYNC_ALL | SYNC_EXECUTE_INDIRECT) != 0
            && (self.access[1] == ACCESS_COMMON || self.access[1] & ACCESS_INDIRECT_ARGUMENT != 0)
    }

    /// Whether D3D12 takes its access pair in a global barrier. A global
    /// barrier changes no texture's layout, so it "may not be used in
    /// transitions that otherwise would require a layout change"
    /// (Microsoft's D3D12EnhancedBarriers.md, "Global Barriers"; the debug
    /// layer's id 1331, and the list does not close): the accesses a
    /// texture can be given, before and after together, must be ones a
    /// single layout allows ([`LAYOUTS`]; that this is the runtime's test
    /// is read from its two refusals, DEPTH_STENCIL_WRITE to
    /// SHADER_RESOURCE and the rule for COMMON, not from the
    /// specification). Any access before (COMMON) goes with any after
    /// alone, and NO_ACCESS is no global barrier's.
    pub(crate) fn global_takes(&self) -> bool {
        let [before, after] = self.access;
        if before == ACCESS_COMMON || after == ACCESS_COMMON {
            return after == ACCESS_COMMON && before != ACCESS_NO_ACCESS;
        }
        if before == ACCESS_NO_ACCESS || after == ACCESS_NO_ACCESS {
            return false;
        }
        let textures = (before | after) & LAYOUTS.iter().fold(0, |all, l| all | l);
        LAYOUTS.iter().any(|layout| textures & !layout == 0)
    }

    /// Whether its values are in the image of the title's mappings.
    fn known(&self) -> bool {
        let access = |a: u32| a == ACCESS_NO_ACCESS || a & !ACCESS_IMAGE == 0;
        self.sync.iter().all(|&s| s & !SYNC_IMAGE == 0) && self.access.iter().all(|&a| access(a))
    }

    #[cfg(feature = "diagnostics")]
    pub(crate) fn text(&self) -> String {
        format!(
            "sync {}>{} access {}>{}",
            sync_name(self.sync[0]),
            sync_name(self.sync[1]),
            access_name(self.access[0]),
            access_name(self.access[1])
        )
    }
}

fn sync_expand(sync: u32) -> u32 {
    let mut s = sync;
    if s & SYNC_ALL != 0 {
        return SYNC_IMAGE & !0x8000_0000;
    }
    const SYNC_DRAW: u32 = 0x2;
    const SYNC_INDEX_INPUT: u32 = 0x4;
    const SYNC_VERTEX_SHADING: u32 = 0x8;
    const SYNC_PIXEL_SHADING: u32 = 0x10;
    const SYNC_DEPTH_STENCIL: u32 = 0x20;
    const SYNC_RENDER_TARGET: u32 = 0x40;
    const SYNC_RAYTRACING: u32 = 0x100;
    const SYNC_NON_PIXEL_SHADING: u32 = 0x2000;
    if s & SYNC_DRAW != 0 {
        s |= SYNC_INDEX_INPUT | SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_DEPTH_STENCIL | SYNC_RENDER_TARGET;
    }
    if s & SYNC_ALL_SHADING != 0 {
        s |= SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_COMPUTE_SHADING | SYNC_RAYTRACING | SYNC_NON_PIXEL_SHADING;
    }
    if s & SYNC_NON_PIXEL_SHADING != 0 {
        s |= SYNC_VERTEX_SHADING | SYNC_COMPUTE_SHADING | SYNC_RAYTRACING;
    }
    s
}

fn sync_covers(big: u32, small: u32) -> bool {
    const SYNC_SPLIT: u32 = 0x8000_0000;
    if (big | small) & SYNC_SPLIT != 0 {
        return big == small;
    }
    let big_e = sync_expand(big);
    let small_e = sync_expand(small);
    (big_e & small_e) == small_e
}

fn access_covers(big: u32, small: u32) -> bool {
    if big == ACCESS_NO_ACCESS || small == ACCESS_NO_ACCESS {
        return big == small;
    }
    big == ACCESS_COMMON || (small != ACCESS_COMMON && (big & small) == small)
}

fn global_subsumes(big: Global, small: Global) -> bool {
    sync_covers(big.sync[0], small.sync[0])
        && sync_covers(big.sync[1], small.sync[1])
        && access_covers(big.access[0], small.access[0])
        && access_covers(big.access[1], small.access[1])
}

fn coalesce_globals(kept: &mut Vec<Global>) {
    match merge_mode() {
        Merge::Off => coalesce_globals_plain(kept),
        mode => {
            let input = kept.len();
            merge_globals(kept);
            if mode == Merge::Verify {
                count_merge(input, kept.len());
            }
        }
    }
}

/// Whether an entry is one half of a split barrier (`SYNC_SPLIT` in either
/// sync slot). Split halves must keep identical access pairs and stay
/// paired (Microsoft's D3D12 Enhanced Barriers spec, "Split Barriers"), so
/// they are never merged, never used to cover another entry, and never
/// dropped by subsumption.
fn has_split(g: Global) -> bool {
    g.sync.iter().any(|&s| s & SYNC_SPLIT != 0)
}

/// The union of two access masks for a merged barrier, or `None` when
/// either is `NO_ACCESS`: a `NO_ACCESS` side flushes and invalidates
/// nothing, so unioning it with a real access would invent work the entry
/// never asked for. `COMMON` absorbs any specific access.
fn merge_access(a: u32, b: u32) -> Option<u32> {
    if a == ACCESS_NO_ACCESS || b == ACCESS_NO_ACCESS {
        return None;
    }
    Some(if a == ACCESS_COMMON || b == ACCESS_COMMON { ACCESS_COMMON } else { a | b })
}

/// `LARP_BARRIER_MERGE=1|on`: the globals' coalescing as ported from
/// vodka `505b2e62` (the same-sync merge and subsumption pass of its
/// `barriers.rs`), on this crate's own coverage tests ([`sync_covers`],
/// [`access_covers`], [`global_subsumes`]). Entries with identical sync
/// masks first merge by unioning both access slots -- only where neither
/// side is `NO_ACCESS` and the combined pair is still one D3D12 takes in a
/// global barrier ([`Global::global_takes`]) -- and an entry then drops
/// when another entry in the same call covers it on both sync and both
/// access slots. Split entries take no part in either step, and a `FULL`
/// collapse keeps them beside it. Exact duplicates keep the first.
fn merge_globals(kept: &mut Vec<Global>) {
    if kept.len() <= 1 {
        return;
    }
    if kept.contains(&FULL) {
        // `FULL` covers every non-split entry; split halves keep their
        // pairing beside it.
        let splits: Vec<Global> = kept.iter().copied().filter(|&g| has_split(g)).collect();
        kept.clear();
        kept.push(FULL);
        kept.extend(splits);
        return;
    }
    thread_local! {
        static SCRATCH: std::cell::RefCell<Vec<Global>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let mut merged = SCRATCH.with_borrow_mut(std::mem::take);
    merged.clear();
    // 1. Merge entries with identical sync masks when neither side is
    //    `NO_ACCESS` and the combined access pair still satisfies
    //    `Global::global_takes()`.
    for &g in kept.iter() {
        if has_split(g) {
            merged.push(g);
            continue;
        }
        let mut combined = false;
        for prev in &mut merged {
            if has_split(*prev) {
                continue;
            }
            if prev.sync == g.sync
                && let (Some(a0), Some(a1)) = (merge_access(prev.access[0], g.access[0]), merge_access(prev.access[1], g.access[1]))
            {
                let candidate = Global { sync: prev.sync, access: [a0, a1] };
                if candidate.global_takes() {
                    *prev = candidate;
                    combined = true;
                    break;
                }
            }
        }
        if !combined {
            merged.push(g);
        }
    }
    // 2. Drop entries covered on both sync and both access slots by another
    //    entry in the same call (exact duplicates keep the first). Split
    //    entries are neither dropped nor coverers.
    kept.clear();
    for (i, &g) in merged.iter().enumerate() {
        let covered = !has_split(g)
            && merged.iter().enumerate().any(|(j, &other)| {
                i != j && !(g == other && i < j) && !has_split(other) && global_subsumes(other, g)
            });
        if !covered {
            kept.push(g);
        }
    }
    merged.clear();
    SCRATCH.with_borrow_mut(|s| *s = merged);
}

/// The coalescing as it ran before `LARP_BARRIER_MERGE` (its exact
/// behaviour with the switch unset): same-sync union of the access bits,
/// subsumption on both slots, `FULL` collapse.
fn coalesce_globals_plain(kept: &mut Vec<Global>) {
    if kept.len() <= 1 {
        return;
    }
    if kept.contains(&FULL) {
        kept.clear();
        kept.push(FULL);
        return;
    }
    // Two thread-owned vectors, kept with their room: this ran two allocations
    // (and gave the title call's vector's room away) at every barrier call
    // that kept more than one global.
    thread_local! {
        static SCRATCH: std::cell::RefCell<(Vec<Global>, Vec<Global>)> = const { std::cell::RefCell::new((Vec::new(), Vec::new())) };
    }
    let (mut merged, mut final_kept) = SCRATCH.with_borrow_mut(std::mem::take);
    merged.clear();
    final_kept.clear();
    for g in kept.drain(..) {
        if merged.iter().any(|&prev| global_subsumes(prev, g)) {
            continue;
        }
        let mut combined = false;
        for previous in &mut merged {
            if previous.sync != g.sync {
                continue;
            }
            if previous.access == [ACCESS_COMMON; 2] || g.access == [ACCESS_COMMON; 2] {
                previous.access = [ACCESS_COMMON; 2];
                combined = true;
                break;
            }
            let candidate = Global {
                sync: g.sync,
                access: [previous.access[0] | g.access[0], previous.access[1] | g.access[1]],
            };
            if candidate.global_takes() {
                *previous = candidate;
                combined = true;
                break;
            }
        }
        if !combined {
            merged.retain(|&prev| !global_subsumes(g, prev));
            merged.push(g);
        }
    }
    // Second pass: a combined entry may now subsume an earlier entry.
    for &g in &merged {
        if final_kept.iter().any(|&prev| global_subsumes(prev, g)) {
            continue;
        }
        final_kept.retain(|&prev| !global_subsumes(g, prev));
        final_kept.push(g);
    }
    kept.extend_from_slice(&final_kept);
    SCRATCH.with_borrow_mut(|s| *s = (merged, final_kept));
}

#[cfg(feature = "diagnostics")]
const SYNC_NAMES: [(u32, &str); 19] = [
    (0x1, "ALL"),
    (0x2, "DRAW"),
    (0x4, "INDEX_INPUT"),
    (0x8, "VERTEX_SHADING"),
    (0x10, "PIXEL_SHADING"),
    (0x20, "DEPTH_STENCIL"),
    (0x40, "RENDER_TARGET"),
    (0x80, "COMPUTE_SHADING"),
    (0x100, "RAYTRACING"),
    (0x200, "COPY"),
    (0x400, "RESOLVE"),
    (0x800, "EXECUTE_INDIRECT"),
    (0x1000, "ALL_SHADING"),
    (0x2000, "NON_PIXEL_SHADING"),
    (0x4000, "EMIT_RTAS_POSTBUILD_INFO"),
    (0x8000, "CLEAR_UAV"),
    (0x80_0000, "BUILD_RTAS"),
    (0x100_0000, "COPY_RTAS"),
    (0x8000_0000, "SPLIT"),
];

#[cfg(feature = "diagnostics")]
const ACCESS_NAMES: [(u32, &str); 18] = [
    (0x1, "VERTEX_BUFFER"),
    (0x2, "CONSTANT_BUFFER"),
    (0x4, "INDEX_BUFFER"),
    (0x8, "RENDER_TARGET"),
    (0x10, "UNORDERED_ACCESS"),
    (0x20, "DEPTH_STENCIL_WRITE"),
    (0x40, "DEPTH_STENCIL_READ"),
    (0x80, "SHADER_RESOURCE"),
    (0x100, "STREAM_OUTPUT"),
    (0x200, "INDIRECT_ARGUMENT"),
    (0x400, "COPY_DEST"),
    (0x800, "COPY_SOURCE"),
    (0x1000, "RESOLVE_DEST"),
    (0x2000, "RESOLVE_SOURCE"),
    (0x4000, "RTAS_READ"),
    (0x8000, "RTAS_WRITE"),
    (0x1_0000, "SHADING_RATE_SOURCE"),
    (0x8000_0000, "NO_ACCESS"),
];

/// The names of the bits of `value`, joined by `|`; bits without a name in
/// hex; `zero` for none.
#[cfg(feature = "diagnostics")]
fn bit_names(value: u32, names: &[(u32, &str)], zero: &str) -> String {
    if value == 0 {
        return zero.to_owned();
    }
    let mut text = String::new();
    let mut left = value;
    for &(bit, name) in names {
        if value & bit != 0 {
            if !text.is_empty() {
                text.push('|');
            }
            text.push_str(name);
            left &= !bit;
        }
    }
    if left != 0 {
        if !text.is_empty() {
            text.push('|');
        }
        text.push_str(&format!("{left:#x}"));
    }
    text
}

#[cfg(feature = "diagnostics")]
fn sync_name(sync: u32) -> String {
    bit_names(sync, &SYNC_NAMES, "NONE")
}

#[cfg(feature = "diagnostics")]
fn access_name(access: u32) -> String {
    bit_names(access, &ACCESS_NAMES, "COMMON")
}

#[cfg(feature = "diagnostics")]
fn layout_name(layout: u32) -> String {
    if layout == u32::MAX { "UNDEFINED".to_owned() } else { layout.to_string() }
}

/// What a title call states, read.
#[derive(Default)]
pub(crate) struct Read {
    /// Entries kept, as global barriers, in the title's order.
    pub(crate) kept: Vec<Global>,
    buffers: Vec<Buffer>,
    buffer_copies: Vec<std::sync::Arc<crate::shadow::Shadow>>,
    /// Per buffer entry: the title range of its host copy where a barrier
    /// on it may be held past compute dispatches (not the fed heap).
    buffer_ranges: Vec<Option<(u64, u64)>>,
    /// Entries dropped: SyncBefore NONE; SyncAfter NONE (SyncBefore not).
    pub(crate) dropped: [u32; 2],
    /// Whether a kept entry orders execute-indirect after it
    /// ([`Global::orders_indirect`]).
    pub(crate) orders_indirect: bool,
    /// Kept entries given the clamp's read ([`Read::widen`]).
    widened: u32,
    /// Kept entries given any access ([`Read::host_access`]).
    any_access: u32,
    /// The call's texture entries as barriers on the host textures, in the
    /// title's order ([`Read::texture`]), and the host textures they
    /// borrow.
    textures: Vec<Texture>,
    copies: Vec<std::sync::Arc<crate::resource::HostTexture>>,
    /// What each of `textures` says of its texture to the list
    /// (`crate::host::HostList::stated`): its place in `copies`, and
    /// whether the entry goes to a layout the title writes it in.
    says: Vec<(usize, bool)>,
    /// The entries that take a depth texture with a colour twin into
    /// UNORDERED_ACCESS (true) or out of it: the texture's place in
    /// `copies`, its twin and the entry's subresource range. The twin is
    /// given what the depth texture holds behind the first kind, the depth
    /// texture what the twin holds ahead of the second (not where the
    /// other layout is UNDEFINED: nothing is held).
    twins: Vec<(bool, usize, std::sync::Arc<crate::resource::Twin>, [u32; 6])>,
    /// Texture entries whose texture has no host texture (the host refused
    /// it): not passed.
    refused: u32,
    /// Diagnostics: what the call's texture entries that name a whole
    /// texture state of its layout, one entry a texture in the title's
    /// order: the resource and the layout its last entry goes to; and the
    /// textures of the entries that name a range ([`stated`]).
    #[cfg(feature = "diagnostics")]
    told: Vec<(usize, u32)>,
    #[cfg(feature = "diagnostics")]
    ranged_named: Vec<usize>,
}

/// The groups of a title call `(count, groups)`, read into `read` (emptied
/// first). A group of an unknown type or with a record count outside
/// 1..=1024, a call of more than 256 groups, and an entry with a value
/// outside the title's mappings, become [`FULL`] (counted).
pub(crate) fn read(count: u32, groups: *const u8, read: &mut Read) {
    read.kept.clear();
    read.buffers.clear();
    read.buffer_copies.clear();
    read.buffer_ranges.clear();
    read.dropped = [0; 2];
    read.orders_indirect = false;
    read.widened = 0;
    read.any_access = 0;
    read.textures.clear();
    read.copies.clear();
    read.says.clear();
    read.twins.clear();
    read.refused = 0;
    #[cfg(feature = "diagnostics")]
    {
        read.told.clear();
        read.ranged_named.clear();
    }
    if groups.is_null() || count > MOST_GROUPS {
        #[cfg(feature = "diagnostics")]
        stats::add(stats::UNKNOWN_GROUPS, 1);
        read.keep(FULL);
        count_global(GC_UNREAD_GROUP);
    } else {
        // SAFETY: the title passes `count` groups.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        #[cfg(feature = "diagnostics")]
        let mut pairs = stats::PAIRS.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "diagnostics")]
        let pairs = pairs.get_or_insert_with(Default::default);
        #[cfg(feature = "diagnostics")]
        let mut objects = stats::OBJECTS.lock().unwrap_or_else(|e| e.into_inner());
        #[cfg(feature = "diagnostics")]
        let objects = objects.get_or_insert_with(Default::default);
        for group in groups {
            if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS {
                #[cfg(feature = "diagnostics")]
                stats::add(stats::UNKNOWN_GROUPS, 1);
                read.keep(FULL);
                count_global(GC_UNREAD_GROUP);
                continue;
            }
            match group.kind {
                GROUP_BUFFER => {
                    // SAFETY: the group holds `count` buffer barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::BUFFER_ENTRIES, u64::from(group.count));
                    for r in records {
                        // `LARP_ALIAS_SHARE=verify|textures`: the checks (`crate::poolheap`).
                        if crate::poolheap::checking() {
                            crate::poolheap::barrier_buffer(r.resource, r.access[0] == ACCESS_NO_ACCESS);
                        }
                        let g = Global { sync: r.sync, access: r.access };
                        #[cfg(feature = "diagnostics")]
                        {
                            *pairs.entry(g).or_insert(0) += 1;
                            *objects.entry(r.resource).or_insert(0) += 1;
                        }
                        if r.sync[0] == SYNC_NONE || r.sync[1] == SYNC_NONE {
                            read.dropped[usize::from(r.sync[0] != SYNC_NONE)] += 1;
                            continue;
                        }
                        let reason = if !buffer_barriers_enabled() {
                            0
                        } else if r.resource == 0 {
                            1
                        } else if !g.known() {
                            2
                        } else if r.access[0] == ACCESS_NO_ACCESS || r.access[1] == ACCESS_NO_ACCESS {
                            3
                        } else if !r.access.iter().all(|access| access & !BUFFER_ACCESS == 0) {
                            4
                        } else {
                            usize::MAX
                        };
                        let copy = (reason == usize::MAX)
                            .then(|| crate::resource::buffer_bytes(r.resource as crate::object::This))
                            .flatten()
                            .and_then(|(ptr, width)| crate::shadow::single_card_buffer(ptr as u64, width));
                        if let Some(copy) = copy {
                            read.orders_indirect |= g.orders_indirect();
                            let mut barrier = Buffer { sync: r.sync, access: r.access, resource: copy.buffer.as_raw(), offset: 0, size: u64::MAX };
                            // With narrowing on the clamp orders its own read
                            // (`record_clamp_before`), not the title's barrier.
                            if !narrow_on() {
                                if barrier.sync[1] & SYNC_EXECUTE_INDIRECT != 0 {
                                    barrier.sync[1] |= SYNC_COMPUTE_SHADING;
                                }
                                if barrier.access[1] & ACCESS_INDIRECT_ARGUMENT != 0 {
                                    barrier.access[1] |= ACCESS_SHADER_RESOURCE;
                                }
                            }
                            if !read.buffers.contains(&barrier) {
                                read.buffers.push(barrier);
                                read.buffer_ranges.push((!copy.fed()).then(|| {
                                    let (start, len) = copy.span();
                                    (start, start.saturating_add(len))
                                }));
                                read.buffer_copies.push(copy);
                            }
                        } else if read.take(g) {
                            count_global(GC_BUFFER_ENTRY);
                            layerbarriers::buffer_entry_fallback(if reason == usize::MAX { 5 } else { reason });
                        }
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: the group holds `count` texture barriers.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::TEXTURE_ENTRIES, u64::from(group.count));
                    for r in records {
                        #[cfg(feature = "diagnostics")]
                        {
                            *pairs.entry(Global { sync: r.sync, access: r.access }).or_insert(0) += 1;
                            if r.sub[1] != 0 || r.sub[0] != ALL_SUBRESOURCES {
                                read.ranged_named.push(r.resource);
                            } else if let Some(t) = read.told.iter_mut().find(|t| t.0 == r.resource) {
                                t.1 = r.layout[1];
                            } else {
                                read.told.push((r.resource, r.layout[1]));
                            }
                        }
                        read.texture(r);
                    }
                }
                _ => {
                    #[cfg(feature = "diagnostics")]
                    stats::add(stats::UNKNOWN_GROUPS, 1);
                    read.keep(FULL);
                    count_global(GC_UNREAD_GROUP);
                }
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    {
        stats::add(stats::PASSED, (read.kept.len() + read.buffers.len()) as u64);
        stats::add(stats::DROPPED_BEFORE, u64::from(read.dropped[0]));
        stats::add(stats::DROPPED_AFTER, u64::from(read.dropped[1]));
        stats::add(stats::CALLS, 1);
        stats::add(stats::TEXTURES_PASSED, read.textures.len() as u64);
        stats::add(stats::TEXTURES_REFUSED, u64::from(read.refused));
        if read.kept.is_empty() && read.buffers.is_empty() && read.textures.is_empty() {
            stats::add(stats::EMPTY_CALLS, 1);
        }
        if read.orders_indirect {
            stats::add(stats::CALLS_ORDERING_INDIRECT, 1);
        }
    }
}

impl Read {
    /// The kept entries that order execute-indirect after them also order
    /// the clamp's read of the record, a compute shader's (`crate::indirect`)
    /// that stands between them and the fetch: SyncAfter EXECUTE_INDIRECT gets
    /// COMPUTE_SHADING, AccessAfter INDIRECT_ARGUMENT gets SHADER_RESOURCE.
    /// (vkd3d-proton's mapping of the two has both already; D3D12 does not
    /// promise it.)
    fn widen(&mut self) {
        // With narrowing on the clamp orders its own read, ahead of itself
        // (`record_clamp_before`), and the title's barriers are passed as
        // they are.
        if narrow_on() {
            return;
        }
        for g in &mut self.kept {
            let before = *g;
            if g.sync[1] & SYNC_EXECUTE_INDIRECT != 0 {
                g.sync[1] |= SYNC_COMPUTE_SHADING;
            }
            if g.access[1] & ACCESS_INDIRECT_ARGUMENT != 0 {
                g.access[1] |= ACCESS_SHADER_RESOURCE;
            }
            self.widened += u32::from(*g != before);
        }
    }

    /// The kept entries whose access pair D3D12 refuses in a global barrier
    /// ([`Global::global_takes`]: the title states them of one buffer)
    /// keep their syncs, which order, and name any access before and
    /// after.
    fn host_access(&mut self) {
        for g in &mut self.kept {
            if !g.global_takes() {
                g.access = [ACCESS_COMMON, ACCESS_COMMON];
                self.any_access += 1;
            }
        }
        #[cfg(feature = "diagnostics")]
        stats::add(stats::ANY_ACCESS, u64::from(self.any_access));
    }

    /// One texture entry of a group, as a barrier on the texture's host
    /// texture (made now if it is not: the module's notes), with what it
    /// says to the list and to the texture's twin.
    fn texture(&mut self, r: &TextureRecord) {
        use windows::core::Interface;
        // `LARP_ALIAS_SHARE=verify|textures`: the checks (`crate::poolheap`;
        // D3D12_TEXTURE_BARRIER_FLAG_DISCARD is 1).
        if crate::poolheap::checking() && r.resource != 0 {
            crate::poolheap::barrier_texture(r.resource, r.layout[0] == LAYOUT_UNDEFINED, r.flags & 1 != 0, r.layout[1]);
        }
        let resource = r.resource as crate::object::This;
        let Some((copy, twin)) = (!resource.is_null()).then(|| crate::resource::host_side(resource)).flatten() else {
            self.refused += 1;
            return;
        };
        if crate::poolheap::checking() {
            crate::poolheap::texture_copy(r.resource, &copy);
        }
        // A texture of the layer's own (an object at a loaded handle,
        // `crate::resource::HostTexture::rest`): its uses move it.
        if copy.rest().is_some() {
            return;
        }
        let depth_unordered = crate::resource::depth_and_unordered(resource);
        let widen_srv = fg_widened() || crate::resource::may_alias_copy(resource);
        let narrow = narrow_on();
        let copy_scope = srv_copy_scope(
            widen_srv,
            narrow,
            fg_widened() || crate::dlss::on(),
            copy.is_alias_source(),
        );
        if widen_srv && !copy_scope {
            count_scope(SC_SRV_COPY_OMITTED, 1);
        }
        let [before, after] =
            [0, 1].map(|i| side(r.layout[i], r.access[i], r.sync[i], depth_unordered, widen_srv, copy_scope));
        let at = match self.copies.iter().position(|c| std::sync::Arc::ptr_eq(c, &copy)) {
            Some(at) => at,
            None => {
                self.copies.push(copy.clone());
                self.copies.len() - 1
            }
        };
        if let Some(twin) = twin {
            // The shaders' unordered access is the twin's, a texture the
            // entry does not name: its sync and access also as a global
            // barrier, which orders the twin's writes and reads as the
            // entry orders the depth texture's.
            let [from, to] = r.layout;
            let mut copied = false;
            let partial_skipped = twin.through.is_some() && r.sub != WHOLE;
            if to == LAYOUT_UNORDERED_ACCESS && !matches!(from, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED) {
                if count_depth_twin(true, r.flags) {
                    self.twins.push((true, at, twin, r.sub));
                    copied = true;
                }
            } else if from == LAYOUT_UNORDERED_ACCESS && !matches!(to, LAYOUT_UNORDERED_ACCESS | LAYOUT_UNDEFINED) {
                if count_depth_twin(false, r.flags) {
                    self.twins.push((false, at, twin, r.sub));
                    copied = true;
                }
            }
            let uav_access = r.access.iter().any(|access| access & ACCESS_UNORDERED_ACCESS != 0);
            if twin_global_needed(narrow, copied, partial_skipped, uav_access) {
                if self.take(Global { sync: r.sync, access: r.access }) {
                    count_global(GC_DEPTH_TWIN);
                }
            } else if copied || uav_access {
                count_scope(SC_TWIN_GLOBALS_OMITTED, 1);
            }
        }
        self.textures.push(Texture {
            sync: [before.2, after.2],
            access: [before.1, after.1],
            layout: [before.0, after.0],
            resource: copy.texture.as_raw(),
            sub: r.sub,
            flags: r.flags,
        });
        self.says.push((at, written_layout(r.layout[1])));
    }

    fn keep(&mut self, g: Global) {
        self.orders_indirect |= g.orders_indirect();
        if !self.kept.contains(&g) {
            self.kept.push(g);
        }
    }

    /// One entry of a group: kept, dropped, or made [`FULL`]. True when a
    /// global barrier was kept for it.
    fn take(&mut self, g: Global) -> bool {
        if !g.known() {
            #[cfg(feature = "diagnostics")]
            stats::add(stats::UNKNOWN_VALUES, 1);
            self.keep(FULL);
            true
        } else if g.sync[0] == SYNC_NONE {
            self.dropped[0] += 1;
            false
        } else if g.sync[1] == SYNC_NONE {
            self.dropped[1] += 1;
            false
        } else {
            self.keep(g);
            true
        }
    }
}

/// The ops line of a title call `(count, groups)` that [`read`] read into
/// `read`: each entry in the title's order, then what was kept, and what the
/// host was given (`recorded`).
#[cfg(feature = "diagnostics")]
pub(crate) fn describe(count: u32, groups: *const u8, read: &Read, recorded: &str) -> String {
    let mut text = String::from("title barriers:");
    if groups.is_null() || count > MOST_GROUPS {
        text.push_str(&format!(" {count} groups at {groups:?}: not read"));
    } else {
        // SAFETY: as in `read`.
        let groups = unsafe { std::slice::from_raw_parts(groups.cast::<Group>(), count as usize) };
        let mut first = true;
        for group in groups {
            let mut entry = |s: String| {
                text.push_str(if first { " " } else { "; " });
                text.push_str(&s);
                first = false;
            };
            match group.kind {
                _ if group.records.is_null() || group.count == 0 || group.count > MOST_RECORDS => {
                    entry(format!("group of type {} with {} records: not read", group.kind, group.count))
                }
                GROUP_BUFFER => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<BufferRecord>(), group.count as usize)
                    };
                    for r in records {
                        let range = if (r.offset, r.size) == (0, u64::MAX) {
                            String::new()
                        } else {
                            format!(" range {:#x}+{:#x}", r.offset, r.size)
                        };
                        entry(format!(
                            "buffer {:#x}{range} {}",
                            r.resource,
                            Global { sync: r.sync, access: r.access }.text()
                        ));
                    }
                }
                GROUP_TEXTURE => {
                    // SAFETY: as in `read`.
                    let records = unsafe {
                        std::slice::from_raw_parts(group.records.cast::<TextureRecord>(), group.count as usize)
                    };
                    for r in records {
                        let s = r.sub;
                        entry(format!(
                            "texture {:#x} sub {}+{} {}+{} plane {}+{} {} layout {}>{} flags {:#x}",
                            r.resource,
                            s[0],
                            s[1],
                            s[2],
                            s[3],
                            s[4],
                            s[5],
                            Global { sync: r.sync, access: r.access }.text(),
                            layout_name(r.layout[0]),
                            layout_name(r.layout[1]),
                            r.flags
                        ));
                    }
                }
                kind => entry(format!("group of unknown type {kind} with {} records", group.count)),
            }
        }
    }
    let widened = if read.widened > 0 {
        format!(" ({} given COMPUTE_SHADING / SHADER_RESOURCE for the clamp's read)", read.widened)
    } else {
        String::new()
    };
    let widened = if read.any_access > 0 {
        format!("{widened} ({} given any access: pairs no global barrier takes)", read.any_access)
    } else {
        widened
    };
    text.push_str(&format!(
        " -> {} global{widened}, {} dropped (SyncBefore NONE {}, SyncAfter NONE {}){}; {recorded}",
        read.kept.len(),
        read.dropped[0] + read.dropped[1],
        read.dropped[0],
        read.dropped[1],
        if read.orders_indirect { ", orders execute-indirect" } else { "" },
    ));
    text
}

/// A wait of the layer's own: what follows it, and why.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Wait {
    /// After the clamp's dispatch, before the executions read its scratch
    /// (`crate::indirect`).
    ClampAfter,
    /// Before a copy on the card (`crate::list` `copy_owned`, the texture
    /// and buffer copies of memory the GPU owns).
    CopyBefore,
    /// Between the two copies through a list buffer of `copy_owned`.
    CopyBetween,
    /// After a copy on the card.
    CopyAfter,
    /// Ahead of a list's first alias copy (`crate::texture::alias`): everything before, the copy after.
    AliasCopy,
    /// Before the byte dump's copies (`LARP_DUMP_DRAW_BYTES`).
    #[cfg(feature = "diagnostics")]
    Dump,
}

impl Wait {
    /// The global barrier it is: from the accesses that may have written
    /// what follows reads, to the access that follows.
    /// - After the clamp: its compute writes before; the fetch after.
    /// - Before a copy: shader accesses before (copies before it waited
    ///   behind them already); the copy after, named by its sync alone.
    /// - Between the two copies through a list buffer: the first copy's
    ///   read of a range the second writes.
    /// - After a copy: its writes before; anything after.
    /// - Before the dump's copies: anything before; the copies after.
    ///
    /// A global barrier whose access before is any (COMMON) has any after:
    /// D3D12 refuses another (the list does not close; vkd3d-proton takes
    /// it), so such a wait names what follows by its sync.
    fn global(self) -> Global {
        match self {
            Wait::ClampAfter => Global {
                sync: [SYNC_COMPUTE_SHADING, SYNC_EXECUTE_INDIRECT],
                access: [ACCESS_UNORDERED_ACCESS, ACCESS_INDIRECT_ARGUMENT],
            },
            Wait::CopyBefore => Global {
                sync: [SYNC_ALL_SHADING, SYNC_COPY],
                access: [ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS, ACCESS_COPY_SOURCE | ACCESS_COPY_DEST],
            },
            Wait::CopyBetween => Global { sync: [SYNC_COPY, SYNC_COPY], access: [ACCESS_COPY_SOURCE, ACCESS_COPY_DEST] },
            Wait::AliasCopy => Global { sync: [SYNC_ALL, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] },
            Wait::CopyAfter => Global {
                sync: [SYNC_COPY, SYNC_ALL_SHADING | SYNC_INDEX_INPUT | SYNC_EXECUTE_INDIRECT],
                access: [ACCESS_COPY_DEST, ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS | ACCESS_VERTEX_BUFFER
                    | ACCESS_INDEX_BUFFER | ACCESS_CONSTANT_BUFFER | ACCESS_INDIRECT_ARGUMENT],
            },
            #[cfg(feature = "diagnostics")]
            Wait::Dump => Global { sync: [SYNC_ALL, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] },
        }
    }

    #[cfg(feature = "diagnostics")]
    fn name(self) -> &'static str {
        match self {
            Wait::ClampAfter => "after a clamp",
            Wait::CopyBefore => "before a copy on the card",
            Wait::CopyBetween => "between the copies through a list buffer",
            Wait::CopyAfter => "after a copy on the card",
            Wait::AliasCopy => "before a list's first alias copy",
            Wait::Dump => "before the dump's copies of the draw above",
        }
    }

    #[cfg(feature = "diagnostics")]
    fn site(self) -> usize {
        match self {
            Wait::ClampAfter => stats::SITE_CLAMP_AFTER,
            Wait::CopyBefore => stats::SITE_COPY_BEFORE,
            Wait::CopyBetween => stats::SITE_COPY_BETWEEN,
            Wait::CopyAfter => stats::SITE_COPY_AFTER,
            Wait::AliasCopy => stats::SITE_COPY_BEFORE,
            Wait::Dump => stats::SITE_DUMP,
        }
    }
}

/// Records the wait `wait` of the layer's own into `list`: its global
/// barrier ([`Wait::global`]).
pub(crate) fn wait(list: &HostList, wait: Wait) {
    list.noted_barrier();
    match wait {
        Wait::AliasCopy => count_global(GC_ALIAS_COPY),
        Wait::ClampAfter => count_global(GC_CLAMP),
        Wait::CopyBefore => count_global(GC_COPY_BEFORE),
        Wait::CopyBetween => count_global(GC_COPY_BETWEEN),
        Wait::CopyAfter => count_global(GC_COPY_AFTER),
        #[cfg(feature = "diagnostics")]
        Wait::Dump => count_global(GC_OTHER),
    }
    #[cfg(feature = "diagnostics")]
    {
        let line = || format!("wait (ours, {}): global {}", wait.name(), wait.global().text());
        if wait == Wait::Dump {
            // (Not the dump's draw's number for what follows.)
            crate::capture::keep_last_op(|| list.note_op(line));
        } else {
            list.note_op(line);
        }
        recorded(list, wait.site());
    }
    #[cfg(feature = "diagnostics")]
    crate::passes::by(wait.site());
    record_for_list(list, &mut [wait.global()], &mut [], &[]);
}

/// One `Barrier` call of the global barriers `globals` and the texture
/// barriers `textures` (not both empty), a group of each kind there is.
fn record(list7: &ID3D12GraphicsCommandList7, globals: &[Global], textures: &[Texture]) {
    record_with_buffers(list7, globals, &[], textures);
}

fn record_with_buffers(list7: &ID3D12GraphicsCommandList7, globals: &[Global], buffers: &[Buffer], textures: &[Texture]) {
    // `LARP_COMPUTE_QUEUE=compute`: a compute list takes the compute
    // stage's syncs and accesses and the layouts both queue types have.
    // SAFETY: a plain query of an open list.
    if crate::queues::compute_queue() && unsafe { list7.GetType() } == D3D12_COMMAND_LIST_TYPE_COMPUTE {
        // (Thread-owned vectors kept with their room, not three allocations a call.)
        thread_local! {
            static SCRATCH: std::cell::RefCell<(Vec<Global>, Vec<Buffer>, Vec<Texture>)> =
                const { std::cell::RefCell::new((Vec::new(), Vec::new(), Vec::new())) };
        }
        let (mut globals_out, mut buffers_out, mut kept) = SCRATCH.with_borrow_mut(std::mem::take);
        globals_out.clear();
        buffers_out.clear();
        kept.clear();
        globals_out.extend(globals.iter().map(|g| Global { sync: g.sync.map(compute_sync), access: g.access.map(compute_access) }));
        buffers_out.extend(buffers.iter().map(|b| Buffer { sync: b.sync.map(compute_sync), access: b.access.map(compute_access), ..*b }));
        for t in textures {
            if !t.layout.iter().all(|&l| compute_layout(l)) {
                crate::queues::guard(crate::queues::ILLEGAL_LAYOUT);
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| {
                    tracing::warn!(
                        layouts = ?t.layout,
                        "host queues: a texture barrier on a compute list from or to a layout of the direct queue only;                          left out (said once; must not happen)"
                    )
                });
                continue;
            }
            kept.push(Texture { sync: t.sync.map(compute_sync), access: t.access.map(compute_access), ..*t });
        }
        if !globals_out.is_empty() || !buffers_out.is_empty() || !kept.is_empty() {
            record_plain(list7, &globals_out, &buffers_out, &kept);
        }
        SCRATCH.with_borrow_mut(|s| *s = (globals_out, buffers_out, kept));
        return;
    }
    record_plain(list7, globals, buffers, textures);
}

/// Records `globals`, `buffers` and `textures` as one `Barrier` call into
/// `list`. With `LARP_BARRIERS_NARROW` on (and `list` a direct list) the
/// SyncBefore of globals and buffers naming ALL_SHADING is narrowed to the
/// shading stage the list recorded since its last draining barrier
/// ([`narrow_for_stages`]; the list's `dirty_stages` are ALL when it opens
/// and after every cut, so the first barrier of any host list never
/// narrows), and a compute-written buffer's SyncBefore to compute while no
/// graphics pipeline can store to buffers ([`narrow_compute_uav`]); then the
/// stages the barrier drained are cleared. Off, this is [`record_with_buffers`]
/// and nothing else (ported from Velox `f960227`/`bb1b3fa`, GPL-3.0-or-later).
fn record_for_list(list: &HostList, globals: &mut [Global], buffers: &mut [Buffer], textures: &[Texture]) {
    if globals.is_empty() && buffers.is_empty() && textures.is_empty() {
        return;
    }
    if !narrow_on() || list.compute_typed() {
        record_with_buffers(&list.list7, globals, buffers, textures);
        return;
    }
    let dirty = list.dirty_stages();
    count_scope(if dirty == STAGE_ALL { SC_DIRTY_BOTH } else { SC_DIRTY_ONE }, 1);
    let n = narrow_for_stages(dirty, globals, buffers);
    let latched = any_gfx_buffer_store_pso();
    if latched {
        count_scope(
            SC_UAV_LATCHED,
            buffers.iter().filter(|b| b.access[0] == ACCESS_UNORDERED_ACCESS && b.sync[0] & SYNC_ALL == 0).count() as u64,
        );
    }
    let mut u = narrow_compute_uav(latched, buffers);
    let scoped = uav_list_scope_on();
    if scoped {
        if latched {
            u += list.with_uav_scope(|scope| narrow_uav_by_list(scope, buffers));
        }
        // (Not-latched barriers narrowed above need nothing of the list.)
    }
    count_scope(SC_NARROWED, n);
    count_scope(SC_UAV_NARROWED, u);
    record_with_buffers(&list.list7, globals, buffers, textures);
    if scoped {
        list.with_uav_scope(|scope| {
            for g in globals.iter() {
                scope.recorded(0, g.sync, g.access);
            }
            for b in buffers.iter() {
                scope.recorded(b.resource(), b.sync, b.access);
            }
        });
    }
    let drained = drained_stages(globals);
    if drained != 0 {
        list.clear_drained_stages(drained);
    }
}

/// Orders prior shader and copy writes of `src` (and `count`) before the
/// layer's indirect-argument clamp, a compute shader that reads them
/// (`crate::indirect`). Replaces widening every title barrier that orders
/// execute-indirect: it is recorded only where a clamp runs. Everything that
/// can have written the buffer (any shading stage, copies, clears of
/// unordered access views) before; the clamp's compute read after. Only
/// with narrowing on (off, the title's barriers are widened as before).
pub(crate) fn record_clamp_before(list: &HostList, src: &ID3D12Resource, count: Option<&ID3D12Resource>) {
    if !narrow_on() {
        return;
    }
    let sync = [SYNC_ALL_SHADING | SYNC_COPY | SYNC_CLEAR_UAV, SYNC_COMPUTE_SHADING];
    let access = [ACCESS_UNORDERED_ACCESS | ACCESS_COPY_DEST, ACCESS_SHADER_RESOURCE];
    let mut bufs = [Buffer::whole(src, sync, access); 2];
    let mut n = 1;
    if let Some(c) = count
        && c.as_raw() != src.as_raw()
    {
        bufs[1] = Buffer::whole(c, sync, access);
        n = 2;
    }
    list.noted_barrier();
    count_scope(SC_CLAMP_OWN, 1);
    record_for_list(list, &mut [], &mut bufs[..n], &[]);
}

/// The barrier ahead of a list's first alias copy (`crate::texture::alias`):
/// SRV barriers recorded without the copy scope (narrowing on) do not order a
/// copy, and which of them were recorded before the texture was first
/// copied from, in this or another list, is not known. This one is
/// conservative on its own: everything before (SYNC_ALL, any access), the copy
/// after, so the copy reads what every earlier command of the queue wrote,
/// whatever the title's own barriers said. The copy's source stays in the
/// layout the layer widens every SRV barrier of a texture that may be copied
/// to ([`side`]: GENERIC_READ holds a copy's read), so only the order and the
/// visibility of the writes are the barrier's. Later SRV barriers of the
/// texture carry the copy scope (`HostTexture::is_alias_source`).
pub(crate) fn record_alias_copy_before(list: &HostList) {
    if narrow_on() {
        wait(list, Wait::AliasCopy);
    }
}

/// Records the title buffer barriers `buffers` a list held
/// (`crate::barrierhold`) as one call.
pub(crate) fn record_held(list: &HostList, buffers: &mut [Buffer]) {
    if buffers.is_empty() {
        return;
    }
    list.noted_barrier();
    #[cfg(feature = "diagnostics")]
    crate::passes::by(stats::SITE_TITLE);
    record_for_list(list, &mut [], buffers, &[]);
    #[cfg(feature = "diagnostics")]
    recorded(list, stats::SITE_TITLE);
}

/// The sync bits only the graphics stages have.
const GRAPHICS_SYNC: u32 = D3D12_BARRIER_SYNC_DRAW.0 as u32
    | D3D12_BARRIER_SYNC_INDEX_INPUT.0 as u32
    | D3D12_BARRIER_SYNC_VERTEX_SHADING.0 as u32
    | D3D12_BARRIER_SYNC_PIXEL_SHADING.0 as u32
    | D3D12_BARRIER_SYNC_DEPTH_STENCIL.0 as u32
    | D3D12_BARRIER_SYNC_RENDER_TARGET.0 as u32
    | D3D12_BARRIER_SYNC_RESOLVE.0 as u32
    | D3D12_BARRIER_SYNC_ALL_SHADING.0 as u32
    | D3D12_BARRIER_SYNC_NON_PIXEL_SHADING.0 as u32;

/// A sync of a compute list: the graphics stages it names become the
/// compute stage (a compute list runs no other shading), a draw all.
fn compute_sync(sync: u32) -> u32 {
    if sync & GRAPHICS_SYNC == 0 {
        return sync;
    }
    crate::queues::guard(crate::queues::WIDENED);
    if sync & D3D12_BARRIER_SYNC_DRAW.0 as u32 != 0 {
        return D3D12_BARRIER_SYNC_ALL.0 as u32;
    }
    (sync & !GRAPHICS_SYNC) | D3D12_BARRIER_SYNC_COMPUTE_SHADING.0 as u32
}

/// The access bits only the graphics stages have.
const GRAPHICS_ACCESS: u32 = D3D12_BARRIER_ACCESS_VERTEX_BUFFER.0 as u32
    | D3D12_BARRIER_ACCESS_INDEX_BUFFER.0 as u32
    | D3D12_BARRIER_ACCESS_RENDER_TARGET.0 as u32
    | D3D12_BARRIER_ACCESS_DEPTH_STENCIL_WRITE.0 as u32
    | D3D12_BARRIER_ACCESS_DEPTH_STENCIL_READ.0 as u32
    | D3D12_BARRIER_ACCESS_STREAM_OUTPUT.0 as u32
    | D3D12_BARRIER_ACCESS_RESOLVE_DEST.0 as u32
    | D3D12_BARRIER_ACCESS_RESOLVE_SOURCE.0 as u32
    | D3D12_BARRIER_ACCESS_SHADING_RATE_SOURCE.0 as u32;

/// An access of a compute list: without what only the graphics stages
/// access (no access is left as it is; nothing left, the layout's own).
fn compute_access(access: u32) -> u32 {
    if access & D3D12_BARRIER_ACCESS_NO_ACCESS.0 as u32 != 0 || access & GRAPHICS_ACCESS == 0 {
        return access;
    }
    crate::queues::guard(crate::queues::WIDENED);
    access & !GRAPHICS_ACCESS
}

/// Whether a compute list may name layout `layout`: the layouts both
/// queue types have and the compute queue's own.
fn compute_layout(layout: u32) -> bool {
    [
        D3D12_BARRIER_LAYOUT_UNDEFINED,
        D3D12_BARRIER_LAYOUT_COMMON,
        D3D12_BARRIER_LAYOUT_GENERIC_READ,
        D3D12_BARRIER_LAYOUT_UNORDERED_ACCESS,
        D3D12_BARRIER_LAYOUT_SHADER_RESOURCE,
        D3D12_BARRIER_LAYOUT_COPY_SOURCE,
        D3D12_BARRIER_LAYOUT_COPY_DEST,
        D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COMMON,
        D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_GENERIC_READ,
        D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_UNORDERED_ACCESS,
        D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_SHADER_RESOURCE,
        D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_SOURCE,
        D3D12_BARRIER_LAYOUT_COMPUTE_QUEUE_COPY_DEST,
    ]
    .iter()
    .any(|l| l.0 as u32 == layout)
}

/// `LARP_COMPUTE_WAITS` (`crate::computegate`): whether every subresource
/// of `texture` is in a layout a compute list may name, so that a copy out
/// of it, bracketed or not ([`bracket`]), may be recorded on one.
pub(crate) fn compute_layouts(texture: &crate::resource::HostTexture) -> bool {
    texture.layouts().iter().all(|&(_, layout)| compute_layout(layout))
}

/// `LARP_COMPUTE_WAITS`: whether every barrier of `barriers` is from and to
/// layouts a compute list may name.
pub(crate) fn compute_barriers(barriers: &[Texture]) -> bool {
    barriers.iter().all(|t| t.layout.iter().all(|&l| compute_layout(l)))
}

/// [`record`] as it is given.
fn record_plain(list7: &ID3D12GraphicsCommandList7, globals: &[Global], buffers: &[Buffer], textures: &[Texture]) {
    let mut groups: [D3D12_BARRIER_GROUP; 3] = std::array::from_fn(|_| D3D12_BARRIER_GROUP::default());
    let mut count = 0;
    if !globals.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_GLOBAL,
            NumBarriers: globals.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pGlobalBarriers: globals.as_ptr().cast() },
        };
        count += 1;
    }
    if !buffers.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_BUFFER,
            NumBarriers: buffers.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pBufferBarriers: buffers.as_ptr().cast() },
        };
        count += 1;
    }
    if !textures.is_empty() {
        groups[count] = D3D12_BARRIER_GROUP {
            Type: D3D12_BARRIER_TYPE_TEXTURE,
            NumBarriers: textures.len() as u32,
            Anonymous: D3D12_BARRIER_GROUP_0 { pTextureBarriers: textures.as_ptr().cast() },
        };
        count += 1;
    }
    // SAFETY: an open list; `Global` has `D3D12_GLOBAL_BARRIER`'s layout
    // and `Texture` `D3D12_TEXTURE_BARRIER`'s, the barriers outlive the
    // call, and the textures they borrow are held by the caller.
    unsafe { list7.Barrier(&groups[..count]) };
}

/// A title call `(count, groups)` on `list`: read, and recorded as one
/// `Barrier` call of its buffer entries as global barriers (those
/// ordering execute-indirect widened for the clamp's read,
/// [`Read::widen`]) and its texture entries as texture barriers (nothing
/// when no entry is left), with the copies of depth textures' twins ahead
/// of and behind it ([`Read::twins`]). The list is told what the entries
/// say of each texture (`HostList::stated`). Whether an entry orders
/// execute-indirect after it.
pub(crate) fn title_groups(list: &HostList, count: u32, groups: *const u8) -> bool {
    thread_local! {
        static READ: std::cell::RefCell<Read> = Default::default();
    }
    READ.with_borrow_mut(|read| {
        self::read(count, groups, read);
        // `LARP_COMPUTE_LIST_GATE` (`crate::computegate`): a depth plane's
        // twin drawn into the plane ([`HostList::twin_out`]) is a draw; a
        // compute-type list under the gate takes none. Nothing is recorded
        // here and the caller continues the title list on a direct part and
        // calls again (`crate::list` `go_direct`); without a direct part the
        // copies are made and the plane pass is left out (counted).
        let mut plane = true;
        if crate::computegate::watching()
            && read.twins.iter().any(|t| !t.0 && t.2.plane.is_some())
            && !list.takes(crate::computegate::Class::PlanePass)
        {
            if crate::computegate::ask_direct() {
                read.textures.clear();
                read.copies.clear();
                read.twins.clear();
                return false;
            }
            crate::computegate::not_continued();
            plane = false;
        }
        crate::poolheap::listed(list.id());
        read.widen();
        read.host_access();
        coalesce_globals(&mut read.kept);
        // A call of buffer barriers alone, on copies whose range is known, may be
        // held past compute dispatches that touch none of them
        // (`crate::barrierhold`); any other call that records something first
        // records what is held, so the order of barriers on a list is kept.
        let records = !(read.kept.is_empty() && read.buffers.is_empty() && read.textures.is_empty())
            || !read.twins.is_empty();
        let hold = lazy_on()
            && read.kept.is_empty()
            && read.textures.is_empty()
            && read.twins.is_empty()
            && !read.buffers.is_empty()
            && !list.compute_typed()
            && read.buffer_ranges.len() == read.buffers.len()
            && read.buffer_ranges.iter().all(Option::is_some);
        if records && !hold {
            list.flush_held(crate::barrierhold::Flush::Other);
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            let recorded = if read.kept.is_empty() && read.buffers.is_empty() && read.textures.is_empty() {
                "nothing recorded".to_owned()
            } else {
                format!(
                    "one Barrier call of {} global, {} buffer and {} texture barriers ({} twins given their depth textures, {} depth textures their twins)",
                    read.kept.len(),
                    read.buffers.len(),
                    read.textures.len(),
                    read.twins.iter().filter(|t| t.0).count(),
                    read.twins.iter().filter(|t| !t.0).count(),
                )
            };
            describe(count, groups, read, &recorded)
        });
        #[cfg(feature = "diagnostics")]
        stated(list, read);
        for (texture, &(at, says)) in read.textures.iter().zip(&read.says) {
            list.stated(&read.copies[at], texture.sub, texture.layout[1], says);
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| !t.0) {
            list.twin_out(&read.copies[*at], twin, *sub, plane);
        }
        for copy in &read.buffer_copies {
            list.keep(&copy.buffer);
        }
        if hold {
            list.noted_barrier();
            list.hold_buffers(&read.buffers, &read.buffer_ranges);
        } else if !(read.kept.is_empty() && read.buffers.is_empty() && read.textures.is_empty()) {
            if !read.kept.is_empty() || !read.buffers.is_empty() {
                list.noted_barrier();
            }
            #[cfg(feature = "diagnostics")]
            crate::passes::by(stats::SITE_TITLE);
            record_for_list(list, &mut read.kept, &mut read.buffers, &read.textures);
            #[cfg(feature = "diagnostics")]
            recorded(list, stats::SITE_TITLE);
        }
        for (_, at, twin, sub) in read.twins.iter().filter(|t| t.0) {
            list.twin_in(&read.copies[*at], twin, *sub);
        }
        // (The list holds the textures from here: `HostList::stated`.)
        read.textures.clear();
        read.copies.clear();
        read.buffers.clear();
        read.buffer_copies.clear();
        read.buffer_ranges.clear();
        read.twins.clear();
        read.orders_indirect
    })
}

/// A legacy transition of the title's (`ResourceBarrier`) of title texture
/// `resource` from state `before` to `after`, of one subresource or all
/// (`u32::MAX`): the texture barrier between the layouts the specification
/// gives the two states, with every access either holds, recorded as a
/// title entry is ([`title_groups`]). A title texture is driven by
/// enhanced barriers alone.
pub(crate) fn title_transition(list: &HostList, resource: usize, subresource: u32, before: u32, after: u32) {
    let record = TextureRecord {
        sync: [SYNC_ALL, SYNC_ALL],
        access: [ACCESS_COMMON, ACCESS_COMMON],
        layout: [state_layout(before), state_layout(after)],
        resource,
        sub: [subresource, 0, 0, 0, 0, 0],
        flags: 0,
        _pad: 0,
    };
    let group = Group { kind: GROUP_TEXTURE, count: 1, records: std::ptr::from_ref(&record).cast() };
    title_groups(list, 1, std::ptr::from_ref(&group).cast());
}

/// The title's wait for earlier work (pipeline sync 0x420) on `list`.
/// `LARP_SCOPED_SYNC` decides whether this is the old full drain or the
/// barrier its flags scope it to.
pub(crate) fn sync_wait(list: &HostList, flags: u32, control: u32) {
    #[cfg(feature = "diagnostics")]
    crate::passes::by(stats::SITE_SYNC);
    scopedsync::sync_wait(list, flags, control);
    #[cfg(feature = "diagnostics")]
    recorded(list, stats::SITE_SYNC);
}

/// The title's wait for earlier work as [`sync_wait`] records it, into
/// `list`, a list of ours; the error of its cast to
/// `ID3D12GraphicsCommandList7` if that fails (the host device's lists
/// have the interface, `crate::host` `enhanced_barriers`).
pub(crate) fn sync_on(list: &ID3D12GraphicsCommandList) -> windows::core::Result<()> {
    count_global(GC_TITLE_SYNC);
    record(&list.cast()?, &[FULL], &[]);
    Ok(())
}

/// What `crate::barriers` keeps of a host list's draws and barrier calls
/// (`crate::host::HostList::barrier_marks`), for the list numbered `id`
/// ([`HostList::id`]): taken anew when the number is not the list's now.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
pub(crate) struct Marks {
    id: u64,
    /// A key of the target set of the list's last draw, and the barrier
    /// calls recorded since ([`drawn`]).
    targets: u64,
    since_draw: u32,
    /// Barrier calls of any kind recorded into the list ([`recorded`],
    /// [`other_barrier`]).
    calls: u64,
    /// The title's barrier calls ordering execute-indirect after them, and
    /// its syncs 0x420 ([`title_ordered_indirect`]).
    ordering: u64,
    /// The layout the title's barriers in this list last stated of each
    /// texture they named ([`stated`]): of the whole texture, or none where
    /// its last entry named a range of subresources.
    stated: std::collections::HashMap<usize, Option<u32>>,
    /// The uses in this list of textures no barrier of the list had named,
    /// each its texture, the host state the use needs and the use's place
    /// in the code: counted when the list is submitted ([`submitted`]).
    pending: Vec<(usize, u32, (&'static str, u32))>,
}

#[cfg(feature = "diagnostics")]
fn marks(list: &HostList) -> std::sync::MutexGuard<'_, Marks> {
    let mut marks = list.barrier_marks();
    let id = list.id();
    if marks.id != id {
        *marks = Marks { id, ..Default::default() };
    }
    marks
}

/// Diagnostics: the layouts a title call states of its textures are kept
/// for the list ([`Marks::stated`]), for [`used`] and
/// [`submitted`]. (A texture a call names both whole and by a range counts
/// as named by the range: the call's order between the two is not kept.)
#[cfg(feature = "diagnostics")]
fn stated(list: &HostList, read: &Read) {
    if read.told.is_empty() && read.ranged_named.is_empty() {
        return;
    }
    let mut marks = marks(list);
    for &(resource, after) in &read.told {
        marks.stated.insert(resource, Some(after));
    }
    for &resource in &read.ranged_named {
        marks.stated.insert(resource, None);
    }
}

/// The host states a texture in layout `layout` (a `D3D12_BARRIER_LAYOUT`)
/// may be used in, by the enhanced barriers specification's table of the
/// accesses each layout is compatible with: shader reads 0x40 | 0x80, depth
/// read 0x20 and write 0x10, render target 0x4, unordered access 0x8, copy
/// destination 0x400 and source 0x800, resolve destination 0x1000 and
/// source 0x2000; as the host has the title's layout ([`side`]). A layout
/// not in the table holds none.
#[cfg(feature = "diagnostics")]
fn layout_holds(layout: u32) -> u32 {
    const SHADER: u32 = 0x40 | 0x80;
    match layout {
        // COMMON; GENERIC_READ.
        0 => SHADER | 0x400 | 0x800,
        1 => SHADER | 0x800,
        // RENDER_TARGET, UNORDERED_ACCESS, DEPTH_STENCIL_WRITE and _READ,
        // SHADER_RESOURCE, COPY_SOURCE, COPY_DEST, RESOLVE_SOURCE and _DEST.
        2 => 0x4,
        3 => 0x8,
        4 => 0x10 | 0x20,
        5 => 0x20,
        // (GENERIC_READ on the host, [`side`].)
        6 => SHADER | 0x800,
        7 => 0x800,
        8 => 0x400,
        9 => 0x2000,
        10 => 0x1000,
        // The back buffer handed to the display: the common layout on the
        // host ([`side`]).
        31 => SHADER | 0x400 | 0x800,
        // The direct queue's COMMON, GENERIC_READ, UNORDERED_ACCESS,
        // SHADER_RESOURCE, COPY_SOURCE, COPY_DEST.
        18 => SHADER | 0x400 | 0x800 | 0x8,
        19 => SHADER | 0x800 | 0x20 | 0x2000,
        20 => 0x8,
        21 => SHADER,
        22 => 0x800,
        23 => 0x400,
        _ => 0,
    }
}

/// Diagnostics: a command of the title's in `list` uses title texture
/// `resource` in a way that needs host state `wanted` (the legacy state of
/// the use: a target, a depth target read or written, a shader's read or
/// unordered access, a copy's or resolve's side), at `at` in the code.
/// Counted by what the title's own barriers said of the texture
/// ([`stats::Moved`]): the layer records no layout change for the use, so
/// the layout the title states must hold it. With a barrier of the texture
/// in the list already, by that; else when the list is submitted
/// ([`submitted`]), by the barriers of the lists submitted before it: the
/// title states a list's first use of a texture in a list of its own,
/// recorded when the lists are submitted and submitted ahead of them
/// (`gctx_barrier_record_transition`'s first uses).
#[cfg(feature = "diagnostics")]
pub(crate) fn used(list: &HostList, resource: usize, wanted: u32, at: &'static std::panic::Location<'static>) {
    use stats::Moved;
    let site = (at.file(), at.line());
    let said = {
        let mut marks = marks(list);
        let Some(&said) = marks.stated.get(&resource) else {
            marks.pending.push((resource, wanted, site));
            return;
        };
        said
    };
    count_move(said, wanted, site, [Moved::Stated, Moved::Other, Moved::Ranged]);
}

/// Diagnostics: `list` is submitted, in the title's order. Its uses of
/// textures no barrier of its own had named ([`used`]) are counted
/// by what the lists submitted before it said, and what its own barriers
/// say is kept for the lists after it ([`stats::NAMED`]).
#[cfg(feature = "diagnostics")]
pub(crate) fn submitted(list: &HostList) {
    use stats::Moved;
    let (pending, stated) = {
        let mut marks = marks(list);
        let stated: Vec<(usize, Option<u32>)> = marks.stated.iter().map(|(&r, &s)| (r, s)).collect();
        (std::mem::take(&mut marks.pending), stated)
    };
    if pending.is_empty() && stated.is_empty() {
        return;
    }
    let said: Vec<Option<Option<u32>>> = {
        let mut named = stats::NAMED.lock().unwrap_or_else(|e| e.into_inner());
        let named = named.get_or_insert_with(Default::default);
        let said = pending.iter().map(|p| named.get(&p.0).copied()).collect();
        named.extend(stated);
        said
    };
    for (&(_, wanted, site), said) in pending.iter().zip(said) {
        match said {
            Some(said) => count_move(said, wanted, site, [Moved::EarlierStated, Moved::EarlierOther, Moved::EarlierRanged]),
            None => count_move(None, wanted, site, [Moved::Never; 3]),
        }
    }
}

/// One use counted ([`stats::MOVED`]): `said`, the layout
/// the title's last barrier left the whole texture in (none: it named a
/// range), holds host state `wanted`, does not, or is none, as `classes`.
#[cfg(feature = "diagnostics")]
fn count_move(said: Option<u32>, wanted: u32, site: (&'static str, u32), classes: [stats::Moved; 3]) {
    // (The common state, no bit: held by the common layouts alone.)
    let holds = |layout: u32| {
        if wanted == 0 { matches!(layout, 0 | 18) } else { layout_holds(layout) & wanted == wanted }
    };
    let class = match said {
        Some(layout) if holds(layout) => classes[0],
        Some(layout) => {
            let mut other = stats::MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner());
            *other.get_or_insert_with(Default::default).entry((layout, wanted)).or_insert(0) += 1;
            classes[1]
        }
        None => classes[2],
    };
    let mut moved = stats::MOVED.lock().unwrap_or_else(|e| e.into_inner());
    moved.get_or_insert_with(Default::default).entry(site).or_insert([0; 7])[class as usize] += 1;
}

/// A host barrier call of site `site` was recorded into `list`.
#[cfg(feature = "diagnostics")]
pub(crate) fn recorded(list: &HostList, site: usize) {
    stats::add(site, 1);
    let mut marks = marks(list);
    marks.since_draw += 1;
    marks.calls += 1;
}

/// A barrier call of no site above was recorded into `list` (the title's
/// legacy barriers): for [`epochs`] only.
#[cfg(feature = "diagnostics")]
pub(crate) fn other_barrier(list: &HostList) {
    marks(list).calls += 1;
}

/// A title barrier call with an entry ordering execute-indirect after it,
/// or a sync 0x420, was recorded into `list`: for [`epochs`].
#[cfg(feature = "diagnostics")]
pub(crate) fn title_ordered_indirect(list: &HostList) {
    marks(list).ordering += 1;
}

/// The barrier calls of any kind recorded into `list` so far, and the
/// title's calls ordering execute-indirect ([`Marks`]): what
/// `crate::draw::State`'s count of unordered views compares.
#[cfg(feature = "diagnostics")]
pub(crate) fn epochs(list: &HostList) -> (u64, u64) {
    let marks = marks(list);
    (marks.calls, marks.ordering)
}

/// A draw into the target set `targets` (a key of its handles) is
/// recorded into `list`: the barrier calls recorded since the list's last
/// draw into the same set are counted (each may end a render pass that
/// the draws could have shared).
#[cfg(feature = "diagnostics")]
pub(crate) fn drawn(list: &HostList, targets: u64) {
    let mut marks = marks(list);
    if marks.targets == targets {
        stats::add(stats::BETWEEN_DRAWS, u64::from(marks.since_draw));
    }
    marks.targets = targets;
    marks.since_draw = 0;
}

/// What orders the record of an indirect execution of the title's own
/// record on the host (counted).
#[cfg(feature = "diagnostics")]
pub(crate) enum Execution {
    /// Unclamped, the record in an unordered access range bound earlier in
    /// its host list; whether a title barrier ordering execute-indirect
    /// stands after the last such bind.
    Bound(bool),
    /// Unclamped, the record bound as a UAV nowhere earlier in its host
    /// list (written in another list, or not by a shader).
    Elsewhere,
    /// Clamped (the clamp reads the record in a shader).
    Clamped,
}

/// An indirect execution of the title's record, `first` of its host list.
#[cfg(feature = "diagnostics")]
pub(crate) fn execution(e: Execution, first: bool) {
    stats::add(
        match e {
            Execution::Bound(true) => stats::INDIRECT_BOUND_ORDERED,
            Execution::Bound(false) => stats::INDIRECT_BOUND_OPEN,
            Execution::Elsewhere => stats::INDIRECT_ELSEWHERE,
            Execution::Clamped => stats::INDIRECT_CLAMPED,
        },
        1,
    );
    if first {
        stats::add(stats::INDIRECT_FIRST, 1);
    }
}

/// A command binding an unordered access view that a command which may
/// store bound earlier in its host list, with no barrier call between
/// (`indirect`: an indirect execution), counted.
#[cfg(feature = "diagnostics")]
pub(crate) fn unordered(indirect: bool) {
    stats::add(if indirect { stats::UNORDERED_INDIRECT } else { stats::UNORDERED_OTHER }, 1);
}

/// A pipeline sync of the title's: vt+0x418 (`cache`, a cache write-back
/// or invalidate) or vt+0x420 (a wait for earlier work), counted and noted.
#[cfg(feature = "diagnostics")]
pub(crate) fn sync_seen(list: &HostList, cache: bool, flags: u32, control: u32, recorded: &str) {
    stats::add(if cache { stats::SYNC_418 } else { stats::SYNC_420 }, 1);
    list.note_op(|| {
        format!(
            "pipeline sync {} flags {flags:#x} control {control:#x}: {recorded}",
            if cache { "0x418 (caches)" } else { "0x420 (wait for earlier work)" }
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    fn global(sync: [u32; 2], access: [u32; 2]) -> Global {
        Global { sync, access }
    }

    #[test]
    fn first_barrier_of_a_list_is_not_narrowed_and_one_after_compute_alone_is() {
        let all = global([SYNC_ALL_SHADING; 2], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
        let buf = Buffer::test(1, [SYNC_ALL_SHADING | SYNC_COPY, SYNC_COMPUTE_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
        let (mut g, mut b) = ([all], [buf]);
        assert_eq!(narrow_for_stages(STAGE_ALL, &mut g, &mut b), 0);
        assert_eq!((g[0], b[0]), (all, buf));
        assert_eq!(narrow_for_stages(0, &mut g, &mut b), 0);
        assert_eq!(narrow_for_stages(STAGE_COMPUTE, &mut g, &mut b), 2);
        assert_eq!(g[0].sync[0], SYNC_COMPUTE_SHADING | SYNC_RAYTRACING);
        assert_eq!(g[0].sync[1], SYNC_ALL_SHADING);
        assert_eq!(b[0].sync[0], SYNC_COMPUTE_SHADING | SYNC_RAYTRACING | SYNC_COPY);
        let (mut g, mut b) = ([all], [buf]);
        narrow_for_stages(STAGE_DRAW, &mut g, &mut b);
        assert_eq!(g[0].sync[0], SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING);
        let mut full = [global([SYNC_ALL; 2], [ACCESS_COMMON; 2])];
        assert_eq!(narrow_for_stages(STAGE_COMPUTE, &mut full, &mut []), 0);
        let mut rtas = [global([SYNC_ALL_SHADING; 2], [ACCESS_RTAS_WRITE, ACCESS_RTAS_READ])];
        assert_eq!(narrow_for_stages(STAGE_COMPUTE, &mut rtas, &mut []), 0);
        assert_eq!(narrow_before_sync(SYNC_ALL_SHADING, ACCESS_DEPTH_STENCIL_WRITE, STAGE_COMPUTE), SYNC_ALL_SHADING);
    }

    #[test]
    fn only_an_all_to_common_barrier_drains_stages() {
        let narrow_after = global([SYNC_COMPUTE_SHADING; 2], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
        assert_eq!(drained_stages(&[narrow_after]), 0);
        assert_eq!(drained_stages(&[global([SYNC_ALL; 2], [ACCESS_COMMON; 2])]), STAGE_ALL);
        let compute = global([SYNC_COMPUTE_SHADING, SYNC_ALL], [ACCESS_UNORDERED_ACCESS, ACCESS_COMMON]);
        assert_eq!(drained_stages(&[compute]), STAGE_COMPUTE);
        assert_eq!(drained_stages(&[global([SYNC_ALL; 2], [ACCESS_SHADER_RESOURCE, ACCESS_COMMON])]), 0);
    }

    #[test]
    fn compute_uav_before_narrows_only_while_no_graphics_pipeline_stores_to_buffers() {
        let uav = Buffer::test(1, [SYNC_ALL_SHADING; 2], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
        let mut b = [uav];
        assert_eq!(narrow_compute_uav(true, &mut b), 0);
        assert_eq!(b[0], uav);
        assert_eq!(narrow_compute_uav(false, &mut b), 1);
        assert_eq!(b[0].sync, [SYNC_COMPUTE_SHADING | SYNC_RAYTRACING, SYNC_ALL_SHADING]);
        let reads = Buffer::test(2, [SYNC_ALL_SHADING; 2], [ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS]);
        let all = Buffer::test(3, [SYNC_ALL; 2], [ACCESS_UNORDERED_ACCESS; 2]);
        let mut b = [reads, all];
        assert_eq!(narrow_compute_uav(false, &mut b), 0);
        assert_eq!(b, [reads, all]);
    }

    #[test]
    fn srv_copy_scope_is_kept_for_upscalers_alias_sources_and_when_narrowing_is_off() {
        // widen, narrow, always, alias_source
        assert!(!srv_copy_scope(false, true, true, true));
        assert!(srv_copy_scope(true, false, false, false), "LARP_BARRIERS_NARROW=0: as before");
        assert!(!srv_copy_scope(true, true, false, false));
        assert!(srv_copy_scope(true, true, false, true));
        assert!(srv_copy_scope(true, true, true, false));
    }

    #[test]
    fn depth_twin_globals_are_omitted_only_where_the_copy_is_emitted() {
        for narrow in [false, true] {
            assert!(twin_global_needed(narrow, false, false, true));
            assert!(!twin_global_needed(narrow, false, false, false));
            assert!(twin_global_needed(narrow, true, true, true));
        }
        assert!(twin_global_needed(false, true, false, true));
        assert!(!twin_global_needed(true, true, false, true));
    }

    #[test]
    fn alias_copy_global_is_legal_and_orders_everything_before_the_copy() {
        let g = Wait::AliasCopy.global();
        assert!(g.global_takes());
        assert_eq!(g.sync, [SYNC_ALL, SYNC_COPY]);
        assert_eq!(g.access, [ACCESS_COMMON, ACCESS_COMMON]);
    }

    #[test]
    fn depth_twin_discard_and_force() {
        assert!(copy_depth_twin(0, false));
        assert!(!copy_depth_twin(1, false));
        assert!(copy_depth_twin(1, true));
        assert!(copy_depth_twin(2, false));
        assert!(!copy_depth_twin(3, false));
    }

    #[test]
    fn buffer_barrier_layout_matches_d3d12() {
        assert_eq!(size_of::<Buffer>(), size_of::<D3D12_BUFFER_BARRIER>());
        assert_eq!(align_of::<Buffer>(), align_of::<D3D12_BUFFER_BARRIER>());
    }

    #[test]
    fn globals_deduplicate_merge_and_subsume() {
        let first = Global { sync: [SYNC_COPY, SYNC_COMPUTE_SHADING], access: [ACCESS_COPY_DEST, ACCESS_SHADER_RESOURCE] };
        let second = Global { access: [ACCESS_COPY_SOURCE, ACCESS_UNORDERED_ACCESS], ..first };
        let other = Global { sync: [SYNC_COPY, SYNC_COPY], access: [ACCESS_COPY_SOURCE, ACCESS_COPY_DEST] };
        let mut entries = vec![first, first, other, second];
        coalesce_globals(&mut entries);
        assert_eq!(entries, vec![
            Global { access: [ACCESS_COPY_DEST | ACCESS_COPY_SOURCE, ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS], ..first },
            other,
        ]);
        let common = Global { access: [ACCESS_COMMON; 2], ..first };
        let mut entries = vec![first, other, common];
        coalesce_globals(&mut entries);
        assert_eq!(entries, vec![common, other]);
        let mut entries = vec![first, FULL, other];
        coalesce_globals(&mut entries);
        assert_eq!(entries, vec![FULL]);
    }

    #[test]
    fn globals_do_not_merge_incompatible_accesses() {
        let depth = Global { sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING], access: [ACCESS_DEPTH_STENCIL_WRITE, 0x40] };
        let shader = Global { access: [ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE], ..depth };
        assert!(depth.global_takes());
        assert!(shader.global_takes());
        let mut entries = vec![depth, shader];
        coalesce_globals(&mut entries);
        assert_eq!(entries, vec![depth, shader]);
    }

    #[test]
    fn srv_widening_is_per_resource() {
        for layout in [LAYOUT_SHADER_RESOURCE, LAYOUT_GENERIC_READ, LAYOUT_DIRECT_GENERIC_READ] {
            assert_eq!(
                side(layout, ACCESS_SHADER_RESOURCE, SYNC_COMPUTE_SHADING, false, false, true),
                (layout, ACCESS_SHADER_RESOURCE, SYNC_COMPUTE_SHADING)
            );
            let expected_layout = if layout == LAYOUT_SHADER_RESOURCE { LAYOUT_GENERIC_READ } else { layout };
            assert_eq!(
                side(layout, ACCESS_SHADER_RESOURCE, SYNC_COMPUTE_SHADING, false, true, true),
                (expected_layout, ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE, SYNC_COMPUTE_SHADING | SYNC_COPY)
            );
            // Narrowed: the layout stays widened, the copy scope is left out.
            assert_eq!(
                side(layout, ACCESS_SHADER_RESOURCE, SYNC_COMPUTE_SHADING, false, true, false),
                (expected_layout, ACCESS_SHADER_RESOURCE, SYNC_COMPUTE_SHADING)
            );
            assert_eq!(made_in(layout, false, false), layout);
            assert_eq!(made_in(layout, false, true), expected_layout);
        }
    }

    #[test]
    fn copy_waits_are_compatible_on_direct_and_compute_lists() {
        for wait in [Wait::CopyBefore, Wait::CopyAfter] {
            let g = wait.global();
            assert!(g.global_takes(), "{g:?}");
            let compute = Global { sync: g.sync.map(compute_sync), access: g.access.map(compute_access) };
            assert!(compute.global_takes(), "{compute:?}");
            assert_eq!(compute.sync[0] & GRAPHICS_SYNC, 0);
            assert_eq!(compute.sync[1] & GRAPHICS_SYNC, 0);
            assert_eq!(compute.access[0] & GRAPHICS_ACCESS, 0);
            assert_eq!(compute.access[1] & GRAPHICS_ACCESS, 0);
        }
    }

    /// The stages a list notes and drains, as `HostList` does.
    fn after(dirty: u8, notes: &[u8]) -> u8 {
        notes.iter().fold(dirty, |d, n| d | n)
    }

    fn all_shading_buffer() -> Buffer {
        Buffer::test(1, [SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])
    }

    #[test]
    fn stage_notes_per_command_kind_decide_what_a_buffer_barrier_narrows_to() {
        // A drained list, then dispatches alone: compute.
        let mut b = [all_shading_buffer()];
        let dirty = after(0, &[bind_stage(true), bind_stage(true)]);
        assert_eq!(narrow_for_stages(dirty, &mut [], &mut b), 1);
        assert_eq!(b[0].sync[0], SYNC_COMPUTE_SHADING | SYNC_RAYTRACING);
        // Draws alone: the graphics stages.
        let mut b = [all_shading_buffer()];
        let dirty = after(0, &[bind_stage(false)]);
        assert_eq!(narrow_for_stages(dirty, &mut [], &mut b), 1);
        assert_eq!(b[0].sync[0], SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING);
        // A draw and a dispatch, or a pass of no known stage (a vendor pass, a build): nothing.
        for notes in [vec![bind_stage(true), bind_stage(false)], vec![bind_stage(true), STAGE_ALL]] {
            let mut b = [all_shading_buffer()];
            assert_eq!(narrow_for_stages(after(0, &notes), &mut [], &mut b), 0);
            assert_eq!(b[0].sync[0], SYNC_ALL_SHADING);
        }
        // A list that opens, resets, is reopened or is cut stands at ALL: its first barrier never narrows.
        let mut b = [all_shading_buffer()];
        assert_eq!(narrow_for_stages(STAGE_ALL, &mut [], &mut b), 0);
        // Only a barrier that drains a stage clears it; one that does not leaves it.
        let drain = global([SYNC_ALL_SHADING, SYNC_ALL], [ACCESS_UNORDERED_ACCESS, ACCESS_COMMON]);
        assert_eq!(drained_stages(&[drain]), STAGE_COMPUTE | STAGE_DRAW);
        let not = global([SYNC_ALL_SHADING, SYNC_ALL_SHADING], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE]);
        assert_eq!(drained_stages(&[not]), 0);
    }

    #[test]
    fn a_list_that_notes_every_stage_never_narrows_which_is_what_the_counters_show() {
        // Draws and dispatches interleaved with no draining barrier between: ALL, nothing narrows.
        let mut dirty = STAGE_ALL;
        for _ in 0..4 {
            dirty = after(dirty, &[bind_stage(true), bind_stage(false)]);
            let mut b = [all_shading_buffer()];
            assert_eq!(narrow_for_stages(dirty, &mut [], &mut b), 0);
        }
    }

    fn uav_buffer(id: usize, after_sync: u32, after_access: u32) -> Buffer {
        Buffer::test(id, [SYNC_ALL_SHADING, after_sync], [ACCESS_UNORDERED_ACCESS, after_access])
    }

    /// Records `b` into `scope` as the list would: narrowed by the scope, then noted as recorded.
    fn list_barrier(scope: &mut UavScope, b: Buffer) -> Buffer {
        let mut bufs = [b];
        narrow_uav_by_list(scope, &mut bufs);
        scope.recorded(bufs[0].resource(), bufs[0].sync, bufs[0].access);
        bufs[0]
    }

    const COMPUTE_SCOPE: u32 = SYNC_COMPUTE_SHADING | SYNC_RAYTRACING;

    #[test]
    fn uav_list_scope_compute_only_list_narrows_after_its_first_barrier() {
        let mut scope = UavScope::default();
        // The first barrier of the buffer stays as the title made it: earlier lists' writes are unknown.
        let first = list_barrier(&mut scope, uav_buffer(1, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE));
        assert_eq!(first.sync[0], SYNC_ALL_SHADING);
        assert_eq!(scope.decide(2, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::First));
        // Dispatches only since: the next barrier on it is compute.
        let second = list_barrier(&mut scope, uav_buffer(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE));
        assert_eq!(second.sync[0], COMPUTE_SCOPE);
        assert_eq!(second.sync[1], SYNC_COMPUTE_SHADING);
        // Another buffer's first barrier is full again.
        assert_eq!(list_barrier(&mut scope, uav_buffer(2, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE)).sync[0], SYNC_ALL_SHADING);
    }

    #[test]
    fn uav_list_scope_graphics_store_keeps_the_graphics_stages_until_the_buffer_is_ordered_again() {
        let mut scope = UavScope::default();
        list_barrier(&mut scope, uav_buffer(1, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE));
        scope.graphics_store();
        let b = list_barrier(&mut scope, uav_buffer(1, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE));
        assert_eq!(b.sync[0], SYNC_ALL_SHADING);
        assert_eq!(scope.decide(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Narrow);
        // The full barrier ordered the store's writes: the next one is compute.
        assert_eq!(list_barrier(&mut scope, uav_buffer(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE)).sync[0], COMPUTE_SCOPE);
        // A store after a barrier on another buffer leaves that one stale too.
        list_barrier(&mut scope, uav_buffer(2, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE));
        scope.graphics_store();
        assert_eq!(scope.decide(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::GraphicsStore));
        assert_eq!(scope.decide(2, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::GraphicsStore));
        // The graphics stages are in the barrier recorded for it.
        let g = list_barrier(&mut scope, uav_buffer(2, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE));
        assert!(g.sync[0] & SYNC_VERTEX_SHADING == 0 && g.sync[0] == SYNC_ALL_SHADING);
    }

    #[test]
    fn uav_list_scope_unknown_state_is_full() {
        let mut scope = UavScope::default();
        list_barrier(&mut scope, uav_buffer(1, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE));
        // Work of no known stage.
        scope.unknown_stage();
        assert_eq!(scope.decide(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::UnknownStage));
        // A reader the earlier barrier did not order the writes before.
        let mut scope = UavScope::default();
        list_barrier(&mut scope, uav_buffer(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE));
        assert_eq!(scope.decide(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Narrow);
        assert_eq!(scope.decide(1, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::AfterScope));
        assert_eq!(scope.decide(1, SYNC_COMPUTE_SHADING, ACCESS_UNORDERED_ACCESS), UavDecision::Full(Fallback::AfterScope));
        assert_eq!(scope.decide(1, SYNC_COPY, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::AfterScope));
        assert_eq!(scope.decide(1, SYNC_COMPUTE_SHADING | SYNC_SPLIT, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::AfterScope));
        // A barrier that does not name every shading stage before, or does not flush UAV writes, orders nothing.
        let mut scope = UavScope::default();
        scope.recorded(1, [SYNC_COMPUTE_SHADING, SYNC_ALL], [ACCESS_UNORDERED_ACCESS, ACCESS_COMMON]);
        scope.recorded(2, [SYNC_ALL, SYNC_ALL], [ACCESS_SHADER_RESOURCE, ACCESS_COMMON]);
        assert_eq!(scope.decide(1, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::First));
        assert_eq!(scope.decide(2, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::First));
        // Only compute-written, plain UAV barriers are touched: a mixed access stays.
        let mut mixed = [Buffer::test(3, [SYNC_ALL_SHADING; 2], [ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE])];
        assert_eq!(narrow_uav_by_list(&scope, &mut mixed), 0);
    }

    #[test]
    fn uav_list_scope_a_global_orders_every_buffer_and_a_reset_forgets_all() {
        let mut scope = UavScope::default();
        scope.recorded(0, [SYNC_ALL; 2], [ACCESS_COMMON; 2]);
        assert_eq!(scope.decide(7, SYNC_ALL, ACCESS_COMMON), UavDecision::Narrow);
        assert_eq!(scope.decide(7, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Narrow);
        scope.graphics_store();
        assert_eq!(scope.decide(7, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::GraphicsStore));
        scope.recorded(0, [SYNC_ALL; 2], [ACCESS_COMMON; 2]);
        assert_eq!(scope.decide(7, SYNC_ALL, ACCESS_COMMON), UavDecision::Narrow);
        scope.reset();
        assert_eq!(scope.decide(7, SYNC_COMPUTE_SHADING, ACCESS_SHADER_RESOURCE), UavDecision::Full(Fallback::First));
        // The table is bounded: a buffer past it is full.
        for id in 1..=MOST_ENTRIES + 1 {
            list_barrier(&mut scope, uav_buffer(id, SYNC_ALL_SHADING, ACCESS_SHADER_RESOURCE));
        }
        assert!(scope.full_for(MOST_ENTRIES + 1));
        assert!(!scope.full_for(1));
    }

    #[test]
    fn the_lazy_hold_is_off_unless_asked_for() {
        assert!(!lazy_setting(None));
        assert!(!lazy_setting(Some("0")));
        assert!(!lazy_setting(Some("")));
        assert!(lazy_setting(Some("1")));
        assert!(lazy_setting(Some(" on ")));
    }
}

#[cfg(feature = "diagnostics")]
pub(crate) mod stats {
    use std::collections::HashMap;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use super::Global;

    pub(crate) const CALLS: usize = 0;
    pub(crate) const BUFFER_ENTRIES: usize = 1;
    pub(crate) const TEXTURE_ENTRIES: usize = 2;
    pub(crate) const PASSED: usize = 3;
    pub(crate) const DROPPED_BEFORE: usize = 4;
    pub(crate) const DROPPED_AFTER: usize = 5;
    pub(crate) const EMPTY_CALLS: usize = 6;
    pub(crate) const UNKNOWN_GROUPS: usize = 7;
    pub(crate) const UNKNOWN_VALUES: usize = 8;
    pub(crate) const CALLS_ORDERING_INDIRECT: usize = 9;
    pub(crate) const INDIRECT_FIRST: usize = 10;
    pub(crate) const INDIRECT_BOUND_ORDERED: usize = 11;
    pub(crate) const INDIRECT_BOUND_OPEN: usize = 12;
    pub(crate) const INDIRECT_ELSEWHERE: usize = 13;
    pub(crate) const INDIRECT_CLAMPED: usize = 14;
    pub(crate) const SITE_TITLE: usize = 15;
    pub(crate) const SITE_COPY_BEFORE: usize = 16;
    pub(crate) const SITE_COPY_BETWEEN: usize = 17;
    pub(crate) const SITE_COPY_AFTER: usize = 18;
    pub(crate) const SITE_DUMP: usize = 19;
    pub(crate) const SITE_SYNC: usize = 20;
    pub(crate) const BETWEEN_DRAWS: usize = 21;
    pub(crate) const SYNC_418: usize = 22;
    pub(crate) const SYNC_420: usize = 23;
    pub(crate) const SITE_CLAMP_AFTER: usize = 24;
    pub(crate) const UNORDERED_INDIRECT: usize = 25;
    pub(crate) const UNORDERED_OTHER: usize = 26;
    pub(crate) const ANY_ACCESS: usize = 27;
    pub(crate) const TEXTURES_PASSED: usize = 28;
    pub(crate) const TEXTURES_REFUSED: usize = 29;
    pub(crate) const BRACKETS: usize = 30;
    pub(crate) const TWINS_IN: usize = 31;
    pub(crate) const TWINS_OUT: usize = 32;
    pub(crate) const TWINS_NOT: usize = 33;
    const COUNTERS: usize = 34;

    static COUNT: [AtomicU64; COUNTERS] = [const { AtomicU64::new(0) }; COUNTERS];
    /// Entries by their four values (all read, kept or not).
    pub(crate) static PAIRS: Mutex<Option<HashMap<Global, u64>>> = Mutex::new(None);
    /// Buffer entries by the object they name.
    pub(crate) static OBJECTS: Mutex<Option<HashMap<usize, u64>>> = Mutex::new(None);

    pub(crate) fn add(c: usize, n: u64) {
        COUNT[c].fetch_add(n, Relaxed);
    }

    /// What the title's barriers said of a texture a command of the
    /// title's uses (`super::used`). The last one in the same list: left the
    /// whole texture in a layout that holds the use; in one that does not;
    /// named a range of its subresources. With none in the list yet, the
    /// last one of the lists submitted before it (`super::submitted`), the
    /// same three. Or no barrier of the title's in a list submitted before
    /// named the texture.
    #[derive(Clone, Copy)]
    pub(crate) enum Moved {
        Stated = 0,
        Other = 1,
        Ranged = 2,
        EarlierStated = 3,
        EarlierOther = 4,
        EarlierRanged = 5,
        Never = 6,
    }
    /// The uses by their place in the code and [`Moved`].
    pub(crate) static MOVED: Mutex<Option<HashMap<(&'static str, u32), [u64; 7]>>> = Mutex::new(None);
    /// Those of [`Moved::Other`] and [`Moved::EarlierOther`] by the
    /// title's layout and the host state the use needs.
    pub(crate) static MOVED_OTHER: Mutex<Option<HashMap<(u32, u32), u64>>> = Mutex::new(None);
    /// The textures a title barrier named in a list submitted so far, each
    /// with the layout the last one left the whole of it in (none: it named
    /// a range), in the order of submission. By the resource object's
    /// address: one made again at an address has what was said of the one
    /// before.
    pub(crate) static NAMED: Mutex<Option<HashMap<usize, Option<u32>>>> = Mutex::new(None);

    /// The barrier lines of the diagnostics report, per frame.
    pub(crate) fn report(frames: f64) {
        let c: Vec<f64> = COUNT.iter().map(|a| a.swap(0, Relaxed) as f64 / frames).collect();
        let pairs = PAIRS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let objects = OBJECTS.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        let mut objects: Vec<(usize, u64)> = objects.into_iter().collect();
        objects.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let most = objects.first().map_or_else(
            || "none".to_owned(),
            |&(object, n)| {
                let size = crate::resource::buffer_bytes(object as crate::object::This)
                    .map_or_else(|| "not a title buffer now".to_owned(), |(_, size)| format!("{size:#x} bytes"));
                format!("{:.1} name the most-named object {object:#x} ({size})", n as f64 / frames)
            },
        );
        let others: u64 = objects.iter().skip(1).map(|&(_, n)| n).sum();
        tracing::debug!(
            "  title barriers per frame: {:.1} calls ({:.1} with nothing passed to the host, {:.1} with an entry \
             ordering execute-indirect after it); entries {:.1} buffer, {:.1} texture; of the buffer entries {:.1} \
             kept as global barriers ({:.1} of them given any access, their pair being none a global barrier takes), \
             dropped {:.1} with SyncBefore NONE and {:.1} with SyncAfter NONE; of the texture entries {:.1} passed as \
             texture barriers on their host textures and {:.1} not (the host refused the texture; must be 0); {:.1} \
             groups of an unknown type or count and {:.1} entries with a value outside the title's mappings, each \
             made a full barrier; of the buffer entries {most}, {:.1} name {} other objects",
            c[CALLS],
            c[EMPTY_CALLS],
            c[CALLS_ORDERING_INDIRECT],
            c[BUFFER_ENTRIES],
            c[TEXTURE_ENTRIES],
            c[PASSED],
            c[ANY_ACCESS],
            c[DROPPED_BEFORE],
            c[DROPPED_AFTER],
            c[TEXTURES_PASSED],
            c[TEXTURES_REFUSED],
            c[UNKNOWN_GROUPS],
            c[UNKNOWN_VALUES],
            others as f64 / frames,
            objects.len().saturating_sub(1),
        );
        tracing::debug!(
            "  the layer's own on title textures per frame: {:.1} subresource ranges taken to a copy layout and back at \
             a submission (uploads, the copy back, the capture, the present); at the title's barriers of depth \
             textures with a colour twin, {:.1} twins given what the depth texture holds (entering UNORDERED_ACCESS) \
             and {:.1} depth textures what the twin holds (leaving it), {:.1} not given (a range of a depth texture \
             with a stencil plane; must be 0)",
            c[BRACKETS],
            c[TWINS_IN],
            c[TWINS_OUT],
            c[TWINS_NOT],
        );
        {
            let moved = MOVED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let other = MOVED_OTHER.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
            let mut sites: Vec<((&'static str, u32), [u64; 7])> = moved.into_iter().collect();
            sites.sort_by_key(|(_, n)| std::cmp::Reverse(n.iter().sum::<u64>()));
            let mut all = [0u64; 7];
            for (_, n) in &sites {
                for (a, n) in all.iter_mut().zip(n) {
                    *a += n;
                }
            }
            let per = |n: u64| n as f64 / frames;
            let row = |n: &[u64; 7]| {
                let n: Vec<String> = n.iter().map(|&n| format!("{:.1}", per(n))).collect();
                n.join(" / ")
            };
            let by_site: Vec<String> = sites
                .iter()
                .take(16)
                .map(|((file, line), n)| format!("{}:{line} {}", file.rsplit(['/', '\\']).next().unwrap_or(file), row(n)))
                .collect();
            let mut other: Vec<((u32, u32), u64)> = other.into_iter().collect();
            other.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
            let other: Vec<String> = other
                .iter()
                .take(8)
                .map(|((layout, wanted), n)| {
                    format!("layout {} for state {wanted:#x} {:.1}", super::layout_name(*layout), per(*n))
                })
                .collect();
            tracing::debug!(
                "  uses of title textures by the title's commands per frame (once a list and texture and kind of use), by \
                 what the title's barriers said of the texture (its last one in the same list left the whole texture \
                 in a layout that holds the use / in one that does not / named a range of it / none in the list yet, \
                 and the last one of the lists submitted before it left it in a layout that holds the use / in one \
                 that does not / named a range of it / no title barrier submitted before named it: a texture the \
                 title does not track, in the common layout): {} in all; by the use's place in the code: {}; those \
                 in a layout that does not hold the use (must be none): {}",
                row(&all),
                by_site.join("; "),
                if other.is_empty() { "none".to_owned() } else { other.join(", ") },
            );
        }
        let mut pairs: Vec<(Global, u64)> = pairs.into_iter().collect();
        pairs.sort_by_key(|&(_, n)| std::cmp::Reverse(n));
        let all = pairs.len();
        let top: Vec<String> =
            pairs.iter().take(10).map(|(g, n)| format!("{} {:.1}", g.text(), *n as f64 / frames)).collect();
        tracing::debug!(
            "  title barrier entries per frame by their values, the ten most frequent of {all}: {}",
            top.join(", ")
        );
        tracing::debug!(
            "  indirect executions of the title's own record per frame, by what orders the record: {:.1} unclamped \
             with the record in a UAV range bound earlier in its host list, {:.1} of them with a title barrier \
             ordering execute-indirect after the last such bind and {:.1} with none; {:.1} unclamped with the record \
             bound as a UAV nowhere earlier in its host list (written in another list or not by a shader: the dump's \
             scan places them); {:.1} clamped; {:.1} the first of their host list",
            c[INDIRECT_BOUND_ORDERED] + c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_BOUND_ORDERED],
            c[INDIRECT_BOUND_OPEN],
            c[INDIRECT_ELSEWHERE],
            c[INDIRECT_CLAMPED],
            c[INDIRECT_FIRST],
        );
        tracing::debug!(
            "  commands per frame binding an unordered access view that a command which may store bound earlier in \
             the same host list, with no barrier call between: {:.1} indirect executions, {:.1} draws and dispatches \
             (views: textures by resource, buffers by title range, root views by address and set size, a table \
             entry's first view; views a program picks from the heap by index are not seen)",
            c[UNORDERED_INDIRECT],
            c[UNORDERED_OTHER],
        );
        tracing::debug!(
            "  host barrier calls per frame by site: {:.1} for the title's groups, {:.1} before, {:.1} between and \
             {:.1} after copies on the card, {:.1} before the dump's copies, {:.1} for pipeline syncs, {:.1} after a \
             clamp; {:.1} of these between \
             two draws of one target set in a host list (an upper bound on the render passes they end); pipeline \
             syncs seen: {:.1} 0x420, {:.1} 0x418",
            c[SITE_TITLE],
            c[SITE_COPY_BEFORE],
            c[SITE_COPY_BETWEEN],
            c[SITE_COPY_AFTER],
            c[SITE_DUMP],
            c[SITE_SYNC],
            c[SITE_CLAMP_AFTER],
            c[BETWEEN_DRAWS],
            c[SYNC_420],
            c[SYNC_418],
        );
    }

}

#[cfg(test)]
mod coalesce_tests {
    use super::*;

    #[test]
    fn subsumes_wider_sync_and_common_access() {
        let wide = Global {
            sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE | ACCESS_UNORDERED_ACCESS],
        };
        let narrow = Global {
            sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
            access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE],
        };
        let mut kept = vec![narrow, wide];
        coalesce_globals(&mut kept);
        assert_eq!(kept, vec![wide]);

        let common = Global {
            sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING],
            access: [ACCESS_COMMON, ACCESS_COMMON],
        };
        let mut kept = vec![narrow, common];
        coalesce_globals(&mut kept);
        assert_eq!(kept, vec![common]);

        // Disjoint syncs stay separate.
        let copy = Global {
            sync: [SYNC_COPY, SYNC_COPY],
            access: [ACCESS_COPY_DEST, ACCESS_COPY_SOURCE],
        };
        let mut kept = vec![narrow, copy];
        coalesce_globals(&mut kept);
        assert_eq!(kept, vec![narrow, copy]);
    }

    #[test]
    fn barrier_merge_switch_values() {
        assert_eq!(merge_setting(None), Merge::Off);
        assert_eq!(merge_setting(Some("")), Merge::Off);
        assert_eq!(merge_setting(Some("0")), Merge::Off);
        assert_eq!(merge_setting(Some("off")), Merge::Off);
        assert_eq!(merge_setting(Some(" 0 ")), Merge::Off);
        assert_eq!(merge_setting(Some("1")), Merge::On);
        assert_eq!(merge_setting(Some("on")), Merge::On);
        assert_eq!(merge_setting(Some("verify")), Merge::Verify);
    }

    #[test]
    fn merge_access_never_unions_no_access() {
        assert_eq!(merge_access(ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE), None);
        assert_eq!(merge_access(ACCESS_SHADER_RESOURCE, ACCESS_NO_ACCESS), None);
        assert_eq!(merge_access(ACCESS_COMMON, ACCESS_SHADER_RESOURCE), Some(ACCESS_COMMON));
        assert_eq!(
            merge_access(ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE),
            Some(ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE)
        );
    }

    #[test]
    fn merge_globals_merges_same_sync_and_prunes_subsumed() {
        // Ported from vodka 505b2e62.
        let g1 = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let g2 = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_SHADER_RESOURCE, ACCESS_COPY_SOURCE] };
        let g3 = Global { sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let no_acc = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE] };
        let incompatible = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_DEPTH_STENCIL_WRITE, ACCESS_DEPTH_STENCIL_WRITE] };

        // Same-sync compatible accesses merge into one barrier.
        let mut mergeable = vec![g1, g2];
        merge_globals(&mut mergeable);
        assert_eq!(
            mergeable,
            vec![Global {
                sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING],
                access: [ACCESS_UNORDERED_ACCESS | ACCESS_SHADER_RESOURCE, ACCESS_SHADER_RESOURCE | ACCESS_COPY_SOURCE],
            }]
        );

        // `ACCESS_NO_ACCESS` and layout-incompatible pairs are preserved separately:
        // nothing merges into them and nothing covers them.
        let mut preserve = vec![g1, no_acc, incompatible];
        merge_globals(&mut preserve);
        assert_eq!(preserve, vec![g1, no_acc, incompatible]);

        // Broader aggregate sync + same access subsumes the narrower entry.
        let mut subsumed = vec![g1, g3];
        merge_globals(&mut subsumed);
        assert_eq!(subsumed, vec![g3]);
    }

    #[test]
    fn merge_globals_preserves_no_access_and_split_entries() {
        // Ported from vodka 505b2e62.
        let no_acc = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_NO_ACCESS, ACCESS_SHADER_RESOURCE] };
        let common = Global { sync: [SYNC_ALL, SYNC_ALL], access: [ACCESS_COMMON, ACCESS_SHADER_RESOURCE] };
        let mut keep_no_access = vec![no_acc, common];
        merge_globals(&mut keep_no_access);
        assert_eq!(keep_no_access, vec![no_acc, common]);

        // Split halves are never merged (identical sync, unionable accesses)
        // and never dropped, even beside a broader non-split entry; a split
        // entry is also never a coverer for a narrower non-split entry.
        let split_a = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_SPLIT], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let split_b = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_SPLIT], access: [ACCESS_SHADER_RESOURCE, ACCESS_COPY_SOURCE] };
        let broad = Global { sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let narrow = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let mut splits = vec![split_a, split_b];
        merge_globals(&mut splits);
        assert_eq!(splits, vec![split_a, split_b]);
        let mut split_beside_broad = vec![split_a, broad];
        merge_globals(&mut split_beside_broad);
        assert_eq!(split_beside_broad, vec![split_a, broad]);
        let mut split_not_coverer = vec![narrow, split_a];
        merge_globals(&mut split_not_coverer);
        assert_eq!(split_not_coverer, vec![narrow, split_a]);
        // FULL collapses non-split entries but keeps split halves.
        let mut full_with_split = vec![narrow, FULL, split_a];
        merge_globals(&mut full_with_split);
        assert_eq!(full_with_split, vec![FULL, split_a]);
    }

    #[test]
    fn merge_globals_common_absorbs_and_half_coverage_keeps() {
        // ACCESS_COMMON on the covering entry subsumes a specific access.
        let specific = Global { sync: [SYNC_COMPUTE_SHADING, SYNC_COMPUTE_SHADING], access: [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE] };
        let common = Global { sync: [SYNC_ALL_SHADING, SYNC_ALL_SHADING], access: [ACCESS_COMMON, ACCESS_COMMON] };
        let mut via_common = vec![specific, common];
        merge_globals(&mut via_common);
        assert_eq!(via_common, vec![common]);

        // Coverage must hold on BOTH sync and BOTH access slots: a broader
        // SyncBefore alone does not drop the narrower entry.
        let half = Global { sync: [SYNC_ALL_SHADING, SYNC_COPY], access: [ACCESS_COMMON, ACCESS_COMMON] };
        let mut not_covered = vec![specific, half];
        merge_globals(&mut not_covered);
        assert_eq!(not_covered, vec![specific, half]);
    }
}
