//! Draws on the host GPU (decision 0007, step 3). A list keeps the state
//! the title sets for its draws (pipeline, descriptor heaps, root
//! arguments, vertex and index buffers, targets); each draw then brings the
//! host list up to date: the host pipeline and our root signature, the
//! user data the translated shaders read, the host copies of the buffers
//! and descriptors they read, and the states of the textures involved.
//! State the host keeps across draws (viewports, scissors, blend factor,
//! stencil reference, topology, targets) is set on the host list as the
//! title sets it.

use std::sync::atomic::{AtomicU64, Ordering};

use larp_shader::{ResourceType, RootType, UsedResource};

use crate::askwhy::{Ask, Who};
use crate::descriptor::View;
use windows::Win32::Foundation::RECT;
use windows::Win32::Graphics::Direct3D::D3D_PRIMITIVE_TOPOLOGY;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
use windows::core::Interface;

use crate::host::HostList;
use crate::object::This;
use crate::pipeline::host::HostPipeline;
use crate::tablefill::Described;

/// A root argument as the title set it.
#[derive(Debug, Clone, Default)]
enum Root {
    #[default]
    None,
    /// A descriptor table's first descriptor (an address in a heap).
    Table(u64),
    Constants(Vec<u32>),
    /// A root view's GPU address, and the size the engine's setter stored
    /// for it right before the bind (`crate::rootsize`; 0: none).
    View(u64, u64),
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct VertexView {
    address: u64,
    size: u32,
    stride: u32,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct IndexView {
    address: u64,
    size: u32,
    format: u32,
}

/// Mode for `LARP_FAST_STAGE`: zero-copy standing-table fast path,
/// per-list `byte_views` and `own_table_cache`, VB/IB dedup, and cached
/// `ID3D12GraphicsCommandList7` dispatch/resolve calls.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FastStageMode {
    Off,
    On,
    Verify,
}

fn parse_fast_stage_mode(raw: Option<&str>) -> FastStageMode {
    match raw.map(str::trim).unwrap_or("") {
        "1" | "on" | "ON" | "true" | "TRUE" => FastStageMode::On,
        "verify" | "VERIFY" | "report" | "REPORT" => FastStageMode::Verify,
        _ => FastStageMode::Off,
    }
}

fn fast_stage_mode() -> FastStageMode {
    static MODE: std::sync::OnceLock<FastStageMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| parse_fast_stage_mode(std::env::var("LARP_FAST_STAGE").ok().as_deref()))
}

#[inline]
pub(crate) fn fast_stage_on() -> bool {
    fast_stage_mode() != FastStageMode::Off
}

static FAST_STAGE_STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static FAST_STAGE_VERIFY_CHECKS: AtomicU64 = AtomicU64::new(0);
static FAST_STAGE_VERIFY_MISMATCHES: AtomicU64 = AtomicU64::new(0);

const FS_HITS: usize = 0;
const FS_OWN_HITS: usize = 1;
const FS_SLOW: usize = 2;
const FS_BYTE_HITS: usize = 3;
const FS_BYTE_MISSES: usize = 4;
const FS_VB_SKIPS: usize = 5;
const FS_IB_SKIPS: usize = 6;

/// Batched TLS counter for `LARP_FAST_STAGE` hot paths (flushes every 256
/// calls per thread to avoid cross-core atomic cache-line bouncing).
#[inline]
fn note_fast_stage_stat(idx: usize) -> u32 {
    thread_local! {
        static LOCAL: std::cell::Cell<[u32; 7]> = const { std::cell::Cell::new([0; 7]) };
    }
    LOCAL.with(|c| {
        let mut counts = c.get();
        let next = counts[idx] + 1;
        if next >= 256 {
            counts[idx] = 0;
            c.set(counts);
            FAST_STAGE_STATS[idx].fetch_add(u64::from(next), Ordering::Relaxed);
        } else {
            counts[idx] = next;
            c.set(counts);
        }
        next
    })
}

/// Logs the 5-second `LARP_FAST_STAGE` summary when enabled.
pub(crate) fn fast_stage_report(frames: f64) {
    let mode = fast_stage_mode();
    if mode == FastStageMode::Off || frames <= 0.0 {
        return;
    }
    let hits = FAST_STAGE_STATS[FS_HITS].swap(0, Ordering::Relaxed);
    let own_hits = FAST_STAGE_STATS[FS_OWN_HITS].swap(0, Ordering::Relaxed);
    let slow = FAST_STAGE_STATS[FS_SLOW].swap(0, Ordering::Relaxed);
    let bv_hits = FAST_STAGE_STATS[FS_BYTE_HITS].swap(0, Ordering::Relaxed);
    let bv_misses = FAST_STAGE_STATS[FS_BYTE_MISSES].swap(0, Ordering::Relaxed);
    let vb_skips = FAST_STAGE_STATS[FS_VB_SKIPS].swap(0, Ordering::Relaxed);
    let ib_skips = FAST_STAGE_STATS[FS_IB_SKIPS].swap(0, Ordering::Relaxed);
    let checks = FAST_STAGE_VERIFY_CHECKS.swap(0, Ordering::Relaxed);
    let mismatches = FAST_STAGE_VERIFY_MISMATCHES.swap(0, Ordering::Relaxed);
    let f = frames;
    let total = hits + slow;
    let pct = if total > 0 { 100.0 * hits as f64 / total as f64 } else { 0.0 };
    if mode == FastStageMode::Verify {
        tracing::info!(
            "fast_stage (verify): hits={:.1}/f ({:.1}%, own_cache={:.1}/f) slow={:.1}/f byte_views={:.1}/{:.1}/f vb_skip={:.1}/f ib_skip={:.1}/f verify={checks} mismatches={mismatches}",
            hits as f64 / f,
            pct,
            own_hits as f64 / f,
            slow as f64 / f,
            bv_hits as f64 / f,
            (bv_hits + bv_misses) as f64 / f,
            vb_skips as f64 / f,
            ib_skips as f64 / f,
        );
    } else {
        tracing::info!(
            "fast_stage: hits={:.1}/f ({:.1}%, own_cache={:.1}/f) slow={:.1}/f byte_views={:.1}/{:.1}/f vb_skip={:.1}/f ib_skip={:.1}/f",
            hits as f64 / f,
            pct,
            own_hits as f64 / f,
            slow as f64 / f,
            bv_hits as f64 / f,
            (bv_hits + bv_misses) as f64 / f,
            vb_skips as f64 / f,
            ib_skips as f64 / f,
        );
    }
}

/// Mode for `LARP_SPAN_MEMO`: SoA 16-entry span cache in `draw::Memo`
/// backed by `shadow::find_with_span`, plus TLS `FastSet` reuse in `host.rs`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SpanMemoMode {
    Off,
    On,
    Verify,
}

fn parse_span_memo_mode(raw: Option<&str>) -> SpanMemoMode {
    match raw.map(str::trim).unwrap_or("") {
        "1" | "on" | "ON" | "true" | "TRUE" => SpanMemoMode::On,
        "verify" | "VERIFY" | "report" | "REPORT" => SpanMemoMode::Verify,
        _ => SpanMemoMode::Off,
    }
}

fn span_memo_mode() -> SpanMemoMode {
    static MODE: std::sync::OnceLock<SpanMemoMode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| parse_span_memo_mode(std::env::var("LARP_SPAN_MEMO").ok().as_deref()))
}

#[inline]
pub(crate) fn span_memo_on() -> bool {
    span_memo_mode() != SpanMemoMode::Off
}

static SPAN_MEMO_STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static SPAN_MEMO_VERIFY_CHECKS: AtomicU64 = AtomicU64::new(0);
static SPAN_MEMO_VERIFY_MISMATCHES: AtomicU64 = AtomicU64::new(0);

const SM_RANGE_HITS: usize = 0;
const SM_SLOT_HITS: usize = 1;
const SM_MISSES: usize = 2;

/// Batched TLS counter for `LARP_SPAN_MEMO` hot paths.
#[inline]
fn note_span_memo_stat(idx: usize) -> u32 {
    thread_local! {
        static LOCAL: std::cell::Cell<[u32; 3]> = const { std::cell::Cell::new([0; 3]) };
    }
    LOCAL.with(|c| {
        let mut counts = c.get();
        let next = counts[idx] + 1;
        if next >= 256 {
            counts[idx] = 0;
            c.set(counts);
            SPAN_MEMO_STATS[idx].fetch_add(u64::from(next), Ordering::Relaxed);
        } else {
            counts[idx] = next;
            c.set(counts);
        }
        next
    })
}

/// Logs the 5-second `LARP_SPAN_MEMO` summary when enabled.
pub(crate) fn span_memo_report(frames: f64) {
    let mode = span_memo_mode();
    if mode == SpanMemoMode::Off || frames <= 0.0 {
        return;
    }
    let rhits = SPAN_MEMO_STATS[SM_RANGE_HITS].swap(0, Ordering::Relaxed);
    let shits = SPAN_MEMO_STATS[SM_SLOT_HITS].swap(0, Ordering::Relaxed);
    let misses = SPAN_MEMO_STATS[SM_MISSES].swap(0, Ordering::Relaxed);
    let checks = SPAN_MEMO_VERIFY_CHECKS.swap(0, Ordering::Relaxed);
    let mismatches = SPAN_MEMO_VERIFY_MISMATCHES.swap(0, Ordering::Relaxed);
    let f = frames;
    let total = rhits + shits + misses;
    let pct = if total > 0 { 100.0 * (rhits + shits) as f64 / total as f64 } else { 0.0 };
    if mode == SpanMemoMode::Verify {
        tracing::info!(
            "span_memo (verify): range_hits={:.1}/f slot_hits={:.1}/f misses={:.1}/f ({:.1}% hit) verify={checks} mismatches={mismatches}",
            rhits as f64 / f,
            shits as f64 / f,
            misses as f64 / f,
            pct,
        );
    } else {
        tracing::info!(
            "span_memo: range_hits={:.1}/f slot_hits={:.1}/f misses={:.1}/f ({:.1}% hit)",
            rhits as f64 / f,
            shits as f64 / f,
            misses as f64 / f,
            pct,
        );
    }
}

/// What a depth view does with its texture ([`depth_state`]): writes it
/// or only tests it, as the legacy state of each
/// (`crate::host::HostList::uses`).
const DEPTH_WRITE: u32 = 0x10;
const DEPTH_READ: u32 = 0x20;

thread_local! {
    /// While a stage's tables are walked (`State::bind`): whether that
    /// stage's shader can store to buffers (`Translated::stores`).
    static STORES: std::cell::Cell<bool> = const { std::cell::Cell::new(true) };
    /// The grid of pixels last read after a draw on this thread
    /// (`State::cells_after`): the host list, the target and the grid's
    /// first slot. The next draw there takes it as its "before".
    #[cfg(feature = "diagnostics")]
    static CELLS_READ: std::cell::Cell<(usize, usize, u64)> = const { std::cell::Cell::new((0, 0, 0)) };
    /// While a draw or dispatch is prepared (`State::bind`): the title
    /// textures its views move to unordered access, and those it reads
    /// through a view in another format that is a view of the texture
    /// itself (`crate::formatviews`).
    static CAST_USE: std::cell::RefCell<CastUse> = const {
        std::cell::RefCell::new(CastUse {
            written: Vec::new(),
            #[cfg(feature = "diagnostics")]
            read: Vec::new(),
            #[cfg(feature = "diagnostics")]
            both: false,
        })
    };
}

/// The pixel shaders of the title's decoration bake (the title:
/// `PS_BakeDecorations_*`), by the first 16 hex digits of their hash as the
/// frame listings print it. They draw into a 256x256 corner of 2048x2048
/// targets and name no texture in a table.
pub(crate) const BAKE_PIXEL_SHADERS: [&str; 4] =
    ["c0a7fe77b1862e10", "0d1575a396dfe513", "b7cfd8dda91ebb6b", "280967ad158cee0b"];

// A buffer range a shader names through an unordered access view is given
// to shaders as written (snapshot before the submission, compare and write
// back after) only if that shader's code can store to buffers. The title
// binds buffers its shaders only read through such views, and every range
// declared costs a snapshot and a compare of its bytes: 3.97 GB a frame in
// 31 submissions, 0.49 s of snapshots and 0.28 s of comparing.

/// What the quad sample mask does to a draw ([`State::quad_class`]).
#[derive(Clone, Copy)]
enum Quad {
    /// Every pixel of the quad as the pipeline's own sample mask has it: drawn
    /// with the pipeline.
    Whole,
    /// Bit `(x & 1) | (y & 1) << 1` set: the pixel at window position (x, y)
    /// has a sample enabled; and whether a pixel has some of its samples but
    /// not all (drawn as if all were: the variant kills whole pixels).
    Pixels(u32, bool),
}

/// Diagnostics: the quad sample mask's counts ([`quad_report`]).
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy)]
enum QuadN {
    /// Per frame: masks set, of them not all enabled, of those put back by a
    /// pipeline set before a draw used them, and of those a draw used (of
    /// several set before one draw, the last).
    Set,
    SetOther,
    ResetUnused,
    UsedSets,
    /// Per frame: draws with a mask other than their pipeline's, by the
    /// pixels of the quad it enables (none: drawn for what their first stage
    /// stores), then 1 to 4.
    Pixels0,
    Pixels1,
    Pixels2,
    Pixels3,
    Pixels4,
    /// Per frame: of those, drawn with the variant, drawn whole, and with a
    /// pixel of only some of its samples; draws not recorded (no pixel).
    Variant,
    Whole,
    Partial,
    Skipped,
    /// Since the start: pixel programs' variants translated, of programs the
    /// console depth-tests before they run, of those storing through views;
    /// variant pipelines made, of them given a pixel stage.
    Translated,
    TranslatedFirst,
    TranslatedFirstStores,
    Made,
    MadeStage,
}

#[cfg(feature = "diagnostics")]
static QUAD: [AtomicU64; 18] = [const { AtomicU64::new(0) }; 18];

#[cfg(feature = "diagnostics")]
fn quad_count(n: impl Into<usize>, by: u64) {
    QUAD[n.into()].fetch_add(by, Ordering::Relaxed);
}

#[cfg(feature = "diagnostics")]
impl From<QuadN> for usize {
    fn from(n: QuadN) -> usize {
        n as usize
    }
}

/// Diagnostics: a pixel program's quad mask variant was translated; whether the
/// console depth-tests the program before it runs, and whether it stores.
#[cfg(feature = "diagnostics")]
pub(crate) fn quad_variant_translated(first: bool, stores: bool) {
    quad_count(QuadN::Translated, 1);
    if first {
        quad_count(QuadN::TranslatedFirst, 1);
        if stores {
            quad_count(QuadN::TranslatedFirstStores, 1);
        }
    }
}

/// Diagnostics: a quad mask variant pipeline was made; whether it was given a
/// pixel stage.
#[cfg(feature = "diagnostics")]
pub(crate) fn quad_variant_made(stage: bool) {
    quad_count(QuadN::Made, 1);
    if stage {
        quad_count(QuadN::MadeStage, 1);
    }
}

/// Diagnostics: each distinct quad sample mask value, the first time it is set
/// (at most 1,024 of them).
#[cfg(feature = "diagnostics")]
fn quad_value_seen(mask: u64) {
    static SEEN: std::sync::Mutex<Option<crate::host::FastSet<u64>>> = std::sync::Mutex::new(None);
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let seen = seen.get_or_insert_with(Default::default);
    if seen.len() < 1024 && seen.insert(mask) {
        let fields = [0, 1, 2, 3].map(|i| format!("{:#06x}", (mask >> (16 * i)) & 0xffff));
        tracing::debug!(
            frame = crate::frame::current(),
            "quad sample mask: first set: {mask:#018x} (by pixel of the quad, x even y even, x odd y even, x even y \
             odd, x odd y odd: {})",
            fields.join(" ")
        );
    }
}

/// The quad sample mask lines (diagnostics), per frame and since the start.
#[cfg(feature = "diagnostics")]
fn quad_report(frames: f64) {
    use QuadN::*;
    let take = |n: QuadN| QUAD[n as usize].swap(0, Ordering::Relaxed) as f64 / frames;
    let [set, other, reset, used] = [Set, SetOther, ResetUnused, UsedSets].map(take);
    let [p0, p1, p2, p3, p4] = [Pixels0, Pixels1, Pixels2, Pixels3, Pixels4].map(take);
    let [variant, whole, partial, skipped] = [Variant, Whole, Partial, Skipped].map(take);
    let total = |n: QuadN| QUAD[n as usize].load(Ordering::Relaxed);
    tracing::debug!(
        "  quad sample mask, per frame: {set:.1} set ({other:.1} not all enabled, {used:.1} of those used by a draw, \
         {reset:.1} put back by a pipeline set before any draw used them); draws with a mask other than their \
         pipeline's: {:.1} by the pixels of the quad enabled: 1 {p1:.1}, 2 {p2:.1}, 3 {p3:.1}, 4 (fewer samples) \
         {p4:.1}, none {p0:.1} (drawn for their stores); {variant:.1} drawn with the variant, {whole:.1} drawn whole \
         (its variant not made yet, or none), {partial:.1} with a pixel of only some of its samples enabled (drawn as \
         all of them); {skipped:.1} draws not recorded (no pixel enabled); since the start: {} pixel programs' \
         variants translated ({} of programs the console depth-tests before they run, {} of those storing through \
         views, which the variant runs for pixels the depth test rejects), {} variant pipelines made ({} given a pixel \
         stage)",
        p0 + p1 + p2 + p3 + p4,
        total(Translated),
        total(TranslatedFirst),
        total(TranslatedFirstStores),
        total(Made),
        total(MadeStage),
    );
}

/// The indirect lines (diagnostics): root views inside list blocks, per
/// frame.
#[cfg(feature = "diagnostics")]
pub(crate) fn window_report(frames: f64) {
    split_report(frames);
    quad_report(frames);
    let views = UPLOAD_VIEWS[0].swap(0, Ordering::Relaxed);
    let bytes = UPLOAD_VIEWS[1].swap(0, Ordering::Relaxed);
    if views > 0 {
        tracing::debug!(
            "  root views inside a block their list handed out (the list's allocation method): {:.1} a frame, {:.3} MB \
             a frame of blocks shown from the list's upload memory, no copy of title memory",
            views as f64 / frames,
            bytes as f64 / 1e6 / frames,
        );
    }
}

/// Diagnostics: an unordered access view a command binds, as
/// [`State::note_views`] tells them apart: title memory `[start, end)`, or a
/// texture by the title's resource (a placed one by its memory's address).
#[cfg(feature = "diagnostics")]
#[derive(Clone, Copy, PartialEq, Eq)]
enum ViewKey {
    Range(u64, u64),
    Texture(usize),
}

#[cfg(feature = "diagnostics")]
impl ViewKey {
    /// Whether the two name memory in common.
    fn meets(&self, other: &ViewKey) -> bool {
        match (self, other) {
            (ViewKey::Range(a, b), ViewKey::Range(c, d)) => a < d && c < b,
            (ViewKey::Texture(a), ViewKey::Texture(b)) => a == b,
            _ => false,
        }
    }
}

/// Diagnostics: a view bound in a host list: the title's barrier calls
/// ordering execute-indirect recorded into the list before its last bind,
/// and the barrier calls of any kind before its last bind by a command
/// that may store, if one did (`crate::barriers::epochs`).
#[cfg(feature = "diagnostics")]
struct Bound {
    key: ViewKey,
    ordering: u64,
    stored: Option<u64>,
}

/// Diagnostics: the unordered access views bound in one host list (its
/// number, [`HostList::id`]), whether an indirect execution of the title's
/// record was recorded into it, and the keys of the command in hand.
#[cfg(feature = "diagnostics")]
#[derive(Default)]
struct Views {
    list: u64,
    bound: Vec<Bound>,
    indirect: bool,
    keys: Vec<ViewKey>,
}

#[cfg(feature = "diagnostics")]
impl crate::host::Reuse for Views {
    fn reuse(&mut self) {
        self.list = 0;
        self.bound.reuse();
        self.indirect = false;
        self.keys.reuse();
    }
}

/// What one title list has set, and what its host list was last given.
#[derive(Default)]
pub(crate) struct State {
    pipeline: usize,
    scratch_twins: Vec<(u32, View, View)>,
    scratch_viewed: Vec<(u32, ResourceType)>,
    scratch_kinds: Vec<Option<ResourceType>>,
    /// View heap, sampler heap.
    heaps: [usize; 2],
    graphics: Vec<Root>,
    compute: Vec<Root>,
    vertex: [VertexView; 32],
    index: IndexView,
    /// Bound render target and depth resources, for their host states.
    targets: Vec<usize>,
    depth: usize,
    /// The bound targets as one number, for the zones of the card's time
    /// (`crate::cardzones::mark`): another set, another zone.
    targets_key: u64,
    /// What the bound depth view needs of its texture ([`depth_state`]):
    /// `DEPTH_WRITE` or `DEPTH_READ`.
    depth_state: u32,
    /// The host list's last uses of its textures (`HostList::uses_key`)
    /// and the depth view's use when the targets were last noted as used:
    /// while both are the same they are not noted again
    /// ([`State::targets_used`]). Dropped whenever the targets are set.
    targets_noted: Option<((u64, u64), u32)>,
    /// The title's primitive topology (the host's may differ).
    topology: u32,
    /// What the title set that goes straight onto the host list, kept for
    /// the host list that continues this one after a cut ([`State::replay`]):
    /// whether a topology was set, the render target and depth handles, the
    /// viewports, the scissors, the blend factor and the stencil reference.
    topology_set: bool,
    target_handles: Vec<u64>,
    depth_handle: u64,
    targets_set: bool,
    /// The views those handles named when the title set the targets: what
    /// the host list is given when the targets are set on it again
    /// ([`State::set_again`]), whatever the title wrote into the
    /// descriptors since.
    target_views: Vec<crate::descriptor::RtvRecord>,
    depth_view: Option<crate::descriptor::RtvRecord>,
    viewports: Vec<D3D12_VIEWPORT>,
    scissors: Vec<RECT>,
    blend: Option<[f32; 4]>,
    stencil: Option<u32>,
    depth_bounds: Option<[f32; 2]>,
    /// The quad sample mask the title set since it last set a pipeline
    /// ([`State::set_quad_mask`]); none: the pipeline's own sample mask on all
    /// four pixels of the quad. A host list that continues this one after a
    /// cut needs nothing of it: every draw picks its pipeline and sets the
    /// mask's dword ([`State::quad_pipeline`]).
    quad_mask: Option<u64>,
    /// What the mask does to a draw with the host pipeline at this address
    /// ([`State::quad_class`]), until the title sets a mask or a pipeline.
    quad_classed: Option<(usize, Quad)>,
    /// The pixels of the quad the draw being bound enables, for its pixel
    /// stage's dword (`larp_shader::emit::USER_QUAD_MASK`).
    quad_bits: u32,
    /// Diagnostics: a quad sample mask not all enabled was set and no draw has
    /// used it yet.
    #[cfg(feature = "diagnostics")]
    quad_unused: bool,
    /// Diagnostics: the unordered access views bound in the host list
    /// ([`State::note_views`]).
    #[cfg(feature = "diagnostics")]
    views: Views,
    /// What the host list has: pipeline, root signature, heaps.
    host_pipeline: usize,
    pso_prev: crate::pipeline::share::Prev,
    used_wrappers: (u64, [usize; 16]),
    host_depth_bias: Option<[f32; 3]>,
    /// Graphics, compute.
    host_roots: [usize; 2],
    /// The root arguments the host list has under those root signatures.
    sent: Sent,
    host_heaps: [usize; 2],
    /// The host list ([`HostList::id`]) and the view heap's table (its GPU
    /// address) that [`State::heap_buffers`] and [`State::view_shifts`] last
    /// asked the list about: a bind of the same takes no lock of the list's.
    /// The third entry is for packed strides.
    heap_tables: [(u64, u64); 3],
    /// `LARP_FAST_HEAP_TABLES` only: the same two tables keyed by the host
    /// list and the bound title heaps, dropped when heaps are set
    /// (`crate::renderfast::heap_table`).
    /// The third entry is for packed strides.
    fast_tables: [crate::renderfast::Cached; 3],
    /// The dynamic slots the list holds: title heap, first, count; given
    /// back when the list has run, is reset or released.
    dynamic: Vec<(usize, u32, u32)>,
    /// The host resources of the views made at single slots of the list's
    /// own that its tables' lists name (views not staged, unsigned twins):
    /// held until the list has run.
    held: Vec<HeldResource>,
    /// The state's place in the order of lists
    /// (`crate::descriptor::stage::Live`): live from its first bind of
    /// tables through lists until the list has run or is reset, so the
    /// staged slots its lists name stay what they show meanwhile, with
    /// nothing held for them.
    live: crate::descriptor::stage::Live,
    /// The staged slots the host list's tables named and made readable
    /// ([`Seen`]).
    seen: Seen,
    /// Root UAVs bound as one-view tables in this list: (title heap, title
    /// address; 0 for none, 0) → dynamic slot, and the host copy the slot
    /// shows: later draws of the list bring that one up to date, whatever
    /// copy the address would find by then (`shadow.rs` `tails`).
    root_uav_slots: crate::host::FastMap<(usize, u64, u64), RootSlot>,
    /// Graphics, compute: by root parameter, the view table the title bound
    /// there last, what describes it, and the list of a transient one
    /// ([`SlotTable`]).
    table_slots: [Vec<SlotTable>; 2],
    /// The lists of the title's persistent tables, by the table's index in
    /// its array (`crate::tablefill`): a persistent table is bound again
    /// at whatever slot with no fill, and its list stands while nothing
    /// wrote into it.
    persistent: Vec<Box<Built>>,
    /// What stands in a list's place while [`State::stand`] has it: a list
    /// is taken out and put back by its pointer, at every bind of a table.
    lent: Option<Box<Built>>,
    /// Single dynamic slots the list took and has not used yet, and the
    /// title heap they are of.
    singles: (usize, Vec<u32>),
    /// The raw view of each scratch chunk that holds lists, by the title
    /// heap and the chunk's buffer: its dynamic slot; under chunk 0, the
    /// slot that reads zeros for null constant views
    /// ([`State::null_constants`]).
    list_views: crate::host::FastMap<(usize, usize), u32>,
    /// The list ran and its dynamic slots were given back.
    tables_gone: bool,
    /// The blocks the list handed out to the title (`list.rs`,
    /// `allocate_upload`) since its reset.
    upload_blocks: Vec<UploadBlock>,
    /// The host lists the recording was continued on (cuts at waits).
    part: u64,
    /// Vectors a bind fills and empties again ([`Scratch`]).
    scratch: Scratch,
    /// Host copies the list's draws found by address ([`Memo`]).
    memo: Memo,
    /// Host list ID on which the fed heap copy is already held by `bind`.
    fed_held_list: u64,
    /// Per-list cache of scratch fills for unaligned root/table CBVs.
    root_fills: RootFillCache,
    /// Per-list cache of aligned root/table CBV GPU addresses.
    root_view_cache: RootViewCache,
    /// What the host list's vertex buffers and its index buffer were recorded
    /// from ([`InputKey`]); none: the next draw that reads them records them.
    input_vertex: Option<InputKey>,
    input_index: Option<InputKey>,
    /// What vertex/index buffer views are currently set on the host list
    /// (`host_ia_list == list.id()`): skips redundant `IASetVertexBuffers` /
    /// `IASetIndexBuffer` COM calls when the resolved host views match.
    host_ia_list: u64,
    host_vb: [D3D12_VERTEX_BUFFER_VIEW; 32],
    host_vb_count: usize,
    host_ib: Option<D3D12_INDEX_BUFFER_VIEW>,
    /// The host copies those recordings named (whether the index buffer's,
    /// the copy, the address and bytes asked): a draw that records nothing
    /// again still notes its use of each ([`crate::shadow::Shadow::used_by`]).
    input_copies: Vec<(bool, std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
    /// Bitmask of `self.vertex` slots written since the last `clear()`, so
    /// `clear()` only zeroes touched slots instead of all 768 bytes 201x/frame.
    vertex_set_mask: u32,
    /// 1-entry hot cache in front of `list_views` HashMap lookup.
    last_list_view: (usize, usize, u32),
    /// Per-list cache of single-slot SRV/UAVs created by `view_entry`
    /// (`LARP_FAST_STAGE`), keyed by `(heap_key, record_words, kind_tag)`.
    byte_views: crate::host::FastMap<(usize, [u32; 3], u8), u32>,
    /// Host list ID that `own_table_cache` entries belong to.
    own_cache_list: u64,
    /// Per-list cache of single-table `Source::Own` uploads (`LARP_FAST_STAGE`),
    /// keyed by `(built.words_version, table_plan_ptr)` -> `(chunk, offset, len)`.
    /// Each cached placement also holds its direct table words.
    own_table_cache: crate::host::FastMap<(u64, usize), (usize, u64, usize, DirectCache)>,
    built_version: u64,
    /// Per-list 2-way LRU cache of PSOs already kept on the current host list.
    kept_psos: KeptPsos,
    /// True from `detach()` until the next `clear_inner()`: the submission took
    /// the compact lifetimes ([`RetainedState`]) and left everything else as it
    /// was, so the list's next `reset()` (on the recording lanes, in parallel)
    /// clears it once, and any other use of the state before then clears it
    /// first ([`State::settle_detached`]).
    needs_clear: bool,
    /// How often the state was cleared (wrapping, [`State::clear_inner`]): a
    /// [`SlotTable`] of another count reads as forgotten, so a clear is not
    /// a walk of every slot (ported from Velox Wave 6B.2 `fad3878`,
    /// GPL-3.0-or-later).
    clear_gen: u32,
}

/// Compact retained lifetimes detached from a recording's `draw::State` at
/// submission time (ported from Velox Wave 6B.2 `fad3878`, GPL-3.0-or-later):
/// keeps `draw::State` resident on `list::List` instead of swapping a multi-KB
/// struct through a global pool 402x/frame.
#[derive(Default)]
pub(crate) struct RetainedState {
    dynamic: Vec<(usize, u32, u32)>,
    _held: Vec<HeldResource>,
    _live: crate::descriptor::stage::Live,
}

const _: () = assert!(std::mem::size_of::<RetainedState>() <= 64);

impl Drop for RetainedState {
    fn drop(&mut self) {
        for &(heap, first, n) in &self.dynamic {
            crate::descriptor::release_dynamic(heap, first, n);
        }
    }
}

/// What a recording of the vertex buffers or the index buffer on a host list
/// rests on, beside the title's own set calls (which empty the note): the
/// list and its refreshes ([`HostList::refresh_key`]: another host list has
/// nothing set, and after the list's refreshes were emptied each copy is
/// asked again), the count of changes and the frame the host copies were
/// found at (as [`Memo`] keeps its answers), and the pipeline's vertex slots
/// (0 for the index buffer).
type InputKey = ((u64, u64), u64, u64, u32);

/// The host resource of a view made at a single slot of a list's own
/// ([`State::held`]).
struct HeldResource(#[allow(dead_code)] ID3D12Resource);
// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for HeldResource {}

/// The repeat check found a skipped push of `what` (at `at`, under the
/// note `note`) missing: counted, the first 16 said.
#[cfg(feature = "diagnostics")]
fn repeat_differs(what: &str, at: u64, note: u64) {
    use crate::descriptor::host::drawstat;
    drawstat::add(drawstat::REPEAT_DIFFERENT, 1);
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
        tracing::warn!(
            at = format_args!("{at:#x}"),
            note,
            "bind path check: {what} was skipped as a repeat but its list does not have it (the first 16 are said)"
        );
    }
}

/// Who asks the bind path for a host copy by address, for the counts
/// (`drawstat::FINDS` + this, but for the last).
#[derive(Clone, Copy)]
enum Asker {
    Vertex,
    Index,
    RootCbv,
    ViewBias,
    Constants,
    Indirect,
    /// A buffer view of a table, resolved by `buffer_copy` (one or two
    /// finds).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    TableView,
    /// Counted apart (`drawstat::FIND_ROOT_SRV`).
    RootSrv,
}

impl Asker {
    #[cfg(feature = "diagnostics")]
    fn words(self) -> &'static str {
        match self {
            Asker::Vertex => "a vertex buffer",
            Asker::Index => "an index buffer",
            Asker::RootCbv => "a root constant view",
            Asker::RootSrv => "a root shader resource view",
            Asker::ViewBias => "a root view's bias",
            Asker::Constants => "a table's constant view",
            Asker::Indirect => "indirect arguments or count",
            Asker::TableView => "a table's buffer view",
        }
    }
}

/// Slots of a [`Memo`].
const MEMO_SLOTS: usize = 64;

/// The host copies `crate::shadow::find` gave a list's draws, by (address,
/// length), one per slot by a hash of the two (a later answer takes the
/// slot); bytes of the fed heap are answered ahead of it ([`Memo::find`]). An answer stands while no change was told
/// (`crate::descriptor::stage::seq`: every change of what `find` answers
/// for an address is told, `crate::shadow`), in the frame it was given in.
/// Emptied when the count moves or the frame changes (at the next ask), and
/// when the list's tables are done or its state cleared: it holds copies no
/// longer than the list's own refreshes do, and never keeps a window of
/// memory outside buffers from being let go once its list has run
/// (`crate::shadow::let_go_idle` lets one go only when nothing else holds
/// it).
const MEMO_RANGES: usize = 16;

#[derive(Default)]
struct Memo {
    /// Hot flat Structure-of-Arrays `(from, until, entry_end)` bounds scanned
    /// linearly without loading `Arc<Shadow>` pointers until a hit
    /// (`LARP_SPAN_MEMO`).
    range_bounds: [(u64, u64, u64); MEMO_RANGES],
    range_shadows: [Option<std::sync::Arc<crate::shadow::Shadow>>; MEMO_RANGES],
    range_count: usize,
    slots: Vec<Option<(u64, u64, std::sync::Arc<crate::shadow::Shadow>)>>,
    /// Slots that hold an answer.
    filled: usize,
    /// The count of changes and the frame the answers were given at.
    seq: u64,
    frame: u64,
}

/// Small per-list cache of scratch fills for unaligned root/table CBVs
/// (`root_view`): avoids copying the same unaligned CBV into list scratch on
/// every dispatch within the same recording.
#[derive(Default)]
struct RootFillCache {
    key: (u64, u64),
    entries: Vec<(u64, u64, u64)>,
}

impl RootFillCache {
    fn clear(&mut self) {
        self.key = (0, 0);
        self.entries.clear();
    }

    fn get(&mut self, key: (u64, u64), address: u64, len: u64) -> Option<u64> {
        if self.key != key {
            self.key = key;
            self.entries.clear();
            return None;
        }
        self.entries
            .iter()
            .find(|&&(a, l, _)| a == address && l == len)
            .map(|&(_, _, gpu)| gpu)
    }

    fn insert(&mut self, key: (u64, u64), address: u64, len: u64, gpu: u64) {
        if self.key != key {
            self.key = key;
            self.entries.clear();
        }
        if self.entries.len() >= 64 {
            self.entries.remove(0);
        }
        self.entries.push((address, len, gpu));
    }
}

/// Small per-list cache of aligned root/table CBV resolutions in `root_view`:
/// avoids repeating `memo.find` + `shadow.refresh` for the same CBV within a
/// command list when neither the shadow map nor list refresh epoch changed.
const ROOT_VIEW_CACHE_SLOTS: usize = 128;

struct RootViewCache {
    epoch: ((u64, u64), u64, u64, u64),
    stamp: u32,
    entries: Box<[(u32, u64, u64, u64); ROOT_VIEW_CACHE_SLOTS]>,
}

impl Default for RootViewCache {
    fn default() -> Self {
        Self {
            epoch: ((0, 0), 0, 0, 0),
            stamp: 1,
            entries: Box::new([(0, 0, 0, 0); ROOT_VIEW_CACHE_SLOTS]),
        }
    }
}

impl RootViewCache {
    #[inline]
    fn slot(address: u64, size: u64) -> usize {
        let h = address
            .wrapping_mul(0x9E37_79B9_7F4A_7C15)
            ^ size.wrapping_mul(0x517C_C1B7_2722_0A95);
        ((h >> 57) as usize) & (ROOT_VIEW_CACHE_SLOTS - 1)
    }

    #[inline]
    fn bump(&mut self) {
        self.stamp = self.stamp.wrapping_add(1);
        if self.stamp == 0 {
            self.stamp = 1;
            self.entries.fill((0, 0, 0, 0));
        }
    }

    #[inline]
    fn clear(&mut self) {
        self.epoch = ((0, 0), 0, 0, 0);
        self.bump();
    }

    #[inline]
    fn get(&mut self, epoch: ((u64, u64), u64, u64, u64), address: u64, size: u64) -> Option<u64> {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.bump();
            return None;
        }
        let e = self.entries[Self::slot(address, size)];
        (e.0 == self.stamp && e.1 == address && e.2 == size).then_some(e.3)
    }

    #[inline]
    fn insert(&mut self, epoch: ((u64, u64), u64, u64, u64), address: u64, size: u64, gpu: u64) {
        if self.epoch != epoch {
            self.epoch = epoch;
            self.bump();
        }
        let idx = Self::slot(address, size);
        self.entries[idx] = (self.stamp, address, size, gpu);
    }
}

/// Per-frame telemetry for promoted compute table CBVs (`TABLE_CBVS`/`VIEW_CBVS`):
/// `[bound, fed_fast, cache_hit, card_copied, scratch_fills, scratch_bytes, missing]`.
static TABLE_CBV_STATS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static GFX_CBV_CHECKS: AtomicU64 = AtomicU64::new(0);
static GFX_CBV_MISMATCHES: AtomicU64 = AtomicU64::new(0);

fn gfx_cbv_matches(gpu: u64, resolved: u64, in_range: bool) -> bool {
    gpu.is_multiple_of(256) && gpu == resolved && in_range
}

fn note_gfx_cbv(gpu: u64, resolved: u64, in_range: bool) {
    if !larp_shader::emit::gfx_cbvs_report() {
        return;
    }
    if larp_shader::emit::gfx_cbvs_verify() && !gfx_cbv_matches(gpu, resolved, in_range) {
        GFX_CBV_MISMATCHES.fetch_add(1, Ordering::Relaxed);
    }
    let checks = GFX_CBV_CHECKS.fetch_add(1, Ordering::Relaxed) + 1;
    if checks.is_power_of_two() {
        tracing::info!(checks, mismatches = GFX_CBV_MISMATCHES.load(Ordering::Relaxed), "graphics promoted CBVs");
    }
}

#[test]
fn graphics_cbv_verification_checks_resolution_and_alignment() {
    assert!(gfx_cbv_matches(0x1000, 0x1000, true));
    assert!(!gfx_cbv_matches(0x1001, 0x1001, true));
    assert!(!gfx_cbv_matches(0x1000, 0x1100, true));
    assert!(!gfx_cbv_matches(0x1000, 0x1000, false));
}

/// Batched TLS increment for hot `TABLE_CBV_STATS` indices (0: bound, 1: fed_fast,
/// 2: cache_hit) so 8-16 recording/lane threads avoid ~24,000 shared atomic
/// cache-line bounces per frame (Velox `430ecc1`).
#[inline]
fn note_table_cbv_stat(idx: usize) {
    thread_local! {
        static LOCAL: std::cell::Cell<[u32; 3]> = const { std::cell::Cell::new([0; 3]) };
    }
    LOCAL.with(|c| {
        let mut counts = c.get();
        let next = counts[idx] + 1;
        if next >= 256 {
            counts[idx] = 0;
            c.set(counts);
            TABLE_CBV_STATS[idx].fetch_add(u64::from(next), Ordering::Relaxed);
        } else {
            counts[idx] = next;
            c.set(counts);
        }
    });
}

pub(crate) fn table_cbvs_line(frames: f64) {
    let s = TABLE_CBV_STATS.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    if s[0] == 0 && s[6] == 0 {
        return;
    }
    tracing::info!(
        "table CBVs per frame: bound {:.0} (fed_fast {:.0}, cache_hit {:.0}, card_copied {:.1}, scratch_fills {:.1} {:.2} MB, missing {:.1})",
        s[0] as f64 / frames,
        s[1] as f64 / frames,
        s[2] as f64 / frames,
        s[3] as f64 / frames,
        s[4] as f64 / frames,
        s[5] as f64 / 1e6 / frames,
        s[6] as f64 / frames,
    );
}

/// `LARP_RAW_CACHE=0`: disable the compact 512-set thread-local `RawCache`
/// (with `CrossList` support) in `State::stand`. Enabled by default.
#[cfg(not(feature = "diagnostics"))]
#[inline]
fn raw_cache_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let off = std::env::var_os("LARP_RAW_CACHE").is_some_and(|v| v == "0");
        if off {
            tracing::warn!("LARP_RAW_CACHE=0: thread-local RawCache disabled");
        }
        !off
    })
}

/// Per-frame telemetry for `RawCache`: `[0] ready_hit, [1] cross_list_hit, [2] miss`.
static RAW_CACHE_STATS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

#[cfg(not(feature = "diagnostics"))]
#[inline]
fn note_raw_cache_stat(idx: usize) {
    thread_local! {
        static LOCAL: std::cell::Cell<[u32; 3]> = const { std::cell::Cell::new([0; 3]) };
    }
    LOCAL.with(|c| {
        let mut counts = c.get();
        let next = counts[idx] + 1;
        if next >= 256 {
            counts[idx] = 0;
            c.set(counts);
            RAW_CACHE_STATS[idx].fetch_add(u64::from(next), Ordering::Relaxed);
        } else {
            counts[idx] = next;
            c.set(counts);
        }
    });
}

pub(crate) fn raw_cache_line(frames: f64) {
    let s = RAW_CACHE_STATS.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    if s.iter().all(|&v| v == 0) {
        return;
    }
    let tot = (s[0] + s[1] + s[2]).max(1) as f64;
    tracing::info!(
        "raw cache per frame: ready {:.0} ({:.1}%), cross_list {:.0} ({:.1}%), miss {:.0}/{:.0}",
        s[0] as f64 / frames,
        s[0] as f64 * 100.0 / tot,
        s[1] as f64 / frames,
        s[1] as f64 * 100.0 / tot,
        s[2] as f64 / frames,
        tot / frames,
    );
}

const KEPT_PSO_SETS: usize = 128;
const KEPT_PSO_WAYS: usize = 2;

/// Generation-tagged 128-set x 2-way LRU tracking PSOs already kept on the
/// current host list (ported from Velox `draw.rs`, GPL-3.0-or-later).
struct KeptPsos {
    list: u64,
    epoch: u32,
    lru: [u64; KEPT_PSO_SETS / 64],
    gens: [[u32; KEPT_PSO_WAYS]; KEPT_PSO_SETS],
    sets: [[usize; KEPT_PSO_WAYS]; KEPT_PSO_SETS],
}

impl Default for KeptPsos {
    fn default() -> Self {
        Self {
            list: 0,
            epoch: 1,
            lru: [0; KEPT_PSO_SETS / 64],
            gens: [[0; KEPT_PSO_WAYS]; KEPT_PSO_SETS],
            sets: [[0; KEPT_PSO_WAYS]; KEPT_PSO_SETS],
        }
    }
}

impl KeptPsos {
    #[inline]
    fn set_index(ptr: usize) -> usize {
        ((ptr >> 5).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 57) & (KEPT_PSO_SETS - 1)
    }

    #[inline]
    fn bump_gen(&mut self) {
        let next = self.epoch.wrapping_add(1);
        if next == 0 {
            self.gens.fill([0; KEPT_PSO_WAYS]);
            self.epoch = 1;
        } else {
            self.epoch = next;
        }
    }

    #[inline]
    fn clear(&mut self) {
        if self.list != 0 {
            self.list = 0;
            self.bump_gen();
        }
    }

    /// Returns `true` if `ptr` was already marked on `list_id`; otherwise
    /// inserts it and returns `false`.
    #[inline]
    fn mark(&mut self, list_id: u64, ptr: usize) -> bool {
        if self.list != list_id {
            self.list = list_id;
            self.bump_gen();
        }
        let g = self.epoch;
        let set = Self::set_index(ptr);
        let w_idx = set >> 6;
        let bit = 1u64 << (set & 63);
        let gens = &mut self.gens[set];
        let ways = &mut self.sets[set];
        if gens[0] == g && ways[0] == ptr {
            self.lru[w_idx] &= !bit;
            return true;
        }
        if gens[1] == g && ways[1] == ptr {
            self.lru[w_idx] |= bit;
            return true;
        }
        let victim = if gens[0] != g {
            0
        } else if gens[1] != g {
            1
        } else {
            usize::from((self.lru[w_idx] & bit) == 0)
        };
        gens[victim] = g;
        ways[victim] = ptr;
        if victim == 0 {
            self.lru[w_idx] &= !bit;
        } else {
            self.lru[w_idx] |= bit;
        }
        false
    }
}

/// Compact 512-set x 2-way L2-resident thread-local descriptor cache (ported
/// from Velox `fad3878`/`430ecc1`, GPL-3.0-or-later) sitting in front of
/// `stage::quick` / `stage::take` inside `State::stand`. Only 4 KiB tags +
/// 64 KiB entries + 32 KiB `CachedSlot` (~100 KiB/thread, fitting comfortably
/// in L2 cache without thrashing L3), supporting both intra-list `Ready` hits
/// and cross-list `CrossList` fast re-acquisition across all ~200 lists/frame.
#[cfg(not(feature = "diagnostics"))]
const RAW_CACHE_SETS: usize = 512;
#[cfg(not(feature = "diagnostics"))]
const RAW_CACHE_WAYS: usize = 2;
#[cfg(not(feature = "diagnostics"))]
const RAW_CACHE_SLOTS: usize = RAW_CACHE_SETS * RAW_CACHE_WAYS;
#[cfg(not(feature = "diagnostics"))]
const RAW_STAMP_MAX: u32 = (1 << 20) - 1;
#[cfg(not(feature = "diagnostics"))]
const RAW_META_IS_TEX: u32 = 1 << 7;
#[cfg(not(feature = "diagnostics"))]
const RAW_META_TEX_MASK: u32 = 0x7F;
#[cfg(not(feature = "diagnostics"))]
const RAW_META_STATE_MASK: u32 = 0x3FF;

#[cfg(not(feature = "diagnostics"))]
#[derive(Clone, Copy)]
#[repr(C, align(64))]
struct RawCacheEntry {
    raw: [u64; 4],
    list_id: u64,
    live: u64,
    epoch: u64,
    word: u32,
    meta: u32,
}

#[cfg(not(feature = "diagnostics"))]
const _: () = assert!(std::mem::size_of::<RawCacheEntry>() == 64);

#[cfg(not(feature = "diagnostics"))]
impl RawCacheEntry {
    const fn empty() -> Self {
        Self { raw: [0; 4], list_id: 0, live: 0, epoch: 0, word: 0, meta: 0 }
    }
}

#[cfg(not(feature = "diagnostics"))]
enum RawHit {
    Ready(u32, Lasts, bool, u8),
    CrossList(usize, u32),
    Miss,
}

#[cfg(not(feature = "diagnostics"))]
struct RawCache {
    stamp: u32,
    lru: [u64; RAW_CACHE_SETS / 64],
    tags: Option<Box<[[u32; RAW_CACHE_WAYS]; RAW_CACHE_SETS]>>,
    entries: Option<Box<[RawCacheEntry; RAW_CACHE_SLOTS]>>,
    cached: Option<Box<[crate::descriptor::stage::CachedSlot; RAW_CACHE_SLOTS]>>,
    heap_key: usize,
    moved: u64,
}

#[cfg(not(feature = "diagnostics"))]
thread_local! {
    static RAW_CACHE: std::cell::UnsafeCell<RawCache> = const { std::cell::UnsafeCell::new(RawCache::new()) };
}

#[cfg(not(feature = "diagnostics"))]
impl RawCache {
    const fn new() -> Self {
        Self {
            stamp: 0,
            lru: [0; RAW_CACHE_SETS / 64],
            tags: None,
            entries: None,
            cached: None,
            heap_key: 0,
            moved: 0,
        }
    }

    #[inline(always)]
    fn slot_and_fp(raw: [u64; 4], kind: u8) -> (usize, u32) {
        const K: u64 = 0x9E37_79B9_7F4A_7C15;
        let h = (raw[0] >> 32).wrapping_mul(K);
        let h = (h.rotate_left(29) ^ raw[1]).wrapping_mul(K);
        let h = (h.rotate_left(29) ^ raw[2]).wrapping_mul(K);
        let h = (h.rotate_left(29) ^ raw[3] ^ u64::from(kind)).wrapping_mul(K);
        let set = (h >> (64 - RAW_CACHE_SETS.trailing_zeros())) as usize;
        let fp = ((h >> 20) & 0x3FF) as u32;
        (set, fp)
    }

    #[inline(always)]
    fn pack_state(lasts: Lasts, is_tex: bool, tex_bit: u8) -> u32 {
        let tb = if is_tex { u32::from(tex_bit & RAW_META_TEX_MASK as u8) } else { 0 };
        ((lasts as u32) << 8) | (u32::from(is_tex) << 7) | tb
    }

    #[inline]
    fn prepare(&mut self, heap_key: usize, moved: u64) {
        if self.heap_key != heap_key || self.moved != moved || self.stamp == 0 {
            self.heap_key = heap_key;
            self.moved = moved;
            self.lru = [0; RAW_CACHE_SETS / 64];
            if self.stamp >= RAW_STAMP_MAX {
                self.stamp = 1;
                if let Some(tags) = self.tags.as_deref_mut() {
                    tags.fill([0; RAW_CACHE_WAYS]);
                }
                if let Some(entries) = self.entries.as_deref_mut() {
                    entries.fill(RawCacheEntry::empty());
                }
                if let Some(cached) = self.cached.as_deref_mut() {
                    cached.fill(crate::descriptor::stage::CachedSlot::empty());
                }
            } else {
                self.stamp += 1;
            }
        }
    }

    #[inline(always)]
    fn cached_at(&self, idx: usize) -> crate::descriptor::stage::CachedSlot {
        match self.cached.as_deref() {
            Some(arr) => arr[idx],
            None => crate::descriptor::stage::CachedSlot::empty(),
        }
    }

    #[cold]
    #[inline(never)]
    fn alloc_tables(&mut self) {
        if self.tags.is_none() {
            self.tags = Some(
                vec![[0u32; RAW_CACHE_WAYS]; RAW_CACHE_SETS]
                    .into_boxed_slice()
                    .try_into()
                    .ok()
                    .unwrap(),
            );
        }
        if self.entries.is_none() {
            self.entries = Some(
                vec![RawCacheEntry::empty(); RAW_CACHE_SLOTS]
                    .into_boxed_slice()
                    .try_into()
                    .ok()
                    .unwrap(),
            );
        }
        if self.cached.is_none() {
            self.cached = Some(
                vec![crate::descriptor::stage::CachedSlot::empty(); RAW_CACHE_SLOTS]
                    .into_boxed_slice()
                    .try_into()
                    .ok()
                    .unwrap(),
            );
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline(always)]
    fn check_entry(
        e: &mut RawCacheEntry,
        idx: usize,
        list_id: u64,
        live: u64,
        buf_epoch: u64,
        tex_writes: u64,
        objects_epoch: u64,
        list: &HostList,
        cached: &Option<Box<[crate::descriptor::stage::CachedSlot; RAW_CACHE_SLOTS]>>,
    ) -> RawHit {
        if e.list_id == list_id && e.live == live {
            let lasts_bits = (e.meta >> 8) & 3;
            let is_tex = e.meta & RAW_META_IS_TEX != 0;
            let tex_bit = (e.meta & RAW_META_TEX_MASK) as u8;
            let ok = match lasts_bits {
                2 => true,
                1 => e.epoch == objects_epoch,
                _ if is_tex => {
                    if e.epoch == tex_writes {
                        true
                    } else {
                        let (now, bloom) = list.tex_written_bloom_since(e.epoch);
                        if (bloom & crate::host::tex_bloom_mask(tex_bit)) == 0 {
                            e.epoch = now;
                            true
                        } else {
                            false
                        }
                    }
                }
                _ => e.epoch == buf_epoch,
            };
            if ok {
                let lasts = match lasts_bits {
                    2 => Lasts::List,
                    1 => Lasts::Opening,
                    _ => Lasts::Counts,
                };
                return RawHit::Ready(e.word, lasts, is_tex, tex_bit);
            }
        }
        if let Some(cached_arr) = cached.as_deref()
            && cached_arr[idx].is_valid()
        {
            return RawHit::CrossList(idx, e.word);
        }
        RawHit::Miss
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn lookup(
        &mut self,
        raw: [u64; 4],
        kind: u8,
        list_id: u64,
        live: u64,
        buf_epoch: u64,
        tex_writes: u64,
        objects_epoch: u64,
        list: &HostList,
    ) -> RawHit {
        let (Some(tags), Some(entries)) = (self.tags.as_deref(), self.entries.as_deref_mut()) else {
            return RawHit::Miss;
        };
        let (set, fp) = Self::slot_and_fp(raw, kind);
        let tag = (self.stamp << 12) | (u32::from(kind & 3) << 10) | fp;
        // SAFETY: `set < RAW_CACHE_SETS == tags.len()`.
        let [t0, t1] = *unsafe { tags.get_unchecked(set) };
        if t0 == tag {
            let base = set * RAW_CACHE_WAYS;
            // SAFETY: `base < RAW_CACHE_SLOTS == entries.len()`.
            let e0 = unsafe { entries.get_unchecked_mut(base) };
            if e0.raw == raw {
                let hit = Self::check_entry(
                    e0,
                    base,
                    list_id,
                    live,
                    buf_epoch,
                    tex_writes,
                    objects_epoch,
                    list,
                    &self.cached,
                );
                if !matches!(hit, RawHit::Miss) {
                    let w_idx = set >> 6;
                    let bit = 1u64 << (set & 63);
                    // SAFETY: `w_idx < RAW_CACHE_SETS / 64 == self.lru.len()`.
                    let slot_lru = unsafe { self.lru.get_unchecked_mut(w_idx) };
                    if (*slot_lru & bit) != 0 {
                        *slot_lru &= !bit;
                    }
                }
                return hit;
            }
        }
        if t1 == tag {
            let base = set * RAW_CACHE_WAYS;
            // SAFETY: `base + 1 < RAW_CACHE_SLOTS == entries.len()`.
            let e1 = unsafe { entries.get_unchecked_mut(base + 1) };
            if e1.raw == raw {
                let hit = Self::check_entry(
                    e1,
                    base + 1,
                    list_id,
                    live,
                    buf_epoch,
                    tex_writes,
                    objects_epoch,
                    list,
                    &self.cached,
                );
                if !matches!(hit, RawHit::Miss) {
                    let w_idx = set >> 6;
                    let bit = 1u64 << (set & 63);
                    // SAFETY: `w_idx < RAW_CACHE_SETS / 64 == self.lru.len()`.
                    let slot_lru = unsafe { self.lru.get_unchecked_mut(w_idx) };
                    if (*slot_lru & bit) == 0 {
                        *slot_lru |= bit;
                    }
                }
                return hit;
            }
        }
        RawHit::Miss
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn update_list(
        &mut self,
        idx: usize,
        list_id: u64,
        live: u64,
        lasts: Lasts,
        is_tex: bool,
        tex_bit: u8,
        buf_epoch: u64,
        tex_writes: u64,
        objects_epoch: u64,
    ) {
        if let Some(entries) = self.entries.as_deref_mut() {
            let e = &mut entries[idx];
            e.list_id = list_id;
            e.live = live;
            e.meta = (e.meta & !RAW_META_STATE_MASK) | Self::pack_state(lasts, is_tex, tex_bit);
            e.epoch = match lasts {
                Lasts::List => 0,
                Lasts::Opening => objects_epoch,
                Lasts::Counts if is_tex => tex_writes,
                Lasts::Counts => buf_epoch,
            };
        }
    }

    #[allow(clippy::too_many_arguments)]
    #[inline]
    fn insert(
        &mut self,
        raw: [u64; 4],
        kind: u8,
        word: u32,
        lasts: Lasts,
        is_tex: bool,
        tex_bit: u8,
        cached: crate::descriptor::stage::CachedSlot,
        list_id: u64,
        live: u64,
        buf_epoch: u64,
        tex_writes: u64,
        objects_epoch: u64,
    ) {
        if self.tags.is_none() || self.entries.is_none() || self.cached.is_none() {
            self.alloc_tables();
        }
        let tags = self.tags.as_deref_mut().unwrap();
        let entries = self.entries.as_deref_mut().unwrap();
        let cached_arr = self.cached.as_deref_mut().unwrap();
        let (set, fp) = Self::slot_and_fp(raw, kind);
        let base = set * RAW_CACHE_WAYS;
        let tag = (self.stamp << 12) | (u32::from(kind & 3) << 10) | fp;
        let w_idx = set >> 6;
        let bit = 1u64 << (set & 63);
        let [t0, t1] = tags[set];
        let way = if t0 == tag && entries[base].raw == raw {
            0
        } else if t1 == tag && entries[base + 1].raw == raw {
            1
        } else if (t0 >> 12) != self.stamp {
            0
        } else if (t1 >> 12) != self.stamp {
            1
        } else if (self.lru[w_idx] & bit) != 0 {
            0
        } else {
            1
        };
        if way == 0 {
            self.lru[w_idx] &= !bit;
        } else {
            self.lru[w_idx] |= bit;
        }
        let idx = base + way;
        let epoch = match lasts {
            Lasts::List => 0,
            Lasts::Opening => objects_epoch,
            Lasts::Counts if is_tex => tex_writes,
            Lasts::Counts => buf_epoch,
        };
        let meta = (self.stamp << 12)
            | (u32::from(kind & 3) << 10)
            | Self::pack_state(lasts, is_tex, tex_bit);
        tags[set][way] = tag;
        entries[idx] = RawCacheEntry { raw, list_id, live, epoch, word, meta };
        cached_arr[idx] = cached;
    }
}

impl Memo {
    fn clear(&mut self) {
        if self.range_count > 0 {
            for s in &mut self.range_shadows[..self.range_count] {
                *s = None;
            }
            self.range_count = 0;
        }
        if self.filled > 0 {
            self.slots.iter_mut().for_each(|s| *s = None);
            self.filled = 0;
        }
    }

    /// The copy `crate::shadow::find(address, len)` gives now: kept, or
    /// found and kept.
    #[track_caller]
    fn find(&mut self, address: u64, len: u64, asker: Asker) -> Option<std::sync::Arc<crate::shadow::Shadow>> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        #[cfg(not(feature = "diagnostics"))]
        let _ = asker;
        // Bytes of the fed heap: its one copy, which every title buffer in
        // the heap answers with and no change replaces
        // (`crate::descriptor::host::fed_bytes`): no lookup, nothing kept.
        if let Some(fed) = crate::heapfeed::copy_holding(address, len) {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_FED, 1);
                let stamp = crate::descriptor::stage::seq();
                let fresh = crate::shadow::find(address, len);
                resolved_check::compare(
                    asker.words(),
                    "the fed heap",
                    address,
                    len,
                    stamp,
                    None,
                    Some((fed, address, len)),
                    fresh.as_ref().map(|f| (f, address, len)),
                );
            }
            return Some(fed.clone());
        }
        // Before the find: a change it does not see moves the count after.
        let seq = crate::descriptor::stage::seq();
        let frame = crate::frame::current();
        if seq != self.seq || frame != self.frame {
            self.clear();
            self.seq = seq;
            self.frame = frame;
        }
        let span_mode = span_memo_mode();
        if span_mode != SpanMemoMode::Off {
            let end = address.checked_add(len.max(1))?;
            let rc = self.range_count;
            for idx in 0..rc {
                let (from, until, entry_end) = self.range_bounds[idx];
                if from <= address && address < until && end <= entry_end {
                    if idx > 0 {
                        let b = self.range_bounds[idx];
                        for j in (1..=idx).rev() {
                            self.range_bounds[j] = self.range_bounds[j - 1];
                            self.range_shadows.swap(j - 1, j);
                        }
                        self.range_bounds[0] = b;
                    }
                    let shadow = self.range_shadows[0].as_ref().unwrap().clone();
                    let hit_n = note_span_memo_stat(SM_RANGE_HITS);
                    if span_mode == SpanMemoMode::Verify && (hit_n & 63) == 0 {
                        SPAN_MEMO_VERIFY_CHECKS.fetch_add(1, Ordering::Relaxed);
                        let fresh = crate::shadow::find(address, len);
                        let ok = fresh.as_ref().is_some_and(|f| std::sync::Arc::ptr_eq(f, &shadow));
                        if !ok {
                            SPAN_MEMO_VERIFY_MISMATCHES.fetch_add(1, Ordering::Relaxed);
                            static ONCE: std::sync::Once = std::sync::Once::new();
                            ONCE.call_once(|| {
                                tracing::warn!("span_memo verify: cached span disagreed with shadow::find");
                            });
                        }
                    }
                    #[cfg(feature = "diagnostics")]
                    {
                        drawstat::add(drawstat::RESOLVED_MEMO, 1);
                        let fresh = crate::shadow::find(address, len);
                        resolved_check::compare(
                            asker.words(),
                            "the draw state's span memo",
                            address,
                            len,
                            self.seq,
                            None,
                            Some((&shadow, address, len)),
                            fresh.as_ref().map(|f| (f, address, len)),
                        );
                    }
                    shadow.used_again();
                    return Some(shadow);
                }
            }
        }
        if self.slots.is_empty() {
            self.slots.resize_with(MEMO_SLOTS, || None);
        }
        let h = (address ^ address >> 17 ^ len.rotate_left(29)).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        let i = (h >> 58) as usize % MEMO_SLOTS;
        if let Some((a, l, shadow)) = &self.slots[i]
            && *a == address
            && *l == len
        {
            if span_mode != SpanMemoMode::Off {
                note_span_memo_stat(SM_SLOT_HITS);
            }
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_MEMO, 1);
                let fresh = crate::shadow::find(address, len);
                resolved_check::compare(
                    asker.words(),
                    "the draw state's memo",
                    address,
                    len,
                    self.seq,
                    None,
                    Some((shadow, address, len)),
                    fresh.as_ref().map(|f| (f, address, len)),
                );
            }
            shadow.used_again();
            return Some(shadow.clone());
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(
            match asker {
                Asker::RootSrv => drawstat::FIND_ROOT_SRV,
                asker => drawstat::FINDS + asker as usize,
            },
            1,
        );
        if span_mode != SpanMemoMode::Off {
            note_span_memo_stat(SM_MISSES);
            let (found, from, until, entry_end) = crate::shadow::find_with_span(address, len)?;
            if until > from.saturating_add(1) {
                let limit = if self.range_count < MEMO_RANGES {
                    let c = self.range_count;
                    self.range_count = c + 1;
                    c
                } else {
                    MEMO_RANGES - 1
                };
                for j in (1..=limit).rev() {
                    self.range_bounds[j] = self.range_bounds[j - 1];
                    self.range_shadows.swap(j - 1, j);
                }
                self.range_bounds[0] = (from, until, entry_end);
                self.range_shadows[0] = Some(found.clone());
                return Some(found);
            }
            if self.slots[i].is_none() {
                self.filled += 1;
            }
            self.slots[i] = Some((address, len, found.clone()));
            return Some(found);
        }
        let found = crate::shadow::find(address, len);
        if let Some(shadow) = &found {
            if self.slots[i].is_none() {
                self.filled += 1;
            }
            self.slots[i] = Some((address, len, shadow.clone()));
        }
        found
    }
}

/// Diagnostics builds: every kept answer
/// used is compared with the one found now; differences counted, the first
/// few said.
#[cfg(feature = "diagnostics")]
mod resolved_check {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    use crate::descriptor::host::drawstat;
    use crate::shadow::Shadow;

    /// A kept answer (`kept`: copy, address, bytes) against the one found
    /// now (`fresh`), for `asker`, kept by `cache` with the count of
    /// changes at `stamp`: a memo's (`range` none: any change since empties
    /// it), or a staged view's, the count up to which no change told met
    /// its `range`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn compare(
        asker: &str,
        cache: &str,
        address: u64,
        len: u64,
        stamp: u64,
        range: Option<(u64, u64)>,
        kept: Option<(&Arc<Shadow>, u64, u64)>,
        fresh: Option<(&Arc<Shadow>, u64, u64)>,
    ) {
        drawstat::add(drawstat::CHECK_COMPARED, 1);
        let same = match (kept, fresh) {
            (Some(k), Some(f)) => Arc::ptr_eq(k.0, f.0) && k.1 == f.1 && k.2 == f.2,
            (None, None) => true,
            _ => false,
        };
        if same {
            return;
        }
        // A change told since the stamp that could account for it: the
        // kept answer may be one a change on another thread replaced
        // meanwhile. None: a change of the answer was not told (the
        // premise of the kept answers).
        let now = crate::descriptor::stage::seq();
        let told = match range {
            Some(range) => crate::descriptor::stage::met_since(stamp, range),
            None => now != stamp,
        };
        drawstat::add(if told { drawstat::CHECK_DIFFERENT_TOLD } else { drawstat::CHECK_DIFFERENT }, 1);
        static SAID: AtomicU64 = AtomicU64::new(0);
        if SAID.fetch_add(1, Relaxed) < 16 {
            let copy = |c: Option<(&Arc<Shadow>, u64, u64)>| match c {
                Some((s, a, l)) => {
                    let (start, bytes) = s.span();
                    format!("copy {} of {start:#x}+{bytes:#x} ({}), read {a:#x}+{l:#x}", s.id(), s.placement())
                }
                None => "none".into(),
            };
            tracing::warn!(
                address = format_args!("{address:#x}"),
                len,
                stamp,
                now,
                told,
                "bind path check: {cache} kept for {asker} another host copy than a find gives now: kept {}, found {} \
                 (the first 16 are said)",
                copy(kept),
                copy(fresh),
            );
        }
    }
}

/// The temporaries of a bind, kept with the list's state so that a bind
/// allocates none (a run's profile: heap allocation 6% of the recording
/// threads' samples). Each is emptied where it is filled; what one holds
/// between binds is never read.
#[derive(Default)]
struct Scratch {
    /// A stage's user-data dwords ([`State::bind`]).
    values: Vec<u32>,
    direct_values: Vec<u32>,
    /// The tables' user-data dwords of a stage that reads its tables
    /// through lists, by root parameter ([`State::table_lists`]).
    made: Vec<(u8, u32)>,
    /// [`State::memory_ready`]: the root views' addresses and the root
    /// constants.
    addresses: Vec<u64>,
    constants: Vec<u32>,
    /// [`State::set_targets`]: the host's render target views.
    rtvs: Vec<D3D12_CPU_DESCRIPTOR_HANDLE>,
    /// [`State::table_lists`]: the words of the stage's own lists, where
    /// the stage reads each table's list, and the entries one table
    /// selects.
    words: Vec<u32>,
    starts: Vec<Placed>,
    selected: Vec<u32>,
}

impl Scratch {
    fn clear(&mut self) {
        use crate::host::Reuse;
        let Scratch { values, direct_values, made, addresses, constants, rtvs, words, starts, selected } = self;
        values.reuse();
        direct_values.reuse();
        made.reuse();
        addresses.reuse();
        constants.reuse();
        rtvs.reuse();
        words.reuse();
        starts.reuse();
        selected.reuse();
    }
}

/// Memory the list handed out for the CPU to write and the GPU to read at
/// the same address, the list's until its reset: ours, from our heap, not
/// title memory. A root view bound inside it shows the block's bytes as
/// they are when the list is submitted, in the host list's upload memory;
/// no copy of title memory is made for it.
struct UploadBlock {
    start: u64,
    len: u64,
    /// The block's bytes in the host list's upload memory: the buffer, the
    /// offset there and the host GPU address. Made at the first bind, and
    /// again after a cut (the part before keeps its own memory).
    copy: Option<(ID3D12Resource, u64, u64)>,
}

/// Root views bound inside a list's upload block, and their bytes, since
/// the last report.
#[cfg(feature = "diagnostics")]
static UPLOAD_VIEWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

impl Drop for State {
    fn drop(&mut self) {
        for &(heap, first, n) in &self.dynamic {
            crate::descriptor::release_dynamic(heap, first, n);
        }
    }
}

fn packed_stride_binding(replaced: bool, enabled: bool) -> bool {
    enabled && !replaced
}

#[test]
fn replacement_stride_binding_stays_unpacked() {
    assert!(!packed_stride_binding(true, true));
    assert!(!packed_stride_binding(true, false));
    assert!(!packed_stride_binding(false, false));
    assert!(packed_stride_binding(false, true));
}

impl State {
    #[inline]
    fn mark_used_wrapper(&mut self, list_id: u64, wrapper: usize) -> bool {
        if self.used_wrappers.0 != list_id {
            self.used_wrappers = (list_id, [0; 16]);
        }
        let slot = &mut self.used_wrappers.1[(wrapper >> 6) & 15];
        if *slot == wrapper {
            return true;
        }
        *slot = wrapper;
        false
    }

    fn next_built_version(&mut self) -> u64 {
        self.built_version = self.built_version.wrapping_add(1).max(1);
        self.built_version
    }

    fn finish_built_words(
        &mut self, host: &crate::descriptor::host::HostHeap, built: &mut Built,
        upload: bool, changed: bool, uploaded_now: bool, shifts_gen: u64,
    ) {
        let mut shifts_changed = false;
        if !upload && (changed || built.shifts_gen != shifts_gen) {
            shifts_changed = changed || packed_shifts_stale(host, &built.words, &built.packed_shifts);
            built.has_packed_shifts = snapshot_packed_shifts(host, &built.words, &mut built.packed_shifts);
            if shifts_changed {
                built.uploaded = false;
            }
            built.shifts_gen = shifts_gen;
        }
        built.finish_words(upload, changed, shifts_gen);
        if changed || uploaded_now || shifts_changed || built.words_version == 0 {
            built.words_version = self.next_built_version();
        }
    }

    /// The list's submission has run (submissions are waited for): the
    /// dynamic slots its lists and root views took, and what those slots
    /// show, are given back, not kept until the title resets the list.
    /// shortcut: a list the title runs a second time without a reset then
    /// reads slots others may have taken (logged once).
    pub(crate) fn tables_done(&mut self) {
        self.settle_detached();
        self.memo.clear();
        self.input_vertex = None;
        self.input_index = None;
        self.host_ia_list = 0;
        self.host_vb_count = 0;
        self.host_ib = None;
        self.last_list_view = (0, 0, 0);
        self.byte_views.clear();
        self.own_cache_list = 0;
        self.own_table_cache.clear();
        self.kept_psos.clear();
        self.input_copies.clear();
        // The staged slots its lists named may be given back.
        self.live.end();
        if self.tables_gone && self.dynamic.is_empty() {
            return;
        }
        if self.tables_gone {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("descriptor tables: a list ran again after they were given back"));
        }
        for (heap, first, n) in self.dynamic.drain(..) {
            crate::descriptor::release_dynamic(heap, first, n);
        }
        self.held.clear();
        self.root_uav_slots.clear();
        // The lists name the slots given back: built again at their next
        // bind (the tables stay described).
        self.table_slots.iter_mut().flatten().for_each(|s| s.built.invalidate());
        self.persistent.iter_mut().for_each(|b| b.invalidate());
        self.singles.1.clear();
        self.list_views.clear();
        self.tables_gone = true;
    }
}

/// A view table's list of host view slots ([`State::table_lists`]): a word
/// per slot of the table, the slot its entry's record names
/// ([`State::list_entry`]) for an entry its layout names and the null slot
/// for one it does not (the title does not write such a slot: it holds the
/// page's earlier bytes). Built once at the first draw or dispatch
/// that reads the table, from its description (`crate::tablefill`): a
/// transient table is not written after its fill, so a later bind finds
/// the list where it lies and reads nothing of the table.
///
/// The list stands in the part of the title's list it was built in
/// ([`State::replay`]), in the host list it was built for (its words lie in
/// that list's scratch memory and name the slots it holds), while the state
/// is live as it was then ([`State::live`]: the staged slots it names stay
/// what they show), for the view heap it names slots
/// of, and for a persistent table while nothing wrote into the table
/// (`crate::tablefill::writes`); otherwise it is built again.
///
/// The list's words are the table's: every stage that reads the table reads
/// them (or its own copy of them with some entries replaced,
/// [`State::stage_lists`]). Making an entry's memory readable is the
/// reading stage's work, done for the entries that stage names or selects
/// and no others (a table holds views its stages do not all read, and a
/// view with no steady answer is made readable at every use); an entry
/// named by its bytes' place has the list's read of the fed heap noted at
/// the build, whoever reads it ([`bytes_word`]). So each entry keeps whether that work is
/// owed ([`OWED`]): not done yet, or done with no steady answer (`readable`:
/// unordered access through a copy whose writes do not stay, a view the
/// title placed, a depth texture, unordered access to a texture), and how
/// long the work done stands ([`Lasts`], at [`LASTS_SHIFT`]). A bind does
/// it for the owed entries its stage reads, through the entry's view with
/// nothing taken ([`State::read_entry`]), and reads nothing else; with no
/// entry owed (`owed`), it reads no entry at all. Which those are it finds
/// without a look at the table's other entries: the owed entries are bits
/// by slot (`owing`), and so are the entries a stage names
/// (`TablePlan::named_bits`).
///
/// What undoes that work is an event of the host list, told by the counts
/// the state keeps: the list's bits of buffer views or of texture views
/// emptied ([`Seen`]), after which the work of the entries that lasts
/// until then ([`Lasts::Counts`]) is owed again; a write lock on a buffer
/// object opened, after which the work of the entries of buffer objects'
/// copies is ([`Lasts::Opening`]); and a staged view's slot that may have
/// moved (`stage::moved`), after which the entries are taken again by the
/// function that built them. An entry whose copy's card buffer is the
/// layer's ([`Lasts::List`]) owes nothing more while the list stands: the
/// host list holds the copy, which is all it needs of it.
///
/// A transient table is filled anew for nearly every draw, and most of a
/// fill's records are those of the fill before at the same root slot (the
/// title's flush fills a table whole when one of its slots was bound). So
/// where the list of the fill before would stand but for the new fill, the
/// new list is built from it ([`State::stand`]): an entry whose record's
/// 32 bytes are the ones its word was found from keeps its word, its owed
/// work and how long that lasts, exactly as in a list that stands. The
/// others are found as a build finds them; so is a constant view whose
/// place holds bytes taken when it was made (a copy on the card, scratch
/// memory): only constants the card reads in place are carried, since a
/// fill is at another point of the list than the fill before. A single
/// slot of the list's own is taken again for the same record, as at a walk
/// again. A list no word of which changed keeps its place too.
/// Raw-view byte shift (`0, 4, 8, 12`) that `write_packed_words` packs into
/// bits `21..22` of `w` in `SLOT_TABLES` (`t252`). Ported from Velox
/// (`f960227`, `0404bb7`, GPL-3.0-or-later).
#[inline]
fn slot_packed_shift(host: &crate::descriptor::host::HostHeap, title_null: u32, w: u32) -> u8 {
    if w & larp_shader::emit::BYTES_IN_HEAP == 0 && w != title_null {
        (host.shift_of(w) & 12) as u8
    } else {
        0
    }
}

static DIRECT_VERIFY_CHECKS: AtomicU64 = AtomicU64::new(0);
static DIRECT_VERIFY_MISMATCHES: AtomicU64 = AtomicU64::new(0);

fn direct_word_value(word: u32, null: u32, shift: u32, packed: bool) -> u32 {
    if packed && word & larp_shader::emit::BYTES_IN_HEAP == 0 && word != null && shift & 12 != 0 {
        (word & larp_shader::emit::SLOT_TABLE_INDEX_MASK) | ((shift & 12) << larp_shader::emit::SLOT_TABLE_SHIFT_POS)
    } else {
        word
    }
}

fn direct_table_word(host: &crate::descriptor::host::HostHeap, word: u32, translated: bool) -> u32 {
    let packed = translated && larp_shader::emit::packed_table_shifts();
    let shift = u32::from(slot_packed_shift(host, host.title_null(), word));
    let value = direct_word_value(word, host.title_null(), shift, packed);
    if larp_shader::emit::direct_table_slots_verify() {
        let mut expected = 0;
        // SAFETY: `expected` is one writable word.
        unsafe { write_packed_words(host, std::slice::from_ref(&word), &mut expected, translated, None) };
        if value != expected {
            DIRECT_VERIFY_MISMATCHES.fetch_add(1, Ordering::Relaxed);
        }
        let checks = DIRECT_VERIFY_CHECKS.fetch_add(1, Ordering::Relaxed) + 1;
        if checks.is_power_of_two() {
            tracing::info!(checks, mismatches = DIRECT_VERIFY_MISMATCHES.load(Ordering::Relaxed), "direct table words verification");
        }
    }
    value
}

enum DirectCache {
    Inline { start: u16, len: u8, values: [u32; 4] },
    Heap { start: u16, values: Box<[u32]> },
}

impl DirectCache {
    fn from_range(values: &[u32], range: std::ops::Range<usize>) -> Self {
        let start = u16::try_from(range.start).expect("direct table index");
        let values = &values[range];
        if values.len() <= 4 {
            let mut items = [0; 4];
            items[..values.len()].copy_from_slice(values);
            Self::Inline { start, len: values.len() as u8, values: items }
        } else {
            Self::Heap { start, values: values.into() }
        }
    }

    fn restore(&self, values: &mut [u32]) {
        let (start, items): (u16, &[u32]) = match self {
            Self::Inline { start, len, values } => (*start, &values[..usize::from(*len)]),
            Self::Heap { start, values } => (*start, values),
        };
        let start = usize::from(start);
        values[start..start + items.len()].copy_from_slice(items);
    }
}

#[test]
fn direct_words_follow_table_shift_encoding() {
    let null = 17;
    for shift in [0, 4, 8, 12] {
        let packed = direct_word_value(5, null, shift, true);
        assert_eq!(packed & larp_shader::emit::SLOT_TABLE_INDEX_MASK, 5);
        assert_eq!((packed >> larp_shader::emit::SLOT_TABLE_SHIFT_POS) & 12, shift);
        assert_eq!(direct_word_value(5, null, shift, false), 5);
        assert_eq!(direct_word_value(null, null, shift, true), null);
        assert_eq!(direct_word_value(larp_shader::emit::BYTES_IN_HEAP | 5, null, shift, true), larp_shader::emit::BYTES_IN_HEAP | 5);
    }
}

#[test]
fn cached_direct_words_keep_patched_values_by_slot() {
    let original = [23, larp_shader::emit::BYTES_IN_HEAP | 7, 41, 17];
    let cached = DirectCache::from_range(&original, 1..4);
    let mut restored = [99, 0, 0, 0];
    cached.restore(&mut restored);
    assert_eq!(restored, [99, original[1], 41, 17]);
    assert!(matches!(DirectCache::from_range(&[], 0..0), DirectCache::Inline { len: 0, .. }));
}

#[test]
fn direct_cache_inline_and_heap_round_trip() {
    assert!(std::mem::size_of::<DirectCache>() <= 32);
    for count in [0, 1, 4, 5, 17] {
        let original: Vec<u32> = (0..count + 4).map(|n| n as u32 * 17).collect();
        let cache = DirectCache::from_range(&original, 2..count + 2);
        assert_eq!(matches!(cache, DirectCache::Inline { .. }), count <= 4);
        let mut restored = vec![u32::MAX; original.len()];
        cache.restore(&mut restored);
        assert_eq!(&restored[..2], &[u32::MAX; 2]);
        assert_eq!(&restored[2..count + 2], &original[2..count + 2]);
        assert_eq!(&restored[count + 2..], &[u32::MAX; 2]);
    }
}

#[test]
fn used_wrapper_cache_is_per_list_and_handles_collisions() {
    let mut state = State::default();
    assert!(!state.mark_used_wrapper(1, 0x40));
    assert!(state.mark_used_wrapper(1, 0x40));
    assert!(!state.mark_used_wrapper(1, 0x80));
    assert!(state.mark_used_wrapper(1, 0x80));
    assert!(!state.mark_used_wrapper(1, 0x440));
    assert!(!state.mark_used_wrapper(1, 0x40));
    assert!(!state.mark_used_wrapper(2, 0x40));
    assert!(state.mark_used_wrapper(2, 0x40));
    state.clear_inner();
    assert!(!state.mark_used_wrapper(2, 0x40));
}

#[inline]
fn snapshot_packed_shifts(host: &crate::descriptor::host::HostHeap, words: &[u32], out: &mut Vec<u8>) -> bool {
    out.clear();
    if !larp_shader::emit::packed_table_shifts() || !crate::descriptor::host::has_nonzero_shift() {
        return false;
    }
    let title_null = host.title_null();
    snapshot_shifts(words, out, |word| slot_packed_shift(host, title_null, word))
}

fn snapshot_shifts(words: &[u32], out: &mut Vec<u8>, mut shift_of: impl FnMut(u32) -> u8) -> bool {
    out.clear();
    let Some((first, shift)) = words.iter().enumerate()
        .find_map(|(i, &word)| {
            let shift = shift_of(word);
            (shift != 0).then_some((i, shift))
        })
    else {
        return false;
    };
    out.resize(words.len(), 0);
    out[first] = shift;
    for (i, &word) in words.iter().enumerate().skip(first + 1) {
        out[i] = shift_of(word);
    }
    true
}

#[test]
fn shift_snapshot_is_empty_or_matches_each_word() {
    let mut shifts = vec![9];
    assert!(!snapshot_shifts(&[0, 0, 0], &mut shifts, |word| word as u8));
    assert!(shifts.is_empty());
    assert!(snapshot_shifts(&[0, 4, 0, 8, 12], &mut shifts, |word| word as u8));
    assert_eq!(shifts, [0, 4, 0, 8, 12]);
}

#[inline]
fn packed_shifts_stale(
    host: &crate::descriptor::host::HostHeap,
    words: &[u32],
    prev_shifts: &[u8],
) -> bool {
    if !larp_shader::emit::packed_table_shifts() || !crate::descriptor::host::has_nonzero_shift() {
        return false;
    }
    let title_null = host.title_null();
    if prev_shifts.is_empty() {
        // Empty snapshot means every word had shift == 0 at last upload.
        return words.iter().any(|&w| slot_packed_shift(host, title_null, w) != 0);
    }
    if prev_shifts.len() != words.len() {
        return true;
    }
    for (&w, &prev) in words.iter().zip(prev_shifts) {
        if slot_packed_shift(host, title_null, w) != prev {
            return true;
        }
    }
    false
}

/// Single-pass copy of table-list words into Write-Combining GPU scratch memory,
/// optionally packing non-zero raw view shifts into bits `21..22`
/// (`SLOT_TABLE_SHIFT_POS`). Always scans in L1-cached RAM first and writes `to`
/// via a single contiguous `copy_nonoverlapping` burst (never scalar WC stores).
#[inline]
unsafe fn write_packed_words(
    host: &crate::descriptor::host::HostHeap,
    words: &[u32],
    to: *mut u32,
    pack_shifts: bool,
    mut snapshot: Option<&mut Vec<u8>>,
) -> bool {
    if let Some(ref mut out) = snapshot {
        out.clear();
    }
    if !pack_shifts
        || !larp_shader::emit::packed_table_shifts()
        || !crate::descriptor::host::has_nonzero_shift()
    {
        // SAFETY: caller guarantees `to` has room for `words.len()` u32s.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), to, words.len()) };
        return false;
    }
    let title_null = host.title_null();
    // Fast L1-cached scan via the 4 KiB NONZERO_SHIFT_PAGES bitmap: >99% of
    // tables have zero shifted slots and stream straight into WC memory via
    // one AVX2/REP-MOVSB copy_nonoverlapping with zero scalar WC writes.
    let mut first_shifted: Option<(usize, u8)> = None;
    for (i, &w) in words.iter().enumerate() {
        let shift = slot_packed_shift(host, title_null, w);
        if shift != 0 {
            first_shifted = Some((i, shift));
            break;
        }
    }
    let Some((first_i, first_shift)) = first_shifted else {
        // SAFETY: caller guarantees `to` has room for `words.len()` u32s.
        unsafe { std::ptr::copy_nonoverlapping(words.as_ptr(), to, words.len()) };
        return false;
    };
    if let Some(ref mut snap) = snapshot {
        snap.resize(words.len(), 0);
        snap[first_i] = first_shift;
    }
    thread_local! {
        static PACK_BUF: std::cell::RefCell<Vec<u32>> = const { std::cell::RefCell::new(Vec::new()) };
    }
    PACK_BUF.with(|cell| {
        let mut buf = cell.borrow_mut();
        buf.clear();
        buf.extend_from_slice(&words[..first_i]);
        let w0 = words[first_i];
        buf.push(
            (w0 & larp_shader::emit::SLOT_TABLE_INDEX_MASK)
                | (u32::from(first_shift) << larp_shader::emit::SLOT_TABLE_SHIFT_POS),
        );
        for (offset, &w) in words[first_i + 1..].iter().enumerate() {
            let shift = slot_packed_shift(host, title_null, w);
            if shift != 0 {
                if let Some(ref mut snap) = snapshot {
                    snap[first_i + 1 + offset] = shift;
                }
                buf.push(
                    (w & larp_shader::emit::SLOT_TABLE_INDEX_MASK)
                        | (u32::from(shift) << larp_shader::emit::SLOT_TABLE_SHIFT_POS),
                );
            } else {
                buf.push(w);
            }
        }
        // SAFETY: `buf.len() == words.len()` and `to` has room for `words.len()` u32s.
        unsafe { std::ptr::copy_nonoverlapping(buf.as_ptr(), to, buf.len()) };
    });
    true
}

#[derive(Default)]
struct Built {
    /// It holds a list.
    made: bool,
    uploaded: bool,
    words_version: u64,
    /// Where it stands: the part of the title's list, the host list
    /// ([`HostList::id`]), the state's serial in the order of lists
    /// ([`State::live`]), the view heap (`heap_key`), the persistent
    /// table's writes (else 0).
    part: u64,
    list: u64,
    live: u64,
    heap: usize,
    writes: u64,
    /// The counts its entries' words and work stand under.
    counts: Counts,
    /// The table's size in slots.
    count: u32,
    /// The entries its layout names, each its index in the table, its class
    /// (`crate::tablefill::CLASS_SHIFT`), how long its work done stands
    /// ([`Lasts`], at [`LASTS_SHIFT`]), whether its work is owed again at
    /// its next use ([`OWED`]) and what its word is ([`Own`], at
    /// [`OWN_SHIFT`]).
    entries: Vec<u32>,
    /// How many of `entries` are [`OWED`], and which, a bit by the entry's
    /// slot of the table.
    owed: u32,
    owing: Vec<u64>,
    /// By slot of the table, its entry's place in `entries` plus one (0: the
    /// layout names none there).
    at: Vec<u16>,
    /// The list: a word per slot, at least one.
    words: Vec<u32>,
    /// Per-slot packed shift snapshot (`0, 4, 8, 12`) matching the words last
    /// uploaded into `chunk`/`offset` (empty while `!has_nonzero_shift()`).
    packed_shifts: Vec<u8>,
    /// True when the words uploaded into `chunk` have at least one non-zero
    /// raw view shift packed into bits `21..22`. Pre-compiled replacement
    /// shaders expect raw unmasked slots and route through `Source::Own`.
    has_packed_shifts: bool,
    /// `descriptor::host::shifts_gen()` when `chunk`/`offset` was uploaded.
    shifts_gen: u64,
    /// Bitwise OR of `host::tex_bloom_mask` for all texture entries resolved in
    /// this table list, paired with `list.texture_writes()` when checked.
    tex_bloom: u64,
    tex_writes: u64,
    /// The slots whose word names bytes of the fed heap by their place
    /// ([`bytes_word`]): a stage whose program takes one as a slot alone
    /// reads a view of them at it, in a list of its own
    /// ([`State::stage_lists`]).
    bytes: Vec<u32>,
    /// Bitset mirror of `bytes`, indexed by table slot for O(1) membership
    /// tests during retakes.
    bytes_bits: Vec<u64>,
    /// Where its words lie: the scratch chunk (its buffer, as a number) and
    /// the byte offset there.
    chunk: usize,
    offset: u64,
    /// A transient table's, for a build from the list of the fill before
    /// at this root slot ([`State::stand`]): whether a list stood here when
    /// the fill now bound was bound ([`State::set_table`]), the layout the
    /// list was built from, and by entry the 32 bytes of the record its
    /// word was found from (none past the heap's end).
    prior: bool,
    layout: u64,
    records: Vec<Option<[u64; 4]>>,
    /// `crate::tablereuse`'s hash of `records`, kept until a record changes.
    records_sig: Option<u64>,
    /// By table slot, the packed entry (`crate::tablereuse::pack_slot`) of
    /// the report's entry-level compare.
    slots: Vec<u64>,
    /// The entries and the bytes' slots of the list before, while a build
    /// reads them (kept for their room).
    before: Vec<u32>,
    before_bytes: Vec<u32>,
    /// During the bind that built the list from the list before: the
    /// entries the build found anew, a bit by the entry's slot of the table
    /// (their work was done by the build; the carried ones' is owed work).
    found: Vec<u64>,
}

/// Whether `State::stand` carries unchanged entries by the tight run
/// (`carry_run`): `LARP_FAST_STAND=0` leaves only the per-entry path. Read once.
#[inline]
fn fast_stand_on() -> bool {
    static ON: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ON.get_or_init(|| {
        let on = fast_stand_parse(std::env::var_os("LARP_FAST_STAND").as_deref());
        if !on {
            tracing::warn!("LARP_FAST_STAND=0: tight carry run of State::stand disabled");
        }
        on
    })
}

fn fast_stand_parse(v: Option<&std::ffi::OsStr>) -> bool {
    !v.is_some_and(|v| v == "0")
}

/// The tight carry run applies only where a carried entry's entry is its old
/// one unchanged: a build from the list before, and no count moved that
/// would owe the work of an entry that lasted until it.
#[inline]
fn fast_carry_ok(on: bool, from_before: bool, buf_emptied: bool, tex_emptied: bool, opened: bool) -> bool {
    on && from_before && !buf_emptied && !tex_emptied && !opened
}

/// From entry `start` on, carries the entries of `built` (a build from the
/// list before, nothing emptied or opened) whose record, read by `read` from
/// the table's slot, is the one their word was found from and whose word is a
/// staged view's slot or the null slot, bytes' place or the place of
/// constants: each keeps its entry of the list before as it was (what the
/// per-entry path of `State::stand` does when no count moved), and a bytes'
/// slot is noted again. Stops at the first entry that is not carried, with
/// `next_bytes` untouched for it, and returns its place (`entries.len()` if
/// none). `check` is told each carried entry (diagnostics compare it with a
/// build's word).
#[inline]
fn carry_run(
    start: usize,
    in_heap: u32,
    next_bytes: &mut usize,
    carried: &mut u64,
    built: &mut Built,
    mut read: impl FnMut(u32) -> [u64; 4],
    mut check: impl FnMut(u32, u32, u32, bool),
) -> usize {
    let n = built.entries.len();
    let mut j = start;
    while j < n {
        let k = built.entries[j] & crate::tablefill::INDEX;
        if k >= in_heap || built.records[j] != Some(read(k)) {
            break;
        }
        let old = built.before[j];
        let was_bytes = built.before_bytes.get(*next_bytes) == Some(&k);
        let word = built.words[k as usize];
        let carries = match Own::of(old) {
            Own::None => true,
            Own::Place => was_bytes || word & larp_shader::emit::CONSTANTS_IN_HEAP != 0,
            Own::View | Own::Refused => false,
        };
        if !carries {
            break;
        }
        check(k, old, word, was_bytes);
        built.entries[j] = old;
        if was_bytes {
            *next_bytes += 1;
            built.bytes.push(k);
            built.bytes_bits[(k / 64) as usize] |= 1u64 << (k % 64);
        }
        *carried += 1;
        j += 1;
    }
    j
}

/// The counts a list's entries were walked under ([`Built`]):
/// `stage::moved`, and [`Seen`]'s of the bits of buffer views, of texture
/// views and of buffer objects' views emptied.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
struct Counts {
    moved: u64,
    buffers: u64,
    textures: u64,
    objects: u64,
}

/// The entries of a table a stage reads: those it names (`TablePlan::named`,
/// by entry, and as bits) and those a bind selects beside them (by a root
/// constant, or moved halves through), in order.
#[derive(Clone, Copy)]
struct Reads<'a> {
    named: &'a [Option<ResourceType>],
    bits: &'a [u64],
    picks: &'a [u32],
}

impl Reads<'_> {
    fn names(&self, k: u32) -> bool {
        self.named.get(k as usize).is_some_and(Option::is_some)
    }

    fn has(&self, k: u32) -> bool {
        self.names(k) || self.picks.binary_search(&k).is_ok()
    }
}

#[inline]
fn viewed_keep_gated(built: &Built, table: &crate::pipeline::host::TablePlan) -> bool {
    built.bytes.is_empty() || (!table.every_slot && table.slot_bits.is_empty())
}

#[inline]
fn viewed_byte_entries<'a>(
    built: &'a Built, table: &'a crate::pipeline::host::TablePlan, reads: Reads<'a>,
) -> impl Iterator<Item = (u32, ResourceType)> + 'a {
    built.bytes.iter().copied()
        .filter(move |&k| {
            let slot = table.slot_bits.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0);
            (table.every_slot || slot) && reads.has(k)
        })
        .filter_map(move |k| Some((k, entry_kind(*built.entries.get(usize::from(*built.at.get(k as usize)?).checked_sub(1)?)?))))
}

fn cached_byte_views<'a>(
    built: &'a Built, table: &'a crate::pipeline::host::TablePlan,
) -> impl Iterator<Item = (u32, ResourceType)> + 'a {
    built.bytes.iter().copied()
        .filter(|&k| {
            (table.every_slot
                || table.slot_bits.get(k as usize / 64).is_some_and(|w| w & (1u64 << (k % 64)) != 0))
                && table.named.get(k as usize).is_some_and(Option::is_some)
        })
        .filter_map(|k| {
            let i = usize::from(*built.at.get(k as usize)?).checked_sub(1)?;
            Some((k, entry_kind(*built.entries.get(i)?)))
        })
}

/// The view table a root parameter has, as the title last bound it there:
/// its address, what describes it, and its list if it is a transient table
/// (a persistent table's is the state's, [`State::persistent`]).
#[derive(Default)]
struct SlotTable {
    /// The [`State::clear_gen`] the slot stands under; another: forgotten.
    table_gen: u32,
    table: u64,
    /// Where the table's records are read: 0 for at `table` itself, else a
    /// copy taken when the title bound it (`crate::lane`: the bind runs
    /// behind the title's thread, which may reuse its transient page).
    records: u64,
    described: Described,
    built: Box<Built>,
}

impl SlotTable {
    /// A slot of an earlier clear is forgotten now, before it is read or
    /// written under `clear_gen`.
    #[inline]
    fn sync(&mut self, clear_gen: u32) {
        if self.table_gen != clear_gen {
            self.forget();
            self.table_gen = clear_gen;
        }
    }

    fn forget(&mut self) {
        self.table = 0;
        self.records = 0;
        self.described = Described::None;
        self.built.invalidate();
    }
}

/// What an entry's word in a list is, for a walk again of the list
/// ([`State::list_entry`]): a staged view's slot or the null slot, found
/// again at every walk; or the list's own, which stands: a single slot
/// with a view of the entry's record made in it, a single slot with the
/// null view made for a view staging refused, the place of a constant
/// view's constants or of a view's bytes ([`bytes_word`]).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Own {
    None = 0,
    View = 1,
    Refused = 2,
    Place = 3,
}

const OWN_SHIFT: u32 = 30;
/// In an entry of [`Built::entries`]: making its memory readable is owed at
/// its next read by a stage ([`Built`]).
const OWED: u32 = 1 << 29;
/// In an entry of [`Built::entries`]: where its [`Lasts`] is (two bits).
const LASTS_SHIFT: u32 = 27;
/// In an entry of [`Built::entries`]: the entry resolved to a texture SRV
/// whose readiness depends on texture writes rather than buffer refreshes.
const IS_TEX: u32 = 1 << 26;

/// How long the work of making an entry's memory readable stands in its
/// list ([`Built`], [`Seen`]): until the list's bits of the view's kind are
/// emptied (a mirrored copy, a texture); until a write
/// lock on a buffer object opens (a buffer object's copy, whose read under
/// an open lock the list must note, `crate::bufobj::opened`); while the
/// list stands (a copy whose card buffer is the layer's, held by the list;
/// a constant view's place; the null slot).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u32)]
enum Lasts {
    Counts = 0,
    Opening = 1,
    List = 2,
}

impl Lasts {
    fn of(entry: u32) -> Lasts {
        match entry >> LASTS_SHIFT & 3 {
            1 => Lasts::Opening,
            2 => Lasts::List,
            _ => Lasts::Counts,
        }
    }
}

impl Own {
    fn of(entry: u32) -> Own {
        match entry >> OWN_SHIFT {
            1 => Own::View,
            2 => Own::Refused,
            3 => Own::Place,
            _ => Own::None,
        }
    }
}

/// An entry of a list ([`State::list_entry`]): its word, whether its
/// memory's work is owed again at its next use, how long the work done
/// stands, and what the word is.
struct Entry {
    word: u32,
    owed: bool,
    lasts: Lasts,
    own: Own,
    is_tex: bool,
    tex_bit: u8,
}

/// Where a table's list is, for [`State::built_mut`]: in the root slot,
/// or the state's for a persistent table.
#[derive(Clone, Copy)]
enum At {
    Slot(u8),
    Persistent(u32),
}

/// Where a stage's bind reads a table's list ([`State::table_lists`]): the
/// root parameter, the list's words (the table's, or the stage's own: the
/// table's with unsigned twins in place, or longer than the table), and
/// where they lie.
struct Placed {
    slot: u8,
    source: Source,
    len: usize,
    chunk: usize,
    offset: u64,
}

#[derive(Clone, Copy)]
enum Source {
    Table(At),
    Cached(At, u64),
    /// From this word of `Scratch::words` on.
    Own(usize),
}

/// The staged slots (`crate::descriptor::stage::numbered`) a draw state's
/// tables named in its host list, a bit each: named (the state's lists
/// named the slot since it was made live, [`State::live`]), and made
/// readable with nothing left to do at a later use in the list
/// ([`Steady`]). A slot named is the same view, of the same copy, while the
/// state stays live, so the bits are emptied when it is made live again (a
/// new serial); the made-readable bits also at another host list (a
/// reset, a cut). Within the list: the bits of a copy whose card buffer is
/// the layer's (`owned_read`, `owned_write`) stand, as the list holds the
/// copy; those of a buffer object's copy (`object_read`) are emptied when
/// a write lock on an object has opened since (`crate::bufobj::opened`,
/// looked at before a bind's first entry); those of the other buffer
/// views when the list's refreshes are emptied (a title copy,
/// `HostList::refresh_key`); the textures' when a texture of the list goes
/// from another use to one that writes it (`HostList::texture_writes`).
#[derive(Default)]
struct Seen {
    /// The state's serial in the order of lists the bits stand under.
    live: u64,
    list: u64,
    refresh: u64,
    textures: u64,
    /// `crate::bufobj::opened` as last looked at.
    opened: u64,
    named: Bits,
    /// Buffer views ready for a read, for unordered access; texture views
    /// ready for a read, plus per-slot `tex_bloom_idx` (`1..=64`, `0` = unknown).
    read: Bits,
    write: Bits,
    texture: Bits,
    tex_bits: Vec<u8>,
    /// Buffer views of a copy whose card buffer is the layer's, held by the
    /// list: ready for a read, for any use (the fed heap's, whose shader
    /// writes stay in it).
    owned_read: Bits,
    owned_write: Bits,
    /// Buffer views of a buffer object's copy ready for a read.
    object_read: Bits,
    /// How often the buffer views' bits (`read`, `write`), the texture
    /// views' (`texture`) and the buffer objects' (`object_read`) were
    /// emptied, each with `named` too: while one stands, every bit of its
    /// kind set since stays set ([`Counts`]).
    buffers_emptied: u64,
    textures_emptied: u64,
    objects_emptied: u64,
}

/// What a later use of a view made readable needs in the same list
/// (`readable`'s answer): nothing until the list's refreshes are emptied, for
/// a read ([`Steady::Read`]) or any use ([`Steady::Any`]: a view of
/// nothing); nothing while the
/// list stands, for a read or (`writes`: the fed heap's) any use
/// ([`Steady::Held`]: a copy whose card buffer is the layer's, which the
/// list holds); nothing until a write lock on a buffer object opens, for a
/// read ([`Steady::Object`]); nothing until a texture of the list is
/// written, for a read ([`Steady::Texture`]).
#[derive(Clone, Copy)]
enum Steady {
    Read,
    Any,
    Held { writes: bool },
    Object,
    /// `u8` is `host::tex_bloom_idx(Arc::as_ptr(copy) as usize)` (`1..=64`).
    Texture(u8),
}

impl Steady {
    fn lasts(self) -> Lasts {
        match self {
            Steady::Read | Steady::Any | Steady::Texture(_) => Lasts::Counts,
            Steady::Held { .. } => Lasts::List,
            Steady::Object => Lasts::Opening,
        }
    }
}

impl Seen {
    fn clear(&mut self) {
        (self.live, self.list, self.refresh, self.textures) = (0, 0, 0, 0);
        self.named.clear();
        self.empty_list_bits();
    }

    /// Every made-readable bit, at another host list or serial.
    fn empty_list_bits(&mut self) {
        self.read.clear();
        self.write.clear();
        self.texture.clear();
        self.owned_read.clear();
        self.owned_write.clear();
        self.object_read.clear();
        self.buffers_emptied += 1;
        self.textures_emptied += 1;
        self.objects_emptied += 1;
    }

    /// Before a bind of `list`'s tables, the state live with serial `live`.
    fn begin(&mut self, list: &HostList, live: u64) {
        if self.live != live {
            self.clear();
            self.live = live;
        }
        let id = list.id();
        if self.list != id {
            self.list = id;
            self.empty_list_bits();
            self.refresh = list.refresh_key().1;
            self.textures = list.texture_writes();
        }
    }

    /// Whether slot `n`'s view was made readable for a use of `kind` in
    /// `list`, with nothing left to do now, and how long that stands;
    /// `texture`: it views a texture.
    fn ready(&mut self, list: &HostList, n: usize, kind: ResourceType, texture: bool) -> Option<Lasts> {
        if texture {
            (kind == ResourceType::Srv && {
                self.textures_now(list);
                self.texture.test(n)
            })
            .then_some(Lasts::Counts)
        } else if kind == ResourceType::Uav {
            if self.owned_write.test(n) {
                return Some(Lasts::List);
            }
            self.refreshes_now(list);
            self.write.test(n).then_some(Lasts::Counts)
        } else {
            if self.owned_read.test(n) {
                return Some(Lasts::List);
            }
            if self.object_read.test(n) {
                return Some(Lasts::Opening);
            }
            self.refreshes_now(list);
            self.read.test(n).then_some(Lasts::Counts)
        }
    }

    /// Slot `n`'s view was made readable in `list`, `steady` so.
    fn made_ready(&mut self, list: &HostList, n: usize, steady: Steady) {
        match steady {
            Steady::Held { writes } => {
                self.owned_read.set(n);
                if writes {
                    self.owned_write.set(n);
                }
            }
            Steady::Object => self.object_read.set(n),
            Steady::Read | Steady::Any => {
                self.refreshes_now(list);
                self.read.set(n);
                if matches!(steady, Steady::Any) {
                    // (A view of nothing is a texture view to `quick` too.)
                    self.textures_now(list);
                    self.write.set(n);
                    self.texture.set(n);
                }
            }
            Steady::Texture(tex_bit) => {
                self.textures_now(list);
                self.texture.set(n);
                if self.tex_bits.len() <= n {
                    self.tex_bits.resize(n + 1, 0);
                }
                self.tex_bits[n] = tex_bit;
            }
        }
    }

    #[inline]
    fn tex_bit_of(&self, n: usize) -> u8 {
        self.tex_bits.get(n).copied().unwrap_or(0)
    }

    fn refreshes_now(&mut self, list: &HostList) {
        let epoch = list.refresh_key().1;
        if epoch != self.refresh {
            self.refresh = epoch;
            self.read.clear();
            self.write.clear();
            self.buffers_emptied += 1;
        }
    }

    fn textures_now(&mut self, list: &HostList) {
        let writes = list.texture_writes();
        if writes != self.textures {
            self.textures = writes;
            self.texture.clear();
            self.textures_emptied += 1;
        }
    }

    /// Before a bind's first entry (and only then: an ask of a buffer
    /// object's copy at that bind saw every lock this count includes).
    fn objects_now(&mut self) {
        let opened = crate::bufobj::opened();
        if opened != self.opened {
            self.opened = opened;
            self.object_read.clear();
            self.objects_emptied += 1;
        }
    }
}

/// A staged entry of a list, for the report's counts (diagnostics builds):
/// its slot answered by the kept views' table, by the slot its record
/// carried, by the fallback (the binding thread's views of per-frame
/// memory, the views of placed memory kept by address), made now; the
/// list's first sight of the slot, a later one.
#[derive(Clone, Copy)]
enum Sight {
    Table,
    Carried,
    Fallback,
    Made,
    First,
    Repeat,
}

#[cfg_attr(not(feature = "diagnostics"), allow(unused_variables))]
fn count_view(sight: Sight) {
    #[cfg(feature = "diagnostics")]
    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::SIGHTS + sight as usize, 1);
}

/// Bits by number, grown as set; emptied by the words set since.
#[derive(Default)]
struct Bits {
    words: Vec<u64>,
    set: Vec<u32>,
}

impl Bits {
    fn test(&self, n: usize) -> bool {
        self.words.get(n / 64).is_some_and(|w| w & 1 << (n % 64) != 0)
    }

    fn set(&mut self, n: usize) {
        let at = n / 64;
        if at >= self.words.len() {
            self.words.resize(at + 1, 0);
        }
        if self.words[at] == 0 {
            self.set.push(at as u32);
        }
        self.words[at] |= 1 << (n % 64);
    }

    fn clear(&mut self) {
        for at in self.set.drain(..) {
            self.words[at as usize] = 0;
        }
    }
}

/// Single dynamic slots a list takes at a time (`State::single`).
const SINGLES_AT_ONCE: u32 = 16;

/// The most entries a table's list has: a selected entry past it (an index
/// from a root constant) is not written.
const LIST_MOST: u32 = larp_shader::emit::DIRECT_TABLE_ENTRY_LIMIT;

/// How many of the entries of `table`, a handle that lies in `heap`
/// ([`crate::descriptor::Heap::index`]), lie in the heap: the first so
/// many. Entry k, at `table` + 32·k, is at or past the heap's start as
/// `table` is, so it lies in the heap exactly when it is below the heap's
/// end ([`crate::descriptor::Heap::end`]): when k < ceil((end − table) / 32).
/// Found once for a table, so that no entry's test divides; past these, an
/// entry has no record (`State::list_entry` names the null slot).
fn entries_in(heap: &crate::descriptor::Heap, table: u64) -> u32 {
    u32::try_from(heap.end().saturating_sub(table).div_ceil(32)).unwrap_or(u32::MAX)
}

/// A table's constant view of `size` bytes at `address` inside a piece
/// (`crate::pieces`), not on 256 bytes of its buffer: where no program was
/// declared to write the piece, its bytes are its system copy's, read into
/// the list's scratch memory now, and the view reads them there. A piece's
/// system copy is final while the piece lives (a placed buffer's from its
/// place to its release; a vertex copy is not filled again after a bind).
/// None where a program was declared to write it (the card's bytes are not
/// the system copy's) or with no scratch memory: the copy on the card is
/// kept.
fn piece_constants(list: &HostList, address: u64, size: u32) -> Option<Constants> {
    let Some(from) = crate::pieces::readable_unwritten(address, u64::from(size), crate::pieces::Reader::Constants) else {
        crate::host::CARD_CONSTANTS[10].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    let Some((buffer, offset, _, to)) = list.scratch_view(u64::from(size)) else {
        crate::host::CARD_CONSTANTS[11].fetch_add(1, Ordering::Relaxed);
        return None;
    };
    // SAFETY: `size` bytes of the list's scratch memory, which it holds
    // until its reset.
    let into = unsafe { std::slice::from_raw_parts_mut(to, size as usize) };
    if !crate::host::read_title(from as *const u8, into) {
        return None;
    }
    Some(Constants::At(buffer.to_owned(), offset))
}

/// Where a draw reads the constants of a table's constant view
/// ([`table_constants`]).
enum Constants {
    /// In the heap view (`HostHeap::heap_view`), at this offset in units of
    /// 16 bytes: the card reads the fed heap's bytes where they are.
    InHeap(u32),
    /// At this byte of a buffer of the host's, on 256 bytes with room for
    /// the view: a raw view is made of them at a slot of the list's own.
    At(ID3D12Resource, u64),
}

/// Where a table's constant view of `size` bytes at `address` reads its
/// constants for a draw of `list`: in the heap view of `host`, the title's
/// graphics heap fed in the card's memory; the copy on the card where
/// flights write them; the host copy of memory the GPU owns (inside a
/// piece, off 256 bytes: the list's scratch memory, filled now from the
/// piece's system copy); else the list's scratch memory, filled
/// when it is submitted (none without scratch memory).
fn table_constants(
    list: &HostList,
    host: &crate::descriptor::host::HostHeap,
    memo: &mut Memo,
    address: u64,
    size: u32,
) -> Option<Constants> {
    #[cfg(feature = "diagnostics")]
    use crate::descriptor::host::drawstat;
    // Fed in the card's memory (`crate::heapfeed`): read where it is, at its
    // offset in the heap view. Its bytes are complete before the list is
    // closed (announced before, and the list's submission goes behind their
    // copies). The ask for its refresh moves no bytes: the submission reads
    // it as the list's read of that memory.
    if crate::heapfeed::holds(address, u64::from(size))
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && shadow.fed()
    {
        if let Some(units) = host.heap_view(address, size) {
            shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
            crate::host::CONSTANTS_IN_PLACE.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OFF_256, u64::from(!address.is_multiple_of(256)));
            return Some(Constants::InHeap(units));
        }
        // No heap view: on 256 bytes with the view's room, bound in the card
        // buffer where it is, as a root view is; else filled from title
        // memory below.
        if shadow.room(address) >= u64::from(size).next_multiple_of(256)
            && let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256))
        {
            shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
            return Some(Constants::At(shadow.buffer.clone(), offset));
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::CONSTANTS_NOT_VIEWED, 1);
    }
    // Memory whose bytes are in a buffer on the card (what flights' shaders
    // write, or memory the GPU owns): read there. On 256 bytes with the
    // view's room they are read where they are, as the console reads them
    // and as a root view is (`root_view`): the title's barriers order the
    // read behind the write. Elsewhere the bytes are copied on the card
    // into the list's constants buffer, a copy between two transitions
    // behind a wait for every earlier store; or, inside a piece no program
    // writes, read on the CPU from its system copy.
    let on_card = |shadow: &std::sync::Arc<crate::shadow::Shadow>, which: usize| {
        shadow.refresh(list, address, u64::from(size), Ask::sized(Who::TableCbv, u64::from(size)));
        let gpu = shadow.gpu(address);
        let reason = if !gpu.is_multiple_of(256) {
            if address.is_multiple_of(256) {
                crate::host::CARD_CONSTANTS[7].fetch_add(1, Ordering::Relaxed);
            }
            // Inside a piece: its system copy's bytes, read on the CPU with
            // no copy on the card where no program writes the piece
            // ([`piece_constants`]).
            if shadow.pieces_buffer() {
                crate::host::CARD_CONSTANTS[8].fetch_add(1, Ordering::Relaxed);
                if let Some(at) = piece_constants(list, address, size) {
                    crate::host::CARD_CONSTANTS[9].fetch_add(1, Ordering::Relaxed);
                    return Some(at);
                }
            }
            crate::host::CARD_CONSTANTS[which + 1].fetch_add(1, Ordering::Relaxed);
            "not on 256 bytes of the host buffer"
        } else if shadow.room(address) < u64::from(size).next_multiple_of(256) {
            crate::host::CARD_CONSTANTS[which + 2].fetch_add(1, Ordering::Relaxed);
            "no room for the view in the host buffer"
        } else if let Some(offset) = shadow.offset_in(address).filter(|at| at.is_multiple_of(256)) {
            crate::host::CARD_CONSTANTS[which].fetch_add(1, Ordering::Relaxed);
            return Some(Constants::At(shadow.buffer.clone(), offset));
        } else {
            "not on 256 bytes of the host buffer's own bytes"
        };
        // The first copies in each 64 KiB of title memory, named: what the
        // title keeps there says what would let the view be bound.
        static NAMED: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
        let (start, len) = shadow.span();
        let mut named = NAMED.lock().unwrap_or_else(|e| e.into_inner());
        if named.len() < 32 && !named.contains(&(address >> 16)) {
            named.push(address >> 16);
            tracing::debug!(
                "constant view: copied on the card ({reason}): title {address:#x}, {size} bytes, {:#x} bytes into \
                 the copy of {start:#x}+{len:#x}",
                address - start,
            );
        }
        drop(named);
        list.card_constants_at(shadow, address, u64::from(size)).map(|(buffer, at)| Constants::At(buffer, at))
    };
    if crate::host::late()
        && crate::host::flights_write(address as usize, address as usize + size as usize)
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && !shadow.writes_stay()
        && crate::host::flights_write_only(&shadow, address as usize, address as usize + size as usize)
        && let Some(at) = on_card(&shadow, 0)
    {
        return Some(at);
    }
    if (crate::regions::owned(address as usize, size as usize) || crate::pieces::holds(address, u64::from(size)))
        && let Some(shadow) = memo.find(address, u64::from(size), Asker::Constants)
        && shadow.owned()
        && let Some(at) = on_card(&shadow, 3)
    {
        return Some(at);
    }
    if crate::regions::touches_owned(address as usize, size as usize) {
        crate::regions::refused(crate::regions::Refused::Constants, address as usize, size as usize);
    }
    let (buffer, offset, _, to) = list.scratch_view(u64::from(size))?;
    list.defer_fill(to, address as *const u8, size as usize, crate::host::StepFrom::FillTable);
    #[cfg(feature = "diagnostics")]
    drawstat::add(drawstat::CONSTANTS_FILLED, 1);
    Some(Constants::At(buffer.to_owned(), offset))
}

/// Diagnostics: the hash of the program of `pipeline` translated as `t`.
#[cfg(feature = "diagnostics")]
fn program_of(pipeline: usize, t: &crate::pipeline::Translated) -> String {
    crate::pipeline::host_pipeline(pipeline as This)
        .and_then(|p| p.stages.iter().find(|s| std::ptr::eq(s.translated(), t)))
        .map_or_else(|| "?".to_owned(), |s| s.shader.hash.to_string())
}

/// Draws recorded on the host GPU since the last frame line.
static DRAWN: AtomicU64 = AtomicU64::new(0);

/// Draws run on the host so far.
pub(crate) fn drawn() -> u64 {
    DRAWN.load(Ordering::Relaxed)
}

/// The draws traced since the last present (diagnostics builds, with
/// debug logging for this module): logged when the frame comes out black.
#[cfg(feature = "diagnostics")]
static FRAME: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

/// The draws traced since the last call.
#[cfg(feature = "diagnostics")]
pub(crate) fn take_frame() -> Vec<String> {
    std::mem::take(&mut *FRAME.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Draws, mesh dispatches and dispatches recorded but not run on the host
/// (no host pipeline) since the last call.
pub(crate) fn take_dropped() -> u64 {
    DROPPED.swap(0, Ordering::Relaxed)
}

/// Draws and dispatches dropped since the last [`take_dropped`].
pub(crate) fn dropped_now() -> u64 {
    DROPPED.load(Ordering::Relaxed)
}
/// A root SRV's dynamic slot in a list, and the host copy it shows.
type RootSlot = (u32, Option<std::sync::Arc<crate::shadow::Shadow>>);

/// Buffer views of the heap whose slot showed another host buffer than
/// the copy the pass brought up to date for them, since the start
/// (diagnostics; for the memory line). It stays 0 while the pass and the
/// slots agree.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_VIEWS_ELSEWHERE: AtomicU64 = AtomicU64::new(0);
/// Draws that recorded their vertex buffers or index buffer on the host
/// list, and draws that found both as recorded ([`State::input_buffers`]).
#[cfg(feature = "diagnostics")]
static INPUT_SETS: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// The diagnostics report's line of [`INPUT_SETS`].
#[cfg(feature = "diagnostics")]
pub(crate) fn input_report(frames: f64) {
    let n = |k: usize| INPUT_SETS[k].swap(0, Ordering::Relaxed) as f64 / frames;
    tracing::debug!(
        "vertex and index buffers per frame: draws that recorded them on their host list {:.0}, draws that found them as \
         recorded {:.0}",
        n(0),
        n(1)
    );
}
/// Passes over the view heap's buffer views for shaders that pick them by
/// index ([`State::heap_buffers`]), and the microseconds they took.
pub(crate) static HEAP_BUFFER_PASSES: AtomicU64 = AtomicU64::new(0);
pub(crate) static HEAP_BUFFER_MICROS: AtomicU64 = AtomicU64::new(0);
/// Buffer views the pass looked at, and the host copies it refreshed.
pub(crate) static HEAP_PASS_VIEWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Of the views looked at, by what named them: the slot was written; a
/// release ended its view; the host copies of its memory changed; a pass
/// over every slot (a heap's first, or after more releases or changes than
/// their logs keep); in a diagnostics build, the sweep's share
/// (`SWEEP_PASSES`).
pub(crate) static HEAP_PASS_WHY: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// What the sweep's looks found that none of the events had named
/// ([`Picks::unheard`]): a view that had ended; a view whose memory has no
/// copy any more; a copy where there was none; another copy; another range
/// of the same copy. While these stay 0 the events name every slot whose
/// answer changes, and the sweep finds nothing.
#[cfg(feature = "diagnostics")]
pub(crate) static HEAP_SWEEP_FOUND: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Passes in which the sweep comes round to every buffer view of the heap
/// once.
#[cfg(feature = "diagnostics")]
const SWEEP_PASSES: usize = 16;

/// What the pass over the buffer views shaders pick by index
/// ([`State::heap_buffers`]) keeps of a title slot from pass to pass.
struct Picked {
    /// The host copy the slot's view reads and the range `[from, to)` it
    /// reads there; none while its memory has no copy.
    copy: Option<(std::sync::Arc<crate::shadow::Shadow>, u64, u64)>,
    /// The title memory whose host copies decide `copy`
    /// (`descriptor::host::buffer_copy_watched`).
    watch: (u64, u64),
    /// The view table's entry the slot's record names, if it names one.
    entry: Option<u32>,
}

/// The pass's slots of one host heap, with what names the ones to look at
/// again: a release by the entry of the view it ends, a change of host
/// copies by the memory it is told for.
/// Compact inline set of up to 7 descriptor slot indices, spilling to a
/// `BTreeSet<u32>` only when a watched range exceeds 7 slots.
enum WatchSlots {
    Inline { len: u8, items: [u32; 7] },
    Many(std::collections::BTreeSet<u32>),
}

impl Default for WatchSlots {
    fn default() -> Self {
        Self::Inline { len: 0, items: [0; 7] }
    }
}

impl WatchSlots {
    fn insert(&mut self, slot: u32) {
        match self {
            Self::Inline { len, items } => {
                let n = *len as usize;
                if items[..n].contains(&slot) {
                    return;
                }
                if n < items.len() {
                    items[n] = slot;
                    *len += 1;
                } else {
                    let mut set: std::collections::BTreeSet<u32> = items.iter().copied().collect();
                    set.insert(slot);
                    *self = Self::Many(set);
                }
            }
            Self::Many(set) => {
                set.insert(slot);
            }
        }
    }

    fn remove(&mut self, slot: &u32) {
        match self {
            Self::Inline { len, items } => {
                let n = *len as usize;
                if let Some(pos) = items[..n].iter().position(|x| x == slot) {
                    items[pos] = items[n - 1];
                    *len -= 1;
                }
            }
            Self::Many(set) => {
                set.remove(slot);
            }
        }
    }

    fn is_empty(&self) -> bool {
        match self {
            Self::Inline { len, .. } => *len == 0,
            Self::Many(set) => set.is_empty(),
        }
    }

    fn extend_into(&self, out: &mut Vec<u32>) {
        match self {
            Self::Inline { len, items } => out.extend_from_slice(&items[..*len as usize]),
            Self::Many(set) => out.extend(set.iter().copied()),
        }
    }
}

/// The slots of each watched range.
#[derive(Default)]
struct Picks {
    passes: u64,
    /// The counts of copy changes (`descriptor::stage::seq`) and of ended
    /// views (`descriptor::ended_count`) the last pass began at.
    seq: u64,
    ended: u64,
    /// Where the sweep's next share begins.
    #[cfg(feature = "diagnostics")]
    cursor: u32,
    slots: crate::host::FastMap<u32, Picked>,
    /// (entry, slot) of the slots whose record names a table entry.
    by_entry: std::collections::BTreeSet<(u32, u32)>,
    /// The slots of each watched range.
    by_watch: crate::host::FastMap<(u64, u64), WatchSlots>,
    /// Per host copy that slots' views read (by the copy's address): what
    /// they read of it ([`Span`]). Kept as slots are taken and put: a pass
    /// refreshes each copy over the span its views cover, and working the
    /// spans out from every slot at every pass was most of the pass (some
    /// 80,000 slots for 6,400 copies, each hashed into a map made anew).
    spans: crate::host::FastMap<usize, Span>,
    /// The slots whose view reads a copy.
    views: u32,
    /// Shared immutable snapshot of `only_held` host copies for `HostList::defer_heap_views`.
    held_snapshot: Option<std::sync::Arc<crate::host::HeldSnapshot>>,
    held_dirty: bool,
}

/// The views of [`Picks`]' slots that read one host copy: where they begin
/// and end in title memory, each with the number of views there. The span
/// they cover is from the lowest beginning to the highest end.
struct Span {
    shadow: std::sync::Arc<crate::shadow::Shadow>,
    from: std::collections::BTreeMap<u64, u32>,
    to: std::collections::BTreeMap<u64, u32>,
    min_from: u64,
    max_to: u64,
    last_whole_frame: u64,
    only_held: bool,
    unwatched: bool,
}

impl Picks {
    fn held_snapshot(&mut self) -> Option<std::sync::Arc<crate::host::HeldSnapshot>> {
        if self.held_dirty {
            self.held_dirty = false;
            let shadows: Vec<std::sync::Arc<crate::shadow::Shadow>> =
                self.spans.values().filter(|s| s.only_held).map(|s| s.shadow.clone()).collect();
            self.held_snapshot = if shadows.is_empty() {
                None
            } else {
                Some(std::sync::Arc::new(crate::host::HeldSnapshot::from_shadows(shadows)))
            };
        }
        self.held_snapshot.clone()
    }

    fn take(&mut self, slot: u32) -> Option<Picked> {
        let was = self.slots.remove(&slot)?;
        if let Some(entry) = was.entry {
            self.by_entry.remove(&(entry, slot));
        }
        if let Some((shadow, from, to)) = &was.copy {
            let key = std::sync::Arc::as_ptr(shadow) as usize;
            if let Some(span) = self.spans.get_mut(&key) {
                for (ends, at) in [(&mut span.from, from), (&mut span.to, to)] {
                    if let Some(n) = ends.get_mut(at) {
                        *n -= 1;
                        if *n == 0 {
                            ends.remove(at);
                        }
                    }
                }
                if span.from.is_empty() {
                    if span.only_held {
                        self.held_dirty = true;
                    }
                    self.spans.remove(&key);
                } else {
                    span.min_from = *span.from.keys().next().unwrap_or(&0);
                    span.max_to = *span.to.keys().next_back().unwrap_or(&0);
                }
                self.views -= 1;
            }
        }
        if let Some(at) = self.by_watch.get_mut(&was.watch) {
            at.remove(&slot);
            if at.is_empty() {
                self.by_watch.remove(&was.watch);
            }
        }
        Some(was)
    }

    fn put(&mut self, slot: u32, picked: Picked) {
        if let Some(entry) = picked.entry {
            self.by_entry.insert((entry, slot));
        }
        if let Some((shadow, from, to)) = &picked.copy {
            let key = std::sync::Arc::as_ptr(shadow) as usize;
            let held_dirty = &mut self.held_dirty;
            let span = self.spans.entry(key).or_insert_with(|| {
                let only_held = shadow.only_held();
                let unwatched = only_held || shadow.unwatched();
                if only_held {
                    *held_dirty = true;
                }
                Span {
                    shadow: shadow.clone(),
                    from: Default::default(),
                    to: Default::default(),
                    min_from: *from,
                    max_to: *to,
                    last_whole_frame: u64::MAX,
                    only_held,
                    unwatched,
                }
            });
            *span.from.entry(*from).or_default() += 1;
            *span.to.entry(*to).or_default() += 1;
            if *from < span.min_from {
                span.min_from = *from;
            }
            if *to > span.max_to {
                span.max_to = *to;
            }
            self.views += 1;
        }
        self.by_watch.entry(picked.watch).or_default().insert(slot);
        self.slots.insert(slot, picked);
    }

    /// What a look at a slot no event named found changed, as an index of
    /// [`HEAP_SWEEP_FOUND`]: `before` and `now` what was kept of the slot
    /// and what is, `alive` whether its record names a view now.
    #[cfg(feature = "diagnostics")]
    fn unheard(before: Option<&Picked>, alive: bool, now: Option<&Picked>) -> Option<usize> {
        let had = before.and_then(|p| p.copy.as_ref());
        let has = now.and_then(|p| p.copy.as_ref());
        match (had, has) {
            (_, None) if before.is_some() && !alive => Some(0),
            (Some(_), None) => Some(1),
            (None, Some(_)) => Some(2),
            (Some(a), Some(b)) if !std::sync::Arc::ptr_eq(&a.0, &b.0) => Some(3),
            (Some(a), Some(b)) if (a.1, a.2) != (b.1, b.2) => Some(4),
            _ => None,
        }
    }
}

/// `ranges` in order, those that meet joined.
fn joined(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// Whether one of the ranges of [`joined`] meets `[start, end)`.
fn meets(joined: &[(u64, u64)], (start, end): (u64, u64)) -> bool {
    // The first that ends past `start`: they are apart, so in order by
    // their ends too.
    let k = joined.partition_point(|r| r.1 <= start);
    joined.get(k).is_some_and(|r| r.0 < end)
}
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Marks the last traced draw as not run on the host.
#[cfg(feature = "diagnostics")]
fn dropped(pipeline: usize) {
    crate::pipeline::note_drop(pipeline as This);
    if let Some(last) = FRAME.lock().unwrap_or_else(|e| e.into_inner()).last_mut() {
        last.push_str(" DROPPED");
    }
}

/// Dispatches run on the host so far.
static DISPATCHED: AtomicU64 = AtomicU64::new(0);

pub(crate) fn dispatched() -> u64 {
    DISPATCHED.load(Ordering::Relaxed)
}

/// The host address of a root constant buffer view: its buffer's host
/// copy, or for a constant buffer not 256-byte aligned there (the console
/// needs 16) a copy in upload memory.
/// shortcut: a root view has no size; constant buffers are taken as 64 KiB
/// (cut at their buffer's end).
///
/// `size`: what the engine's setter stored for the view (0: nothing).
fn root_view(
    list: &HostList,
    memo: &mut Memo,
    root_fills: &mut RootFillCache,
    root_view_cache: &mut RootViewCache,
    rv_epoch: ((u64, u64), u64, u64, u64),
    address: u64,
    size: u64,
    promoted: bool,
    graphics: bool,
) -> Option<u64> {
    // A root view at a null address: a buffer of zeros, what a null view
    // reads, and no copy of the memory from 0 on.
    if crate::shadow::in_null_page(address) {
        let gpu = crate::shadow::zeros()?;
        if graphics && larp_shader::emit::gfx_cbvs_report() {
            note_gfx_cbv(gpu, gpu, true);
        }
        return Some(gpu);
    }
    if let Some(gpu) = root_view_cache.get(rv_epoch, address, size) {
        if promoted {
            note_table_cbv_stat(2);
        }
        if graphics && larp_shader::emit::gfx_cbvs_report() {
            let resolved = if larp_shader::emit::gfx_cbvs_verify() {
                memo.find(address, 1, Asker::RootCbv).map(|shadow| shadow.gpu(address))
            } else {
                Some(gpu)
            };
            note_gfx_cbv(gpu, resolved.unwrap_or(0), resolved.is_some());
        }
        return Some(gpu);
    }
    let shadow = memo.find(address, 1, Asker::RootCbv)?;
    let left = shadow.left(address).min(1 << 16);
    let len = if size != 0 { size.min(left) } else { left };
    let gpu = shadow.gpu(address);
    // Who asks: with the engine's size, it is what the reader may read.
    let ask = if size != 0 { Ask::sized(Who::RootCbv, size) } else { Ask::sizeless(Who::RootCbv) };
    if gpu % 256 == 0 {
        shadow.refresh(list, address, len, ask);
        root_view_cache.insert(rv_epoch, address, size, gpu);
        if graphics && larp_shader::emit::gfx_cbvs_report() {
            let expected = shadow.offset_in(address).map(|offset| unsafe { shadow.buffer.GetGPUVirtualAddress() } + offset);
            note_gfx_cbv(gpu, expected.unwrap_or(0), expected.is_some() && shadow.left(address) >= len);
        }
        return Some(gpu);
    }
    // Memory the GPU owns: from its host copy, on the card where the list
    // stands.
    if shadow.owned() {
        shadow.refresh(list, address, len, ask);
        let copied = if graphics && larp_shader::emit::gfx_cbvs_verify() {
            list.card_constants_at(&shadow, address, len).map(|(buffer, offset)| {
                // SAFETY: a buffer the list holds.
                (unsafe { buffer.GetGPUVirtualAddress() }) + offset
            })
        } else {
            list.card_constants(&shadow, address, len)
        };
        if let Some(gpu) = copied {
            crate::host::CARD_CONSTANTS[6].fetch_add(1, Ordering::Relaxed);
            if promoted {
                TABLE_CBV_STATS[3].fetch_add(1, Ordering::Relaxed);
            }
            if graphics && larp_shader::emit::gfx_cbvs_report() {
                note_gfx_cbv(gpu, gpu, len <= left);
            }
            return Some(gpu);
        }
        crate::regions::refused(crate::regions::Refused::Constants, address as usize, len as usize);
    }
    let cacheable = !crate::pieces::holds(address, 1);
    let fill_key = list.refresh_key();
    if cacheable
        && let Some(gpu) = root_fills.get(fill_key, address, len)
    {
        if promoted {
            note_table_cbv_stat(2);
        }
        if graphics && larp_shader::emit::gfx_cbvs_report() {
            note_gfx_cbv(gpu, gpu, len <= left);
        }
        return Some(gpu);
    }
    let mut checked = false;
    let (gpu, to) = if graphics && larp_shader::emit::gfx_cbvs_verify() {
        let (buffer, offset, gpu, to) = list.scratch_view(len)?;
        // SAFETY: a buffer the list holds.
        let resolved = unsafe { buffer.GetGPUVirtualAddress() } + offset;
        note_gfx_cbv(gpu, resolved, len <= left);
        checked = true;
        (gpu, to)
    } else {
        list.scratch(len)?
    };
    list.defer_fill(to, address as *const u8, len as usize, crate::host::StepFrom::FillRoot);
    if promoted {
        TABLE_CBV_STATS[4].fetch_add(1, Ordering::Relaxed);
        TABLE_CBV_STATS[5].fetch_add(len, Ordering::Relaxed);
    }
    if cacheable {
        root_fills.insert(fill_key, address, len, gpu);
    }
    if graphics && !checked && larp_shader::emit::gfx_cbvs_report() {
        note_gfx_cbv(gpu, gpu, len <= left);
    }
    Some(gpu)
}

/// The user-data dword `USER_VIEW_BIAS` of the root view at `slot` of
/// `roots`: the bytes it begins past 16 in the host copy `find` gives for
/// its address (`State::root_uav`, `State::root_srv`), or in a block
/// of `blocks` the list handed out (on 16 bytes in title memory and in the
/// list's upload memory alike).
/// shortcut: found again here, not taken from the list's slot.
fn view_bias(
    roots: &[Root],
    blocks: &[UploadBlock],
    slot: u8,
    find: impl FnOnce(u64) -> Option<std::sync::Arc<crate::shadow::Shadow>>,
) -> u32 {
    let Some(&Root::View(address, _)) = roots.get(usize::from(slot)) else {
        return 0;
    };
    if blocks.iter().any(|b| b.start <= address && address - b.start < b.len) {
        return (address & 15) as u32;
    }
    find(address).map_or(0, |s| {
        // SAFETY: a live buffer.
        let base = unsafe { s.buffer.GetGPUVirtualAddress() };
        ((s.gpu(address) - base) & 15) as u32
    })
}

/// Brings a root shader resource view at `address` in `shadow` up to date
/// for a draw: with a `size` from the engine's setter (`crate::rootsize`)
/// that many bytes, copied whole at submission with nothing asked of the
/// guards (`Shadow::refresh_exact`); without one `len` bytes from there,
/// as root views always were. Counted either way (diagnostics).
fn refresh_root_srv(list: &HostList, shadow: &std::sync::Arc<crate::shadow::Shadow>, address: u64, size: u64, len: u64) {
    let left = shadow.left(address);
    if size != 0 {
        let len = size.min(left);
        #[cfg(feature = "diagnostics")]
        {
            crate::rootsize::used(false, address, size, len, left);
            crate::finals::view_bound(address as usize, len as usize);
        }
        shadow.refresh_exact(list, address, len, Ask::sized(Who::RootSrvSized, size));
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::rootsize::used(false, address, size, len, left);
    shadow.refresh(list, address, len, Ask::sizeless(Who::RootSrv));
}

/// Binds host address `gpu` as the root SRV at `param`, or with none the
/// buffer of zeros (`crate::shadow::zeros`): what a null view reads. False
/// if there is nothing to bind.
fn root_srv_at(sent: &mut Sent, list: &HostList, gpu: Option<u64>, param: u32, compute: bool) -> bool {
    let Some(gpu) = gpu.or_else(crate::shadow::zeros) else {
        return false;
    };
    // SAFETY: an open list; the address is in a buffer the list holds, or
    // in the buffer of zeros, which lives as long as the process.
    unsafe { sent.set(list, compute, param, Arg::Srv, gpu) };
    true
}

/// A kind of root argument a bind sends a host list ([`Sent`]).
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
enum Arg {
    Srv = 1,
    Cbv,
    Uav,
    Table,
    Constants,
}

/// One root parameter's argument as the host list has it.
#[derive(Default)]
struct Had {
    /// 0 while not known, else the [`Arg`].
    kind: u8,
    /// A view's address or a table's handle.
    value: u64,
    /// A block of constants.
    words: Vec<u32>,
}

/// The root arguments the host list has, by bind point (graphics, compute)
/// and root parameter, as the binds sent them under the root signature set
/// there ([`State::host_roots`]): a bind sends an argument only if it is
/// another than the list has. A list keeps its root arguments from draw to
/// draw while the root signature stays, and vkd3d-proton does not compare
/// them: every set marks its parameter dirty, and the next draw sends the
/// driver what is dirty (the constants, the tables' offsets, the root
/// descriptors), equal or not.
///
/// Known from the root signature's set on ([`Sent::begin`]). Whatever else
/// sets root arguments on the list, a pass of the layer's, sets its own
/// root signature for them, after which the next bind sets the pipeline's
/// again (`State::host_compute_lost`, `State::set_again`). A dword written
/// alone into a block of constants leaves the block not known
/// ([`Sent::forget`]).
#[derive(Default)]
struct Sent {
    had: [Vec<Had>; 2],
    /// Root parameters set this draw (`LARP_TABLE_REUSE`'s host-call line).
    roots: u32,
    /// Hash of the root tables, of the root views and of the root constants
    /// set since the list began: the run classifier's fixed and varying parts.
    tables: u64,
    views: u64,
    constants: u64,
}

#[inline]
fn root_mix(param: u32, value: u64) -> u64 {
    (u64::from(param) | 1 << 32).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ value.rotate_left(17)
}

impl Sent {
    /// A root signature was set at the bind point: none of its arguments is
    /// known.
    fn begin(&mut self, compute: bool) {
        self.had[usize::from(compute)].iter_mut().for_each(|h| h.kind = 0);
    }

    fn forget(&mut self, compute: bool, param: u32) {
        if let Some(h) = self.had[usize::from(compute)].get_mut(param as usize) {
            h.kind = 0;
        }
    }

    fn at(&mut self, compute: bool, param: u32) -> &mut Had {
        let had = &mut self.had[usize::from(compute)];
        if had.len() <= param as usize {
            had.resize_with(param as usize + 1, Had::default);
        }
        &mut had[param as usize]
    }

    /// Sets the view at address `value`, or the table at handle `value`, at
    /// root parameter `param`, unless the list has it there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; the address is
    /// in memory that lives until the list has run, the handle in the bound
    /// heap.
    unsafe fn set(&mut self, list: &HostList, compute: bool, param: u32, kind: Arg, value: u64) {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Roots);
        use crate::tablefill::{N, add};
        let table = kind == Arg::Table;
        let had = self.at(compute, param);
        if (had.kind, had.value) == (kind as u8, value) {
            add(if table { N::RootTablesSame } else { N::RootViewsSame }, 1);
            crate::hostcalls::skip(if table { crate::hostcalls::Call::RootTable } else { crate::hostcalls::Call::RootView });
            return;
        }
        (had.kind, had.value) = (kind as u8, value);
        add(if table { N::RootTables } else { N::RootViews }, 1);
        let mixed = root_mix(param, value);
        if table {
            self.tables = self.tables.rotate_left(9) ^ mixed;
        } else {
            self.views = self.views.rotate_left(9) ^ mixed;
        }
        self.roots += 1;
        let _t = crate::hostcalls::issue(if table { crate::hostcalls::Call::RootTable } else { crate::hostcalls::Call::RootView });
        let l = &list.list;
        // SAFETY: the caller's.
        unsafe {
            match (kind, compute) {
                (Arg::Srv, false) => l.SetGraphicsRootShaderResourceView(param, value),
                (Arg::Srv, true) => l.SetComputeRootShaderResourceView(param, value),
                (Arg::Cbv, false) => l.SetGraphicsRootConstantBufferView(param, value),
                (Arg::Cbv, true) => l.SetComputeRootConstantBufferView(param, value),
                (Arg::Uav, false) => l.SetGraphicsRootUnorderedAccessView(param, value),
                (Arg::Uav, true) => l.SetComputeRootUnorderedAccessView(param, value),
                (Arg::Table, false) => l.SetGraphicsRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Table, true) => l.SetComputeRootDescriptorTable(param, D3D12_GPU_DESCRIPTOR_HANDLE { ptr: value }),
                (Arg::Constants, _) => unreachable!("constants use Sent::constants"),
            }
        }
    }

    fn update_constants(&mut self, compute: bool, param: u32, values: &[u32]) -> std::ops::Range<usize> {
        let had = self.at(compute, param);
        let previous = (had.kind == Arg::Constants as u8).then_some(had.words.as_slice());
        let range = constant_span(previous, values);
        if range.is_empty() {
            return range;
        }
        had.kind = Arg::Constants as u8;
        if had.words.len() == values.len() {
            had.words[range.clone()].copy_from_slice(&values[range.clone()]);
        } else {
            had.words.clear();
            had.words.extend_from_slice(values);
        }
        range
    }

    /// Sets the constants `values`, the whole of root parameter `param`,
    /// unless the list has them there.
    ///
    /// # Safety
    /// An open list with the root signature of `param` set; `values` covers
    /// the parameter.
    unsafe fn constants(&mut self, list: &HostList, compute: bool, param: u32, values: &[u32]) {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Roots);
        use crate::tablefill::{N, add};
        let range = self.update_constants(compute, param, values);
        if range.is_empty() {
            add(N::RootConstantsSame, 1);
            crate::hostcalls::skip(crate::hostcalls::Call::RootConstants);
            return;
        }
        let changed = &values[range.clone()];
        add(N::RootConstants, 1);
        let words: u64 = changed.iter().fold(u64::from(param), |h, &w| h.rotate_left(7) ^ u64::from(w));
        self.constants = self.constants.rotate_left(9) ^ words;
        self.roots += 1;
        let _t = crate::hostcalls::issue(crate::hostcalls::Call::RootConstants);
        let (l, count, offset) = (&list.list, changed.len() as u32, range.start as u32);
        // SAFETY: the caller's.
        unsafe {
            if compute {
                l.SetComputeRoot32BitConstants(param, count, changed.as_ptr().cast(), offset);
            } else {
                l.SetGraphicsRoot32BitConstants(param, count, changed.as_ptr().cast(), offset);
            }
        }
    }
}

fn constant_span(old: Option<&[u32]>, new: &[u32]) -> std::ops::Range<usize> {
    let Some(old) = old.filter(|v| v.len() == new.len()) else {
        return 0..new.len();
    };
    let Some(first) = old.iter().zip(new).position(|(a, b)| a != b) else {
        return 0..0;
    };
    let last = old.iter().zip(new).rposition(|(a, b)| a != b).unwrap();
    first..last + 1
}

#[cfg(test)]
mod constant_span_tests {
    use super::{Sent, constant_span};

    #[test]
    fn changes_and_invalidation() {
        let mut sent = Sent::default();
        let a = [1, 2, 3, 4, 5];
        let b = [1, 7, 3, 8, 5];
        assert_eq!(sent.update_constants(false, 0, &a), 0..5);
        assert_eq!(sent.update_constants(true, 0, &a), 0..5);
        assert_eq!(sent.update_constants(false, 0, &b), 1..4);
        assert_eq!(sent.update_constants(false, 0, &b), 0..0);
        sent.forget(false, 0);
        assert_eq!(sent.update_constants(false, 0, &b), 0..5);
        sent.begin(true);
        assert_eq!(sent.update_constants(true, 0, &a), 0..5);
        assert_eq!(sent.update_constants(false, 0, &b), 0..0);
        assert_eq!(constant_span(Some(&a[..2]), &a), 0..5);
        assert_eq!(constant_span(None, &a), 0..5);
    }

    #[test]
    fn changed_range_reconstructs_values() {
        let mut seed = 23u64;
        for len in 1..=64 {
            let mut old = vec![0; len];
            for i in 0..500 {
                let mut new = old.clone();
                for _ in 0..i % 9 {
                    seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
                    new[(seed >> 32) as usize % len] = seed as u32;
                }
                let range = constant_span((i % 13 != 0).then_some(old.as_slice()), &new);
                old[range.clone()].copy_from_slice(&new[range]);
                assert_eq!(old, new);
            }
        }
    }
}

macro_rules! once {
    ($($arg:tt)*) => {{
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!($($arg)*));
    }};
}

fn set(roots: &mut Vec<Root>, slot: u32, root: Root) {
    let slot = slot as usize;
    if roots.len() <= slot {
        roots.resize(slot + 1, Root::None);
    }
    roots[slot] = root;
}

impl State {
    /// The state is about to be used by a title call: a state a submission
    /// detached and nothing has reset is cleared first, as `detach` once did
    /// at the submission itself.
    #[inline]
    pub(crate) fn settle_detached(&mut self) {
        if self.needs_clear {
            self.clear_inner();
        }
    }

    pub(crate) fn reset(&mut self, pipeline: This) {
        if self.needs_clear {
            // Detached: the dynamic slots went with the submission
            // ([`RetainedState`]); what is left is cleared here, once.
            self.clear_inner();
        } else {
            self.clear();
        }
        self.pipeline = pipeline as usize;
    }

    /// What dropping it and taking `State::default()` did, keeping the
    /// containers' capacity (`crate::host::Reuse`): the dynamic slots given
    /// back first, as [`Drop`] does, then each field in the order of its
    /// declaration, the order they were dropped in (what the slots showed,
    /// `held`, the state's place in the order of lists and the root slots'
    /// copies, goes after the slots).
    /// Detaches only the compact lifetimes needed while a submitted recording
    /// runs on the GPU (`RetainedState`: `dynamic`, `held`, `live`), keeping
    /// `State` and all its container capacities resident on `list::List`.
    pub(crate) fn detach(&mut self) -> RetainedState {
        let retained = RetainedState {
            dynamic: std::mem::take(&mut self.dynamic),
            _held: std::mem::take(&mut self.held),
            _live: std::mem::take(&mut self.live),
        };
        // The Arcs of host copies are given back at the submission as before
        // (a copy is retired after the submissions that name it have run;
        // the rest of the clearing is left to the list's reset).
        self.input_copies.clear();
        self.needs_clear = true;
        retained
    }

    /// Resets every field to its default while keeping container capacities.
    pub(crate) fn clear(&mut self) {
        for &(heap, first, n) in self.dynamic.iter() {
            crate::descriptor::release_dynamic(heap, first, n);
        }
        self.clear_inner();
    }

    fn clear_inner(&mut self) {
        use crate::host::Reuse;
        let State {
            pipeline,
            scratch_twins,
            scratch_viewed,
            scratch_kinds,
            heaps,
            graphics,
            compute,
            vertex,
            index,
            targets,
            depth,
            targets_key,
            depth_state,
            targets_noted,
            topology,
            topology_set,
            target_handles,
            depth_handle,
            targets_set,
            target_views,
            depth_view,
            viewports,
            scissors,
            blend,
            stencil,
            depth_bounds,
            quad_mask,
            quad_classed,
            quad_bits,
            #[cfg(feature = "diagnostics")]
            quad_unused,
            #[cfg(feature = "diagnostics")]
            views,
            host_pipeline,
            pso_prev,
            used_wrappers,
            host_depth_bias,
            host_roots,
            sent: _,
            host_heaps,
            heap_tables,
            fast_tables,
            dynamic,
            held,
            live,
            seen,
            root_uav_slots,
            table_slots,
            persistent,
            lent: _,
            singles,
            list_views,
            tables_gone,
            upload_blocks,
            part,
            scratch,
            memo,
            fed_held_list,
            root_fills,
            root_view_cache,
            input_vertex,
            input_index,
            host_ia_list,
            host_vb: _,
            host_vb_count,
            host_ib,
            input_copies,
            vertex_set_mask,
            last_list_view,
            byte_views,
            own_cache_list,
            own_table_cache,
            built_version: _,
            kept_psos,
            needs_clear,
            clear_gen,
        } = self;
        *pipeline = 0;
        scratch_twins.clear();
        scratch_viewed.clear();
        scratch_kinds.clear();
        *heaps = [0; 2];
        graphics.reuse();
        compute.reuse();
        let mut mask = *vertex_set_mask;
        while mask != 0 {
            let slot = mask.trailing_zeros() as usize;
            vertex[slot] = VertexView::default();
            mask &= mask - 1;
        }
        *vertex_set_mask = 0;
        *index = IndexView::default();
        targets.reuse();
        *depth = 0;
        *targets_key = 0;
        *depth_state = 0;
        *targets_noted = None;
        *topology = 0;
        *topology_set = false;
        target_handles.reuse();
        *depth_handle = 0;
        *targets_set = false;
        target_views.reuse();
        *depth_view = None;
        viewports.reuse();
        scissors.reuse();
        *blend = None;
        *stencil = None;
        *depth_bounds = None;
        *quad_mask = None;
        *quad_classed = None;
        *quad_bits = 0;
        #[cfg(feature = "diagnostics")]
        {
            *quad_unused = false;
        }
        #[cfg(feature = "diagnostics")]
        views.reuse();
        *host_pipeline = 0;
        *pso_prev = Default::default();
        *used_wrappers = Default::default();
        *host_depth_bias = None;
        *host_roots = [0; 2];
        *host_heaps = [0; 2];
        *heap_tables = [(0, 0); 3];
        *fast_tables = Default::default();
        dynamic.reuse();
        held.reuse();
        live.end();
        seen.clear();
        root_uav_slots.reuse();
        // (Kept with their vectors' room: a list reset forgets them.)
        // O(1): every slot of an earlier count reads as forgotten
        // ([`SlotTable::sync`]); on a wrap they are all forgotten once.
        let (next_gen, wrapped) = clear_gen.overflowing_add(1);
        if wrapped {
            for slot in table_slots.iter_mut().flatten() {
                slot.forget();
                slot.table_gen = 0;
            }
        }
        *clear_gen = next_gen;
        persistent.iter_mut().for_each(|b| b.made = false);
        singles.0 = 0;
        singles.1.reuse();
        list_views.reuse();
        *tables_gone = false;
        upload_blocks.reuse();
        *part = 0;
        scratch.clear();
        memo.clear();
        *fed_held_list = 0;
        root_fills.clear();
        root_view_cache.clear();
        *input_vertex = None;
        *input_index = None;
        *host_ia_list = 0;
        *host_vb_count = 0;
        *host_ib = None;
        input_copies.clear();
        *last_list_view = (0, 0, 0);
        byte_views.clear();
        *own_cache_list = 0;
        own_table_cache.clear();
        kept_psos.clear();
        *needs_clear = false;
    }

    /// The list handed `[at, at + len)` out to the title (`list.rs`,
    /// `allocate_upload`).
    pub(crate) fn upload_block(&mut self, at: u64, len: u64) {
        if len > 0 {
            self.upload_blocks.push(UploadBlock { start: at, len, copy: None });
        }
    }

    /// Whether `address` lies in a block the list handed out.
    fn in_upload_block(&self, address: u64) -> bool {
        self.upload_blocks.iter().any(|b| b.start <= address && address - b.start < b.len)
    }

    /// For a root view at `address` inside a block the list handed out:
    /// the buffer of `list`'s upload memory that holds the block's bytes,
    /// the offset of `address` there, its host GPU address and the bytes
    /// of the block from there on. The bytes are filled when the list is
    /// submitted, once per block and host list.
    fn upload_view(&mut self, list: &HostList, address: u64) -> Option<(ID3D12Resource, u64, u64, u64)> {
        let block = self.upload_blocks.iter_mut().find(|b| b.start <= address && address - b.start < b.len)?;
        if block.copy.is_none() {
            let (buffer, offset, gpu, to) = list.scratch_view(block.len)?;
            list.defer_fill(to, block.start as *const u8, block.len as usize, crate::host::StepFrom::FillUpload);
            block.copy = Some((buffer.to_owned(), offset, gpu));
        }
        let (buffer, offset, gpu) = block.copy.as_ref()?;
        let into = address - block.start;
        #[cfg(feature = "diagnostics")]
        {
            UPLOAD_VIEWS[0].fetch_add(1, Ordering::Relaxed);
            UPLOAD_VIEWS[1].fetch_add(block.len - into, Ordering::Relaxed);
        }
        Some((buffer.clone(), offset + into, gpu + into, block.len - into))
    }

    /// The title's topology; console-only ones become host lists (see
    /// [`crate::primitive`]).
    pub(crate) fn set_topology(&mut self, list: &HostList, topology: u32) {
        if self.topology_set && self.topology == topology {
            crate::hostcalls::skip(crate::hostcalls::Call::IaTopology);
            return;
        }
        self.topology = topology;
        self.topology_set = true;
        emit_topology(list, topology);
    }

    /// `LARP_RT_BUILD_QUEUE` (`crate::rt::buildq`): whether the pipeline set now has a stage
    /// that reads host ray-tracing structures (traces them, or picks them from the view heap).
    pub(crate) fn traces_structures(&self) -> bool {
        crate::pipeline::host_pipeline(self.pipeline as This)
            .is_some_and(|p| p.stages.iter().any(|s| s.heap_structures || s.plan.structures))
    }

    pub(crate) fn set_pipeline(&mut self, pipeline: This) {
        self.pipeline = pipeline as usize;
        // A pipeline set puts its own sample mask back on the four pixels of
        // the quad.
        #[cfg(feature = "diagnostics")]
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::ResetUnused, 1);
        }
        self.quad_mask = None;
        self.quad_classed = None;
    }

    /// The title's quad sample mask (slot 142, vt+0x470): sixteen bits of
    /// sample enables for each pixel of a 2 x 2 quad, from the low bits up the
    /// pixels at (x even, y even), (x odd, y even), (x even, y odd) and (x odd,
    /// y odd) of the window. In place of the pipeline's sample mask until the
    /// next pipeline set. (The order of the four is inferred from the
    /// hardware's layout of these masks, not read in code.)
    pub(crate) fn set_quad_mask(&mut self, mask: u64) {
        self.quad_mask = Some(mask);
        self.quad_classed = None;
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Set, 1);
            if mask != u64::MAX {
                quad_count(QuadN::SetOther, 1);
                self.quad_unused = true;
            }
            quad_value_seen(mask);
        }
    }

    /// What the quad sample mask does to a draw with `p`.
    fn quad_class(&mut self, p: &HostPipeline) -> Quad {
        let Some(mask) = self.quad_mask else {
            return Quad::Whole;
        };
        // The mask and the pipeline's samples and sample mask say it all: kept
        // until the title sets either.
        let key = std::ptr::from_ref(p) as usize;
        if let Some((k, class)) = self.quad_classed
            && k == key
        {
            return class;
        }
        let class = Self::quad_class_of(mask, p);
        self.quad_classed = Some((key, class));
        class
    }

    fn quad_class_of(mask: u64, p: &HostPipeline) -> Quad {
        // Only the target's samples count: bit 0 alone for one sample.
        let all = if p.samples >= 16 { 0xffff } else { (1u32 << p.samples) - 1 };
        let fields = [0, 1, 2, 3].map(|i| (mask >> (16 * i)) as u32 & all);
        if fields.iter().all(|&f| f == p.sample_mask & all) {
            return Quad::Whole;
        }
        let pixels = fields.iter().enumerate().fold(0, |b, (i, &f)| b | u32::from(f != 0) << i);
        Quad::Pixels(pixels, fields.iter().any(|&f| f != 0 && f != all))
    }

    /// A draw with the bound pipeline whose quad sample mask enables no pixel
    /// and whose first stage stores nothing: it is not recorded (no pixel of
    /// it exists, and its vertices leave nothing behind).
    fn masked_out(&mut self) -> bool {
        if self.quad_mask.is_none() {
            return false;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let out = matches!(self.quad_class(p), Quad::Pixels(0, _))
            && !p.stages.first().is_some_and(|s| s.translated().stores || s.translated().stores_images);
        #[cfg(feature = "diagnostics")]
        if out {
            quad_count(QuadN::Skipped, 1);
            self.quad_used();
        }
        out
    }

    /// The host pipeline a draw with `p`, the bound pipeline's, runs with:
    /// its quad mask variant (`crate::pipeline::quad_pipeline`) when the quad
    /// sample mask leaves out pixels of the quad, with their bits for its
    /// pixel stage; `p` itself otherwise, and while the variant is being made
    /// or when it cannot be (drawn whole, as without the mask).
    fn quad_pipeline<'p>(&mut self, p: &'p HostPipeline) -> &'p HostPipeline {
        #[cfg(feature = "diagnostics")]
        if self.quad_mask.is_some() {
            self.quad_used();
        }
        let Quad::Pixels(pixels, _partial) = self.quad_class(p) else {
            return p;
        };
        #[cfg(feature = "diagnostics")]
        {
            quad_count(QuadN::Pixels0 as usize + pixels.count_ones() as usize, 1);
            if _partial {
                quad_count(QuadN::Partial, 1);
            }
        }
        match crate::pipeline::quad_pipeline(self.pipeline as This) {
            // (the same geometry stage, or none, as the draw was checked for)
            Some(v) if v.rects == p.rects && v.mesh == p.mesh => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Variant, 1);
                self.quad_bits = pixels;
                v
            }
            _ => {
                #[cfg(feature = "diagnostics")]
                quad_count(QuadN::Whole, 1);
                p
            }
        }
    }

    /// Diagnostics: a draw used the quad sample mask set last.
    #[cfg(feature = "diagnostics")]
    fn quad_used(&mut self) {
        if std::mem::take(&mut self.quad_unused) {
            quad_count(QuadN::UsedSets, 1);
        }
    }

    pub(crate) fn set_heaps(&mut self, heaps: &[This]) {
        self.heaps = [0; 2];
        // (`LARP_FAST_HEAP_TABLES`' cache: heaps set, answers dropped.)
        self.fast_tables = Default::default();
        for &h in heaps {
            if !h.is_null() {
                let samplers = crate::descriptor::heap(h).samplers();
                self.heaps[usize::from(samplers)] = h as usize;
            }
        }
    }

    fn roots(&mut self, compute: bool) -> &mut Vec<Root> {
        if compute {
            &mut self.compute
        } else {
            &mut self.graphics
        }
    }

    /// The title binds the view table at `handle` at root parameter `slot`:
    /// the slot takes what describes it (`crate::tablefill`). A table the
    /// thread has just filled is a new table with that fill's layout,
    /// whatever the slot had. With no fill before it, the address the slot
    /// had last is the table it had (the title binds a table again with no
    /// fill only within the list it filled it in) and nothing changes;
    /// another address is a persistent table's or nothing described it,
    /// and a slot nothing described asks again at its next bind (the
    /// persistent tables are read once the title has made them).
    pub(crate) fn set_table(&mut self, compute: bool, slot: u32, handle: u64) {
        self.set_table_noted(compute, slot, handle, crate::tablefill::noted(handle), 0);
    }

    /// [`State::set_table`] with the fill's note given explicitly: `noted` is
    /// the layout of the fill the title's thread made of this table before
    /// binding it (`crate::tablefill::noted`), and `records` is a snapshot
    /// copy of the table's records taken at bind time (0: read at `handle`).
    pub(crate) fn set_table_noted(
        &mut self,
        compute: bool,
        slot: u32,
        handle: u64,
        noted: Option<u64>,
        records: u64,
    ) {
        let clear_gen = self.clear_gen;
        let slots = &mut self.table_slots[usize::from(compute)];
        let s = slot as usize;
        if slots.len() <= s {
            slots.resize_with(s + 1, SlotTable::default);
        }
        let at = &mut slots[s];
        at.sync(clear_gen);
        let mut changed = false;
        if let Some(layout) = noted {
            // (Whether the list of the fill before stands: a build from it.)
            at.built.prior = at.built.made;
            (at.table, at.records, at.described) = (handle, records, Described::Transient(layout));
            at.built.invalidate();
            changed = true;
        } else if at.table != handle || at.described == Described::None {
            (at.table, at.records, at.described) =
                (handle, 0, crate::tablefill::unfilled(handle));
            at.built.invalidate();
            changed = true;
        }
        if !changed
            && matches!(self.roots_ref(compute).get(s), Some(Root::Table(h)) if *h == handle)
        {
            return;
        }
        set(self.roots(compute), slot, Root::Table(handle));
    }

    /// Where the records of the table bound at `(compute, slot)` are read:
    /// `(records_ptr, is_private_lane_snapshot)`.
    #[inline]
    fn table_records_with_kind(&self, compute: bool, slot: u8, table: u64) -> (u64, bool) {
        let clear_gen = self.clear_gen;
        self.table_slots[usize::from(compute)]
            .get(usize::from(slot))
            .filter(|s| s.table_gen == clear_gen && s.table == table && s.records != 0)
            .map_or((table, false), |s| (s.records, true))
    }

    /// Where the records of the table bound at `(compute, slot)` are read:
    /// the lane snapshot if one was taken for `table`, else `table` itself.
    #[inline]
    fn table_records(&self, compute: bool, slot: u8, table: u64) -> u64 {
        self.table_records_with_kind(compute, slot, table).0
    }

    pub(crate) fn set_view(&mut self, compute: bool, slot: u32, address: u64, size: u64) {
        if matches!(
            self.roots_ref(compute).get(slot as usize),
            Some(Root::View(a, sz)) if *a == address && *sz == size
        ) {
            return;
        }
        set(self.roots(compute), slot, Root::View(address, size));
    }

    pub(crate) fn set_constants(&mut self, compute: bool, slot: u32, values: &[u32], offset: u32) {
        let s = slot as usize;
        let off = offset as usize;
        let end = off + values.len();
        if let Some(Root::Constants(cur)) = self.roots_ref(compute).get(s)
            && cur.len() >= end
            && &cur[off..end] == values
        {
            return;
        }
        let roots = self.roots(compute);
        if !matches!(roots.get(s), Some(Root::Constants(_))) {
            set(roots, slot, Root::Constants(Vec::new()));
        }
        if let Root::Constants(c) = &mut roots[s] {
            if c.len() < end {
                c.resize(end, 0);
            }
            c[off..end].copy_from_slice(values);
        }
    }

    pub(crate) fn set_vertex_buffers(&mut self, start: u32, views: &[VertexView]) {
        if fast_stage_on() {
            let mut changed = false;
            for (i, v) in views.iter().enumerate() {
                let idx = start as usize + i;
                if let Some(slot) = self.vertex.get_mut(idx) {
                    if *slot != *v || (self.vertex_set_mask & (1u32 << idx)) == 0 {
                        *slot = *v;
                        self.vertex_set_mask |= 1u32 << idx;
                        changed = true;
                    }
                }
            }
            if changed {
                self.input_vertex = None;
            } else {
                note_fast_stage_stat(FS_VB_SKIPS);
            }
            return;
        }
        self.input_vertex = None;
        for (i, v) in views.iter().enumerate() {
            let idx = start as usize + i;
            if let Some(slot) = self.vertex.get_mut(idx) {
                *slot = *v;
                self.vertex_set_mask |= 1u32 << idx;
            }
        }
    }

    pub(crate) fn clear_vertex_buffers(&mut self, start: u32, count: u32) {
        self.input_vertex = None;
        for i in 0..count as usize {
            let idx = start as usize + i;
            if let Some(slot) = self.vertex.get_mut(idx) {
                *slot = VertexView::default();
                self.vertex_set_mask &= !(1u32 << idx);
            }
        }
    }

    pub(crate) fn set_index_buffer(&mut self, view: Option<&IndexView>) {
        let next = view.copied().unwrap_or_default();
        if fast_stage_on() && self.index == next {
            note_fast_stage_stat(FS_IB_SKIPS);
            return;
        }
        self.input_index = None;
        self.index = next;
    }

    /// Render targets and depth, set on the host list at once.
    pub(crate) fn set_targets(&mut self, list: &HostList, handles: &[u64], depth: u64) {
        if crate::host::host().is_none() {
            return;
        }
        self.target_handles.clear();
        self.target_handles.extend_from_slice(handles);
        self.depth_handle = depth;
        self.targets_set = true;
        self.target_views.clear();
        for &h in handles {
            match crate::descriptor::rtv_record(h) {
                Some(record) => self.target_views.push(record),
                None => once!(
                    handle = format_args!("{h:#x}"),
                    "render target: no recorded view"
                ),
            }
        }
        self.depth_view = crate::descriptor::dsv_record(depth);
        if self.depth_view.is_some_and(|record| crate::resource::depth_and_unordered(record.resource)) {
            crate::resource::DEPTH_UNORDERED[1].fetch_add(1, Ordering::Relaxed);
        }
        self.targets_viewed(list);
    }

    /// The targets the title set last, set on `list`: host views of the
    /// views its handles named then.
    fn targets_viewed(&mut self, list: &HostList) {
        let Some(host) = crate::host::host() else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        CELLS_READ.with(|c| c.set((0, 0, 0)));
        self.targets_noted = None;
        self.targets.clear();
        let mut rtvs = std::mem::take(&mut self.scratch.rtvs);
        rtvs.clear();
        for record in &self.target_views {
            let Some(texture) = crate::resource::host_resource(record.resource) else {
                // A typed null view (or a target without a host copy) still
                // takes its slot: left out, the next live target would move
                // into it and the pixel shader's outputs reach the wrong
                // targets.
                // shortcut: a view without a description or a format has no
                // null view to stand for it and is left out, as before.
                let null = record
                    .desc()
                    .filter(|d| d.Format.0 != 0 && d.ViewDimension.0 != 0);
                if let Some(desc) = null {
                    rtvs.push(host.rtv(rtvs.len() as u32, None, Some(&desc)));
                }
                continue;
            };
            self.targets.push(record.resource as usize);
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            rtvs.push(host.rtv(rtvs.len() as u32, Some(texture), record.desc().as_ref()));
        }
        self.depth = 0;
        self.depth_state = DEPTH_WRITE;
        let dsv = self.depth_view.and_then(|record| {
            let texture = crate::resource::host_resource(record.resource)?;
            self.depth = record.resource as usize;
            self.depth_state = depth_state(texture, record.depth_desc().as_ref());
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(record.resource);
            Some(host.dsv(texture, record.depth_desc().as_ref()))
        });
        self.targets_key = self.targets.iter().fold(self.depth as u64, |key, &t| key.rotate_left(17) ^ t as u64) << 2 | 2;
        if !crate::computegate::helper_takes(list) {
            self.scratch.rtvs = rtvs;
            return;
        }
        let _t = crate::hostcalls::issue(crate::hostcalls::Call::OmTargets);
        // SAFETY: an open list; the views were just made.
        unsafe {
            list.list.OMSetRenderTargets(
                rtvs.len() as u32,
                (!rtvs.is_empty()).then_some(rtvs.as_ptr()),
                false,
                dsv.as_ref().map(std::ptr::from_ref),
            )
        };
        self.scratch.rtvs = rtvs;
    }

    /// The bound targets for a zone's name (`crate::cardzones`): the size
    /// of the first one's texture (the depth texture's with none), and how
    /// many there are.
    fn targets_name(&self) -> std::borrow::Cow<'static, str> {
        let first = self.targets.first().copied().or((self.depth != 0).then_some(self.depth));
        let Some(texture) = first.and_then(|t| crate::resource::host_resource(t as crate::object::This)) else {
            return "draws, no target".into();
        };
        // SAFETY: a live host texture.
        let desc = unsafe { texture.GetDesc() };
        let depth = if self.depth != 0 { " and depth" } else { "" };
        match self.targets.len() {
            0 => format!("draws {}x{}, depth only", desc.Width, desc.Height).into(),
            1 => format!("draws {}x{}, 1 target{depth}", desc.Width, desc.Height).into(),
            n => format!("draws {}x{}, {n} targets{depth}", desc.Width, desc.Height).into(),
        }
    }

    /// `LARP_CARD_TIMES=all`: the bound targets' shape for a kind's pass
    /// label (`crate::cardzones::Targets`).
    fn targets_shape(&self) -> crate::cardzones::Targets {
        let desc = |t: usize| {
            // SAFETY: a live host texture.
            crate::resource::host_resource(t as crate::object::This).map(|texture| unsafe { texture.GetDesc() })
        };
        let mut shape = crate::cardzones::Targets::default();
        for (i, &t) in self.targets.iter().take(8).enumerate() {
            if let Some(d) = desc(t) {
                if i == 0 {
                    shape.size = (d.Width, d.Height);
                }
                shape.formats[i] = d.Format.0;
            }
            shape.count += 1;
        }
        if self.depth != 0
            && let Some(d) = desc(self.depth)
        {
            if shape.count == 0 {
                shape.size = (d.Width, d.Height);
            }
            shape.depth = Some(d.Format.0);
        }
        shape
    }

    /// Viewports, scissors, the blend factor and the stencil reference: set
    /// on the host list at once, and kept for [`State::replay`].
    pub(crate) fn set_viewports(&mut self, list: &HostList, viewports: &[D3D12_VIEWPORT]) {
        if !self.viewports.is_empty() && viewports_eq(&self.viewports, viewports) {
            crate::hostcalls::skip(crate::hostcalls::Call::RsViewport);
            return;
        }
        self.viewports.clear();
        self.viewports.extend_from_slice(viewports);
        crate::draw::viewports(list, viewports);
    }

    pub(crate) fn set_scissors(&mut self, list: &HostList, rects: &[RECT]) {
        if !self.scissors.is_empty() && rects_eq(&self.scissors, rects) {
            crate::hostcalls::skip(crate::hostcalls::Call::RsScissor);
            return;
        }
        self.scissors.clear();
        self.scissors.extend_from_slice(rects);
        crate::draw::scissors(list, rects);
    }

    pub(crate) fn set_blend_factor(&mut self, list: &HostList, factor: Option<&[f32; 4]>) {
        if let (Some(prev), Some(next)) = (self.blend, factor)
            && f32_array_eq(&prev, next)
        {
            crate::hostcalls::skip(crate::hostcalls::Call::OmBlend);
            return;
        }
        self.blend = factor.copied();
        crate::draw::blend_factor(list, factor);
    }

    pub(crate) fn set_stencil_ref(&mut self, list: &HostList, reference: u32) {
        if self.stencil == Some(reference) {
            crate::hostcalls::skip(crate::hostcalls::Call::OmStencil);
            return;
        }
        self.stencil = Some(reference);
        crate::draw::stencil_ref(list, reference);
    }

    pub(crate) fn set_depth_bounds(&mut self, list: &HostList, min: f32, max: f32) {
        if let Some(prev) = self.depth_bounds
            && f32_array_eq(&prev, &[min, max])
        {
            return;
        }
        self.depth_bounds = Some([min, max]);
        crate::draw::depth_bounds(list, min, max);
    }

    /// Work of the layer's recorded on the host list set its own compute root signature and
    /// pipeline (`crate::rt`): the next dispatch sets the title's again.
    pub(crate) fn host_compute_lost(&mut self) {
        self.host_pipeline = 0;
        self.host_roots[1] = 0;
    }

    /// `list` is a new host list that continues the title's list (it was
    /// cut at a wait for a memory value, `crate::list::cut`): a new host
    /// list has nothing set, so what the title set so far is set again.
    /// The pipeline, the root signatures and the heaps are set by the next
    /// draw or dispatch (`bind`, which is told here that the host list has
    /// none); root arguments, vertex and index buffers are set by every
    /// draw anyway. The dynamic descriptor slots and the lists that name
    /// them stay: the parts before the cut have not run yet, and they are
    /// given back when the title's list has run or is reset.
    pub(crate) fn replay(&mut self, list: &HostList) {
        self.settle_detached();
        crate::cardzones::own(list, crate::cardzones::START);
        self.part += 1;
        list.gate.set_part(self.part as u32);
        for block in &mut self.upload_blocks {
            block.copy = None;
        }
        self.set_again(list);
    }

    /// Something not of ours recorded into `list` and left it in a state of
    /// its own (NGX, `crate::dlss`): as for a new list ([`Self::replay`]),
    /// the next draw or dispatch sets the heaps, root signatures and
    /// pipeline, and the fixed-function state the title set is set again.
    pub(crate) fn after_foreign(&mut self, list: &HostList) {
        self.set_again(list);
    }

    /// The host list has none of the state the title set: the pipeline, root
    /// signatures and heaps are set by the next bind, the rest here.
    fn set_again(&mut self, list: &HostList) {
        list.invalidate_descriptor_heaps();
        self.host_pipeline = 0;
        self.host_depth_bias = None;
        self.host_roots = [0; 2];
        self.host_heaps = [0; 2];
        self.input_vertex = None;
        self.input_index = None;
        self.host_ia_list = 0;
        self.host_vb_count = 0;
        self.host_ib = None;
        self.last_list_view = (0, 0, 0);
        self.byte_views.clear();
        self.own_cache_list = 0;
        self.own_table_cache.clear();
        self.kept_psos.clear();
        // `LARP_COMPUTE_LIST_GATE` (`crate::computegate`): a compute-type
        // list takes no render targets and no fixed-function state. Under
        // the gate nothing below is recorded (the title's shadow is kept;
        // the next dispatch binds heaps, root signature and pipeline);
        // otherwise classified and recorded as before. (The unbind below on
        // a continuation part of a compute list was C1's close failure.)
        if crate::computegate::watching() {
            use crate::computegate::Class;
            let state = self.topology_set
                || !self.viewports.is_empty()
                || !self.scissors.is_empty()
                || self.blend.is_some()
                || self.stencil.is_some()
                || self.depth_bounds.is_some();
            let targets = list.takes(Class::ReplayTargets);
            let rest = !state || list.takes(Class::ReplayState);
            if !(targets && rest) {
                return;
            }
            crate::computegate::replaying(|| self.set_again_recorded(list));
            return;
        }
        self.set_again_recorded(list);
    }

    /// [`Self::set_again`]'s fixed-function state, recorded.
    fn set_again_recorded(&mut self, list: &HostList) {
        if self.topology_set {
            emit_topology(list, self.topology);
        }
        if self.targets_set {
            self.targets_viewed(list);
        } else {
            // The title set none: none of ours stays set (the depth target
            // of the pass that draws a twin into its depth plane).
            // SAFETY: an open list.
            unsafe { list.list.OMSetRenderTargets(0, None, false, None) };
        }
        if !self.viewports.is_empty() {
            crate::draw::viewports(list, &self.viewports);
        }
        if !self.scissors.is_empty() {
            crate::draw::scissors(list, &self.scissors);
        }
        if let Some(factor) = self.blend {
            crate::draw::blend_factor(list, Some(&factor));
        }
        if let Some(reference) = self.stencil {
            crate::draw::stencil_ref(list, reference);
        }
        if let Some([min, max]) = self.depth_bounds {
            crate::draw::depth_bounds(list, min, max);
        }
    }

    /// The user-data value of a root argument, as translated shaders read
    /// it: a table's byte offset in its heap, a constant's value.
    fn user_value(&self, compute: bool, slot: u8, root: RootType, dword: u32) -> u32 {
        match (self.roots_ref(compute).get(usize::from(slot)), root) {
            (Some(Root::Table(handle)), RootType::Table) => match self.heap_of(*handle) {
                Some(heap) => (handle - heap.start) as u32,
                None => {
                    once!(
                        handle = format_args!("{handle:#x}"),
                        "descriptor table: outside the bound heaps, read as 0"
                    );
                    0
                }
            },
            (Some(Root::Constants(c)), RootType::Constants) => {
                c.get(dword as usize).copied().unwrap_or(0)
            }
            // The host's own ([`Self::host_word`]): no root argument.
            (_, RootType::Other(_)) => 0,
            _ => {
                once!(
                    slot,
                    ?root,
                    "root argument: a shader reads one the title did not set, it reads 0"
                );
                0
            }
        }
    }

    /// The title address of the ray-tracing structure the view at dword `dword` of the
    /// descriptor table of root parameter `slot` names (`crate::bvh::structure_view`).
    fn structure_view_address(&self, compute: bool, slot: u8, dword: u32) -> Option<u64> {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
            return None;
        };
        crate::descriptor::view(table + u64::from(dword) * 4).as_ref().and_then(crate::bvh::structure_view)
    }

    /// A user-data dword the host computes for a translated shader
    /// (`larp_shader::emit::USER_MEMORY_BASE`, `USER_VIEW_ADDRESS`).
    fn host_word(
        &self,
        compute: bool,
        kind: u32,
        slot: u8,
        dword: u32,
        memory: Option<&crate::memory::Ready>,
    ) -> u32 {
        use larp_shader::emit::{
            USER_GROUP_BASE, USER_MEMORY_BASE, USER_QUAD_MASK, USER_VIEW_ADDRESS, USER_VIEW_BIAS,
        };
        // Set between the parts of a large dispatch (`group_base`).
        if kind == USER_GROUP_BASE {
            return 0;
        }
        // The pixels of the quad the draw enables ([`State::quad_pipeline`]).
        if kind == USER_QUAD_MASK {
            return self.quad_bits;
        }
        if kind == USER_MEMORY_BASE {
            return memory.map_or(0, |m| m.base);
        }
        if kind == USER_VIEW_BIAS {
            // ([`view_bias`]; a bind takes it with the list's memo,
            // `State::bind`.)
            return view_bias(self.roots_ref(compute), &self.upload_blocks, slot, |a| crate::shadow::find(a, 1));
        }
        if kind.wrapping_sub(larp_shader::emit::sites::USER_RTAS) < u32::from(larp_shader::emit::sites::RTAS_VIEWS) {
            // The host structure view a ray query traces (`bind` binds it); the shader
            // does not read the dword.
            return 0;
        }
        if kind != USER_VIEW_ADDRESS && kind != USER_VIEW_ADDRESS + 1 {
            once!(kind, "host value: a shader reads one this build does not know, it reads 0");
            return 0;
        }
        // The title address of the buffer view at that dword of the table,
        // or of the ray-tracing structure a view names (the passes that walk
        // structures read the view's address dwords as numbers).
        let view = match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => {
                let records = self.table_records(compute, slot, table);
                crate::descriptor::view(records + u64::from(dword) * 4)
            }
            _ => None,
        };
        let address = view
            .as_ref()
            .and_then(|view| {
                crate::descriptor::host::buffer_range(view)
                    .map(|range| range.0)
                    .or_else(|| crate::bvh::structure_view(view))
            })
            .unwrap_or(0);
        if address == 0 {
            once!(slot, dword, view = ?view, "buffer view address: a shader takes it of a view that is not there, it reads 0");
        }
        if kind == USER_VIEW_ADDRESS {
            address as u32
        } else {
            (address >> 32) as u32
        }
    }

    /// For a shader that reads title memory by address
    /// ([`crate::memory`]): its directory, fault notes and view slots,
    /// with the pages of the root views the list has set made ready.
    fn memory_ready(
        &mut self,
        list: &HostList,
        compute: bool,
        writes: bool,
    ) -> Option<crate::memory::Ready> {
        let heap = match self.heaps[0] {
            0 => None,
            h => crate::descriptor::heap(h as This).host(),
        }?;
        let mut addresses = std::mem::take(&mut self.scratch.addresses);
        let mut constants = std::mem::take(&mut self.scratch.constants);
        addresses.clear();
        constants.clear();
        for root in self.roots_ref(compute) {
            match root {
                Root::View(address, _) => addresses.push(*address),
                Root::Constants(values) => constants.extend_from_slice(values),
                _ => {}
            }
        }
        let ready = crate::memory::ready(list, heap, &addresses, &constants, writes);
        self.scratch.addresses = addresses;
        self.scratch.constants = constants;
        ready
    }

    /// The bound heap holding `handle`.
    fn heap_of(&self, handle: u64) -> Option<&'static crate::descriptor::Heap> {
        self.heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| h.index(handle).is_some())
    }

    /// Brings the host list up to date for a draw; false if the draw cannot
    /// run on the host.
    fn prepare(&mut self, list: &HostList, indexed: bool) -> bool {
        self.prepare_for(list, indexed, false)
    }

    /// As [`State::prepare`], for draws (`mesh` false) or mesh dispatches.
    fn prepare_for(&mut self, list: &HostList, indexed: bool, mesh: bool) -> bool {
        if crate::pipeline::is_skipped(self.pipeline as This) {
            return false;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        if p.compute || p.mesh != mesh {
            once!(mesh, "draw: a draw or mesh dispatch with another kind of pipeline is dropped");
            return false;
        }
        if p.rects && self.topology != RECTANGLES {
            // Its geometry stage would turn each triangle into a rectangle.
            once!("rectangle pipeline: drawn with another topology");
        }
        let p = self.quad_pipeline(p);
        if !self.bind(list, p, false) {
            return false;
        }
        if !self.input_buffers(list, p.slots, indexed) {
            return false;
        }
        self.targets_used(list);
        #[cfg(feature = "diagnostics")]
        {
            use std::hash::{Hash, Hasher};
            let mut key = std::collections::hash_map::DefaultHasher::new();
            (&self.target_handles, self.depth_handle).hash(&mut key);
            crate::barriers::drawn(list, key.finish());
        }
        // `LARP_PLACE_LINE`: a draw whose bindings are set.
        crate::cardmem::placeline::drawn();
        true
    }

    /// The vertex buffers the pipeline's input layout reads (`slots`) and,
    /// for an indexed draw, the index buffer, on the host list, each brought
    /// up to date when the list is submitted. Recorded where the title set
    /// them anew or what a recording rests on moved ([`InputKey`]); a draw
    /// that finds both as recorded notes its use of the copies and records
    /// nothing. False if the index buffer has no host copy (the draw is
    /// dropped).
    fn input_buffers(&mut self, list: &HostList, slots: u32, indexed: bool) -> bool {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Input);
        let l = &list.list;
        // Before the finds: a change they do not see moves the count after.
        let at = (list.refresh_key(), crate::descriptor::stage::seq(), crate::frame::current());
        let vertex_key = (at.0, at.1, at.2, slots);
        let index_key = (at.0, at.1, at.2, 0);
        let vertex_stands = self.input_vertex == Some(vertex_key);
        let index_stands = !indexed || self.input_index == Some(index_key);
        // What stands: its copies' use noted.
        for (index, shadow, address, len) in &self.input_copies {
            let (stands, who) = if *index { (indexed && index_stands, Who::Index) } else { (vertex_stands, Who::Vertex) };
            if stands {
                shadow.used_by(list, *address, *len, Ask::sized(who, *len));
            }
        }
        #[cfg(feature = "diagnostics")]
        INPUT_SETS[usize::from(vertex_stands && index_stands)].fetch_add(1, Ordering::Relaxed);
        if !vertex_stands {
            self.input_vertex = None;
            self.input_copies.retain(|c| c.0);
            // Whether every slot the layout reads got its host copy (one
            // without is asked again by the next draw).
            let mut whole = true;
            let mut views = [D3D12_VERTEX_BUFFER_VIEW::default(); 32];
            let mut count = 0;
            for (slot, (view, &v)) in views.iter_mut().zip(&self.vertex).enumerate() {
                if slots & 1 << slot == 0 {
                    continue;
                }
                count = slot + 1;
                if v.address == 0 || v.size == 0 {
                    continue;
                }
                let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Vertex) else {
                    whole = false;
                    continue;
                };
                shadow.refresh(list, v.address, u64::from(v.size), Ask::sized(Who::Vertex, u64::from(v.size)));
                *view = D3D12_VERTEX_BUFFER_VIEW {
                    BufferLocation: shadow.gpu(v.address),
                    SizeInBytes: v.size,
                    StrideInBytes: v.stride,
                };
                self.input_copies.push((false, shadow, v.address, u64::from(v.size)));
            }
            if count > 0 {
                let list_id = list.id();
                if self.host_ia_list != list_id {
                    self.host_ia_list = list_id;
                    self.host_vb_count = 0;
                    self.host_ib = None;
                }
                let same = count <= self.host_vb_count
                    && (0..count).all(|i| (slots & (1 << i)) == 0 || self.host_vb[i] == views[i]);
                if !same {
                    let _t = crate::hostcalls::issue(crate::hostcalls::Call::IaVertex);
                    // SAFETY: an open list; the views name live host buffers.
                    unsafe { l.IASetVertexBuffers(0, Some(&views[..count])) };
                    self.host_vb[..count].copy_from_slice(&views[..count]);
                    if count > self.host_vb_count {
                        self.host_vb_count = count;
                    }
                } else {
                    crate::hostcalls::skip(crate::hostcalls::Call::IaVertex);
                }
            }
            if whole {
                self.input_vertex = Some(vertex_key);
            }
        }
        if !index_stands {
            self.input_index = None;
            self.input_copies.retain(|c| !c.0);
            let v = self.index;
            let Some(shadow) = self.memo.find(v.address, u64::from(v.size), Asker::Index) else {
                return false;
            };
            shadow.refresh(list, v.address, u64::from(v.size), Ask::sized(Who::Index, u64::from(v.size)));
            let view = D3D12_INDEX_BUFFER_VIEW {
                BufferLocation: shadow.gpu(v.address),
                SizeInBytes: v.size,
                Format: DXGI_FORMAT(v.format as i32),
            };
            let list_id = list.id();
            if self.host_ia_list != list_id {
                self.host_ia_list = list_id;
                self.host_vb_count = 0;
                self.host_ib = None;
            }
            if self.host_ib != Some(view) {
                let _t = crate::hostcalls::issue(crate::hostcalls::Call::IaIndex);
                // SAFETY: an open list; the view names a live host buffer.
                unsafe { l.IASetIndexBuffer(Some(&view)) };
                self.host_ib = Some(view);
            } else {
                crate::hostcalls::skip(crate::hostcalls::Call::IaIndex);
            }
            self.input_copies.push((true, shadow, v.address, u64::from(v.size)));
            self.input_index = Some(index_key);
        }
        true
    }

    /// The render targets and the depth texture noted as the draw uses
    /// them (`HostList::uses`: the title's barriers have them in the
    /// layouts it needs), unless the list's last uses are as the last note
    /// of these targets left them.
    fn targets_used(&mut self, list: &HostList) {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Targets);
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        const RENDER_TARGET: u32 = 0x4;
        let depth_state = if self.depth == 0 { 0 } else { self.depth_state };
        if self.targets_noted == Some((list.uses_key(), depth_state)) {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::TARGETS_SKIPPED, 1);
                self.check_targets(list, RENDER_TARGET, depth_state);
            }
            return;
        }
        for &t in &self.targets {
            crate::list::uses(list, t as This, RENDER_TARGET);
        }
        if self.depth != 0 {
            crate::list::uses(list, self.depth as This, depth_state);
        }
        self.targets_noted = Some((list.uses_key(), depth_state));
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::TARGETS_NOTED, 1);
    }

    /// Diagnostics builds, at skipped notes: each target and the
    /// depth texture looked up in the list's last uses; one whose last use
    /// is another than the draw's counted, the first 16 said.
    #[cfg(feature = "diagnostics")]
    fn check_targets(&self, list: &HostList, target_state: u32, depth_state: u32) {
        use crate::descriptor::host::drawstat;
        let wanted = self
            .targets
            .iter()
            .map(|&t| (t, target_state))
            .chain((self.depth != 0).then_some((self.depth, depth_state)));
        for (t, state) in wanted {
            let Some(copy) = crate::resource::host_copy_made(t as This) else { continue };
            drawstat::add(drawstat::TARGETS_COMPARED, 1);
            let want = crate::host::use_class(crate::host::legal_for(copy.flags(), state));
            let found = list.last_use(&copy);
            if found == Some(want) {
                continue;
            }
            drawstat::add(drawstat::TARGETS_DIFFERENT, 1);
            static SAID: AtomicU64 = AtomicU64::new(0);
            if SAID.fetch_add(1, Ordering::Relaxed) < 16 {
                tracing::warn!(
                    texture = format_args!("{t:#x}"),
                    wanted = format_args!("{want:#x}"),
                    found = ?found,
                    key = ?list.uses_key(),
                    "bind path check: a draw skipped the note of its targets with a target last used otherwise (the \
                     first 16 are said)"
                );
            }
        }
    }

    /// A descriptor a shader reads through a table: its host slot made if
    /// it changed, constant data copied, textures made readable.
    /// What draws and dispatches share: heaps, our root signature, the
    /// pipeline, and per stage the user data, root views and the
    /// descriptors its tables hold.
    /// False if the draw or dispatch must not run: a root SRV it reads
    /// could not be given a view.
    pub(crate) fn bind(&mut self, list: &HostList, p: &HostPipeline, compute: bool) -> bool {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Bind);
        let _zone = larp_tracy::zone_fine!("draw: bind (pipeline, roots, tables)");
        // Every draw, mesh dispatch, dispatch and indirect execution binds first:
        // the stage it runs is noted for the list's barriers (`HostList::dirty_stages`).
        list.note_stage(crate::barriers::bind_stage(compute));
        if !compute && p.has_buffer_stores {
            list.note_graphics_store();
        }
        // The pass that gave a depth plane what shaders wrote to its twin
        // (`HostList::twin_out`) left the list with state of its own.
        if list.pass_state_left() {
            self.set_again(list);
        }
        if crate::cardzones::times() {
            if compute || crate::cardzones::draws_by_pipeline() {
                // (`LARP_CARD_TIMES=all`: a draw's kind is its pipeline and its targets.)
                let key = crate::cardzones::draw_key(p, compute, self.targets_key);
                crate::cardzones::mark(list, key, || crate::cardzones::pipeline_at(p, || self.targets_shape()));
            } else {
                crate::cardzones::mark(list, self.targets_key | 2, || self.targets_name());
            }
        }
        // `LARP_COMPUTE_LIST_GATE`: a graphics bind follows a draw, which a
        // compute-type list under the gate continued on a direct part.
        if !compute && !list.takes(crate::computegate::Class::GraphicsBind) {
            return false;
        }
        let c = usize::from(compute);
        let root = p.root.as_raw() as usize;
        let pso_raw = p.pso.as_raw() as usize;
        let list_id = list.id();
        let l = &list.list;
        CAST_USE.with_borrow_mut(CastUse::clear);
        #[cfg(feature = "diagnostics")]
        self.watch_picks(p, compute);
        // Heaps first: a root signature with directly indexed heaps must be
        // set after them.
        if self.host_heaps != self.heaps {
            let mut heaps: [Option<ID3D12DescriptorHeap>; 2] = [None, None];
            let mut count = 0;
            for &h in &self.heaps {
                if h != 0 && let Some(host) = crate::descriptor::heap(h as This).host() {
                    heaps[count] = Some(host.heap.clone());
                    count += 1;
                }
            }
            heaps[..count].iter().flatten().for_each(|h| list.keep(h));
            let _t = crate::hostcalls::issue(crate::hostcalls::Call::SetDescriptorHeaps);
            list.bind_descriptor_heaps(&heaps[..count]);
            self.host_heaps = self.heaps;
            self.host_roots = [0; 2];
        } else {
            crate::hostcalls::skip(crate::hostcalls::Call::SetDescriptorHeaps);
        }
        if self.host_roots[c] != root {
            let _t = crate::hostcalls::issue(if compute {
                crate::hostcalls::Call::SetComputeRootSignature
            } else {
                crate::hostcalls::Call::SetGraphicsRootSignature
            });
            // SAFETY: an open list and a live root signature.
            unsafe {
                if compute {
                    l.SetComputeRootSignature(&p.root);
                } else {
                    l.SetGraphicsRootSignature(&p.root);
                }
            }
            self.host_roots[c] = root;
            self.sent.begin(compute);
        } else {
            crate::hostcalls::skip(if compute {
                crate::hostcalls::Call::SetComputeRootSignature
            } else {
                crate::hostcalls::Call::SetGraphicsRootSignature
            });
        }
        if crate::pipeline::share::on()
            && crate::pipeline::share::at_set(&mut self.pso_prev, self.host_pipeline, pso_raw, p)
            && !self.mark_used_wrapper(list_id, std::ptr::from_ref(p) as usize)
        {
            list.used_pipeline(p.list_name.get_or_init(|| crate::host::intern_pipeline_name(&p.name)));
        }
        // By host object: a title pipeline released and another made at its
        // address is another host pipeline (the list keeps the old one).
        if self.host_pipeline != pso_raw {
            let _t = crate::hostcalls::issue(crate::hostcalls::Call::SetPipelineState);
            // SAFETY: an open list and a live pipeline.
            unsafe { l.SetPipelineState(&p.pso) };
            self.host_pipeline = pso_raw;
            if !self.kept_psos.mark(list_id, pso_raw) {
                list.keep_pipeline(
                    &p.pso,
                    &p.root,
                    p.list_name
                        .get_or_init(|| crate::host::intern_pipeline_name(&p.name)),
                );
            }
        } else {
            crate::hostcalls::skip(crate::hostcalls::Call::SetPipelineState);
        }
        if let Some(bias) = p.depth_bias
            && self.host_depth_bias != Some(bias)
            && let Some(list9) = &list.list9
        {
            // SAFETY: the list is open and the bound PSO enables dynamic bias.
            unsafe { list9.RSSetDepthBias(bias[0], bias[1], bias[2]) };
            self.host_depth_bias = Some(bias);
        }
        for stage in &p.stages {
            let t = stage.translated();
            let plan = &stage.plan;
            // Diagnostics, with the fed heap's check: what the stage's roots
            // and tables ask of the fed heap is this program's.
            #[cfg(feature = "diagnostics")]
            let _fed = crate::heapfeed::Binding::stage(stage.shader.stage, &stage.shader.hash);
            #[cfg(feature = "diagnostics")]
            if plan.memory || plan.structures {
                crate::bvh::walker_bound(&stage.shader.hash);
            }
            if stage.walks_listed {
                crate::rt::walks_bound(&stage.shader.hash);
            }
            // Structures it picks from the view heap: kept for the list, or the dispatch is
            // dropped before the host side is ready.
            if stage.heap_structures && !crate::rt::heap_structures(list, &stage.shader.hash) {
                return false;
            }
            // A program that reads title memory by address and traces no host structure walks
            // the console's structures, which nothing builds.
            if plan.memory && !plan.structures {
                crate::rt::walks_unbuilt(&stage.shader.hash);
            }
            STORES.set(t.stores);
            #[cfg(feature = "diagnostics")]
            crate::nullviews::begin();
            // A stage that reads a view descriptor through a table reads
            // its view tables through lists (`t<SLOT_TABLES>`).
            let mut made = std::mem::take(&mut self.scratch.made);
            made.clear();
            let mut direct_values = std::mem::take(&mut self.scratch.direct_values);
            direct_values.clear();
            direct_values.resize(plan.direct_table_words.len(), 0);
            let list_view = if plan.has_table_views() {
                static TABLE_FAST_SKIPPED: std::sync::Once = std::sync::Once::new();
                TABLE_FAST_SKIPPED.call_once(|| {
                    tracing::info!("table fast path unavailable: title descriptor stores and all resource invalidations cannot be observed here; using the full bind");
                });
                match self.table_lists(list, t, plan, compute, &mut made, &mut direct_values) {
                    Some(view) => plan.lists.then_some(view),
                    None => {
                        made.clear();
                        made.push((0, u32::MAX));
                        None
                    }
                }
            } else {
                #[cfg(feature = "diagnostics")]
                if !plan.table_used.is_empty() {
                    crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_NONE, 1);
                }
                self.sampler_tables(list, &plan.table_used, compute);
                None
            };
            #[cfg(feature = "diagnostics")]
            crate::nullviews::end(stage.shader.stage, &stage.shader.hash);
            STORES.set(true);
            if made.iter().any(|m| m.1 == u32::MAX) {
                once!(
                    "draw: dropped, its tables' lists could not be made (a table nothing described, no scratch memory or \
                     no free slot)"
                );
                self.scratch.made = made;
                self.scratch.direct_values = direct_values;
                return false;
            }
            // What the shader stores through root views and raw addresses is
            // copied back into title memory afterwards.
            let writes = t.stores;
            // Title memory by address: what the shader finds it by.
            let memory = if plan.memory {
                // A shader that stores only through its views declares no copy of title memory
                // by address written (every one was, each list: GBs a frame compared on the
                // CPU).
                let writes = writes && t.stores_by_address;
                let Some(ready) = self.memory_ready(list, compute, writes) else {
                    once!("draw: dropped, its shader reads title memory by address and no view heap holds its views");
                    self.scratch.made = made;
                    self.scratch.direct_values = direct_values;
                    return false;
                };
                Some(ready)
            } else {
                None
            };
            if let Some((param, dwords)) = stage.user_data {
                let mut values = std::mem::take(&mut self.scratch.values);
                values.clear();
                values.resize(dwords as usize, 0);
                for u in &t.host.user_data {
                    if u.root == RootType::Other(larp_shader::emit::USER_TABLE_WORD) {
                        continue;
                    }
                    if u.root == RootType::Other(larp_shader::emit::USER_VIEW_BIAS) {
                        let roots = if compute { &self.compute } else { &self.graphics };
                        values[u.index as usize] = view_bias(roots, &self.upload_blocks, u.slot, |a| {
                            self.memo.find(a, 1, Asker::ViewBias)
                        });
                        continue;
                    }
                    if let RootType::Other(kind) = u.root {
                        values[u.index as usize] =
                            self.host_word(compute, kind, u.slot, u.dword, memory.as_ref());
                        continue;
                    }
                    let listed = made
                        .iter()
                        .find(|m| m.0 == u.slot && u.root == RootType::Table);
                    values[u.index as usize] = match listed {
                        Some(&(_, offset)) => offset,
                        None => self.user_value(compute, u.slot, u.root, u.dword),
                    };
                }
                for (&(index, _, _), &value) in plan.direct_table_words.iter().zip(&direct_values) {
                    values[index as usize] = value;
                }
                // SAFETY: an open list; `values` covers the parameter.
                unsafe { self.sent.constants(list, compute, param, &values) };
                self.scratch.values = values;
            }
            self.scratch.made = made;
            self.scratch.direct_values = direct_values;
            // The instance arrays of the top levels bound to the structure views (`crate::rt`).
            let mut arrays = [None; larp_shader::emit::sites::RTAS_VIEWS as usize];
            let mut rv_epoch_cache: Option<((u64, u64), u64, u64, u64)> = None;
            let no_uploads = self.upload_blocks.is_empty();
            // 1. Console root CBVs (`slot < 0x80`).
            for &(slot, param) in &stage.console_cbvs {
                let Some(&Root::View(address, size)) = self.roots_ref(compute).get(usize::from(slot)) else {
                    once!(slot, "root view: a shader reads one the title did not set");
                    continue;
                };
                let block = if no_uploads {
                    None
                } else {
                    self.upload_view(list, address)
                        .map(|(_, _, gpu, _)| gpu)
                        .filter(|gpu| gpu % 256 == 0)
                };
                let Some(gpu) = block.or_else(|| {
                    let epoch = *rv_epoch_cache.get_or_insert_with(|| {
                        (
                            list.refresh_key(),
                            crate::descriptor::stage::seq(),
                            crate::frame::current(),
                            crate::bufobj::opened(),
                        )
                    });
                    root_view(
                        list,
                        &mut self.memo,
                        &mut self.root_fills,
                        &mut self.root_view_cache,
                        epoch,
                        address,
                        size,
                        false,
                        false,
                    )
                }) else {
                    continue;
                };
                // SAFETY: an open list; the address is in live memory.
                unsafe { self.sent.set(list, compute, param, Arg::Cbv, gpu) };
            }
            // 2. Promoted compute table CBVs (`slot >= 0x80`, Velox `430ecc1` fast path).
            if !stage.bound_table_cbvs.is_empty() {
                let list_id = list.id();
                let fed = crate::heapfeed::range_and_gpu();
                let mut last_table_slot = u16::MAX;
                let mut last_records = 0u64;
                let mut last_private = false;
                for &(slot, table_slot, entry, param) in &stage.bound_table_cbvs {
                    let ts = u16::from(table_slot);
                    if ts != last_table_slot {
                        last_table_slot = ts;
                        if let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(table_slot)) {
                            (last_records, last_private) = self.table_records_with_kind(compute, table_slot, table);
                        } else {
                            last_records = 0;
                            last_private = false;
                        }
                    }
                    let found = if last_records != 0 {
                        crate::descriptor::cbv_range_at(last_records + u64::from(entry) * 32, last_private)
                    } else {
                        None
                    };
                    let Some((address, size)) = found else {
                        TABLE_CBV_STATS[6].fetch_add(1, Ordering::Relaxed);
                        once!(slot, "table constants: a program reads a view as a root constant buffer where its table has none");
                        if let Some(zeros) = crate::shadow::zeros() {
                            if !compute && larp_shader::emit::gfx_cbvs_report() {
                                note_gfx_cbv(zeros, zeros, true);
                            }
                            // SAFETY: open list; zeros buffer lives for the run.
                            unsafe { self.sent.set(list, compute, param, Arg::Cbv, zeros) };
                        }
                        continue;
                    };
                    note_table_cbv_stat(0);
                    if no_uploads
                        && !crate::shadow::in_null_page(address)
                        && let Some((fed_start, fed_len, fed_gpu)) = fed
                    {
                        let off = address.wrapping_sub(fed_start);
                        if off < fed_len && ((fed_gpu + off) & 255) == 0 {
                            if self.fed_held_list != list_id {
                                if let Some(fed_copy) = crate::heapfeed::copy_holding(address, 1) {
                                    list.hold_copy(fed_copy);
                                    self.fed_held_list = list_id;
                                }
                            }
                            note_table_cbv_stat(1);
                            if !compute && larp_shader::emit::gfx_cbvs_report() {
                                note_gfx_cbv(fed_gpu + off, fed_gpu + off, size <= fed_len - off);
                            }
                            // SAFETY: open list; fed heap buffer is held on `list`.
                            unsafe { self.sent.set(list, compute, param, Arg::Cbv, fed_gpu + off) };
                            continue;
                        }
                    }
                    let block = if no_uploads {
                        None
                    } else {
                        self.upload_view(list, address)
                            .filter(|(_, _, gpu, _)| gpu % 256 == 0)
                            .map(|(buffer, offset, gpu, remaining)| {
                                if !compute && larp_shader::emit::gfx_cbvs_report() {
                                    let resolved = unsafe { buffer.GetGPUVirtualAddress() }.saturating_add(offset);
                                    note_gfx_cbv(gpu, resolved, size <= remaining);
                                }
                                gpu
                            })
                    };
                    let Some(gpu) = block.or_else(|| {
                        let epoch = *rv_epoch_cache.get_or_insert_with(|| {
                            (
                                list.refresh_key(),
                                crate::descriptor::stage::seq(),
                                crate::frame::current(),
                                crate::bufobj::opened(),
                            )
                        });
                        root_view(
                            list,
                            &mut self.memo,
                            &mut self.root_fills,
                            &mut self.root_view_cache,
                            epoch,
                            address,
                            size,
                            true,
                            !compute,
                        )
                    }) else {
                        continue;
                    };
                    // SAFETY: an open list; the address is in live memory.
                    unsafe { self.sent.set(list, compute, param, Arg::Cbv, gpu) };
                }
            }
            // 3. Root SRVs (layer-owned tables/structures + console root SRVs).
            for &(slot, param) in &stage.root_srvs {
                if slot == larp_shader::emit::SLOT_MEMORY {
                    // Ours: the directory of title memory by address.
                    if let Some(m) = &memory {
                        // SAFETY: an open list; the directory lives as
                        // long as the process and the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Srv, m.directory) };
                    }
                    continue;
                }
                if larp_shader::emit::sites::is_rtas_slot(slot) {
                    // Ours: the host top level of the structure view the shader's
                    // query traces (`crate::rt`).
                    let k = u32::from(slot - larp_shader::emit::sites::SLOT_RTAS);
                    let title = plan.structure_user[k as usize]
                        .and_then(|(slot, dword)| self.structure_view_address(compute, slot, dword));
                    let Some((gpu, array)) = crate::rt::structure(list, title, &stage.shader.hash, k) else {
                        return false;
                    };
                    // (its instance array, from the same look-up, for `u<SLOT_INSTANCES + k>`)
                    arrays[k as usize] = Some(array);
                    // SAFETY: an open list; the structure lives while the list holds it.
                    unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::SLOT_TABLES {
                    // Ours: the stage's table lists, a one-view table of
                    // the scratch chunk that holds them.
                    if let Some(handle) = list_view {
                        // SAFETY: an open list; the slot is in the bound
                        // view heap and the list holds the chunk.
                        unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
                    }
                    continue;
                }
                if slot == larp_shader::emit::SLOT_STRIDES {
                    // Ours, not the title's: the shader picks buffers
                    // from the view heap by an index it computes.
                    let packed = packed_stride_binding(t.replaced, larp_shader::emit::packed_heap_shifts());
                    let buffers = if packed {
                        self.packed_heap_buffers(list)
                    } else {
                        self.heap_buffers(list)
                    };
                    match buffers {
                        // SAFETY: an open list; the table lives as long
                        // as the heap the list holds.
                        Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                        None => {
                            once!("view heap: a shader picks buffers from one that is not set");
                            if packed {
                                return false;
                            }
                        }
                    }
                    continue;
                }
                if slot == larp_shader::emit::SLOT_SHIFTS {
                    // Ours, not the title's: the bytes each raw buffer
                    // view of the bound view heap begins before the
                    // title's view, which the shader adds to its offsets.
                    match self.view_shifts(list) {
                        // SAFETY: an open list; the list holds the table.
                        Some(gpu) => unsafe { self.sent.set(list, compute, param, Arg::Srv, gpu) },
                        None => once!("view heap: a shader reads buffers through one that is not set"),
                    }
                    continue;
                }
                let Some(&Root::View(address, size)) = self.roots_ref(compute).get(usize::from(slot)) else {
                    once!(slot, "root view: a shader reads one the title did not set");
                    // A root view left unset is undefined: zeros.
                    if !root_srv_at(&mut self.sent, list, None, param, compute) {
                        return false;
                    }
                    continue;
                };
                #[cfg(feature = "diagnostics")]
                crate::nullviews::clear();
                // The shader adds the bytes a raw view begins early by.
                let gpu = self.root_srv(list, address, size, plan.biased(slot));
                if !root_srv_at(&mut self.sent, list, gpu, param, compute) {
                    return false;
                }
                #[cfg(feature = "diagnostics")]
                crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
            }
            for &(slot, param) in &stage.root_uavs {
                if crate::rt::is_positions_slot(slot) {
                    // Ours: the positions' pool, or the instance array of the top level bound
                    // to structure view k (`crate::rt`; a replacement that declares positions).
                    let gpu = match crate::rt::instances_view(slot) {
                        Some(k) => arrays[k],
                        None => crate::rt::pool(),
                    };
                    let Some(gpu) = gpu else {
                        once!(slot, "dispatch: dropped, its shader reads positions the host side does not have (or its structure view is not bound)");
                        return false;
                    };
                    // SAFETY: an open list; the pool lives as long as the process, the array
                    // while the list holds it.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::sites::SLOT_RT_COUNTS {
                    // Ours: comparison mode's counters (`crate::rt`).
                    let Some(gpu) = crate::rt::counters() else { return false };
                    // SAFETY: an open list; the buffer lives as long as the process.
                    unsafe { self.sent.set(list, compute, param, Arg::Uav, gpu) };
                    continue;
                }
                if slot == larp_shader::emit::SLOT_FAULTS {
                    // Ours: where shaders note the pages they found empty.
                    if let Some(m) = &memory {
                        // SAFETY: an open list; the buffer lives as long as
                        // the process and the list holds it.
                        unsafe { self.sent.set(list, compute, param, Arg::Uav, m.faults) };
                    }
                    continue;
                }
                let address = match self.roots_ref(compute).get(usize::from(slot)) {
                    Some(&Root::View(address, _)) => Some(address),
                    _ => {
                        once!(slot, "root view: a shader writes through one the title did not set");
                        None
                    }
                };
                #[cfg(feature = "diagnostics")]
                crate::nullviews::clear();
                if !self.root_uav(list, address, param, compute, writes) {
                    return false;
                }
                #[cfg(feature = "diagnostics")]
                crate::nullviews::root_made(stage.shader.stage, &stage.shader.hash);
            }
        }
        #[cfg(feature = "diagnostics")]
        if CAST_USE.with_borrow(|c| c.both) {
            crate::formatviews::both_ways(&p.name);
        }
        crate::hostcalls::roots(self.sent.roots);
        self.sent.roots = 0;
        true
    }

    /// Binds a root UAV: a raw unordered access view of the title buffer's
    /// host copy from `address` on, as a one-view table (a null view
    /// without an address, without a host copy shaders can write, or at an
    /// address not on 16 bytes). With `writes`, what the shader stored is copied
    /// back into title memory when the list has run. False if the draw
    /// must be dropped.
    /// shortcut: a root view has no size: the view, the refresh and the
    /// copy back cover all that is left of the title's buffer.
    fn root_uav(&mut self, list: &HostList, address: Option<u64>, param: u32, compute: bool, writes: bool) -> bool {
        const UNORDERED: i32 = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS.0;
        let find = |a: u64| {
            let s = crate::shadow::find(a, 1)?;
            let flags = s.host_shape().1;
            if flags.0 & UNORDERED == 0 {
                once!("root UAV: of a buffer whose host copy shaders cannot write");
                return None;
            }
            Some(s)
        };
        let ready = |a: u64, s: &std::sync::Arc<crate::shadow::Shadow>| {
            let len = s.left(a);
            #[cfg(feature = "diagnostics")]
            crate::rootsize::used(true, a, 0, len, s.left(a));
            s.refresh(list, a, len, Ask::sizeless(Who::RootUav));
            if writes {
                s.gpu_writes(list, a, len);
            }
        };
        let heap = match self.heaps[0] {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        };
        let Some((heap, host)) = heap.and_then(|h| Some((h, h.host()?))) else {
            once!("draw: dropped, a root UAV without a bound view heap");
            return false;
        };
        let key = (std::ptr::from_ref(heap) as usize, address.unwrap_or(0), 0);
        let (index, shadow) = match self.root_uav_slots.get(&key) {
            Some((index, shadow)) => (*index, address.zip(shadow.clone())),
            None => {
                let shadow = address.and_then(|a| find(a).map(|s| (a, s)));
                let Some(index) = host.dynamic(1) else {
                    return false;
                };
                #[cfg(feature = "diagnostics")]
                crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::SLOTS_ROOT_UAVS, 1);
                self.dynamic.push((key.0, index, 1));
                if let Some((a, s)) = &shadow {
                    // SAFETY: a live buffer.
                    let base = unsafe { s.buffer.GetGPUVirtualAddress() };
                    let offset = s.gpu(*a) - base;
                    // Raw views start on 16 bytes: from the 16 bytes
                    // below, and the shader adds the rest to its offsets
                    // (`larp_shader::emit::USER_VIEW_BIAS`).
                    let bias = offset & 15;
                    let len = s.left(*a);
                    host.raw_uav_at(index, &s.buffer, offset - bias, len + bias);
                }
                if shadow.is_none() {
                    host.null_raw_uav_at(index);
                    #[cfg(feature = "diagnostics")]
                    if let Some(a) = address {
                        use crate::descriptor::host::buffer_null as w;
                        crate::nullviews::path(crate::nullviews::PATH_ROOT);
                        crate::nullviews::made_null(if crate::shadow::find(a, 1).is_some() { w::NOT_WRITABLE } else { w::NO_COPY });
                    }
                }
                self.root_uav_slots
                    .insert(key, (index, shadow.as_ref().map(|(_, s)| s.clone())));
                (index, shadow)
            }
        };
        if let Some((a, s)) = &shadow {
            ready(*a, s);
        }
        let handle = host.gpu_handle(index);
        // SAFETY: an open list; the slot is in the bound view heap.
        unsafe { self.sent.set(list, compute, param, Arg::Table, handle.ptr) };
        true
    }

    /// The host address a root SRV at `address` is bound at
    /// ([`root_srv_at`]): of its bytes in a block the list handed out
    /// (`UploadBlock`: the block's bytes in this host list's upload memory,
    /// no copy of title memory, nothing to bring up to date), or in the
    /// title buffer's host copy, brought up to date and held by the list
    /// ([`refresh_root_srv`]); from the 16 bytes below for a shader that
    /// adds the rest (`larp_shader::emit::USER_VIEW_BIAS`). None, for
    /// zeros: a null address, no host copy, or an address not on 16 bytes
    /// of a shader that adds nothing (its every read would be shifted).
    ///
    /// A root descriptor, not a view: the title binds a root SRV at every
    /// draw by its address alone, and a descriptor is that address in the
    /// host copy, with no slot taken and no view made for a bind. Nothing
    /// bounds the shader's reads; the copy reaches to its buffer's end.
    /// shortcut: a root view has no size; without the engine's
    /// (`crate::rootsize`) all that is left of its buffer is brought up to
    /// date. (Root views were taken as 1 MiB: 1,452 of the 2,021 mesh vertex
    /// streams of a cutscene frame reach further, and what lay past the
    /// first megabyte was never brought up to date - meshes without bodies,
    /// exploded triangles.)
    fn root_srv(&mut self, list: &HostList, address: u64, size: u64, biased: bool) -> Option<u64> {
        #[cfg(feature = "diagnostics")]
        let null = |why: u8| {
            crate::nullviews::path(crate::nullviews::PATH_ROOT);
            crate::nullviews::made_null(why);
        };
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::buffer_null;
        if crate::shadow::in_null_page(address) {
            return None;
        }
        let (gpu, offset) = if self.in_upload_block(address) {
            let Some((_, offset, gpu, _)) = self.upload_view(list, address) else {
                #[cfg(feature = "diagnostics")]
                null(buffer_null::NO_COPY);
                return None;
            };
            (gpu, offset)
        } else {
            let Some(s) = self.memo.find(address, 1, Asker::RootSrv) else {
                #[cfg(feature = "diagnostics")]
                null(buffer_null::NO_COPY);
                return None;
            };
            refresh_root_srv(list, &s, address, size, s.left(address));
            // SAFETY: a live buffer.
            let base = unsafe { s.buffer.GetGPUVirtualAddress() };
            (s.gpu(address), s.gpu(address) - base)
        };
        match (biased, offset & 15) {
            (true, bias) => Some(gpu - bias),
            (false, 0) => Some(gpu),
            (false, _) => {
                once!(address = format_args!("{address:#x}"), "root SRV: not on 16 bytes, it reads zeros");
                #[cfg(feature = "diagnostics")]
                null(buffer_null::ROOT_OFF_16);
                None
            }
        }
    }

    /// For a shader that reads buffers through descriptors from tables or
    /// the view heap: the GPU address of the bound view heap's table of raw
    /// view shifts by host slot (`larp_shader::emit::SLOT_SHIFTS`), held
    /// by `list`.
    fn view_shifts(&mut self, list: &HostList) -> Option<u64> {
        // `LARP_FAST_HEAP_TABLES` (port; off: nothing): the last answer for
        // this list and these heaps, before the heap lookup.
        let fast = crate::renderfast::heap_table(&self.fast_tables[1], list.id(), self.heaps);
        if let crate::renderfast::Fast::Answer(gpu) = fast {
            return Some(gpu);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.shifts_gpu()?;
        crate::renderfast::heap_table_fill(&mut self.fast_tables[1], fast, list.id(), self.heaps, gpu);
        let asked = (list.id(), gpu);
        if self.heap_tables[1] == asked {
            return Some(gpu);
        }
        self.heap_tables[1] = asked;
        // The list may outlive the title's heap object, which owns the table.
        if let Some(buffer) = host.shifts_buffer()
            && list.first_use(buffer.as_raw() as usize)
        {
            list.keep(buffer);
        }
        Some(gpu)
    }

    /// For a shader that picks buffers from the view heap by an index it
    /// computes (SM 6.6 dynamic resources): the GPU address of the heap's
    /// table of element strides, with every buffer view of the heap given
    /// its host slot and its memory brought up to date when `list` is
    /// submitted. Tables tell us which views a draw reads; nothing tells
    /// us which of the heap's a computed index names, so all of them are
    /// made ready, once per list.
    /// shortcut: the buffers are read, not written: what such a shader
    /// writes through a picked unordered access view stays in the host
    /// copy. A list refreshes them where it first runs such a shader;
    /// title writes recorded later in the same list are not seen.
    fn packed_heap_buffers(&mut self, list: &HostList) -> Option<u64> {
        let fast = crate::renderfast::heap_table(&self.fast_tables[2], list.id(), self.heaps);
        if let crate::renderfast::Fast::Answer(gpu) = fast {
            return Some(gpu);
        }
        self.heap_buffers(list)?;
        let heap = self.heaps.iter().filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.packed_strides_gpu()?;
        crate::renderfast::heap_table_fill(&mut self.fast_tables[2], fast, list.id(), self.heaps, gpu);
        let asked = (list.id(), gpu);
        if self.heap_tables[2] != asked {
            let buffer = host.packed_strides_buffer()?;
            self.heap_tables[2] = asked;
            if list.first_use(buffer.as_raw() as usize) {
                list.keep(buffer);
            }
        }
        Some(gpu)
    }

    fn heap_buffers(&mut self, list: &HostList) -> Option<u64> {
        let _zone = larp_tracy::zone_fine!("draw: heap buffer views pass");
        // `LARP_FAST_HEAP_TABLES` (port; off: nothing): the last answer for
        // this list and these heaps, before the heap lookup.
        let fast = crate::renderfast::heap_table(&self.fast_tables[0], list.id(), self.heaps);
        if let crate::renderfast::Fast::Answer(gpu) = fast {
            return Some(gpu);
        }
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        let host = heap.host()?;
        let gpu = host.strides_gpu()?;
        crate::renderfast::heap_table_fill(&mut self.fast_tables[0], fast, list.id(), self.heaps, gpu);
        let asked = (list.id(), gpu);
        if self.heap_tables[0] == asked {
            return Some(gpu);
        }
        self.heap_tables[0] = asked;
        // `LARP_FAST_HEAP_TABLES=1` (the port's lifetime fix): every strides
        // table bound in the list is kept until it has run, a second view
        // heap's bound after the once-per-list pass included.
        let kept_early = crate::renderfast::heap_tables_live()
            && host.strides_buffer().is_some_and(|buffer| {
                if list.first_use(buffer.as_raw() as usize) {
                    list.keep(buffer);
                }
                true
            });
        // One key per list, as textures have: no title resource is there.
        const ONCE: usize = usize::MAX - 0x5e;
        if !list.first_use(ONCE) {
            return Some(gpu);
        }
        // The list may outlive the title's heap object, which owns the table.
        if !kept_early
            && let Some(buffer) = host.strides_buffer()
        {
            list.keep(buffer);
        }
        // The pass itself once per frame: per list it ran up to 51 times a
        // frame over 81,000 views and 4,100 host copies, 18 s of every
        // frame.
        // shortcut: what the title writes into such buffers between lists
        // of one frame is seen a frame late.
        static FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
        let frame = crate::frame::current();
        if FRAME.swap(frame, Ordering::Relaxed) == frame {
            return Some(gpu);
        }
        let started = std::time::Instant::now();
        // Diagnostics: the pass is a phase of its own (`crate::vmcalls`).
        let _phase = crate::vmcalls::enter(crate::vmcalls::Phase::HeapPass);
        // Per host heap: what each slot's buffer view reads, kept from pass
        // to pass ([`Picks`]; to look at all 83,000 slots takes 0.1 s at
        // best). A pass looks again at the slots something named since the
        // last one: the title wrote the slot (`HostHeap::buffer_changes`),
        // a release ended its view (`descriptor::ended_in`), or the host
        // copies of its memory changed (`descriptor::stage::changes_in`).
        // At a heap's first pass, and after more releases or changes than
        // their logs keep, it looks at all of them.
        let mut kept = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner());
        let picks = kept
            .get_or_insert_with(Default::default)
            .entry(std::ptr::from_ref(host) as usize)
            .or_default();
        // The counts before anything is resolved: what this pass finds
        // shows every change and release up to them, and a later one names
        // its slots at the next pass.
        let seq = crate::descriptor::stage::seq();
        let ended = crate::descriptor::ended_count();
        let changes = crate::descriptor::stage::changes_in(picks.seq, seq);
        let entries = crate::descriptor::ended_in(picks.ended, ended);
        let mut slots = host.buffer_changes();
        let mut why = [0u64; 5];
        let all = match (picks.passes, changes, entries) {
            (1.., Some(changes), Some(entries)) => {
                let written = slots.len();
                for entry in entries {
                    slots.extend(picks.by_entry.range((entry, 0)..=(entry, u32::MAX)).map(|&(_, slot)| slot));
                }
                let released = slots.len();
                if !changes.is_empty() {
                    let changes = joined(changes);
                    for (watch, at) in &picks.by_watch {
                        if meets(&changes, *watch) {
                            at.extend_into(&mut slots);
                        }
                    }
                }
                why[0] = written as u64;
                why[1] = (released - written) as u64;
                why[2] = (slots.len() - released) as u64;
                false
            }
            _ => {
                slots.extend(host.buffer_slots());
                slots.extend(picks.slots.keys().copied());
                true
            }
        };
        slots.sort_unstable();
        slots.dedup();
        if all {
            why[3] = slots.len() as u64;
        }
        picks.seq = seq;
        picks.ended = ended;
        picks.passes += 1;
        // In a diagnostics build, the sweep: a share of the heap's buffer
        // slots at every pass, named or not, so that each is looked at once
        // in `SWEEP_PASSES` passes. It checks the events above: a slot it
        // finds changed that none of them named is counted and said
        // (`HEAP_SWEEP_FOUND`), and brought up to date as a named one is.
        // (One run: none found in 45 reports, 16,000 slots swept a frame.)
        // Without it a slot is looked at when an event names it, and at no
        // other time.
        #[cfg(feature = "diagnostics")]
        let named = slots.len();
        #[cfg(feature = "diagnostics")]
        if !all {
            let share = host.buffer_slot_count().div_ceil(SWEEP_PASSES);
            let swept = host.buffer_slots_from(picks.cursor, share);
            picks.cursor = match swept.last() {
                Some(&last) if swept.len() == share => last.saturating_add(1),
                _ => 0,
            };
            for slot in swept {
                if slots[..named].binary_search(&slot).is_err() {
                    slots.push(slot);
                }
            }
            why[4] = (slots.len() - named) as u64;
        }
        for (count, n) in HEAP_PASS_WHY.iter().zip(why) {
            count.fetch_add(n, Ordering::Relaxed);
        }
        // Whether the device was there before the pass: a view that removes
        // it is named below.
        static GONE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        let mut alive = !GONE.load(Ordering::Relaxed) && crate::descriptor::host::device_removed().is_none();
        for (n, &index) in slots.iter().enumerate() {
            let _before = picks.take(index);
            // For a slot of the sweep's share: whether the title wrote it
            // since the pass began, and the counts now. Taken before the
            // look, which may make a copy itself.
            #[cfg(feature = "diagnostics")]
            let swept = (n >= named)
                .then(|| (host.buffer_changed(index), crate::descriptor::stage::seq(), crate::descriptor::ended_count()));
            let handle = heap.handle(index);
            let view = handle.and_then(|handle| host.mirror(index, handle, true));
            let now = match (&view, handle) {
                (Some(view), Some(handle)) => {
                    // Every 64 views while the device lives (a cheap query).
                    if alive
                        && n % 64 == 63
                        && let Some(why) = crate::descriptor::host::device_removed()
                    {
                        alive = false;
                        GONE.store(true, Ordering::Relaxed);
                        let last: Vec<String> = slots[n - 63..=n]
                            .iter()
                            .filter_map(|&i| crate::descriptor::view(heap.handle(i)?).map(|v| format!("{i}: {v:?}")))
                            .map(|s| s.chars().take(200).collect())
                            .collect();
                        tracing::error!(why, slot = index, "host device: removed while buffer views of the heap were made; one of: {last:#?}");
                        crate::host::log_removal_context();
                    }
                    // The copy the slot shows (`buffer_copy`), not the one
                    // the view's range alone would find.
                    crate::descriptor::host::buffer_copy_watched(view).map(|(found, watch)| {
                        let copy = found.map(|((shadow, address, len), _)| {
                            #[cfg(feature = "diagnostics")]
                            if host.shows(index, &shadow.buffer) == Some(false) {
                                HEAP_VIEWS_ELSEWHERE.fetch_add(1, Ordering::Relaxed);
                            }
                            (shadow.shared(), address, address + len)
                        });
                        Picked { copy, watch, entry: crate::descriptor::entry_at(handle) }
                    })
                }
                _ => None,
            };
            #[cfg(feature = "diagnostics")]
            if let Some((written, seq_then, ended_then)) = swept
                && let before = &_before
                && let Some(what) = Picks::unheard(before.as_ref(), view.is_some(), now.as_ref())
                && !written
            {
                // Named since the pass began, for the next pass: by a
                // change of the copies of its memory, or by a release that
                // ended its view. (A log that lost some counts as naming.)
                let watches = [before.as_ref().map(|p| p.watch), now.as_ref().map(|p| p.watch)];
                let changed = crate::descriptor::stage::changes_in(seq, seq_then).is_none_or(|told| {
                    let told = joined(told);
                    watches.iter().flatten().any(|watch| meets(&told, *watch))
                });
                let released = crate::descriptor::ended_in(ended, ended_then).is_none_or(|gone| {
                    before.as_ref().and_then(|p| p.entry).is_some_and(|entry| gone.contains(&entry))
                });
                if !changed && !released {
                    HEAP_SWEEP_FOUND[what].fetch_add(1, Ordering::Relaxed);
                    static SAID: AtomicU64 = AtomicU64::new(0);
                    if SAID.fetch_add(1, Ordering::Relaxed) < 32 {
                        const WHAT: [&str; 5] = [
                            "its view had ended",
                            "its memory has no copy any more",
                            "its memory has a copy where it had none",
                            "its memory has another copy",
                            "its view reads another range of the same copy",
                        ];
                        let text: String =
                            view.as_ref().map(|v| format!("{v:?}")).unwrap_or_default().chars().take(200).collect();
                        tracing::warn!(
                            slot = index,
                            found = WHAT[what],
                            watched = ?before.as_ref().map(|p| format!("{:#x}..{:#x}", p.watch.0, p.watch.1)),
                            entry = ?before.as_ref().and_then(|p| p.entry),
                            view = %text,
                            "buffer views picked by index: the sweep found a slot changed that no event had named (the \
                             first 32 are said)"
                        );
                    }
                }
            }
            if let Some(now) = now {
                picks.put(index, now);
            }
        }
        // Per host copy, the span its picked views cover ([`Picks`]' own).
        // `only_held` copies are shared via one immutable `Arc<HeldSnapshot>`
        // and recorded with all remaining refreshes under a single `deferred`
        // lock (Velox `fad3878` 6B.4), avoiding ~6,400 `Arc<Shadow>` clones,
        // ~6,400 mutex lock/unlocks, and ~6,400 reaper drops per frame.
        let views = picks.views;
        let copies = picks.spans.len();
        let mut bytes: u64 = 0;
        #[cfg(not(feature = "diagnostics"))]
        {
            let held_snap = picks.held_snapshot();
            list.defer_heap_views(
                held_snap,
                picks.spans.values_mut().filter_map(|span| {
                    if span.from.is_empty() {
                        return None;
                    }
                    let from = span.min_from;
                    let to = span.max_to;
                    let len = to.saturating_sub(from);
                    bytes += len;
                    if span.only_held {
                        return span
                            .shadow
                            .has_open_lock()
                            .then(|| crate::host::HeapViewItem::OpenLock(&span.shadow, from, len, Ask::sized(Who::HeapViews, len)));
                    }
                    if span.unwatched {
                        // At most one whole refresh of it a frame.
                        const EVERY: u64 = 1;
                        if span.last_whole_frame != u64::MAX && frame < span.last_whole_frame + EVERY {
                            return None;
                        }
                        span.last_whole_frame = frame;
                    }
                    Some(crate::host::HeapViewItem::Refresh(&span.shadow, from, len, Ask::sized(Who::HeapViews, len)))
                }),
            );
            drop(kept);
        }
        #[cfg(feature = "diagnostics")]
        {
            let spans: Vec<(std::sync::Arc<crate::shadow::Shadow>, u64, u64, bool)> = picks
                .spans
                .values_mut()
                .filter_map(|span| {
                    if span.from.is_empty() {
                        return None;
                    }
                    let from = span.min_from;
                    let to = span.max_to;
                    bytes += to.saturating_sub(from);
                    let skip = if !span.only_held && span.unwatched {
                        const EVERY: u64 = 1;
                        if span.last_whole_frame != u64::MAX && frame < span.last_whole_frame + EVERY {
                            true
                        } else {
                            span.last_whole_frame = frame;
                            false
                        }
                    } else {
                        false
                    };
                    (!skip).then(|| (span.shadow.clone(), from, to, span.only_held))
                })
                .collect();
            drop(kept);
            for (shadow, from, to, _) in &spans {
                shadow.refresh(list, *from, to - from, Ask::sized(Who::HeapViews, to - from));
            }
        }
        HEAP_PASS_VIEWS[0].fetch_add(slots.len() as u64, Ordering::Relaxed);
        HEAP_PASS_VIEWS[1].fetch_add(copies as u64, Ordering::Relaxed);
        HEAP_BUFFER_PASSES.fetch_add(1, Ordering::Relaxed);
        HEAP_BUFFER_MICROS.fetch_add(started.elapsed().as_micros() as u64, Ordering::Relaxed);
        static LOGGED: AtomicU64 = AtomicU64::new(0);
        // The first pass and every growth of the set by half.
        let seen = LOGGED.load(Ordering::Relaxed);
        if u64::from(views) > seen + seen / 2 {
            LOGGED.store(u64::from(views), Ordering::Relaxed);
            tracing::debug!(
                slots = slots.len(),
                views,
                copies,
                mb = bytes >> 20,
                ms = started.elapsed().as_millis(),
                "buffer views picked by index: those of the heap made ready"
            );
        }
        Some(gpu)
    }

    /// For the frame listing, after a dropped dispatch's line: its group
    /// counts and the compute root arguments it was recorded with (root
    /// constants as hex dwords, root views with the title buffer they
    /// point into). A program that does not translate has no bindings to
    /// list; these say which memory it would have read and written.
    #[cfg(feature = "diagnostics")]
    fn list_dropped_roots(&self, groups: [u32; 3]) {
        crate::capture::op(0, || {
            use std::fmt::Write;
            let [x, y, z] = groups;
            let mut text = format!("  its roots ({x}x{y}x{z}):");
            for (slot, root) in self.compute.iter().enumerate() {
                match root {
                    Root::None => {}
                    Root::Table(a) => {
                        let _ = write!(text, " {slot}=table {a:#x}");
                    }
                    Root::Constants(v) => {
                        let _ = write!(text, " {slot}=constants {:x?}", &v[..v.len().min(48)]);
                    }
                    Root::View(a, size) => {
                        let _ = write!(text, " {slot}=view {a:#x}");
                        if *size != 0 {
                            let _ = write!(text, " of {size} bytes");
                        }
                        match crate::shadow::extent(*a) {
                            Some((start, len)) => {
                                let _ = write!(text, " in buffer {start:#x}+{len:#x}");
                            }
                            None => text.push_str(" in no buffer"),
                        }
                    }
                }
            }
            text
        });
    }

    /// Diagnostics: a draw, dispatch or indirect execution was recorded
    /// into `list` (`compute`: with the compute roots). Its unordered access
    /// views ([`State::view_keys`]) are compared with those bound earlier in
    /// the host list (`crate::barriers` counts):
    /// - `indirect`, an indirect execution of the title's record: `None`
    ///   when clamped, else the record's range. As
    ///   [`crate::barriers::Execution`] has it: the record in a view bound
    ///   earlier in the list, and
    ///   whether a title barrier ordering execute-indirect stands after the
    ///   last such bind; or bound nowhere earlier in it.
    /// - Whether a command that may store bound one of the views earlier in
    ///   the list with no barrier call since: on the host nothing orders the
    ///   two (texture transitions the layer records at binds are not
    ///   counted as barrier calls: an upper bound).
    #[cfg(feature = "diagnostics")]
    fn note_views(&mut self, list: &HostList, compute: bool, indirect: Option<Option<(u64, u64)>>) {
        let (calls, ordering) = crate::barriers::epochs(list);
        let id = list.id();
        let mut views = std::mem::take(&mut self.views);
        if views.list != id {
            views.bound.clear();
            views.indirect = false;
            views.list = id;
        }
        views.keys.clear();
        let stores = self.view_keys(compute, &mut views.keys);
        if let Some(record) = indirect {
            use crate::barriers::Execution;
            let first = !std::mem::replace(&mut views.indirect, true);
            let e = match record {
                None => Execution::Clamped,
                Some((at, len)) => {
                    let r = ViewKey::Range(at, at.saturating_add(len.max(1)));
                    match views.bound.iter().filter(|b| b.key.meets(&r)).map(|b| b.ordering).max() {
                        Some(last) => Execution::Bound(last < ordering),
                        None => Execution::Elsewhere,
                    }
                }
            };
            crate::barriers::execution(e, first);
        }
        if views.keys.iter().any(|k| views.bound.iter().any(|b| b.stored == Some(calls) && b.key.meets(k))) {
            crate::barriers::unordered(indirect.is_some());
        }
        let Views { bound, keys, .. } = &mut views;
        for k in keys.iter() {
            match bound.iter_mut().find(|b| b.key == *k) {
                Some(b) => {
                    b.ordering = ordering;
                    if stores {
                        b.stored = Some(calls);
                    }
                }
                None => bound.push(Bound { key: *k, ordering, stored: stores.then_some(calls) }),
            }
        }
        self.views = views;
    }

    /// Diagnostics: the unordered access views the bound pipeline's stages
    /// name, into `keys`: root views by the title's address and the size
    /// its setter stored (4 bytes when none), the first view of each table
    /// entry the program reads as unordered access (buffers by the range
    /// they view, textures by resource); the layer's own slots and the views
    /// a program picks from the heap by index are not seen. Whether a stage
    /// may store.
    #[cfg(feature = "diagnostics")]
    fn view_keys(&self, compute: bool, keys: &mut Vec<ViewKey>) -> bool {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let roots = self.roots_ref(compute);
        let mut stores = false;
        for stage in &p.stages {
            let t = stage.translated();
            stores |= t.stores || t.stores_images;
            for &(slot, _) in &stage.root_uavs {
                if slot >= larp_shader::emit::sites::SLOT_RTAS {
                    continue;
                }
                if let Some(&Root::View(address, size)) = roots.get(usize::from(slot)) {
                    keys.push(ViewKey::Range(address, address.saturating_add(size.max(4))));
                }
            }
            for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind == ResourceType::Uav) {
                let Some(&Root::Table(table)) = roots.get(usize::from(u.slot)) else {
                    continue;
                };
                let Some(view) = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) else {
                    continue;
                };
                let key = match (crate::descriptor::host::buffer_range(&view), &view) {
                    (Some((at, len)), _) => ViewKey::Range(at, at.saturating_add(len.max(1))),
                    (None, View::Unordered(r, _, desc)) => match crate::resource::buffer_bytes(*r as This) {
                        Some((base, size)) if desc.is_none() => {
                            ViewKey::Range(base as u64, (base as u64).saturating_add(size.max(1)))
                        }
                        _ => ViewKey::Texture(*r),
                    },
                    (None, View::Placed(true, _, desc)) => {
                        ViewKey::Texture((u64::from(desc[10]) | u64::from(desc[11]) << 32) as usize)
                    }
                    _ => continue,
                };
                keys.push(key);
            }
        }
        stores
    }

    /// A compute dispatch of `p` is about to bind: whether the barriers the
    /// list holds (`crate::barrierhold`) may stay held past it. They stay if
    /// everything the dispatch can read or write is known and touches no held
    /// buffer, and the set has not been passed over too often; else the whole
    /// set is recorded now, before the bind records anything.
    fn settle_held(&mut self, list: &HostList, p: &HostPipeline) {
        if !list.has_held() {
            return;
        }
        let Some(ranges) = list.with_held(|h| h.can_pass().then(|| h.ranges().to_vec())) else {
            list.flush_held(crate::barrierhold::Flush::Other);
            return;
        };
        let mut reach = crate::barrierhold::Reach::default();
        self.dispatch_reach(p, &ranges, &mut reach);
        if reach.disjoint() {
            list.with_held(|h| h.pass());
        } else {
            // (A reach that cannot be listed counts as touching.)
            list.flush_held(crate::barrierhold::Flush::Overlap);
        }
    }

    /// Everything a compute dispatch of `p` can touch of title buffers, as far
    /// as `ranges` (the title ranges of the held buffers' copies) go. Covered:
    /// the console root CBVs, root SRVs and root UAVs the title set (by the
    /// whole of the host copy their address lies in; an address in a block of
    /// the list's own upload memory or the null page touches no copy); and
    /// sampler tables, which name no buffer. Not listed, so touching
    /// everything: a stage that reads title memory by address, traces or walks
    /// structures, reads its view tables through lists (every table of
    /// views, bindless access by index), a CBV read through a table, any
    /// root slot of the layer's own (positions, counters, faults, the
    /// directory, strides, shifts, structure views), a root view the title did
    /// not set or an address with no host copy.
    fn dispatch_reach(&self, p: &HostPipeline, ranges: &[(u64, u64)], reach: &mut crate::barrierhold::Reach) {
        for stage in &p.stages {
            let plan = &stage.plan;
            if plan.memory
                || plan.structures
                || plan.has_table_views()
                || stage.walks_listed
                || stage.heap_structures
                || !stage.bound_table_cbvs.is_empty()
                || !stage.table_cbvs.is_empty()
            {
                reach.unknown();
                return;
            }
            let slots = stage
                .console_cbvs
                .iter()
                .map(|&(slot, _)| slot)
                .chain(stage.root_srvs.iter().map(|&(slot, _)| slot))
                .chain(stage.root_uavs.iter().map(|&(slot, _)| slot));
            for slot in slots {
                // The title's own root slots are below 0x80; the layer's are not.
                if slot >= 0x80 {
                    reach.unknown();
                    return;
                }
                let Some(&Root::View(address, _)) = self.roots_ref(true).get(usize::from(slot)) else {
                    reach.unknown();
                    return;
                };
                if crate::shadow::in_null_page(address) || self.in_upload_block(address) {
                    continue;
                }
                match crate::shadow::find(address, 1) {
                    Some(copy) => {
                        let (start, len) = copy.span();
                        reach.range(ranges, start, start.saturating_add(len));
                    }
                    None => {
                        reach.unknown();
                        return;
                    }
                }
            }
        }
    }

    /// Runs a dispatch on the host. `threads`: x, y and z count threads
    /// (`DispatchX` with the hardware's `USE_THREAD_DIMENSIONS`), else
    /// thread groups.
    pub(crate) fn dispatch(&mut self, list: &HostList, x: u32, y: u32, z: u32, threads: bool) {
        if crate::pipeline::is_skipped(self.pipeline as This) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return;
        }
        // The console's structure builder never runs (`crate::bvh`): reached only with its
        // calls not hooked.
        if crate::pipeline::is_builder(self.pipeline as This) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            once!("ray-tracing structure builder: a stage of the console's is dispatched (its calls are not hooked), not run");
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_why_of(
                self.pipeline as This,
                "a stage of the console's ray-tracing structure builder, which never runs".to_owned(),
            );
            return;
        }
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            once!(
                pipeline = format_args!("{:#x}", self.pipeline),
                "dispatch: dropped, no host pipeline"
            );
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            {
                crate::pipeline::note_drop(self.pipeline as This);
                self.list_dropped_roots([x, y, z]);
            }
            return;
        };
        if !p.compute {
            once!("dispatch: dropped, with a graphics pipeline");
            return;
        }
        // Held barriers stay held only past a dispatch that touches none of them.
        self.settle_held(list, p);
        if !self.bind(list, p, true) {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            return;
        }
        crate::cardmem::placeline::drawn();
        let asked = [x, y, z];
        let [x, y, z] = if threads { groups_of(p, asked) } else { asked };
        #[cfg(feature = "diagnostics")]
        if threads {
            let all = |n: [u32; 3]| n.iter().map(|n| u64::from(*n)).product();
            crate::list::note_dispatch_x(all(asked), all([x, y, z]));
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| self.op_text(format!("dispatch {x}x{y}x{z}"), true));
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("dispatch"));
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, true, || format!("dispatch {x}x{y}x{z}"));
        match group_base(p) {
            Some((param, dword)) if x > crate::indirect::PART => {
                // More than the host runs in one dimension: in parts.
                // SAFETY: an open list with everything set; the parameter
                // and dword are the pipeline's.
                unsafe {
                    let mut base = 0;
                    while base < x {
                        list.list.SetComputeRoot32BitConstant(param, base, dword);
                        let _t = crate::hostcalls::issue(crate::hostcalls::Call::Dispatch);
                        list.list.Dispatch((x - base).min(crate::indirect::PART), y, z);
                        base += crate::indirect::PART;
                    }
                    list.list.SetComputeRoot32BitConstant(param, 0, dword);
                }
                self.sent.forget(true, param);
            }
            // SAFETY: an open list with everything set.
            _ => {
                let _t = crate::hostcalls::issue(crate::hostcalls::Call::Dispatch);
                unsafe { list.list.Dispatch(x, y, z) }
            }
        }
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, true, None);
        DISPATCHED.fetch_add(1, Ordering::Relaxed);
    }

    /// With the pass recorder on (`crate::passrec`), before an execution of
    /// the bound pipeline (`what`: the command as recorded): what it reads
    /// is recorded, and what [`crate::passrec::after`] copies of what it
    /// writes.
    #[cfg(feature = "diagnostics")]
    fn record_before(&self, list: &HostList, compute: bool, what: impl FnOnce() -> String) -> Option<crate::passrec::Token> {
        if !crate::passrec::on() {
            return None;
        }
        let p = crate::pipeline::host_pipeline(self.pipeline as This)?;
        let (targets, depth): (&[usize], _) =
            if compute { (&[], None) } else { (&self.targets, Some((self.depth, self.depth_state != DEPTH_READ))) };
        crate::passrec::before(list, p, what, || self.record_views(p, compute), targets, depth)
    }

    /// The views the tables of `p`'s stages name, as the title's records
    /// have them now: each table's entries the stage names and those it
    /// picks by a root constant (a range of several views is named by its
    /// first; a view the program reaches by a heap index it computes is not
    /// here).
    #[cfg(feature = "diagnostics")]
    fn record_views(&self, p: &HostPipeline, compute: bool) -> Vec<crate::passrec::Named> {
        let roots = self.roots_ref(compute);
        let mut out = Vec::new();
        for stage in &p.stages {
            for table_plan in &stage.plan.tables {
                let Some(&Root::Table(table)) = roots.get(usize::from(table_plan.slot)) else {
                    continue;
                };
                let mut entries: Vec<u32> = table_plan
                    .named
                    .iter()
                    .enumerate()
                    .filter(|(_, n)| n.is_some())
                    .map(|(k, _)| k as u32)
                    .collect();
                for index in &table_plan.indexed {
                    let constant = self.user_value(compute, index.constant_slot, RootType::Constants, index.constant_dword);
                    entries.push(index.byte_offset.wrapping_add(constant << index.shift) / 32);
                }
                entries.sort_unstable();
                entries.dedup();
                for k in entries.into_iter().filter(|&k| k < LIST_MOST) {
                    if let Some(view) = crate::descriptor::view(table + u64::from(k) * 32) {
                        out.push(crate::passrec::Named { stage: stage.shader.stage, slot: table_plan.slot, entry: k, view });
                    }
                }
            }
        }
        out
    }

    /// Before a draw in a frame whose targets are dumped: the grid of
    /// pixels of its first target (`capture::probe_cells`), read now or as
    /// the draw before it on this list left it. With the draw's line in the
    /// frame's operations, for [`State::cells_after`].
    #[cfg(feature = "diagnostics")]
    fn cells_before(&self, list: &HostList) -> Option<(u64, usize, u64)> {
        let target = *self.targets.first()?;
        let texture = crate::resource::host_made(target as This)?;
        let (on, of, slot) = CELLS_READ.with(std::cell::Cell::get);
        let before = if on == std::ptr::from_ref(list) as usize && of == target {
            slot
        } else {
            crate::capture::probe_cells(&list.list, texture)?
        };
        Some((crate::capture::last_op(), target, before))
    }

    /// After the draw [`State::cells_before`] was called for: reads the
    /// grid again and notes the two for the frame's `frame-<n>-cells.txt`.
    #[cfg(feature = "diagnostics")]
    fn cells_after(&self, list: &HostList, before: Option<(u64, usize, u64)>) {
        CELLS_READ.with(|c| c.set((0, 0, 0)));
        let Some((op, target, before)) = before else { return };
        let Some(texture) = crate::resource::host_made(target as This) else { return };
        let Some(after) = crate::capture::probe_cells(&list.list, texture) else { return };
        crate::capture::cells_of_draw(op, target, before, after);
        CELLS_READ.with(|c| c.set((std::ptr::from_ref(list) as usize, target, after)));
    }

    /// With `LARP_DUMP_DRAW_BYTES`, in a frame whose targets are dumped,
    /// after the draw's line in the frame's operations and before the draw:
    /// for each stage whose hash the switch names, the views its program
    /// reads, with where the host holds each one's bytes, to
    /// `capture::draw_bytes` (`frame-<n>-bytes.txt`).
    ///
    /// `arguments`: an indirect execution's record, read with the first
    /// named stage. Of a dispatch only that is read.
    #[cfg(feature = "diagnostics")]
    fn draw_bytes(&self, list: &HostList, arguments: Option<crate::capture::ByteView>) {
        let Some(wanted) = crate::capture::bytes_wanted() else { return };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else { return };
        let mut arguments = arguments;
        // (The draw's line: the dump's own wait adds one.)
        let op = crate::capture::last_op();
        for stage in &p.stages {
            let hash = stage.shader.hash.to_ascii_lowercase();
            let mut entries = wanted.iter().filter(|w| hash.starts_with(w.hash.as_str())).peekable();
            if entries.peek().is_none() {
                continue;
            }
            let follows: Vec<&crate::capture::Follow> = entries.flat_map(|w| &w.follows).collect();
            let (notes, mut views) = if p.compute {
                (vec!["a dispatch: only its arguments are read".to_owned()], Vec::new())
            } else {
                self.bytes_of(stage, &follows)
            };
            if let Some(arguments) = arguments.take() {
                views.insert(0, arguments);
            }
            crate::capture::draw_bytes(list, op, stage.shader.hash.clone(), notes, views);
        }
    }

    /// [`State::draw_bytes`] for one stage of a draw: lines for what is not
    /// read, and the views to read (each with its name in the op record,
    /// its title address, and the host buffer and offset holding its bytes
    /// as the bind found them, or why none is read). Then, per follow, the
    /// source's word and the target's bytes at the offset it gives, or the
    /// bytes of the view its heap pick names.
    #[cfg(feature = "diagnostics")]
    fn bytes_of(
        &self,
        stage: &crate::pipeline::host::Stage,
        follows: &[&crate::capture::Follow],
    ) -> (Vec<String>, Vec<crate::capture::ByteView>) {
        use crate::capture::ByteView;
        // The host buffer, the offset in it, what it is, and the bytes of
        // it from there that hold the view's memory; or why none is read.
        type Host = Result<(ID3D12Resource, u64, String, u64), String>;
        let t = stage.translated();
        let mut notes = Vec::new();
        if t.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
            notes.push("reads title memory by address too: those reads are not listed".to_owned());
        }
        if t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES) {
            notes.push("picks buffers from the view heap by index too: only those user data names are listed".to_owned());
        }
        // A host copy at a title address: its buffer and the address's
        // offset there.
        let copy_at = |s: &crate::shadow::Shadow, address: u64| -> (ID3D12Resource, u64, String, u64) {
            // SAFETY: a live buffer.
            let base = unsafe { s.buffer.GetGPUVirtualAddress() };
            let what = format!("copy {} {}", s.id(), s.placement());
            (s.buffer.clone(), s.gpu(address) - base, what, s.left(address))
        };
        // A buffer view's host bytes: the copy the slot's making finds.
        let buffer_view = |view: &View| -> Option<(u64, u64, Host)> {
            let (address, len) = crate::descriptor::host::buffer_range(view)?;
            let host = match crate::descriptor::host::buffer_copy(view) {
                Some((s, a, _)) => Ok(copy_at(&s, a)),
                None if len == 0 => Err("an empty view".to_owned()),
                None => Err("no host copy".to_owned()),
            };
            Some((address, len, host))
        };
        // (name, title address, view bytes if known, host)
        let mut base: Vec<(String, u64, Option<u64>, Host)> = Vec::new();
        for (views, what) in [(&stage.root_cbvs, "cbv"), (&stage.root_srvs, "srv"), (&stage.root_uavs, "uav")] {
            for &(slot, _) in views {
                if slot >= 0x80 {
                    continue;
                }
                let name = format!("root{slot} {what}");
                let Some(&Root::View(address, size)) = self.roots_ref(false).get(usize::from(slot)) else {
                    notes.push(format!("{name}: not set"));
                    continue;
                };
                if crate::shadow::in_null_page(address) {
                    notes.push(format!("{name} {address:#x}: a null address (a buffer of zeros)"));
                    continue;
                }
                let block = self
                    .upload_blocks
                    .iter()
                    .find(|b| b.start <= address && address - b.start < b.len);
                let host: Host = match block {
                    // A view inside a block the list handed out: the
                    // block's bytes in the list's upload memory.
                    Some(UploadBlock { start, len, copy: Some((buffer, offset, gpu)) })
                        if what != "uav" && (what == "srv" || (gpu + address - start) % 256 == 0) =>
                    {
                        let into = address - start;
                        Ok((buffer.clone(), offset + into, "list upload block".to_owned(), len - into))
                    }
                    Some(UploadBlock { copy: None, .. }) if what != "uav" => {
                        Err("in a list upload block not yet copied".to_owned())
                    }
                    _ => match crate::shadow::find(address, 1) {
                        None => Err("no host copy".to_owned()),
                        // A root constant view not on 256 bytes of a copy
                        // the GPU does not own: filled in scratch (`root_view`).
                        Some(s) if what == "cbv" && s.gpu(address) % 256 != 0 && !s.owned() => Err(
                            "constants not on 256 bytes of their copy: filled from title memory into list scratch at \
                             submission"
                                .to_owned(),
                        ),
                        Some(s) => Ok(copy_at(&s, address)),
                    },
                };
                base.push((name, address, (size != 0).then_some(size), host));
            }
        }
        for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
            let kind = format!("{:?}", u.kind).to_ascii_lowercase();
            let name = format!("s{}+{} {kind}", u.slot, u.table_offset_dwords);
            let Some(Root::Table(table)) = self.roots_ref(false).get(usize::from(u.slot)) else {
                notes.push(format!("{name}: table not set"));
                continue;
            };
            match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                None => notes.push(format!("{name}: no view in the title's slot")),
                Some(View::Constant(address, size)) => {
                    let len = u64::from(size);
                    let on_card = crate::shadow::find(address, len).filter(|s| {
                        let (a, end) = (address as usize, (address + len) as usize);
                        (crate::host::late()
                            && crate::host::flights_write(a, end)
                            && !s.writes_stay()
                            && crate::host::flights_write_only(s, a, end))
                            || ((crate::regions::owned(a, size as usize) || crate::pieces::holds(address, len))
                                && s.owned())
                    });
                    let host = match on_card {
                        // Copied on the card from its host copy, on the list.
                        Some(s) => Ok(copy_at(&s, address)),
                        None => Err("constants: filled from title memory into list scratch at submission".to_owned()),
                    };
                    base.push((name, address, Some(len), host));
                }
                Some(view) => {
                    if let Some((address, len, host)) = buffer_view(&view) {
                        base.push((name, address, Some(len), host));
                    }
                }
            }
        }
        // User data that names a slot of the view heap holding a buffer
        // view (as the op record reads them).
        let heap = (self.heaps[0] != 0).then(|| crate::descriptor::heap(self.heaps[0] as This));
        for u in &t.host.user_data {
            if let RootType::Other(_) = u.root {
                continue;
            }
            let v = self.user_value(false, u.slot, u.root, u.dword);
            let index = if u.root == RootType::Table { v / 32 } else { v };
            let Some(view) = heap.and_then(|h| h.handle(index)).and_then(crate::descriptor::view) else {
                continue;
            };
            if let Some((address, len, host)) = buffer_view(&view) {
                base.push((format!("u{} heap slot {index}", u.index), address, Some(len), host));
            }
        }
        // The host side of the bytes `by` past a view's first.
        let shift = |host: &Host, by: u64| -> Host {
            match host.clone()? {
                (_, _, what, left) if by >= left => Err(format!("{what}: {by:#x} is past the bytes it holds ({left:#x})")),
                (buffer, offset, what, left) => Ok((buffer, offset + by, what, left - by)),
            }
        };
        let mut views: Vec<ByteView> = base
            .iter()
            .map(|(name, address, len, host)| ByteView {
                label: name.clone(),
                address: *address,
                // A view of unknown length: its first 128 bytes.
                len: len.unwrap_or(128).min(crate::capture::BYTES_SLOT),
                note: len.map(|l| format!("view {l:#x}")).unwrap_or_default(),
                host: host.clone(),
            })
            .collect();
        let named = |n: &str| base.iter().find(|b| b.0.split(' ').next() == Some(n));
        // `len` bytes of a view from byte `by`, in pieces of what one read
        // holds.
        let pieces = |views: &mut Vec<ByteView>, label: &str, note: String, address: u64, host: &Host, by: u64, len: u64| {
            const PIECE: u64 = 128;
            for at in (0..len).step_by(PIECE as usize) {
                views.push(ByteView {
                    label: if at == 0 { label.to_owned() } else { format!("{label} +{at:#x}") },
                    address: address.wrapping_add(by + at),
                    len: (len - at).min(PIECE),
                    note: if at == 0 { note.clone() } else { String::new() },
                    host: shift(host, by + at),
                });
            }
        };
        for f in follows {
            if let Some(pick) = &f.pick {
                let spec = format!("heap@{}", f.source);
                let Some(u) = t
                    .host
                    .user_data
                    .iter()
                    .find(|u| u.index == pick.user && !matches!(u.root, RootType::Other(_)))
                else {
                    notes.push(format!("{spec}: the program has no such user data"));
                    continue;
                };
                let v = u64::from(self.user_value(false, u.slot, u.root, u.dword));
                let slot = v & pick.slot_mask;
                let picked = heap
                    .and_then(|h| h.handle(slot as u32))
                    .and_then(crate::descriptor::view)
                    .and_then(|view| buffer_view(&view));
                let Some((address, len, host)) = picked else {
                    notes.push(format!("{spec}: value {v:#x}, heap slot {slot} holds no buffer view"));
                    continue;
                };
                let by = ((v >> pick.shift) & pick.element_mask).wrapping_mul(f.scale);
                let note = format!(
                    "value {v:#x}: heap slot {slot}, view {address:#x} of {len:#x} bytes, from byte {by:#x}{}",
                    if by >= len { ", past its end" } else { "" }
                );
                pieces(&mut views, &spec, note, address, &host, by, f.len);
                continue;
            }
            let mut spec = format!("{}@{}.{}", f.target, f.source, f.word);
            if f.shift != 0 {
                spec.push_str(&format!(">>{}", f.shift));
            }
            if f.mask != u64::from(u32::MAX) {
                spec.push_str(&format!("&{}", f.mask));
            }
            spec.push_str(&format!("*{}", f.scale));
            if f.count != 1 {
                spec.push_str(&format!("^{}/{}", f.count, f.stride));
            }
            let Some(source) = named(&f.source) else {
                notes.push(format!("{spec}: the program reads no such view"));
                continue;
            };
            // `None`: the heap slot the value names (`slot@`).
            let target = if f.target == "slot" {
                None
            } else {
                let Some(target) = named(&f.target) else {
                    notes.push(format!("{spec}: the program reads no such view"));
                    continue;
                };
                Some(target)
            };
            // Per heap slot named, the elements that name it.
            let mut slots: std::collections::BTreeMap<u64, Vec<u64>> = std::collections::BTreeMap::new();
            let (mut spent, mut unreadable) = (0u64, 0u64);
            for e in 0..f.count {
                let at = e * f.stride + f.word * 4;
                let past = source.2.is_some_and(|l| at + 4 > l);
                if past && f.count > 1 {
                    notes.push(format!("{spec}: element {e} on is past the source view's end"));
                    break;
                }
                if f.count == 1 && target.is_some() {
                    views.push(ByteView {
                        label: format!("{} word {}", f.source, f.word),
                        address: source.1 + at,
                        len: 4,
                        note: if past { "past the view's end".to_owned() } else { String::new() },
                        host: shift(&source.3, at),
                    });
                }
                let mut word = [0u8; 4];
                if !crate::host::read_title((source.1 + at) as *const u8, &mut word) {
                    unreadable += 1;
                    continue;
                }
                let word = u64::from(u32::from_le_bytes(word));
                let by = ((word >> f.shift) & f.mask).wrapping_mul(f.scale);
                let Some(target) = target else {
                    slots.entry(by).or_default().push(e);
                    continue;
                };
                if spent + f.len > crate::capture::FOLLOW_MOST {
                    notes.push(format!("{spec}: elements from {e} on not read (more than the bytes one follow reads)"));
                    break;
                }
                spent += f.len;
                let note = format!(
                    "word {word:#x} -> {by:#x} into the view{}",
                    if target.2.is_some_and(|l| by >= l) { ", past its end" } else { "" }
                );
                let label = if f.count == 1 {
                    format!("{}@{}.{}", f.target, f.source, f.word)
                } else {
                    format!("{}@{}.{}[{e}]", f.target, f.source, f.word)
                };
                pieces(&mut views, &label, note, target.1, &target.3, by, f.len);
            }
            if unreadable > 0 {
                notes.push(format!("{spec}: the source's word is unreadable in {unreadable} element(s)"));
            }
            let view_heap = self
                .heaps
                .iter()
                .filter(|&&h| h != 0)
                .map(|&h| crate::descriptor::heap(h as This))
                .find(|h| !h.samplers());
            for (index, elements) in &slots {
                let mut named_by: Vec<String> = elements.iter().take(8).map(u64::to_string).collect();
                if elements.len() > 8 {
                    named_by.push(format!("and {} more", elements.len() - 8));
                }
                let what = match (u32::try_from(*index), view_heap) {
                    (Err(_), _) => "past any heap".to_owned(),
                    (_, None) => "no view heap set".to_owned(),
                    (Ok(index), Some(h)) => match h.host() {
                        Some(host) => host.describe_pick(index, h.handle(index)),
                        None => "the view heap has no host heap".to_owned(),
                    },
                };
                notes.push(format!(
                    "{spec}: heap slot {index} (named by {} element(s): {}): {what}",
                    elements.len(),
                    named_by.join(" ")
                ));
            }
        }
        (notes, views)
    }

    /// What a draw or dispatch runs, for the device-removed report of a
    /// build without diagnostics (`HostList::note_program`): its kind and
    /// the pipeline, whose name is its programs'.
    #[cfg(not(feature = "diagnostics"))]
    fn program_text(&self, kind: &str) -> String {
        match crate::pipeline::host_pipeline(self.pipeline as This) {
            Some(p) => format!("{kind} {}", p.name),
            None => kind.to_owned(),
        }
    }

    /// What a draw or dispatch runs, for the device-removed report
    /// (diagnostics): the pipeline, then per stage the user data it gets
    /// (with the view at that heap index, if one is), the host addresses
    /// of its root views and the views its tables name.
    #[cfg(feature = "diagnostics")]
    fn op_text(&self, kind: String, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return kind;
        };
        let mut text = format!("{kind} {}", p.name);
        // What it draws into (a dispatch writes through its views below).
        if !compute {
            let described = |t: usize| {
                crate::resource::host_made(t as This).map(|r| {
                    // SAFETY: a live resource.
                    let d = unsafe { r.GetDesc() };
                    format!("{t:#x} {}x{} f{}", d.Width, d.Height, d.Format.0)
                })
            };
            let targets: Vec<String> = self.targets.iter().filter_map(|&t| described(t)).collect();
            let _ = write!(text, " targets {targets:?} depth {:?} state [{}]", described(self.depth), p.state);
            // The title's scissor and viewport at this draw (the first of
            // each): the title draws what it sees through a
            // portal (a window, from inside a room) under the portal's
            // rectangle, and the listing did not say which draws those are.
            if let Some(r) = self.scissors.first() {
                let _ = write!(text, " scissor [{} {} {} {}]", r.left, r.top, r.right, r.bottom);
            }
            if let Some(v) = self.viewports.first() {
                let _ = write!(
                    text,
                    " viewport [{} {} {} {} depth {}..{}]",
                    v.TopLeftX, v.TopLeftY, v.Width, v.Height, v.MinDepth, v.MaxDepth
                );
            }
        }
        let views = (self.heaps[0] != 0)
            .then(|| crate::descriptor::heap(self.heaps[0] as This).host())
            .flatten();
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}:", stage.shader.hash);
            for u in &t.host.user_data {
                let v = match u.root {
                    RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                    _ => self.user_value(compute, u.slot, u.root, u.dword),
                };
                let _ = write!(text, " u{}={v:#x}", u.index);
                let index = if u.root == RootType::Table { v / 32 } else { v };
                if let Some(slot) = views.and_then(|h| h.describe_slot(index)) {
                    let _ = write!(text, " [heap {index}: {slot}]");
                }
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address, _)) = self.roots_ref(compute).get(usize::from(slot)) {
                    let host = crate::shadow::find(*address, 1)
                        .map(|s| (s.gpu(*address), s.left(*address)));
                    let _ = write!(text, " root{slot}={address:#x} host {host:#x?}");
                }
            }
        }
        let _ = write!(text, " tables {:?}", self.reads(compute));
        let _ = write!(text, " {{mem {}}}", self.placements(&kind, compute).join(","));
        // The timing run's slowest programs: everything they bind, said in
        // the report (`crate::copystat::where_wanted`).
        if crate::host::timing_run()
            && let Some(key) = crate::copystat::where_wanted(&text)
        {
            crate::copystat::where_note(key, self.where_text(&kind, compute));
        }
        text
    }

    /// `LARP_WATCH_PICKS` (`crate::pickwatch`): for a stage of `p` that
    /// is the watched program, the slots it picks by the indices in its
    /// table, each with what the host heap holds there now, and the four
    /// floats of its constants.
    #[cfg(feature = "diagnostics")]
    fn watch_picks(&self, p: &HostPipeline, compute: bool) {
        use crate::pickwatch;
        let Some(w) = pickwatch::wanted() else { return };
        if self.heaps[0] == 0 {
            return;
        }
        let heap = crate::descriptor::heap(self.heaps[0] as This);
        let Some(host) = heap.host() else { return };
        // The view the listing names `s<slot>+<dword>`.
        let named = |(slot, dword): pickwatch::Named| match self.roots_ref(compute).get(usize::from(slot)) {
            Some(&Root::Table(table)) => crate::descriptor::view(table + u64::from(dword) * 4),
            _ => None,
        };
        for stage in &p.stages {
            let program = stage.shader.hash.to_string();
            if !program.starts_with(&w.hash) {
                continue;
            }
            let t = stage.translated();
            let Some(u) = t.host.user_data.iter().find(|u| u.index == w.user) else { continue };
            let offset = match u.root {
                RootType::Other(kind) => self.host_word(compute, kind, u.slot, u.dword, None),
                _ => self.user_value(compute, u.slot, u.root, u.dword),
            };
            let Some(View::Placed(_, _, desc)) = named(w.heap_view) else { continue };
            let table = (u64::from(desc[10]) | u64::from(desc[11]) << 32) + u64::from(offset);
            for &at in &w.offsets {
                let Some(slot) = pickwatch::peek::<u32>(table + u64::from(at)) else { continue };
                let handle = heap.handle(slot);
                if pickwatch::pick_changed(table, at, slot, host.pick_key(slot, handle)) {
                    pickwatch::say_pick(&program, table, at, slot, &host.describe_pick(slot, handle));
                }
            }
            // The floats' view: constants, or a buffer view (the glass reads
            // them from the first record of a buffer view of its draw).
            let floats_at = w.constants.and_then(|(view, byte)| {
                let address = match named(view)? {
                    View::Constant(address, _) => address,
                    view => crate::descriptor::host::buffer_range(&view)?.0,
                };
                Some(address + u64::from(byte))
            });
            if let Some(at) = floats_at
                && let Some(values) = pickwatch::peek::<[f32; 4]>(at)
            {
                pickwatch::floats(&program, table, values);
            }
        }
    }

    /// The heap of the element stride table of the bound view heap
    /// ([`larp_shader::emit::SLOT_STRIDES`]; diagnostics).
    #[cfg(feature = "diagnostics")]
    fn strides_heap(&self) -> Option<String> {
        let heap = self
            .heaps
            .iter()
            .filter(|&&h| h != 0)
            .map(|&h| crate::descriptor::heap(h as This))
            .find(|h| !h.samplers())?;
        Some(crate::host::heap_kind(heap.host()?.strides_buffer()?))
    }

    /// Everything a command binds, for the timing run's report on the
    /// slowest programs (diagnostics): the command (group counts of a
    /// dispatch; an indirect one's arguments are the card's, written
    /// before it runs, and are not read here), then per stage its root
    /// views and the views its tables name, each with the title range, the
    /// host copy's range and placement ([`crate::shadow::Shadow::placement`])
    /// and the heap its buffer was made in, whether the program may write
    /// it, textures with their size and heap; our directory of title memory
    /// by address with what it numbers, our fault notes and stride table;
    /// a draw's vertex and index buffers.
    #[cfg(feature = "diagnostics")]
    fn where_text(&self, kind: &str, compute: bool) -> String {
        use std::fmt::Write;
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return format!("{kind}: no host pipeline");
        };
        let copy = |s: &crate::shadow::Shadow| {
            let (start, len) = s.span();
            format!(
                "copy {start:#x}+{len:#x} {} {}{}",
                s.placement(),
                crate::host::heap_kind(&s.buffer),
                if s.writes_pending() { " (shader writes pending)" } else { "" }
            )
        };
        let texture = |r: This| {
            crate::resource::host_made(r).map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!(
                    "texture dim {} {}x{}x{} mips {} f{} {}",
                    d.Dimension.0,
                    d.Width,
                    d.Height,
                    d.DepthOrArraySize,
                    d.MipLevels,
                    d.Format.0,
                    crate::host::heap_kind(t)
                )
            })
        };
        let mut text = format!("{kind} {}", p.name);
        for stage in &p.stages {
            let t = stage.translated();
            let _ = write!(text, " | {}: stores {} stores-by-address {}", stage.shader.hash, t.stores, t.stores_by_address);
            if t.host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
                let _ = write!(text, "; reads title memory by address: {}", crate::memory::where_text());
            }
            if t.host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES) {
                let _ = write!(
                    text,
                    "; picks buffers from the view heap by index (any buffer view of the heap; not listed), stride table {}",
                    self.strides_heap().unwrap_or_else(|| "none".into())
                );
            }
            for (views, what) in [(&stage.root_cbvs, "cbv"), (&stage.root_srvs, "srv"), (&stage.root_uavs, "uav (written)")] {
                for &(slot, _) in views {
                    if slot >= larp_shader::emit::sites::SLOT_RTAS {
                        continue;
                    }
                    match self.roots_ref(compute).get(usize::from(slot)) {
                        Some(&Root::View(address, size)) => {
                            let host = crate::shadow::find(address, 1).map(|s| copy(&s)).unwrap_or_else(|| "no copy".into());
                            let _ = write!(text, "; root {slot} {what} {address:#x} size {size:#x}: {host}");
                        }
                        _ => {
                            let _ = write!(text, "; root {slot} {what} not set");
                        }
                    }
                }
            }
            for u in t.used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
                let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                    let _ = write!(text, "; table {}+{} {:?} not set", u.slot, u.table_offset_dwords, u.kind);
                    continue;
                };
                let view = crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4);
                let what = match &view {
                    None => "no view".to_owned(),
                    Some(View::Constant(address, size)) => format!("constants {address:#x} size {size:#x} (scratch: up)"),
                    Some(v) => match crate::descriptor::host::buffer_copy(v) {
                        Some((s, address, len)) => format!("buffer {address:#x} size {len:#x}: {}", copy(&s)),
                        None => match v {
                            View::Shader(r, _) | View::Unordered(r, ..) => {
                                texture(*r as This).unwrap_or_else(|| describe(Some(v)))
                            }
                            _ => describe(Some(v)),
                        },
                    },
                };
                let written = matches!(view, Some(View::Unordered(..)) | Some(View::Placed(true, ..)));
                let _ = write!(
                    text,
                    "; table {}+{} {:?}{}: {what}",
                    u.slot,
                    u.table_offset_dwords,
                    u.kind,
                    if written { " (written)" } else { "" }
                );
            }
        }
        if !compute {
            for (slot, v) in self.vertex.iter().enumerate() {
                if p.slots & 1 << slot != 0 && v.address != 0 {
                    let host = crate::shadow::find(v.address, u64::from(v.size.max(1)))
                        .map(|s| copy(&s))
                        .unwrap_or_else(|| "no copy".into());
                    let _ = write!(text, "; vertex {slot} {:#x} size {:#x}: {host}", v.address, v.size);
                }
            }
            if kind.starts_with("indexed") {
                let host = crate::shadow::find(self.index.address, u64::from(self.index.size.max(1)))
                    .map(|s| copy(&s))
                    .unwrap_or_else(|| "no copy".into());
                let _ = write!(text, "; index {:#x} size {:#x}: {host}", self.index.address, self.index.size);
            }
            for &t in &self.targets {
                if let Some(d) = texture(t as This) {
                    let _ = write!(text, "; target {d}");
                }
            }
            if let Some(d) = texture(self.depth as This) {
                let _ = write!(text, "; depth {d}");
            }
        }
        text
    }

    /// Where the buffer memory a command reads lives (diagnostics, for the
    /// timing run's sums by placement, `crate::copystat`): for its root
    /// views, vertex and index buffers and the buffer views of its tables,
    /// each host copy's [`crate::shadow::Shadow::placement`], and "up" for
    /// constant buffer views of tables (filled in scratch memory, or on the
    /// card behind flights). Views picked by index from the heap are not
    /// looked at.
    #[cfg(feature = "diagnostics")]
    fn placements(&self, kind: &str, compute: bool) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = Vec::new();
        let mut add = |what: &'static str| {
            if !out.contains(&what) {
                out.push(what);
            }
        };
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return Vec::new();
        };
        for stage in &p.stages {
            // Our own buffers of a program that reads title memory by
            // address or picks buffers from the heap by index.
            let host = &stage.translated().host;
            if host.root_srvs.contains(&larp_shader::emit::SLOT_MEMORY) {
                match crate::memory::directory_in_pc() {
                    Some(true) => add("dir-pc"),
                    Some(false) => add("dir-card"),
                    None => {}
                }
            }
            if host.root_uavs.contains(&larp_shader::emit::SLOT_FAULTS) {
                add("faults-pc");
            }
            if host.root_srvs.contains(&larp_shader::emit::SLOT_STRIDES)
                && self.strides_heap().is_some_and(|h| h.contains("PC memory"))
            {
                add("strides-pc");
            }
            for &(slot, _) in stage.root_cbvs.iter().chain(&stage.root_srvs).chain(&stage.root_uavs) {
                if let Some(Root::View(address, _)) = self.roots_ref(compute).get(usize::from(slot))
                    && let Some(s) = crate::shadow::find(*address, 1)
                {
                    add(s.placement());
                }
            }
            for u in stage.translated().used.iter().filter(|u| u.root == RootType::Table && u.kind != ResourceType::Sampler) {
                let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                    continue;
                };
                match crate::descriptor::view(table + u64::from(u.table_offset_dwords) * 4) {
                    Some(View::Constant(..)) => add("up"),
                    Some(view) => {
                        if let Some((s, _, _)) = crate::descriptor::host::buffer_copy(&view) {
                            add(s.placement());
                        }
                    }
                    None => {}
                }
            }
        }
        if !compute {
            for (slot, v) in self.vertex.iter().enumerate() {
                if p.slots & 1 << slot != 0
                    && v.address != 0
                    && let Some(s) = crate::shadow::find(v.address, u64::from(v.size.max(1)))
                {
                    add(s.placement());
                }
            }
            if kind.starts_with("indexed")
                && let Some(s) = crate::shadow::find(self.index.address, u64::from(self.index.size.max(1)))
            {
                add(s.placement());
            }
        }
        out
    }

    /// Runs a mesh dispatch of `x` groups on the host (the title's mesh
    /// programs are one-dimensional).
    pub(crate) fn dispatch_mesh(&mut self, list: &HostList, x: u32) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("mesh", x, 0);
        let ran = self.prepare_for(list, false, true) && {
            let l6 = if fast_stage_on() {
                None
            } else {
                list.list.cast::<ID3D12GraphicsCommandList6>().ok()
            };
            if fast_stage_on() || l6.is_some() {
                #[cfg(feature = "diagnostics")]
                list.note_op(|| self.op_text(format!("mesh {x}"), false));
                #[cfg(not(feature = "diagnostics"))]
                list.note_program(|| self.program_text("mesh"));
                #[cfg(feature = "diagnostics")]
                self.draw_bytes(list, None);
                #[cfg(feature = "diagnostics")]
                let cells = self.cells_before(list);
                #[cfg(feature = "diagnostics")]
                let recorded = self.record_before(list, false, || format!("mesh {x}"));
                let _t = crate::hostcalls::issue(crate::hostcalls::Call::Dispatch);
                // SAFETY: an open list with everything set; `list.list7` inherits
                // `ID3D12GraphicsCommandList6::DispatchMesh`.
                unsafe {
                    if let Some(l6) = l6 {
                        l6.DispatchMesh(x, 1, 1);
                    } else {
                        list.list7.DispatchMesh(x, 1, 1);
                    }
                }
                #[cfg(feature = "diagnostics")]
                crate::passrec::after(list, recorded);
                #[cfg(feature = "diagnostics")]
                self.cells_after(list, cells);
                #[cfg(feature = "diagnostics")]
                self.note_views(list, false, None);
                DRAWN.fetch_add(1, Ordering::Relaxed);
                true
            } else {
                false
            }
        };
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    fn roots_ref(&self, compute: bool) -> &Vec<Root> {
        if compute {
            &self.compute
        } else {
            &self.graphics
        }
    }

    /// The host slot of the title's slot that the table entry `u` names,
    /// made from the title's record, and the memory of its view made
    /// readable for the draw.
    fn table_entry(&self, list: &HostList, u: &UsedResource, compute: bool) {
        let Some(Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return;
        };
        let handle = table + u64::from(u.table_offset_dwords) * 4;
        let Some(heap) = self.heap_of(handle) else {
            return;
        };
        let (Some(host), Some(index)) = (heap.host(), heap.index(handle)) else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        crate::nullviews::clear();
        if let Some(view) = host.mirror(index, handle, true) {
            // Why the slot reads nothing: as made now, or as made before.
            #[cfg(feature = "diagnostics")]
            {
                let now = crate::nullviews::last();
                let why = if now != 0 { now } else { host.null_why(index) };
                crate::nullviews::note(why, u.slot, u.table_offset_dwords, &view);
            }
            readable(list, u.kind, &view, None);
            #[cfg(feature = "diagnostics")]
            if crate::descriptor::host::is_texture_view(&view) {
                crate::texlevels::bind(std::ptr::from_ref(list) as usize, handle);
            }
        }
    }

    /// Whether the table entry `u` names lies at or past the host heap's
    /// count: the title's slot there has no host slot of its own.
    fn past_host(&self, u: &UsedResource, compute: bool) -> bool {
        let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
            return false;
        };
        let end = table + u64::from(u.table_offset_dwords) * 4;
        let Some(heap) = self.heap_of(table) else {
            return false;
        };
        let (Some(host), Some(index)) = (heap.host(), heap.index(end)) else {
            return false;
        };
        index >= host.count()
    }

    /// For a stage that reads no table through lists: the host slots of
    /// the entries `used` names in sampler tables, made from the title's
    /// records. (The translator reads every view descriptor of a table
    /// through the stage's lists; such a stage reads samplers alone through
    /// its tables.)
    fn sampler_tables(&self, list: &HostList, used: &[UsedResource], compute: bool) {
        #[cfg(feature = "diagnostics")]
        let _whole = {
            use crate::descriptor::host::drawstat;
            drawstat::span(drawstat::TABLES, drawstat::TABLES_T)
        };
        // (The plan's entries read through tables.)
        for u in used {
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(u.slot)) else {
                continue;
            };
            if self.heap_of(table).is_some_and(|h| h.samplers()) && !self.past_host(u, compute) {
                self.table_entry(list, u, compute);
            }
        }
    }

    /// The view tables the stage of `t` reads, as lists of host view slots
    /// in the host list's scratch memory ([`Built`]). Returns the handle of
    /// the raw view of the scratch chunk that holds them (`t<SLOT_TABLES>`)
    /// and puts into `made`, by root parameter, each table's user-data
    /// dword: its list's byte offset in the chunk times 8. None if the stage
    /// cannot run (no view heap, a table nothing described, no scratch
    /// memory, no single slot); `made` is then as it was. `plan`: the
    /// stage's tables, as its host pipeline laid them out.
    fn table_lists(
        &mut self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        made: &mut Vec<(u8, u32)>,
        direct_values: &mut [u32],
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        #[cfg(feature = "diagnostics")]
        let _whole = (drawstat::span(drawstat::TABLES, drawstat::TABLES_T), drawstat::span(drawstat::LIST_BINDS, drawstat::LIST_T));
        let mut words = std::mem::take(&mut self.scratch.words);
        let mut starts = std::mem::take(&mut self.scratch.starts);
        let mut selected = std::mem::take(&mut self.scratch.selected);
        words.clear();
        starts.clear();
        let lists = (&mut words, &mut starts, &mut selected);
        let handle = self.stage_lists(list, t, plan, compute, made, direct_values, lists);
        self.scratch.words = words;
        self.scratch.starts = starts;
        self.scratch.selected = selected;
        #[cfg(feature = "diagnostics")]
        if handle.is_none() {
            drawstat::add(drawstat::LIST_DROPPED, 1);
        }
        handle
    }

    /// [`State::table_lists`], with the bind's vectors: the words of the
    /// stage's own lists, where it reads each table's list, the entries a
    /// table selects.
    ///
    /// A table's list is built at the first bind that reads it and found at
    /// later ones ([`State::stand`]). The stage reads it as it is, unless it
    /// is shown the unsigned twin of a view at an entry (`crate::halves`),
    /// reads an entry named by its bytes' place that its program does not
    /// take so ([`bytes_word`]), or names or selects an entry at or past the
    /// table's size: then it reads a list of its own, made at this bind, the
    /// table's with the twins and those entries' views in place and the null
    /// slot past the table's end.
    ///
    /// The stage reads its lists through one raw view of a scratch chunk: a
    /// list that lies in another chunk than the bind's is copied into it,
    /// its words only, and lies there from then on.
    #[allow(clippy::too_many_arguments)]
    fn stage_lists(
        &mut self,
        list: &HostList,
        t: &crate::pipeline::Translated,
        plan: &crate::pipeline::host::Plan,
        compute: bool,
        made: &mut Vec<(u8, u32)>,
        direct_values: &mut [u32],
        (words, starts, selected): (&mut Vec<u32>, &mut Vec<Placed>, &mut Vec<u32>),
    ) -> Option<D3D12_GPU_DESCRIPTOR_HANDLE> {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Tables);
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let h = self.heaps[0];
        let Some(heap) = (match h {
            0 => None,
            h => Some(crate::descriptor::heap(h as This)),
        }) else {
            once!("draw: dropped, a stage reads its tables through lists without a bound view heap");
            return None;
        };
        let host = heap.host()?;
        let title_null = host.title_null();
        direct_values.fill(title_null);
        let pack_direct = !t.replaced && larp_shader::emit::packed_table_shifts()
            && crate::descriptor::host::has_nonzero_shift();
        let verify_direct = larp_shader::emit::direct_table_slots_verify();
        let heap_key = std::ptr::from_ref(heap) as usize;
        let staged_here = crate::descriptor::stage::region_in(&host.heap);
        // Live from here, before any look at a staged view
        // (`crate::descriptor::stage::Live`): what the lists name and made
        // readable stands while the state stays live.
        let live = self.live.begin();
        self.seen.begin(list, live);
        // The counts the lists stand under, before any record's slot is
        // loaded: a count that moves after this is found moved at the next
        // bind.
        let now = {
            let moved = crate::descriptor::stage::moved();
            self.seen.refreshes_now(list);
            self.seen.textures_now(list);
            self.seen.objects_now();
            Counts {
                moved,
                buffers: self.seen.buffers_emptied,
                textures: self.seen.textures_emptied,
                objects: self.seen.objects_emptied,
            }
        };
        if !t.host.half_views.is_empty() {
            crate::halves::add(crate::halves::N::Binds, 1);
        }
        let fast_mode = fast_stage_mode();
        let fast_enabled = fast_mode != FastStageMode::Off && !crate::tablereuse::on();
        let list_id = list.id();
        let live_serial = self.live.serial();
        let cur_shifts_gen = if fast_enabled { crate::descriptor::host::shifts_gen() } else { 0 };
        if fast_enabled && self.own_cache_list != list_id {
            self.own_cache_list = list_id;
            self.own_table_cache.clear();
        }
        let mut own_cache_pending: [std::mem::MaybeUninit<(usize, (u64, usize), u16, u16)>; 8] =
            [std::mem::MaybeUninit::uninit(); 8];
        let mut own_cache_pending_len = 0usize;
        for table_plan in &plan.tables {
            let slot = table_plan.slot;
            let Some(&Root::Table(table)) = self.roots_ref(compute).get(usize::from(slot)) else {
                continue;
            };
            // A table of another heap (samplers): as without lists, its
            // entries' host slots made from the title's records. (The view
            // heap is the bound heap `heap_of` asks first, and the other
            // is a sampler heap: the table is of the view heap exactly
            // when it lies in it.)
            let Some(first) = heap.index(table) else {
                for u in &table_plan.used {
                    if !self.past_host(u, compute) {
                        self.table_entry(list, u, compute);
                    }
                }
                continue;
            };
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::LIST_TABLES, 1);
            let clear_gen = self.clear_gen;
            let (described, records) = self.table_slots[usize::from(compute)]
                .get(usize::from(slot))
                .filter(|s| s.table_gen == clear_gen && s.table == table)
                .map_or((Described::None, table), |s| {
                    (s.described, if s.records != 0 { s.records } else { table })
                });
            let at = match described {
                Described::None => {
                    once!(
                        slot,
                        table = format_args!("{table:#x}"),
                        "descriptor table: a draw or dispatch reads one nothing described (not the table of its \
                         thread's last fill, not a persistent table), it is dropped"
                    );
                    crate::tablefill::add(crate::tablefill::N::Dropped, 1);
                    return None;
                }
                Described::Transient(_) => At::Slot(slot),
                Described::Persistent(i) => At::Persistent(i),
            };
            // The entries the stage reads beside those it names: those it
            // selects by a root constant, those it moves halves through (a
            // range of several views names only its first).
            let picks: &[u32] = if table_plan.indexed.is_empty() && table_plan.halves.last().is_none_or(|&k| k < LIST_MOST) {
                &table_plan.halves
            } else {
                selected.clear();
                selected.extend(table_plan.indexed.iter().map(|index| {
                    let constant = self.user_value(compute, index.constant_slot, RootType::Constants, index.constant_dword);
                    // The shader adds i32 byte offsets and shifts by 5.
                    index.byte_offset.wrapping_add(constant << index.shift) / 32
                }));
                selected.extend_from_slice(&table_plan.halves);
                selected.sort_unstable();
                selected.dedup();
                if selected.last().is_some_and(|&k| k >= LIST_MOST) {
                    once!(slot, "table entry: one selected past the most a list holds is not written");
                    selected.retain(|&k| k < LIST_MOST);
                }
                &selected[..]
            };
            let reads = Reads { named: &table_plan.named, bits: &table_plan.named_bits, picks };
            let reach = (table_plan.named.len() as u32).max(picks.last().map_or(0, |&k| k + 1));
            let table_plan_ptr = std::ptr::from_ref(table_plan) as usize;
            let mut verify_expected: Option<(usize, u64, usize)> = None;
            if fast_enabled {
                let writes = match described {
                    Described::Persistent(i) => crate::tablefill::writes(i),
                    _ => 0,
                };
                let part = self.part;
                #[cfg(feature = "diagnostics")]
                let check_constants = !table_plan.constant_reads.is_empty();
                #[cfg(not(feature = "diagnostics"))]
                let check_constants = false;
                if let Some(built) = self.built_mut_opt(compute, at)
                    && !check_constants
                    && built.made
                    && built.part == part
                    && built.list == list_id
                    && built.live == live_serial
                    && built.heap == heap_key
                    && built.writes == writes
                    && (built.shifts_gen == cur_shifts_gen
                        || !packed_shifts_stale(host, &built.words, &built.packed_shifts))
                    && table_plan.half_dwords.is_empty()
                    && reach as usize <= built.words.len()
                    && !(t.replaced && built.has_packed_shifts)
                    && (built.owed == 0
                        || (built.found.is_empty()
                            && (0..built.owing.len().min(table_plan.named_bits.len()))
                                .all(|i| built.owing[i] & table_plan.named_bits[i] == 0)
                            && picks.iter().all(|&k| !built.owes(k))))
                {
                    let mut advance_tex_writes: Option<u64> = None;
                    let counts_ok = if built.counts == now {
                        true
                    } else if built.counts.moved == now.moved
                        && built.counts.buffers == now.buffers
                        && built.counts.objects == now.objects
                    {
                        if built.tex_bloom == 0 {
                            advance_tex_writes = Some(list.texture_writes());
                            true
                        } else {
                            let (now_tw, tw_bloom) = list.tex_written_bloom_since(built.tex_writes);
                            if (tw_bloom & built.tex_bloom) == 0 {
                                advance_tex_writes = Some(now_tw);
                                true
                            } else {
                                false
                            }
                        }
                    } else {
                        false
                    };
                    if counts_ok {
                        let needs_byte_views = !built.bytes.is_empty()
                            && (table_plan.every_slot || !table_plan.slot_bits.is_empty())
                            && built.bytes.iter().any(|&k| {
                                let in_slot = table_plan.every_slot
                                    || table_plan
                                        .slot_bits
                                        .get(k as usize / 64)
                                        .is_some_and(|w| w & (1u64 << (k % 64)) != 0);
                                in_slot && reads.has(k)
                            });
                        let mut b_chunk = built.chunk;
                        let mut b_offset = built.offset;
                        let b_len = built.words.len();
                        let b_owed = built.owed;
                        let b_uploaded = built.uploaded;
                        let b_words_version = built.words_version;
                        if !direct_values.is_empty() && !needs_byte_views {
                            for n in table_plan.direct_range.clone() {
                                let (_, _, entry) = plan.direct_table_words[n];
                                let word = built.words.get(entry as usize).copied().unwrap_or(title_null);
                                direct_values[n] = if verify_direct {
                                    direct_table_word(host, word, !t.replaced)
                                } else if !pack_direct || !built.has_packed_shifts {
                                    word
                                } else {
                                    let shift = built.packed_shifts.get(entry as usize).copied().unwrap_or(0);
                                    direct_word_value(word, title_null, u32::from(shift), true)
                                };
                            }
                        }
                        let cached_own = if cfg!(not(feature = "diagnostics"))
                            && needs_byte_views
                            && picks.is_empty()
                            && b_words_version != 0
                        {
                            self.own_table_cache.get(&(b_words_version, table_plan_ptr))
                                .filter(|entry| !plan.lists || entry.0 != 0)
                                .map(|entry| {
                                    entry.3.restore(direct_values);
                                    (entry.0, entry.1, entry.2)
                                })
                        } else {
                            None
                        };
                        if !needs_byte_views || cached_own.is_some() {
                            let hit_n = note_fast_stage_stat(FS_HITS);
                            let sample_verify = fast_mode == FastStageMode::Verify && plan.lists
                                && b_uploaded && !needs_byte_views && (hit_n & 63) == 0;
                            if sample_verify {
                                verify_expected = Some((b_chunk, b_offset, b_len));
                            } else {
                                if plan.lists && !b_uploaded && cached_own.is_none() {
                                    let lent = self.lent.take().unwrap_or_default();
                                    let mut built = std::mem::replace(self.built_mut(compute, at), lent);
                                    let uploaded = self.put_packed(
                                        list, heap_key, host, &built.words, true, Some(&mut built.packed_shifts),
                                    );
                                    if let Some((chunk, offset, has_packed)) = uploaded {
                                        let version = self.next_built_version();
                                        built.record_upload(chunk, offset, has_packed, cur_shifts_gen, version);
                                        (b_chunk, b_offset) = (chunk, offset);
                                    }
                                    self.lent = Some(std::mem::replace(self.built_mut(compute, at), built));
                                    uploaded?;
                                }
                                if let Some(built) = self.built_mut_opt(compute, at) {
                                    built.shifts_gen = cur_shifts_gen;
                                    if let Some(now_tw) = advance_tex_writes {
                                        built.counts = now;
                                        built.tex_writes = now_tw;
                                    }
                                    crate::tablefill::add(crate::tablefill::N::Found, 1);
                                    if b_owed == 0 {
                                        built.found.clear();
                                        crate::tablefill::add(crate::tablefill::N::Skipped, 1);
                                    }
                                }
                                if let Some((own_chunk, own_offset, own_len)) = cached_own {
                                    note_fast_stage_stat(FS_OWN_HITS);
                                    starts.push(Placed {
                                        slot,
                                        source: Source::Cached(at, records),
                                        len: own_len,
                                        chunk: own_chunk,
                                        offset: own_offset,
                                    });
                                } else {
                                    starts.push(Placed {
                                        slot,
                                        source: Source::Table(at),
                                        len: b_len,
                                        chunk: b_chunk,
                                        offset: b_offset,
                                    });
                                }
                                continue;
                            }
                        }
                    }
                }
                note_fast_stage_stat(FS_SLOW);
            }
            let lent = self.lent.take().unwrap_or_default();
            let mut built = std::mem::replace(self.built_mut(compute, at), lent);
            let stood = self.stand(list, host, heap, heap_key, staged_here, (table, records, first, described), now, reads, plan.lists, &mut built);
            self.lent = Some(std::mem::replace(self.built_mut(compute, at), built));
            stood?;
            if let Some((exp_chunk, exp_offset, exp_len)) = verify_expected {
                let built = self.built_ref(compute, at);
                FAST_STAGE_VERIFY_CHECKS.fetch_add(1, Ordering::Relaxed);
                if (built.chunk, built.offset, built.words.len()) != (exp_chunk, exp_offset, exp_len) {
                    FAST_STAGE_VERIFY_MISMATCHES.fetch_add(1, Ordering::Relaxed);
                    once!(slot, "fast_stage verify: standing-table fast path disagreed with stand()");
                }
            }
            // The entries at which the shader is shown the unsigned twin of
            // a 16-bit float or signed view (`crate::halves`).
            let mut twins = std::mem::take(&mut self.scratch_twins);
            let mut viewed = std::mem::take(&mut self.scratch_viewed);
            let mut kinds = std::mem::take(&mut self.scratch_kinds);
            twins.clear();
            viewed.clear();
            kinds.clear();
            if !table_plan.half_dwords.is_empty() {
                half_twins(heap, &self.live, table, records, &table_plan.half_dwords, &mut twins);
            }
            let built = self.built_ref(compute, at);
            let len = built.words.len();
            let b_words_version = built.words_version;
            let mut cache_cpu = None;
            // The entries named by their bytes' place that the stage reads
            // and whose word its program takes as a slot alone
            // (`slot_views`): each with the class the layout names it as.
            if !viewed_keep_gated(built, table_plan) {
                viewed.extend(viewed_byte_entries(built, table_plan, reads));
            }
            let needs_unpacked = t.replaced && built.has_packed_shifts;
            if twins.is_empty() && viewed.is_empty() && !needs_unpacked && reach as usize <= len {
                starts.push(Placed { slot, source: Source::Table(at), len, chunk: built.chunk, offset: built.offset });
            } else {
                if reach > built.count {
                    once!(
                        slot,
                        reach,
                        count = built.count,
                        "table entry: a stage names or selects one at or past the table's size, it reads the null \
                         slot"
                    );
                }
                let start = words.len();
                words.extend_from_slice(&built.words);
                words.resize(start + len.max(reach as usize), host.title_null());
                // Each twin made readable as the kind the layout names its
                // entry as. A place the layout does not name has no twin:
                // the title wrote no record there, and it reads the null
                // slot as in the table's list.
                kinds.extend(twins.iter().map(|(k, ..)| {
                    built
                        .at
                        .get(*k as usize)
                        .and_then(|&idx| usize::from(idx).checked_sub(1))
                        .and_then(|i| built.entries.get(i))
                        .map(|&e| entry_kind(e))
                }));
                if !twins.is_empty() {
                    crate::halves::add(crate::halves::N::Fresh, 1);
                }
                for ((k, view, twin), kind) in twins.iter().zip(kinds.iter().copied()) {
                    let Some(kind) = kind else {
                        continue;
                    };
                    let word = self.twin_entry(list, host, heap_key, view, twin, kind)?;
                    if let Some(w) = words.get_mut(start + *k as usize) {
                        *w = word;
                    }
                }
                if table_plan.every_slot {
                    crate::tablefill::add(crate::tablefill::N::ByteViewsEvery, viewed.len() as u64);
                }
                for (k, kind) in viewed.iter().copied() {
                    let word = self.view_entry(list, host, heap_key, records + u64::from(k) * 32, kind)?;
                    if let Some(w) = words.get_mut(start + k as usize) {
                        *w = word;
                    }
                }
                starts.push(Placed { slot, source: Source::Own(start), len: words.len() - start, chunk: 0, offset: 0 });
                if fast_enabled
                    && cfg!(not(feature = "diagnostics"))
                    && twins.is_empty()
                    && !viewed.is_empty()
                    && !needs_unpacked
                    && picks.is_empty()
                    && reach as usize <= len
                    && b_words_version != 0
                {
                    let key = (b_words_version, table_plan_ptr);
                    if plan.lists && own_cache_pending_len < own_cache_pending.len() {
                        if let (Ok(start), Ok(end)) = (
                            u16::try_from(table_plan.direct_range.start),
                            u16::try_from(table_plan.direct_range.end),
                        ) {
                            own_cache_pending[own_cache_pending_len].write((starts.len() - 1, key, start, end));
                            own_cache_pending_len += 1;
                        }
                    } else if !plan.lists {
                        cache_cpu = Some(key);
                    }
                }
            }
            twins.clear();
            viewed.clear();
            kinds.clear();
            self.scratch_twins = twins;
            self.scratch_viewed = viewed;
            self.scratch_kinds = kinds;
            if !direct_values.is_empty() && let Some(placed) = starts.last() {
                match placed.source {
                    Source::Table(at) => {
                        let built = self.built_ref(compute, at);
                        for n in table_plan.direct_range.clone() {
                            let (_, _, entry) = plan.direct_table_words[n];
                            let word = built.words.get(entry as usize).copied().unwrap_or(title_null);
                            direct_values[n] = if verify_direct {
                                direct_table_word(host, word, !t.replaced)
                            } else if !pack_direct || !built.has_packed_shifts {
                                word
                            } else {
                                let shift = built.packed_shifts.get(entry as usize).copied().unwrap_or(0);
                                direct_word_value(word, title_null, u32::from(shift), true)
                            };
                        }
                    }
                    Source::Own(start) => {
                        let resolved = &words[start..start + placed.len];
                        for n in table_plan.direct_range.clone() {
                            let (_, _, entry) = plan.direct_table_words[n];
                            let word = resolved.get(entry as usize).copied().unwrap_or(title_null);
                            direct_values[n] = if verify_direct {
                                direct_table_word(host, word, !t.replaced)
                            } else if pack_direct {
                                let shift = slot_packed_shift(host, title_null, word);
                                direct_word_value(word, title_null, u32::from(shift), true)
                            } else {
                                word
                            };
                        }
                    }
                    Source::Cached(_, _) => unreachable!(),
                }
            }
            if let Some(key) = cache_cpu {
                let direct = DirectCache::from_range(direct_values, table_plan.direct_range.clone());
                self.own_table_cache.insert(key, (0, 0, len, direct));
            }
            // Diagnostics: the constant views in the heap view this stage
            // reads past their size (`crate::constcheck::read_past`).
            #[cfg(feature = "diagnostics")]
            if let Some(placed) = starts.last() {
                for &(dword, end, computed) in &table_plan.constant_reads {
                    let k = (dword / 8) as usize;
                    let word = match placed.source {
                        Source::Table(at) => self.built_ref(compute, at).words.get(k).copied(),
                        Source::Own(start) => words[start..start + placed.len].get(k).copied(),
                        Source::Cached(at, _) => self.built_ref(compute, at).words.get(k).copied(),
                    };
                    if word.is_some_and(|w| w & larp_shader::emit::CONSTANTS_IN_HEAP != 0)
                        && let Some(View::Constant(address, size)) = crate::descriptor::view(records + k as u64 * 32)
                    {
                        let place = (std::ptr::from_ref(t) as usize, slot, dword);
                        crate::constcheck::read_past(place, address, size, end, computed, || program_of(self.pipeline, t));
                    }
                }
            }
        }
        if !plan.lists {
            return Some(D3D12_GPU_DESCRIPTOR_HANDLE::default());
        }
        // A stage that reads no view table here still reads its view.
        let lone = starts.is_empty();
        if lone {
            words.push(host.title_null());
            starts.push(Placed { slot: 0, source: Source::Own(0), len: 1, chunk: 0, offset: 0 });
        }
        // The stage's own lists, together.
        let pack_own = !t.replaced;
        if !words.is_empty() {
            let (chunk, offset, _) = self.put_packed(list, heap_key, host, words, pack_own, None)?;
            for p in starts.iter_mut() {
                if let Source::Own(start) = p.source {
                    (p.chunk, p.offset) = (chunk, offset + start as u64 * 4);
                }
            }
            if fast_enabled && cfg!(not(feature = "diagnostics")) && own_cache_pending_len > 0 {
                for entry in &own_cache_pending[..own_cache_pending_len] {
                    let &(idx, key, start, end) = unsafe { entry.assume_init_ref() };
                    let p = &starts[idx];
                    let direct = DirectCache::from_range(direct_values, usize::from(start)..usize::from(end));
                    self.own_table_cache.insert(key, (p.chunk, p.offset, p.len, direct));
                }
            }
        }
        // One chunk: that of the stage's own lists, written just now, else
        // that of the first table's list. Lists elsewhere are copied into
        // room taken for them together; if that room is in another chunk
        // (the list's scratch memory has gone on to its next), that chunk
        // is the bind's and the rest follow: three rounds at most, the
        // lists in the first chunk, then those in the second.
        let mut target = starts.iter().find(|p| matches!(p.source, Source::Own(_))).unwrap_or(&starts[0]).chunk;
        let cur_shifts_gen = crate::descriptor::host::shifts_gen();
        for _ in 0..3 {
            let away: usize = starts.iter().filter(|p| p.chunk != target).map(|p| p.len).sum();
            if away == 0 {
                break;
            }
            let (chunk, offset, to) = self.place(list, heap_key, host, away)?;
            let mut at = 0;
            for p in starts.iter_mut().filter(|p| p.chunk != target) {
                match p.source {
                    Source::Table(table) => {
                        let version = self.next_built_version();
                        let built = self.built_mut(compute, table);
                        // SAFETY: room for `away` words at `to`, of the list's
                        // scratch memory, which nothing else writes.
                        let has_packed = unsafe {
                            write_packed_words(
                                host,
                                &built.words,
                                to.add(at),
                                pack_own,
                                pack_own.then_some(&mut built.packed_shifts),
                            )
                        };
                        (p.chunk, p.offset) = (chunk, offset + at as u64 * 4);
                        let shifts_gen = if pack_own {
                            cur_shifts_gen
                        } else {
                            built.packed_shifts.clear();
                            0
                        };
                        built.record_upload(p.chunk, p.offset, has_packed, shifts_gen, version);
                        crate::tablefill::add(crate::tablefill::N::Copied, 1);
                    }
                    Source::Cached(table, records) => {
                        let table_plan = plan.tables.iter().find(|t| t.slot == p.slot)?;
                        let built = self.built_ref(compute, table);
                        let mut copy = built.words.clone();
                        let patches: Vec<_> = cached_byte_views(built, table_plan).collect();
                        for (k, kind) in patches {
                            copy[k as usize] = self.view_entry(list, host, heap_key, records + u64::from(k) * 32, kind)?;
                        }
                        let start = words.len();
                        words.extend_from_slice(&copy);
                        // SAFETY: room for `away` words at `to`.
                        unsafe { write_packed_words(host, &copy, to.add(at), pack_own, None) };
                        p.source = Source::Own(start);
                        (p.chunk, p.offset) = (chunk, offset + at as u64 * 4);
                    }
                    Source::Own(start) => {
                        // SAFETY: room for `away` words at `to`.
                        unsafe {
                            write_packed_words(host, &words[start..start + p.len], to.add(at), pack_own, None)
                        };
                        (p.chunk, p.offset) = (chunk, offset + at as u64 * 4);
                    }
                }
                at += p.len;
            }
            target = chunk;
        }
        // Diagnostics: the lists' slots that show a destroyed object
        // (`crate::shows`).
        #[cfg(feature = "diagnostics")]
        if crate::shows::stale_any() {
            for p in starts.iter() {
                let list_words: &[u32] = match p.source {
                    Source::Table(table) => &self.built_ref(compute, table).words,
                    Source::Own(start) => &words[start..start + p.len],
                    Source::Cached(table, _) => &self.built_ref(compute, table).words,
                };
                crate::shows::listed(list_words, |slot| host.cpu(slot).ptr, || program_of(self.pipeline, t));
            }
        }
        let view = if !starts.iter().all(|p| p.chunk == target) {
            once!("draw: dropped, a stage's table lists could not be put in one scratch chunk");
            return None;
        } else if self.last_list_view.0 == heap_key && self.last_list_view.1 == target {
            self.last_list_view.2
        } else if let Some(&view) = self.list_views.get(&(heap_key, target)) {
            self.last_list_view = (heap_key, target, view);
            view
        } else {
            once!("draw: dropped, a stage's table lists could not be put in one scratch chunk");
            return None;
        };
        if !lone {
            made.extend(starts.iter().map(|p| (p.slot, (p.offset * 8) as u32)));
        }
        Some(host.gpu_handle(view))
    }

    /// Makes `built` the list of the view table at `table`, descriptor
    /// `first` of `heap`, as `described` lays it out, for a bind by a stage
    /// that reads the entries `reads`, under the counts `now` ([`Built`]).
    /// Where the list does not stand it is built: every entry's slot taken,
    /// the memory of those the stage reads made readable, but for the
    /// entries carried from the list of the fill before ([`Built`]), whose
    /// owed work is then done as a standing list's (and theirs alone: the
    /// build did the work of the entries it found). Where it
    /// stands, a staged slot that may have moved has every entry taken
    /// again, and a count moved leaves owed the work of the entries whose
    /// work lasted until it ([`Lasts`]); then, if any entry is owed, the
    /// work owed by the entries the stage reads is done, and nothing else
    /// is read. None (and the list not made) if the description gives no
    /// layout, an entry needs a single slot and none is free, or there is no
    /// scratch memory.
    #[allow(clippy::too_many_arguments)]
    fn stand(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap: &crate::descriptor::Heap,
        heap_key: usize,
        staged_here: bool,
        (table, records, first, described): (u64, u64, u32, Described),
        now: Counts,
        reads: Reads<'_>,
        upload: bool,
        built: &mut Built,
    ) -> Option<()> {
        // `LARP_TABLE_REUSE=report`: the memo of this table's last build is
        // asked whether anything it covers changed since (nothing is reused).
        let probe = crate::tablereuse::on().then(|| {
            crate::tablereuse::start(
                table,
                crate::tablefill::described_layout(described),
                list.id(),
                crate::tablereuse::Now {
                    seq: crate::descriptor::stage::seq(),
                    ended: crate::descriptor::ended_count(),
                    writes: match described {
                        Described::Persistent(i) => crate::tablefill::writes(i),
                        _ => 0,
                    },
                    counts: [now.moved, now.buffers, now.textures, now.objects],
                },
            )
        });
        let verify = probe.is_some() && crate::tablereuse::verify_now();
        let out = self.stand_inner(
            list,
            host,
            heap,
            heap_key,
            staged_here,
            (table, records, first, described),
            now,
            reads,
            verify,
            upload,
            built,
        );
        let sig = probe.is_some().then(|| built.records_sig());
        let slots_needed = probe.as_ref().is_some_and(|probe| probe.slots_needed(verify));
        if slots_needed {
            built.slots();
        }
        let slots: &[u64] = if slots_needed { &built.slots } else { &[] };
        crate::tablereuse::finish(probe, &built.records, sig, slots, verify, (built.chunk, built.offset), out.is_some() && upload);
        out
    }

    #[allow(clippy::too_many_arguments)]
    fn stand_inner(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap: &crate::descriptor::Heap,
        heap_key: usize,
        staged_here: bool,
        (table, records, first, described): (u64, u64, u32, Described),
        now: Counts,
        reads: Reads<'_>,
        verify: bool,
        upload: bool,
        built: &mut Built,
    ) -> Option<()> {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Stand);
        use crate::tablefill::{self, N};
        let writes = match described {
            Described::Persistent(i) => tablefill::writes(i),
            _ => 0,
        };
        // `LARP_TABLE_REUSE=1`: the table's memo is clean (nothing it covers
        // changed, same layout, counts and writes) and this is not the verify
        // sample: texture/sampler entries may come from it.
        let memo_layout = tablefill::described_layout(described);
        let reusing = !verify
            && crate::tablereuse::clean_for(table, memo_layout, [now.moved, now.buffers, now.textures, now.objects], writes);
        // The table's place in its heap is `table`; from here on its records
        // are read where `records` says (`SlotTable::records`).
        let private_copy = records != table;
        let in_heap = entries_in(heap, table);
        let table = records;
        let list_id = list.id();
        let live_serial = self.live.serial();
        let stands = built.made
            && built.part == self.part
            && built.list == list_id
            && built.live == live_serial
            && built.heap == heap_key
            && built.writes == writes;
        let title = |k: u32| (k < in_heap).then_some(first + k);
        let handle = |k: u32| table + u64::from(k) * 32;
        if !stands {
            // Built from the list of the fill before at this root slot
            // ([`Built`]), where that list would stand now but for the new
            // fill: it stood when this fill was bound, in the same part of
            // the title's list, host list, live serial and view heap, with
            // no staged slot moved since its words were taken, and the
            // layout is the same one and, read now, names the same entries.
            let layout = match described {
                Described::Transient(layout) => layout,
                _ => 0,
            };
            let from_before = std::mem::take(&mut built.prior)
                && layout != 0
                && built.layout == layout
                && built.part == self.part
                && built.list == list_id
                && built.live == live_serial
                && built.heap == heap_key
                && built.counts.moved == now.moved;
            built.invalidate();
            std::mem::swap(&mut built.entries, &mut built.before);
            std::mem::swap(&mut built.bytes, &mut built.before_bytes);
            built.entries.clear();
            built.bytes.clear();
            built.bytes_bits.clear();
            let count = tablefill::entries(described, &mut built.entries)?;
            built.bytes_bits.resize(count.max(1).div_ceil(64) as usize, 0);
            const SHAPE: u32 = tablefill::INDEX | 3 << tablefill::CLASS_SHIFT;
            let from_before = from_before
                && count == built.count
                && built.entries.len() == built.before.len()
                && built.entries.iter().zip(&built.before).all(|(e, old)| (e ^ old) & SHAPE == 0);
            if !from_before {
                built.words.clear();
                built.words.resize(count.max(1) as usize, host.title_null());
                built.at.clear();
                built.at.resize(built.words.len(), 0);
                built.records.clear();
                built.records.resize(built.entries.len(), None);
                built.records_sig = None;
                built.tex_bloom = 0;
            }
            let tw_now = list.texture_writes();
            // What lasted until a count that moved is owed again by a
            // carried entry, as by a standing list's below.
            let buf_emptied = built.counts.buffers != now.buffers;
            let tex_emptied = if from_before && built.counts.textures != now.textures && built.tex_bloom != 0 {
                (list.tex_written_bloom_since(built.tex_writes).1 & built.tex_bloom) != 0
            } else {
                false
            };
            let opened = built.counts.objects != now.objects;
            // Whether a word is another than the list before had there (the
            // draws recorded before read that list where it lies).
            let mut changed = !from_before;
            let (mut carried, mut next_bytes) = (0u64, 0);
            built.found.clear();
            if from_before {
                built.found.resize(built.words.len().div_ceil(64), 0);
            }
            #[cfg(not(feature = "diagnostics"))]
            let (hv_start, hv_len) = host
                .heap_view_range()
                .map_or((0u64, 0u64), |(s, e)| (s, e.saturating_sub(s)));
            #[cfg(not(feature = "diagnostics"))]
            let mut fed_ready = self.fed_held_list == list_id;
            #[cfg(not(feature = "diagnostics"))]
            let use_raw_cache = staged_here
                && raw_cache_on()
                && crate::descriptor::bound::guard() == crate::descriptor::bound::Guard::Off;
            #[cfg(not(feature = "diagnostics"))]
            let raw_cache: *mut RawCache = if use_raw_cache {
                let p = RAW_CACHE.with(std::cell::UnsafeCell::get);
                // SAFETY: thread-local `RawCache` is never re-entrantly borrowed.
                unsafe { (*p).prepare(heap_key, now.moved) };
                p
            } else {
                std::ptr::null_mut()
            };
            // A build from the list before with no count moved: the entries
            // whose record is the one their word was found from are carried
            // by a tight run ahead of the full per-entry path below, which
            // takes the rest (`carry_run`).
            let fast = fast_carry_ok(fast_stand_on(), from_before, buf_emptied, tex_emptied, opened);
            let mut resume = 0usize;
            for i in 0..built.entries.len() {
                if fast && i >= resume {
                    resume = carry_run(
                        i,
                        in_heap,
                        &mut next_bytes,
                        &mut carried,
                        built,
                        |k| crate::descriptor::read_raw_record(handle(k), private_copy),
                        |_k, _old, _word, _was_bytes| {
                            #[cfg(feature = "diagnostics")]
                            self.carry_checked(list, title(_k), host, heap_key, staged_here, handle(_k), _old, _word, _was_bytes);
                        },
                    );
                }
                if i < resume {
                    continue;
                }
                let e = built.entries[i];
                let k = e & tablefill::INDEX;
                let record = title(k).map(|_| crate::descriptor::read_raw_record(handle(k), private_copy));
                // The entry of the list before, if its word was found from
                // this very record; and whether its word names bytes by
                // their place (the slots of those are in the entries' order).
                let before = (from_before && record.is_some() && built.records[i] == record).then(|| built.before[i]);
                let was_bytes = from_before && built.before_bytes.get(next_bytes) == Some(&k);
                next_bytes += usize::from(was_bytes);
                // Carried: a staged view's slot or the null slot, bytes'
                // place, the place of constants the card reads in place.
                let carries = |old: u32| match Own::of(old) {
                    Own::None => true,
                    Own::Place => was_bytes || built.words[k as usize] & larp_shader::emit::CONSTANTS_IN_HEAP != 0,
                    Own::View | Own::Refused => false,
                };
                let kept = match before {
                    Some(old) if carries(old) => {
                        #[cfg(feature = "diagnostics")]
                        self.carry_checked(list, title(k), host, heap_key, staged_here, handle(k), old, built.words[k as usize], was_bytes);
                        built.entries[i] = match Lasts::of(old) {
                            Lasts::Counts if (old & IS_TEX != 0 && tex_emptied) || (old & IS_TEX == 0 && buf_emptied) => {
                                old | OWED
                            }
                            Lasts::Opening if opened => old | OWED,
                            _ => old,
                        };
                        if was_bytes {
                            built.bytes.push(k);
                            built.bytes_bits[(k / 64) as usize] |= 1u64 << (k % 64);
                        }
                        carried += 1;
                        continue;
                    }
                    // A single slot of the list's own with a view of the
                    // record: taken again for the same record, as at a walk
                    // again. (A constant view's bytes are taken anew.)
                    Some(old) if Own::of(old) != Own::Place => Some((Own::of(old), built.words[k as usize])),
                    _ => None,
                };
                if from_before {
                    built.found[k as usize / 64] |= 1 << (k % 64);
                }
                let kind = entry_kind(e);
                // `LARP_TABLE_REUSE=1`: a texture/sampler entry whose record is
                // the one the memo kept, whose slot still shows that view and
                // whose kind still matches, takes the memo's word. Its
                // per-list readiness runs as today; buffer and constant
                // entries are walked as today.
                let reused = if reusing {
                    record.and_then(|raw| {
                        let view = match crate::descriptor::decode_raw_record(raw) {
                            crate::descriptor::DecodedRecord::Staged(_) => crate::descriptor::view(handle(k)),
                            _ => None,
                        }?;
                        if !crate::descriptor::host::is_texture_view(&view) {
                            return None;
                        }
                        let hash = crate::tablereuse::record_hash(raw);
                        let word = crate::tablereuse::kept(memo_layout, k, hash)?;
                        let shown = heap.handle(word).and_then(|h| host.mirror(word, h, true));
                        if shown.as_ref() != Some(&view) {
                            return None;
                        }
                        let _dt = crate::drawtime::start(crate::drawtime::Section::Reuse);
                        let steady = readable(list, kind, &view, None);
                        crate::tablereuse::reused();
                        let n = crate::descriptor::stage::numbered(word);
                        Some(Entry {
                            word,
                            owed: steady.is_none(),
                            lasts: lasts_of(steady),
                            own: Own::None,
                            is_tex: true,
                            tex_bit: n.map_or(0, |n| self.seen.tex_bit_of(n)),
                        })
                    })
                } else {
                    None
                };
                let entry = match reused {
                    Some(entry) => entry,
                    None => match record {
                    None => Entry {
                        word: host.title_null(),
                        owed: false,
                        lasts: Lasts::List,
                        own: Own::None,
                        is_tex: false,
                        tex_bit: 0,
                    },
                    Some(raw) => match crate::descriptor::decode_raw_record(raw) {
                        crate::descriptor::DecodedRecord::Empty => {
                            once!("table entry: one its layout names holds no view, it is given the null slot");
                            #[cfg(feature = "diagnostics")]
                            crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_NULL, 1);
                            Entry {
                                word: host.title_null(),
                                owed: false,
                                lasts: Lasts::List,
                                own: Own::None,
                                is_tex: false,
                                tex_bit: 0,
                            }
                        }
                        crate::descriptor::DecodedRecord::Constant(address, size) => {
                            #[cfg(not(feature = "diagnostics"))]
                            let fast_const = if address != 0 && size != 0 && hv_len != 0 {
                                let off = address.wrapping_sub(hv_start);
                                if off < hv_len && u64::from(size) <= hv_len - off && (off & 15) == 0 {
                                    if !fed_ready
                                        && let Some(fed_copy) = crate::heapfeed::copy_holding(address, u64::from(size))
                                    {
                                        list.hold_copy(fed_copy);
                                        self.fed_held_list = list_id;
                                        fed_ready = true;
                                    }
                                    fed_ready.then_some(larp_shader::emit::CONSTANTS_IN_HEAP | (off >> 4) as u32)
                                } else {
                                    None
                                }
                            } else {
                                None
                            };
                            #[cfg(feature = "diagnostics")]
                            let fast_const: Option<u32> = None;
                            if let Some(word) = fast_const {
                                crate::host::CONSTANTS_IN_PLACE.fetch_add(1, Ordering::Relaxed);
                                Entry {
                                    word,
                                    owed: false,
                                    lasts: Lasts::List,
                                    own: Own::Place,
                                    is_tex: false,
                                    tex_bit: 0,
                                }
                            } else {
                                self.list_entry(
                                    list,
                                    title(k),
                                    host,
                                    heap_key,
                                    staged_here,
                                    handle(k),
                                    kind,
                                    reads.has(k),
                                    kept,
                                    Some(crate::descriptor::DecodedRecord::Constant(address, size)),
                                    #[cfg(not(feature = "diagnostics"))]
                                    None,
                                )?
                            }
                        }
                        crate::descriptor::DecodedRecord::Staged(rec) => {
                            let bytes = if let Some((at, len)) = crate::descriptor::stage::carried_bytes(&rec) {
                                #[cfg(not(feature = "diagnostics"))]
                                let fast_bytes = if hv_len != 0 {
                                    let off = at.wrapping_sub(hv_start);
                                    if off < hv_len && u64::from(len) <= hv_len - off && (off & 15) == 0 {
                                        if !fed_ready
                                            && let Some(fed_copy) = crate::heapfeed::copy_holding(at, u64::from(len))
                                        {
                                            list.hold_copy(fed_copy);
                                            self.fed_held_list = list_id;
                                            fed_ready = true;
                                        }
                                        fed_ready.then_some(larp_shader::emit::BYTES_IN_HEAP | (off >> 4) as u32)
                                    } else {
                                        None
                                    }
                                } else {
                                    None
                                };
                                #[cfg(feature = "diagnostics")]
                                let fast_bytes: Option<u32> = None;
                                fast_bytes.or_else(|| bytes_word_of(list, host, at, len))
                            } else {
                                None
                            };
                            if let Some(word) = bytes {
                                built.bytes.push(k);
                                built.bytes_bits[(k / 64) as usize] |= 1u64 << (k % 64);
                                Entry {
                                    word,
                                    owed: false,
                                    lasts: Lasts::List,
                                    own: Own::Place,
                                    is_tex: false,
                                    tex_bit: 0,
                                }
                            } else {
                                #[cfg(not(feature = "diagnostics"))]
                                let kind_u8 = (e >> tablefill::CLASS_SHIFT & 3) as u8;
                                #[cfg(not(feature = "diagnostics"))]
                                let cached_entry = if !raw_cache.is_null() && kind != ResourceType::Uav && kept.is_none() {
                                    // SAFETY: thread-local `RawCache` is uniquely accessed here.
                                    match unsafe { &mut *raw_cache }.lookup(
                                        raw,
                                        kind_u8,
                                        list_id,
                                        live_serial,
                                        now.buffers,
                                        tw_now,
                                        now.objects,
                                        list,
                                    ) {
                                        RawHit::Ready(word, lasts, is_tex, tex_bit) => {
                                            note_raw_cache_stat(0);
                                            Some(Entry { word, owed: false, lasts, own: Own::None, is_tex, tex_bit })
                                        }
                                        RawHit::CrossList(idx, word) => {
                                            // SAFETY: thread-local `RawCache` is uniquely accessed here.
                                            let cached = unsafe { &*raw_cache }.cached_at(idx);
                                            if let Some(entry) = self.stand_cross_list(list, cached, word, kind, reads.has(k)) {
                                                note_raw_cache_stat(1);
                                                if !entry.owed {
                                                    // SAFETY: thread-local `RawCache` is uniquely accessed here.
                                                    unsafe { &mut *raw_cache }.update_list(
                                                        idx,
                                                        list_id,
                                                        live_serial,
                                                        entry.lasts,
                                                        entry.is_tex,
                                                        entry.tex_bit,
                                                        now.buffers,
                                                        tw_now,
                                                        now.objects,
                                                    );
                                                }
                                                Some(entry)
                                            } else {
                                                note_raw_cache_stat(2);
                                                None
                                            }
                                        }
                                        RawHit::Miss => {
                                            note_raw_cache_stat(2);
                                            None
                                        }
                                    }
                                } else {
                                    None
                                };
                                #[cfg(feature = "diagnostics")]
                                let cached_entry: Option<Entry> = None;
                                if let Some(entry) = cached_entry {
                                    entry
                                } else {
                                    #[cfg(not(feature = "diagnostics"))]
                                    let mut cached_slot = crate::descriptor::stage::CachedSlot::empty();
                                    let entry = self.list_entry(
                                        list,
                                        title(k),
                                        host,
                                        heap_key,
                                        staged_here,
                                        handle(k),
                                        kind,
                                        reads.has(k),
                                        kept,
                                        Some(crate::descriptor::DecodedRecord::Staged(rec)),
                                        #[cfg(not(feature = "diagnostics"))]
                                        Some(&mut cached_slot),
                                    )?;
                                    #[cfg(not(feature = "diagnostics"))]
                                    if !raw_cache.is_null()
                                        && kind != ResourceType::Uav
                                        && entry.own == Own::None
                                        && !entry.owed
                                    {
                                        // SAFETY: thread-local `RawCache` is uniquely accessed here.
                                        unsafe { &mut *raw_cache }.insert(
                                            raw,
                                            kind_u8,
                                            entry.word,
                                            entry.lasts,
                                            entry.is_tex,
                                            entry.tex_bit,
                                            cached_slot,
                                            list_id,
                                            live_serial,
                                            now.buffers,
                                            tw_now,
                                            now.objects,
                                        );
                                    }
                                    entry
                                }
                            }
                        }
                    },
                },
                };
                if entry.is_tex {
                    built.tex_bloom |= crate::host::tex_bloom_mask(entry.tex_bit);
                    if let Some(raw) = record {
                        crate::tablereuse::keep(memo_layout, k, crate::tablereuse::record_hash(raw), entry.word);
                    }
                }
                changed |= entry.word != built.words[k as usize];
                built.words[k as usize] = entry.word;
                built.at[k as usize] = i as u16 + 1;
                built.records[i] = record;
                built.records_sig = None;
                built.entries[i] = walked(e, &entry);
            }
            built.tex_writes = tw_now;
            built.owe();
            let cur_shifts_gen = crate::descriptor::host::shifts_gen();
            let mut uploaded_now = false;
            if upload && (built.needs_upload(changed)
                || (built.shifts_gen != cur_shifts_gen
                    && packed_shifts_stale(host, &built.words, &built.packed_shifts)))
            {
                let (chunk, offset, has_packed) = self.put_packed(
                    list,
                    heap_key,
                    host,
                    &built.words,
                    true,
                    Some(&mut built.packed_shifts),
                )?;
                (built.chunk, built.offset, built.has_packed_shifts) = (chunk, offset, has_packed);
                built.uploaded = true;
                uploaded_now = true;
            }
            self.finish_built_words(host, built, upload, changed, uploaded_now, cur_shifts_gen);
            (built.part, built.list, built.live, built.heap, built.writes) =
                (self.part, list_id, live_serial, heap_key, writes);
            (built.counts, built.count, built.layout, built.made) = (now, count, layout, true);
            tablefill::add(if matches!(described, Described::Persistent(_)) { N::BuiltPersistent } else { N::BuiltTransient }, 1);
            tablefill::add(N::Entries, built.entries.len() as u64);
            tablefill::add(N::Bytes, built.bytes.len() as u64);
            if !from_before {
                return Some(());
            }
            tablefill::add(N::Carries, 1);
            tablefill::add(N::Carried, carried);
            tablefill::add(N::CarriesInPlace, u64::from(!changed));
            // (The work owed by the carried entries this stage reads: below,
            // as a standing list's; not that of the entries found anew,
            // whose work this build did.)
        }
        if built.counts.moved != now.moved {
            // Taken again by the function that built it: a word that changed
            // (a staged view's slot moved) is written with the rest anew, as
            // the draws recorded before read the list where it lies.
            tablefill::add(N::Retaken, 1);
            let mut changed = false;
            built.tex_bloom = 0;
            let tw_now = list.texture_writes();
            for e in &mut built.entries {
                let k = *e & tablefill::INDEX;
                // (Bytes named by their place lie there for the run.)
                if built.bytes_bits.get((k / 64) as usize).is_some_and(|w| w & (1u64 << (k % 64)) != 0) {
                    continue;
                }
                let word = &mut built.words[k as usize];
                let kept = match Own::of(*e) {
                    Own::None => None,
                    own => Some((own, *word)),
                };
                let entry = self.list_entry(
                    list,
                    title(k),
                    host,
                    heap_key,
                    staged_here,
                    handle(k),
                    entry_kind(*e),
                    reads.has(k),
                    kept,
                    None,
                    #[cfg(not(feature = "diagnostics"))]
                    None,
                );
                let Some(entry) = entry else {
                    built.invalidate();
                    return None;
                };
                if entry.is_tex {
                    built.tex_bloom |= crate::host::tex_bloom_mask(entry.tex_bit);
                }
                changed |= entry.word != *word;
                *word = entry.word;
                *e = walked(*e, &entry);
            }
            built.tex_writes = tw_now;
            built.owe();
            let cur_shifts_gen = crate::descriptor::host::shifts_gen();
            let mut uploaded_now = false;
            if upload && (built.needs_upload(changed)
                || (built.shifts_gen != cur_shifts_gen
                    && packed_shifts_stale(host, &built.words, &built.packed_shifts)))
            {
                let Some((chunk, offset, has_packed)) = self.put_packed(
                    list,
                    heap_key,
                    host,
                    &built.words,
                    true,
                    Some(&mut built.packed_shifts),
                ) else {
                    built.invalidate();
                    return None;
                };
                (built.chunk, built.offset, built.has_packed_shifts) = (chunk, offset, has_packed);
                built.uploaded = true;
                uploaded_now = true;
            }
            self.finish_built_words(host, built, upload, changed, uploaded_now, cur_shifts_gen);
            built.counts = now;
            return Some(());
        }
        if upload && stands {
            let cur_shifts_gen = crate::descriptor::host::shifts_gen();
            if built.needs_upload(false) || built.shifts_gen != cur_shifts_gen {
                if built.needs_upload(false) || packed_shifts_stale(host, &built.words, &built.packed_shifts) {
                    let Some((chunk, offset, has_packed)) = self.put_packed(
                        list,
                        heap_key,
                        host,
                        &built.words,
                        true,
                        Some(&mut built.packed_shifts),
                    ) else {
                        built.invalidate();
                        return None;
                    };
                    let version = self.next_built_version();
                    built.record_upload(chunk, offset, has_packed, cur_shifts_gen, version);
                }
                built.shifts_gen = cur_shifts_gen;
            }
        } else if stands {
            let cur_shifts_gen = crate::descriptor::host::shifts_gen();
            if built.shifts_gen != cur_shifts_gen {
                self.finish_built_words(host, built, false, false, false, cur_shifts_gen);
            }
        }
        if built.counts != now {
            // What lasted until a count that moved is owed again: bits
            // emptied, a write lock on a buffer object opened.
            let buf_emptied = built.counts.buffers != now.buffers;
            let (now_tw, tw_bloom) = if built.counts.textures != now.textures {
                list.tex_written_bloom_since(built.tex_writes)
            } else {
                (built.tex_writes, 0)
            };
            let tex_emptied = built.counts.textures != now.textures
                && built.tex_bloom != 0
                && (tw_bloom & built.tex_bloom) != 0;
            let opened = built.counts.objects != now.objects;
            if buf_emptied || tex_emptied {
                tablefill::add(N::Emptied, 1);
            }
            if opened {
                tablefill::add(N::Opened, 1);
            }
            if buf_emptied || tex_emptied || opened {
                for e in &mut built.entries {
                    match Lasts::of(*e) {
                        Lasts::Counts if (*e & IS_TEX != 0 && tex_emptied) || (*e & IS_TEX == 0 && buf_emptied) => {
                            *e |= OWED;
                        }
                        Lasts::Opening if opened => *e |= OWED,
                        _ => {}
                    }
                }
                built.owe();
            }
            built.counts = now;
            built.tex_writes = now_tw;
        }
        // Nothing owed by any entry: nothing to read.
        if built.owed == 0 {
            built.found.clear();
            if stands {
                tablefill::add(N::Found, 1);
                tablefill::add(N::Skipped, 1);
            }
            return Some(());
        }
        // The work owed by the entries this stage reads: those it names,
        // then those the bind selects beside them.
        let mut worked = 0;
        let mut work = |state: &mut Self, built: &mut Built, k: u32| {
            let i = usize::from(built.at[k as usize]) - 1;
            let e = built.entries[i];
            worked += 1;
            if let Some((lasts, is_tex, tex_bit)) =
                state.read_entry(list, title(k), built.words[k as usize], handle(k), entry_kind(e))
            {
                if is_tex {
                    built.tex_bloom |= crate::host::tex_bloom_mask(tex_bit);
                }
                built.entries[i] = (e & !(OWED | 3 << LASTS_SHIFT | IS_TEX))
                    | (lasts as u32) << LASTS_SHIFT
                    | if is_tex { IS_TEX } else { 0 };
                built.owed -= 1;
                built.owing[k as usize / 64] &= !(1 << (k % 64));
            }
        };
        for at in 0..built.owing.len().min(reads.bits.len()) {
            let mut both = built.owing[at] & reads.bits[at] & !built.found.get(at).copied().unwrap_or(0);
            while both != 0 {
                work(self, built, at as u32 * 64 + both.trailing_zeros());
                both &= both - 1;
            }
        }
        for &k in reads.picks {
            if !reads.names(k) && built.owes(k) && !built.found.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0) {
                work(self, built, k);
            }
        }
        built.found.clear();
        if !stands {
            // (A list just built: not a bind of a standing list.)
        } else if worked == 0 {
            tablefill::add(N::Found, 1);
        } else {
            tablefill::add(N::Worked, 1);
            tablefill::add(N::WorkedEntries, worked);
        }
        Some(())
    }

    /// Diagnostics builds: the word a build finds
    /// for the record at `handle`, against `word`, which the list carries
    /// for it from the list before as entry `old`. Found as a build finds it
    /// for a stage that does not read the entry (a view not staged yet is
    /// made, nothing is made readable). The first differences are said.
    #[cfg(feature = "diagnostics")]
    #[allow(clippy::too_many_arguments)]
    fn carry_checked(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        old: u32,
        word: u32,
        was_bytes: bool,
    ) {
        use crate::tablefill::{self, N};
        let found = if was_bytes {
            bytes_word(list, host, handle)
        } else {
            self.list_entry(list, title, host, heap_key, staged_here, handle, entry_kind(old), false, None, None)
                .filter(|e| e.own == Own::of(old))
                .map(|e| e.word)
        };
        tablefill::add(N::CarryCompared, 1);
        if found == Some(word) {
            return;
        }
        // A slot of a set of views of per-frame memory that ended (a new
        // frame began, or the set was full): a build makes the view again
        // in the thread's new set, and the list's word shows the same view
        // until the list ends (`stage::moved`), as a standing list's does.
        let record = crate::descriptor::staged_record(handle);
        if !was_bytes && Own::of(old) == Own::None && crate::descriptor::stage::of_ended_set(word) {
            tablefill::add(N::CarrySetEnded, 1);
            return;
        }
        tablefill::add(N::CarryDifferent, 1);
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, Ordering::Relaxed) < 8 {
            tracing::warn!(
                handle = format_args!("{handle:#x}"),
                word = format_args!("{word:#x}"),
                found = ?found.map(|w| format!("{w:#x}")),
                was_bytes,
                own = Own::of(old) as u32,
                record = ?record.map(|r| format!("i {:#x} generation {:#x} carried {:x?}", r.i, r.generation, r.carried)),
                quick = ?record.as_ref().and_then(crate::descriptor::stage::quick).map(|q| format!("{:#x} carried {}", q.index, q.carried)),
                "table lists: a list carries for a record another word than a build finds (the first 8 are said)"
            );
        }
    }

    /// The memory of a list's entry made readable for a stage that reads
    /// it, at a bind after the one that took its slot: `word` is the list's
    /// word for the record at `handle`, an entry its layout names as `kind`,
    /// and stands ([`Built`]). Whether nothing is owed at its next read, and
    /// for how long: the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer. The view is the one
    /// the record names, found with nothing taken or made: a staged view at
    /// the slot the record gives with one load (`stage::quick`), else the
    /// record's own view. `title`: as for [`State::list_entry`].
    fn read_entry(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        word: u32,
        handle: u64,
        kind: ResourceType,
    ) -> Option<(Lasts, bool, u8)> {
        use crate::descriptor::stage;
        if title.is_none() {
            return Some((Lasts::List, false, 0));
        }
        if let Some(r) = crate::descriptor::staged_record(handle)
            && let Some(q) = stage::quick(&r)
            && q.index == word
            && let Some(n) = stage::numbered(word)
        {
            if self.seen.named.test(n)
                && let Some(lasts) = self.seen.ready(list, n, kind, q.texture)
            {
                #[cfg(feature = "diagnostics")]
                self.repeat_checked(list, &r, !q.texture);
                count_view(Sight::Repeat);
                let tex_bit = if q.texture { self.seen.tex_bit_of(n) } else { 0 };
                return Some((lasts, q.texture, tex_bit));
            }
            if let Some(taken) = stage::find(&r, &self.live)
                && taken.index() == word
            {
                return match readable(list, kind, taken.view(), Some(&taken)) {
                    Some(steady) if self.seen.named.test(n) => {
                        self.seen.made_ready(list, n, steady);
                        let (is_tex, tex_bit) = match steady {
                            Steady::Texture(b) => (true, b),
                            _ => (false, 0),
                        };
                        Some((steady.lasts(), is_tex, tex_bit))
                    }
                    _ => None,
                };
            }
        }
        match crate::descriptor::view(handle) {
            Some(View::Constant(..)) | None => Some((Lasts::List, false, 0)),
            Some(view) => readable(list, kind, &view, None).map(|steady| {
                let (is_tex, tex_bit) = match steady {
                    Steady::Texture(b) => (true, b),
                    _ => (false, 0),
                };
                (steady.lasts(), is_tex, tex_bit)
            }),
        }
    }

    /// The list at `at` if already allocated for this generation (no resize).
    fn built_mut_opt(&mut self, compute: bool, at: At) -> Option<&mut Built> {
        match at {
            At::Slot(slot) => {
                let clear_gen = self.clear_gen;
                let entry = self.table_slots[usize::from(compute)].get_mut(usize::from(slot))?;
                if entry.table_gen != clear_gen {
                    return None;
                }
                Some(&mut entry.built)
            }
            At::Persistent(i) => self.persistent.get_mut(i as usize).map(Box::as_mut),
        }
    }

    /// The list at `at` (a root slot's of graphics or of compute, or a
    /// persistent table's), made empty where there is none yet.
    fn built_mut(&mut self, compute: bool, at: At) -> &mut Box<Built> {
        match at {
            At::Slot(slot) => {
                let clear_gen = self.clear_gen;
                let at = &mut self.table_slots[usize::from(compute)][usize::from(slot)];
                at.sync(clear_gen);
                &mut at.built
            }
            At::Persistent(i) => {
                let i = i as usize;
                if self.persistent.len() <= i {
                    self.persistent.resize_with(i + 1, Box::default);
                }
                &mut self.persistent[i]
            }
        }
    }

    /// The list at `at`, which [`State::built_mut`] has made.
    fn built_ref(&self, compute: bool, at: At) -> &Built {
        match at {
            At::Slot(slot) => {
                let at = &self.table_slots[usize::from(compute)][usize::from(slot)];
                // (Made by `built_mut` under this count.)
                debug_assert_eq!(at.table_gen, self.clear_gen);
                &at.built
            }
            At::Persistent(i) => &self.persistent[i as usize],
        }
    }

    /// Room for `n` words of lists in `list`'s scratch memory: the chunk
    /// they lie in (its buffer, as a number), their byte offset there and
    /// their CPU address. The chunk's raw view, what a stage reads its
    /// lists through (`t<SLOT_TABLES>`), is made at a single slot of the
    /// list's own when a list first lies in the chunk. None without scratch
    /// memory or a free slot.
    fn place(
        &mut self,
        list: &HostList,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        n: usize,
    ) -> Option<(usize, u64, *mut u32)> {
        // (The chunk's buffer is lent for this call, not counted: the list
        // holds the chunk until its reset, `HostList::scratch_view`.)
        let Some((buffer, offset, _, to)) = list.scratch_view(n as u64 * 4) else {
            once!("draw: dropped, no scratch memory for a stage's table lists");
            return None;
        };
        let chunk = buffer.as_raw() as usize;
        if !self.list_views.contains_key(&(heap_key, chunk)) {
            let view = self.single(heap_key, host)?;
            // SAFETY: a live buffer.
            let width = unsafe { buffer.GetDesc() }.Width;
            host.raw_at(view, &buffer, 0, width);
            self.list_views.insert((heap_key, chunk), view);
        }
        Some((chunk, offset, to.cast()))
    }

    /// `words` written into `list`'s scratch memory ([`State::place`]),
    /// optionally packing non-zero raw view shifts into bits `21..22`:
    /// returns `(chunk, offset, has_packed_shifts)`.
    fn put_packed(
        &mut self,
        list: &HostList,
        heap_key: usize,
        host: &crate::descriptor::host::HostHeap,
        words: &[u32],
        pack_shifts: bool,
        snapshot: Option<&mut Vec<u8>>,
    ) -> Option<(usize, u64, bool)> {
        let (chunk, offset, to) = self.place(list, heap_key, host, words.len())?;
        // SAFETY: room for these words of the list's scratch memory, which
        // nothing else writes.
        let has_packed = unsafe { write_packed_words(host, words, to, pack_shifts, snapshot) };
        Some((chunk, offset, has_packed))
    }

    /// The word a table's list holds for the record at `handle`, an entry
    /// its layout names as `kind`: the host view slot of its staged view; a
    /// single slot of the list's own for a view not staged here; the null
    /// slot for no view. For a constant view, where its constants lie: their
    /// offset in the heap view, or a single slot of the list's own made a
    /// raw view of them ([`table_constants`]). `read`: the binding stage
    /// reads the entry, and the view's memory is made readable for `kind`.
    /// The entry says whether that work is owed at its next read by a
    /// stage: unless the list's bits say its staged slot is ready
    /// ([`Seen`]), or `readable` gave a steady answer for a view at a slot
    /// of the list's own; and how long the work done stands ([`Lasts`]). A
    /// constant view's place owes nothing while the list stands: its bytes
    /// were asked for when it was made. None if a single slot is needed and
    /// none is free. `title`: the index of the record's descriptor in its
    /// heap, none past the heap's end (the caller's [`entries_in`]).
    ///
    /// `kept`: at a walk again of a list, the entry's word as built when it
    /// is the list's own ([`Own`]): taken again where the record still asks
    /// for that kind of word, with its view's memory made readable again and
    /// nothing made.
    ///
    /// A staged slot the list named already whose view the list made
    /// readable with nothing left to do ([`Seen`]) is named with no more
    /// work: its record's slot is found with one load
    /// (`crate::descriptor::stage::quick`). Otherwise the view is taken
    /// (found, or made now; nothing is held for it, [`State::live`]) and
    /// made readable.
    /// Fast cross-list re-acquisition for a `RawCache` hit from a prior list:
    /// validates the cached `stage::Entry` / carried slot in O(1) without a
    /// global table lookup, marks `seen.named`, and makes the view readable on
    /// `list` (ported from Velox `430ecc1`, GPL-3.0-or-later).
    #[cfg(not(feature = "diagnostics"))]
    #[inline]
    fn stand_cross_list(
        &mut self,
        list: &HostList,
        cached: crate::descriptor::stage::CachedSlot,
        expected_word: u32,
        kind: ResourceType,
        read: bool,
    ) -> Option<Entry> {
        use crate::descriptor::stage;
        let taken = stage::taken_from_cached(cached, &self.live)?;
        let index = taken.index();
        if index != expected_word {
            return None;
        }
        let n = stage::numbered(index);
        if let Some(n) = n {
            self.seen.named.set(n);
        }
        let texture = cached.is_texture() || crate::descriptor::host::is_texture_view(taken.view());
        if !n.is_some_and(|n| self.seen.ready(list, n, kind, texture).is_some())
            && read
            && let Some(steady) = readable(list, kind, taken.view(), Some(&taken))
            && let Some(n) = n
        {
            self.seen.made_ready(list, n, steady);
        }
        let ready = n.and_then(|n| self.seen.ready(list, n, kind, texture));
        let lasts = ready.unwrap_or(Lasts::Counts);
        let tex_bit = if texture {
            n.map_or(0, |n| self.seen.tex_bit_of(n))
        } else {
            0
        };
        Some(Entry {
            word: index,
            owed: ready.is_none(),
            lasts,
            own: Own::None,
            is_tex: texture,
            tex_bit,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn list_entry(
        &mut self,
        list: &HostList,
        title: Option<u32>,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        staged_here: bool,
        handle: u64,
        kind: ResourceType,
        read: bool,
        kept: Option<(Own, u32)>,
        predecoded: Option<crate::descriptor::DecodedRecord>,
        #[cfg(not(feature = "diagnostics"))] cached_out: Option<&mut crate::descriptor::stage::CachedSlot>,
    ) -> Option<Entry> {
        let _dt = crate::drawtime::start(crate::drawtime::Section::Entry);
        use crate::descriptor::stage::{self, Found, Got};
        #[cfg(feature = "diagnostics")]
        use crate::descriptor::host::drawstat;
        let count = |_what: usize| {
            #[cfg(feature = "diagnostics")]
            drawstat::add(_what, 1);
        };
        #[cfg(feature = "diagnostics")]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind) =
            (drawstat::LIST_STAGED, drawstat::LIST_CONSTANT, drawstat::LIST_SINGLE, drawstat::LIST_NULL, drawstat::LIST_ELSEWHERE);
        #[cfg(feature = "diagnostics")]
        let constant_made_kind = drawstat::CONSTANTS_MADE;
        #[cfg(not(feature = "diagnostics"))]
        let (staged_kind, constant_kind, single_kind, null_kind, elsewhere_kind, constant_made_kind) = (0, 0, 0, 0, 0, 0);
        // The word kept for the entry, if it was of this kind.
        let kept_as = |own: Own| kept.and_then(|(was, word)| (was == own).then_some(word));
        // Diagnostics: an entry the layout names as constants whose record
        // is another view's (the stage reads that view's slot as a raw view
        // of constants).
        let as_constants = || {
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::CONSTANTS_OTHER_RECORD, u64::from(kind == ResourceType::Cbv));
        };
        if title.is_none() {
            count(null_kind);
            return Some(Entry {
                word: host.title_null(),
                owed: false,
                lasts: Lasts::List,
                own: Own::None,
                is_tex: false,
                tex_bit: 0,
            });
        }
        let (record, pre_const) = match predecoded {
            Some(crate::descriptor::DecodedRecord::Staged(r)) => (Some(r), None),
            Some(crate::descriptor::DecodedRecord::Constant(addr, sz)) => (None, Some((addr, sz))),
            Some(crate::descriptor::DecodedRecord::Empty) => (None, None),
            None => (crate::descriptor::staged_record(handle), None),
        };
        // Named by the list already, with nothing left to make readable (or
        // nothing to make readable now: the stage does not read it).
        if staged_here
            && let Some(r) = &record
            && let Some(q) = stage::quick(r)
            && let Some(n) = stage::numbered(q.index)
            && self.seen.named.test(n)
        {
            let ready = self.seen.ready(list, n, kind, q.texture);
            if ready.is_some() || !read {
                #[cfg(feature = "diagnostics")]
                self.repeat_checked(list, r, read && !q.texture);
                count_view(if q.carried { Sight::Carried } else { Sight::Table });
                count_view(Sight::Repeat);
                count(staged_kind);
                as_constants();
                #[cfg(not(feature = "diagnostics"))]
                if let Some(out) = cached_out {
                    *out = stage::cached_from_quick(r, q);
                }
                let lasts = ready.unwrap_or(Lasts::Counts);
                let tex_bit = if q.texture { self.seen.tex_bit_of(n) } else { 0 };
                return Some(Entry {
                    word: q.index,
                    owed: ready.is_none(),
                    lasts,
                    own: Own::None,
                    is_tex: q.texture,
                    tex_bit,
                });
            }
        }
        // What follows a view's slot: its memory made readable if the stage
        // reads the entry.
        let after = |view: &View, staged: Option<&stage::Taken>| {
            if read { readable(list, kind, view, staged) } else { None }
        };
        // A buffer view the stage reads left null: counted by why for the
        // stage's program (`crate::nullviews`).
        #[cfg(feature = "diagnostics")]
        crate::nullviews::clear();
        let null_read = |_view: &View| {
            #[cfg(feature = "diagnostics")]
            if read {
                crate::nullviews::note(crate::nullviews::buffer_why(crate::nullviews::last()), 0, 0, _view);
            }
        };
        let view = match record {
            Some(r) if staged_here => match stage::take(&r, &self.live) {
                Got::Staged(taken) => {
                    // `LARP_TABLE_REUSE=report`: the memory range this entry's
                    // resolved copy reads, for the memo of the table's build.
                    if crate::tablereuse::on()
                        && let Some((_, _, range)) = taken.answer()
                    {
                        crate::tablereuse::watch(range.0, range.1);
                    }
                    // `LARP_BINDLESS_VIEWS` (report mode): what a bind that
                    // passed this record's permanent index would find. The
                    // bind reads nothing of it, so a run with the switch on
                    // draws as one with it off.
                    if crate::bindless::on() {
                        crate::bindless::noted(crate::descriptor::record_bytes(&r), crate::bindless::Kind::of(taken.view()));
                    }
                    // What its making noted (a structured view read raw).
                    #[cfg(feature = "diagnostics")]
                    let why = taken.why();
                    #[cfg(not(feature = "diagnostics"))]
                    let why = 0;
                    #[cfg(feature = "diagnostics")]
                    if read {
                        crate::nullviews::note(crate::nullviews::buffer_why(why), 0, 0, taken.view());
                    }
                    let index = taken.index();
                    let n = stage::numbered(index);
                    count_view(match (taken.made, taken.found) {
                        (true, _) => Sight::Made,
                        (false, Found::Table) => Sight::Table,
                        (false, Found::Carried) => Sight::Carried,
                        (false, Found::Fallback) => Sight::Fallback,
                    });
                    match n {
                        Some(n) if self.seen.named.test(n) => count_view(Sight::Repeat),
                        _ => {
                            count_view(Sight::First);
                            if let Some(n) = n {
                                self.seen.named.set(n);
                            }
                        }
                    }
                    let texture = crate::descriptor::host::is_texture_view(taken.view());
                    // (A view whose making noted something is made
                    // readable at every use: the note is counted so.)
                    if !n.is_some_and(|n| self.seen.ready(list, n, kind, texture).is_some())
                        && let Some(steady) = after(taken.view(), Some(&taken))
                        && let Some(n) = n
                        && why == 0
                    {
                        self.seen.made_ready(list, n, steady);
                    }
                    // Owed at its next read unless the list's bits say the
                    // slot is ready for the kind.
                    let ready = n.and_then(|n| self.seen.ready(list, n, kind, texture));
                    count(staged_kind);
                    as_constants();
                    #[cfg(not(feature = "diagnostics"))]
                    if let Some(out) = cached_out {
                        *out = stage::cached_from_taken(&r, &taken);
                    }
                    let lasts = ready.unwrap_or(Lasts::Counts);
                    let tex_bit = if texture {
                        n.map_or(0, |n| self.seen.tex_bit_of(n))
                    } else {
                        0
                    };
                    return Some(Entry {
                        word: index,
                        owed: ready.is_none(),
                        lasts,
                        own: Own::None,
                        is_tex: texture,
                        tex_bit,
                    });
                }
                Got::Direct(view) | Got::Other(view) => Some(view),
                Got::Refused(view) => {
                    null_read(&view);
                    let index = match kept_as(Own::Refused) {
                        Some(index) => index,
                        None => {
                            let index = self.single(heap_key, host)?;
                            host.make_null_for(index, &view);
                            index
                        }
                    };
                    let steady = after(&view, None);
                    count(single_kind);
                    as_constants();
                    let (is_tex, tex_bit) = match steady {
                        Some(Steady::Texture(b)) => (true, b),
                        _ => (false, 0),
                    };
                    return Some(Entry {
                        word: index,
                        owed: steady.is_none(),
                        lasts: lasts_of(steady),
                        own: Own::Refused,
                        is_tex,
                        tex_bit,
                    });
                }
                Got::Gone => None,
            },
            _ => {
                if let Some((addr, sz)) = pre_const {
                    Some(View::Constant(addr, sz))
                } else {
                    let view = crate::descriptor::view(handle);
                    if record.is_some() && view.as_ref().is_some_and(|v| !matches!(v, View::Constant(..))) {
                        count(elsewhere_kind);
                    }
                    view
                }
            }
        };
        let constants = |word: u32| {
            Some(Entry { word, owed: false, lasts: Lasts::List, own: Own::Place, is_tex: false, tex_bit: 0 })
        };
        // A constant view's place, kept: its bytes were asked for when it was
        // made.
        if matches!(view, Some(View::Constant(..)))
            && let Some(word) = kept_as(Own::Place)
        {
            count(constant_kind);
            return constants(word);
        }
        match view {
            // The null constant view (no address, or no bytes): the
            // console's view of no bytes reads zeros, so does the raw view
            // the shader reads it through. (A raw view of its scratch would
            // hold no fewer than four bytes, which no fill writes.)
            Some(View::Constant(address, size)) if address == 0 || size == 0 => {
                let index = self.null_constants(heap_key, host)?;
                count(constant_kind);
                #[cfg(feature = "diagnostics")]
                drawstat::add(drawstat::CONSTANTS_NULL, 1);
                constants(index)
            }
            // A constant view: where its constants lie, for the shader's
            // raw loads (`larp_shader::emit::SLOT_TABLES`).
            Some(View::Constant(address, size)) => match table_constants(list, host, &mut self.memo, address, size) {
                Some(Constants::InHeap(units)) => {
                    count(constant_kind);
                    // Diagnostics: the bytes kept for the compare once the
                    // list has run (`crate::constcheck`); and an entry the
                    // layout names as another kind of view, which reads the
                    // null slot for this dword.
                    #[cfg(feature = "diagnostics")]
                    {
                        list.heap_constants(address, size, self.pipeline);
                        drawstat::add(drawstat::CONSTANTS_OTHER_KIND, u64::from(kind != ResourceType::Cbv));
                    }
                    constants(larp_shader::emit::CONSTANTS_IN_HEAP | units)
                }
                Some(Constants::At(buffer, offset)) => {
                    let index = self.single(heap_key, host)?;
                    // (With the room a constant buffer view of them had:
                    // each source holds them on 256 bytes.)
                    host.raw_at(index, &buffer, offset, u64::from(size).next_multiple_of(256));
                    count(constant_kind);
                    count(constant_made_kind);
                    constants(index)
                }
                None => {
                    count(null_kind);
                    Some(Entry {
                        word: host.title_null(),
                        owed: false,
                        lasts: Lasts::List,
                        own: Own::None,
                        is_tex: false,
                        tex_bit: 0,
                    })
                }
            },
            Some(view) => {
                let index = match kept_as(Own::View) {
                    Some(index) => index,
                    None => {
                        let index = self.single(heap_key, host)?;
                        if let Some(resource) = host.make_held(index, &view) {
                            self.held.push(HeldResource(resource));
                        }
                        index
                    }
                };
                null_read(&view);
                let steady = after(&view, None);
                count(single_kind);
                as_constants();
                let (is_tex, tex_bit) = match steady {
                    Some(Steady::Texture(b)) => (true, b),
                    _ => (false, 0),
                };
                Some(Entry {
                    word: index,
                    owed: steady.is_none(),
                    lasts: lasts_of(steady),
                    own: Own::View,
                    is_tex,
                    tex_bit,
                })
            }
            None => {
                once!("table entry: one its layout names holds no view, it is given the null slot");
                count(null_kind);
                Some(Entry {
                    word: host.title_null(),
                    owed: false,
                    lasts: Lasts::List,
                    own: Own::None,
                    is_tex: false,
                    tex_bit: 0,
                })
            }
        }
    }

    /// A list's entry for the view whose record is at `handle`, made in a
    /// single slot of the stage's own list, for a stage whose program takes
    /// as a slot alone an entry named by its bytes' place ([`bytes_word`],
    /// `slot_views`); the view's
    /// memory made readable as `kind`, the layout's class of the entry. The
    /// null slot where the record names no view; None if no single slot is
    /// free.
    fn view_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        handle: u64,
        kind: ResourceType,
    ) -> Option<u32> {
        let mode = fast_stage_mode();
        let cache_key = if mode != FastStageMode::Off && handle != 0 {
            let kind_tag = match kind {
                ResourceType::Srv => 0u8,
                ResourceType::Uav => 1,
                ResourceType::Cbv => 2,
                _ => 3,
            };
            let key = (heap_key, crate::descriptor::read_record::<3>(handle), kind_tag);
            if let Some(&cached) = self.byte_views.get(&key) {
                let hit_n = note_fast_stage_stat(FS_BYTE_HITS);
                if mode == FastStageMode::Verify && (hit_n & 63) == 0 {
                    FAST_STAGE_VERIFY_CHECKS.fetch_add(1, Ordering::Relaxed);
                    if crate::descriptor::view(handle).is_none() {
                        FAST_STAGE_VERIFY_MISMATCHES.fetch_add(1, Ordering::Relaxed);
                        once!("fast_stage verify: byte_views hit for null descriptor record");
                    }
                }
                return Some(cached);
            }
            note_fast_stage_stat(FS_BYTE_MISSES);
            Some(key)
        } else {
            None
        };
        let Some(view) = crate::descriptor::view(handle) else {
            return Some(host.title_null());
        };
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, &view) {
            self.held.push(HeldResource(resource));
        }
        readable(list, kind, &view, None);
        crate::tablefill::add(crate::tablefill::N::ByteViews, 1);
        if let Some(key) = cache_key {
            self.byte_views.insert(key, index);
        }
        Some(index)
    }

    /// A list's entry for `view`, at a place the shader moves halves
    /// through, shown as `twin`, its unsigned twin (`crate::halves`): a
    /// single slot of the stage's own list; the view's memory made readable
    /// as `kind`, the layout's class of the entry. None if no single slot is
    /// free.
    fn twin_entry(
        &mut self,
        list: &HostList,
        host: &crate::descriptor::host::HostHeap,
        heap_key: usize,
        view: &View,
        twin: &View,
        kind: ResourceType,
    ) -> Option<u32> {
        let index = self.single(heap_key, host)?;
        if let Some(resource) = host.make_held(index, twin) {
            self.held.push(HeldResource(resource));
        }
        readable(list, kind, view, None);
        crate::halves::add(crate::halves::N::Twins, 1);
        Some(index)
    }

    /// Diagnostics builds, at an entry of
    /// record `r` named with no more work as a staged slot: (`refreshed`: a
    /// buffer view made readable) the list has its refresh, or holds its
    /// copy whose card buffer is the layer's; of a buffer object's copy, if
    /// no write lock on an object opened since the bind's count ([`Seen`])
    /// and one on this object is open, the list noted its use under the open
    /// lock (the lock was open at the ask the slot's bit stands on).
    #[cfg(feature = "diagnostics")]
    fn repeat_checked(&self, list: &HostList, r: &crate::descriptor::Record, refreshed: bool) {
        use crate::descriptor::host::drawstat;
        drawstat::add(drawstat::REPEAT_COMPARED, 1);
        let Some(taken) = crate::descriptor::stage::find(r, &self.live) else {
            return;
        };
        let Some(((shadow, address, len), _, _)) = taken.answer().filter(|_| refreshed) else {
            return;
        };
        if !shadow.refresh_asked(list, address, len) {
            repeat_differs("a staged buffer view's refresh or its copy's hold", address, list.refresh_key().1);
        }
        if let Some(object) = shadow.object()
            && object.in_class()
            && self.seen.opened == crate::bufobj::opened()
            && object.lock_open()
            && !list.noted_open_use(object)
        {
            repeat_differs("a buffer object's use under an open write lock", address, self.seen.opened);
        }
    }

    /// The slot of the list's own, in the view heap `heap_key`, that reads
    /// zeros as a raw view: what a table's null constant view is read
    /// through. Made at the list's first such entry, held with its other
    /// dynamic slots; kept in `list_views` under no chunk.
    fn null_constants(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if let Some(&index) = self.list_views.get(&(heap_key, 0)) {
            return Some(index);
        }
        let index = self.single(heap_key, host)?;
        host.null_raw_at(index);
        self.list_views.insert((heap_key, 0), index);
        Some(index)
    }

    /// A single dynamic slot of the view heap `heap_key`
    /// for this list, taken [`SINGLES_AT_ONCE`] at a time and held with the
    /// list's other dynamic slots until its submission has run.
    fn single(&mut self, heap_key: usize, host: &crate::descriptor::host::HostHeap) -> Option<u32> {
        if self.singles.0 != heap_key {
            self.singles = (heap_key, Vec::new());
        }
        if let Some(index) = self.singles.1.pop() {
            return Some(index);
        }
        let (first, n) = match host.dynamic(SINGLES_AT_ONCE) {
            Some(first) => (first, SINGLES_AT_ONCE),
            None => (host.dynamic(1)?, 1),
        };
        self.dynamic.push((heap_key, first, n));
        #[cfg(feature = "diagnostics")]
        crate::descriptor::host::drawstat::add(crate::descriptor::host::drawstat::LIST_SINGLES, u64::from(n));
        self.singles.1.extend((first + 1..first + n).rev());
        Some(first)
    }

    /// The first draws, at debug level: what they bind and read
    /// (diagnostics builds).
    #[cfg(feature = "diagnostics")]
    fn trace(&self, kind: &str, count: u32, first: u32) {
        static TRACED: AtomicU64 = AtomicU64::new(0);
        if !tracing::enabled!(tracing::Level::DEBUG) {
            return;
        }
        let listed = crate::capture::listed(crate::queue::presented() + 1);
        let logged = listed || TRACED.fetch_add(1, Ordering::Relaxed) < 64;
        let targets: Vec<String> = self
            .targets
            .iter()
            .filter_map(|&t| crate::resource::host_made(t as This))
            .map(|t| {
                // SAFETY: a live resource.
                let d = unsafe { t.GetDesc() };
                format!("{}x{} f{}", d.Width, d.Height, d.Format.0)
            })
            .collect();
        let v = self.vertex[0];
        let line = format!(
            "{kind} {count} from {first} topology {} pipeline {:#x} targets {targets:?} vb {:#x}+{} stride {} reads {:?}",
            self.topology,
            self.pipeline,
            v.address,
            v.size,
            v.stride,
            self.reads(false)
        );
        if logged {
            tracing::debug!("draw {line}");
        }
        let mut frame = FRAME.lock().unwrap_or_else(|e| e.into_inner());
        if frame.len() < 256 {
            frame.push(line);
        }
    }

    /// What a draw's shaders read, one line per used resource (diagnostics
    /// builds).
    #[cfg(feature = "diagnostics")]
    fn reads(&self, compute: bool) -> Vec<String> {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return vec!["no host pipeline".into()];
        };
        let mut out = Vec::new();
        for stage in &p.stages {
            let t = stage.translated();
            for u in &t.used {
                let what = match (u.root, self.roots_ref(compute).get(usize::from(u.slot))) {
                    (RootType::Table, Some(Root::Table(table))) => {
                        let handle = table + u64::from(u.table_offset_dwords) * 4;
                        describe(crate::descriptor::view(handle).as_ref())
                    }
                    (root, _) => format!("{root:?}"),
                };
                out.push(format!(
                    "{} {:?} s{}+{}: {what}",
                    stage.shader.hash, u.kind, u.slot, u.table_offset_dwords
                ));
            }
        }
        out
    }

    /// The run classifier's key and varying parts for a draw of this state
    /// (`LARP_TABLE_REUSE`). The fixed part is what a run keeps; the varying
    /// part what a command signature can carry. `args` are the draw's own
    /// arguments.
    fn run_state(&self, list: &HostList, args: [u64; 5]) -> (crate::drawruns::Key, crate::drawruns::Vary) {
        let mut viewport = self.viewports.len() as u64;
        for v in &self.viewports {
            viewport = viewport.rotate_left(7)
                ^ v.TopLeftX.to_bits() as u64
                ^ (v.TopLeftY.to_bits() as u64) << 16
                ^ (v.Width.to_bits() as u64) << 32
                ^ (v.Height.to_bits() as u64) << 48;
        }
        let mut scissor = self.scissors.len() as u64;
        for r in &self.scissors {
            scissor = scissor.rotate_left(7) ^ (r.left as u64) ^ (r.top as u64) << 16 ^ (r.right as u64) << 32 ^ (r.bottom as u64) << 48;
        }
        let blend = self.blend.map_or(0, |b| {
            b.iter().enumerate().fold(0u64, |h, (i, &v)| h ^ (u64::from(v.to_bits())) << (i * 11))
        });
        let mut vb = self.host_vb_count as u64;
        for v in &self.host_vb[..self.host_vb_count] {
            vb = vb.rotate_left(7)
                ^ v.BufferLocation
                ^ (u64::from(v.SizeInBytes) << 32)
                ^ u64::from(v.StrideInBytes);
        }
        let ib = self.host_ib.map_or(0, |v| {
            v.BufferLocation ^ (u64::from(v.SizeInBytes) << 32) ^ u64::from(v.Format.0 as u32)
        });
        let args = args.iter().fold(0x1234_5678u64, |h, &x| h.rotate_left(9) ^ x);
        (
            crate::drawruns::Key {
                list: list.id(),
                pipeline: self.pipeline as u64,
                root: self.host_roots[0] as u64,
                heaps: (self.heaps[0] as u64) << 32 | self.heaps[1] as u64,
                tables: self.sent.tables,
                targets: self.targets_key,
                viewport,
                scissor,
                topology: self.topology,
                blend,
                stencil: self.stencil.map_or(u64::MAX, u64::from),
            },
            crate::drawruns::Vary {
                vb,
                ib,
                constants: self.sent.constants,
                views: self.sent.views,
                args,
            },
        )
    }

    pub(crate) fn draw(
        &mut self,
        list: &HostList,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("draw", vertices, first);
        let ready = self.prepare(list, false);
        // A pipeline with the rectangle geometry stage draws the title's
        // vertices as they are; any other gets its rectangles expanded.
        let rects = self.topology == RECTANGLES && !self.completes_rects();
        let ran = ready && (!rects || self.rectangles(list, vertices, first));
        if rects {
            // (the expansion set vertex buffers of its own on the host list)
            self.input_vertex = None;
            self.host_ia_list = 0;
            self.host_vb_count = 0;
            self.host_ib = None;
        }
        if ran {
            // Rectangles were expanded into their own vertex buffers.
            let (count, from) = if rects {
                (vertices / 3 * 6, 0)
            } else {
                (vertices, first)
            };
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("draw {count}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("draw"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded =
                self.record_before(list, false, || format!("draw {count}x{instances} from {from} instance {first_instance}"));
            if crate::tablereuse::on() {
                let (key, vary) = self.run_state(
                    list,
                    [u64::from(count), u64::from(instances), u64::from(from), u64::from(first_instance), 0],
                );
                let pipeline = self.pipeline;
                crate::drawruns::draw(key, vary, || {
                    crate::pipeline::host_pipeline(pipeline as This).map(|p| crate::host::intern_pipeline_name(&p.name))
                });
            }
            let _t = crate::hostcalls::issue(crate::hostcalls::Call::Draw);
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawInstanced(count, instances, from, first_instance)
            };
            crate::cardzones::triangle(list, count, instances); // `LARP_CARD_TIMES=all`
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            DRAWN.fetch_add(1, Ordering::Relaxed);
        }
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }

    /// A title draw on `list`, recorded on the host if `ran`: the title's
    /// occlusion queries open there note it (`crate::query::drawn`), with
    /// the host pipeline's depth, stencil and blend state and the targets
    /// it drew into (diagnostics).
    pub(crate) fn queried(&self, list: &HostList, ran: bool) {
        if !list.queries().open() {
            return;
        }
        crate::query::drawn(list, ran, || match crate::pipeline::host_pipeline(self.pipeline as This) {
            Some(p) if ran => format!(
                "{}; {} colour targets, depth target {}",
                if p.state.is_empty() { "no state" } else { &p.state },
                self.targets.len(),
                self.depth != 0
            ),
            _ => "not drawn".to_owned(),
        });
    }

    /// Whether the bound pipeline completes rectangles itself, in the
    /// geometry stage rectangle pipelines get (`HostPipeline::rects`).
    fn completes_rects(&self) -> bool {
        crate::pipeline::host_pipeline(self.pipeline as This).is_some_and(|p| p.rects)
    }

    /// Binds vertex buffers holding the rectangles of vertices `first..first
    /// + count` as triangles, made when the list is submitted.
    fn rectangles(&self, list: &HostList, count: u32, first: u32) -> bool {
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            return false;
        };
        let rects = u64::from(count / 3);
        for slot in 0..32 {
            let elements: Vec<(u32, u32)> = p
                .inputs
                .iter()
                .filter(|e| e.slot == slot && !e.per_instance)
                .map(|e| (e.offset, e.format))
                .collect();
            if elements.is_empty() {
                continue;
            }
            let v = self.vertex[slot as usize];
            let stride = u64::from(v.stride);
            let from = v.address + u64::from(first) * stride;
            if v.address == 0
                || stride == 0
                || u64::from(first + count) * stride > u64::from(v.size)
                || crate::shadow::find(from, rects * 3 * stride).is_none()
            {
                once!(slot, "rectangles: vertices outside their buffer, not drawn");
                return false;
            }
            // Vertices in memory the GPU owns: title memory there holds
            // nothing (said once, counted).
            if crate::regions::touches_owned(from as usize, (rects * 3 * stride) as usize) {
                crate::regions::refused(crate::regions::Refused::Rects, from as usize, (rects * 3 * stride) as usize);
                return false;
            }
            let Some((gpu, to)) = list.scratch(rects * 6 * stride) else {
                return false;
            };
            // A piece's address is not memory: its system copy is read
            // (`crate::pieces`).
            let address = from;
            let from = crate::pieces::readable(from, rects * 3 * stride, crate::pieces::Reader::Rects);
            // No live piece behind a piece's address: nothing to read.
            if crate::pieces::holds(from, 1) {
                once!(slot, "rectangles: vertices at a piece's address with no piece, not drawn");
                return false;
            }
            // A piece's system copy lies in the streaming allocator's arena,
            // whose blocks' pages are decommitted at their release
            // (`crate::pager`), which nothing orders with the submission
            // that reads them.
            let system_copy = from != address;
            let (from, to, stride) = (from as usize, to as usize, stride as usize);
            let n = rects as usize;
            list.defer_host_read(from as *const u8, n * 3 * stride, move || {
                // The vertices are read in place, at submission: no change
                // of mapping under the read (see
                // `crate::watch::title_memory_reading`).
                let _mapped = crate::watch::title_memory_reading(from, n * 3 * stride);
                // SAFETY: the scratch memory is the list's.
                let dst = unsafe { std::slice::from_raw_parts_mut(to as *mut u8, n * 6 * stride) };
                if system_copy {
                    // A piece's system copy may be gone by now: copied with
                    // a read that fails instead of faulting. Gone, the
                    // vertices are zeros: every vertex the same, triangles
                    // of no area, nothing drawn (but by a vertex shader
                    // that places vertices by `SV_VertexID`).
                    let mut src = vec![0u8; n * 3 * stride];
                    if crate::safecopy::copy_known(from as *const u8, src.as_mut_ptr(), src.len()) {
                        crate::primitive::expand_rects(&src, dst, stride, &elements);
                    } else {
                        dst.fill(0);
                        crate::pieces::rects_gone();
                    }
                    return;
                }
                // SAFETY: the vertices lie in a title buffer (checked when
                // recorded).
                let src = unsafe { std::slice::from_raw_parts(from as *const u8, n * 3 * stride) };
                crate::primitive::expand_rects(src, dst, stride, &elements);
            });
            let view = D3D12_VERTEX_BUFFER_VIEW {
                BufferLocation: gpu,
                SizeInBytes: (rects * 6 * stride as u64) as u32,
                StrideInBytes: v.stride,
            };
            let _t = crate::hostcalls::issue(crate::hostcalls::Call::IaVertex);
            // SAFETY: an open list; the view names live scratch memory.
            unsafe { list.list.IASetVertexBuffers(slot, Some(&[view])) };
        }
        true
    }

    pub(crate) fn draw_indexed(
        &mut self,
        list: &HostList,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        if self.masked_out() {
            return;
        }
        #[cfg(feature = "diagnostics")]
        self.trace("indexed", indices, first);
        // Indexed rectangles are drawn by the rectangle geometry stage
        // alone (nothing expands them on the CPU).
        let lost = self.topology == RECTANGLES && !self.completes_rects();
        if lost {
            once!("rectangles: indexed ones not drawn");
        }
        let ran = !lost && self.prepare(list, true);
        if ran {
            #[cfg(feature = "diagnostics")]
            list.note_op(|| self.op_text(format!("indexed {indices}x{instances}"), false));
            #[cfg(not(feature = "diagnostics"))]
            list.note_program(|| self.program_text("indexed"));
            #[cfg(feature = "diagnostics")]
            self.draw_bytes(list, None);
            #[cfg(feature = "diagnostics")]
            let cells = self.cells_before(list);
            #[cfg(feature = "diagnostics")]
            let recorded = self.record_before(list, false, || {
                format!("indexed {indices}x{instances} from {first} base {base} instance {first_instance}")
            });
            if crate::tablereuse::on() {
                let (key, vary) = self.run_state(
                    list,
                    [
                        u64::from(indices),
                        u64::from(instances),
                        u64::from(first),
                        base as u32 as u64,
                        u64::from(first_instance),
                    ],
                );
                let pipeline = self.pipeline;
                crate::drawruns::draw(key, vary, || {
                    crate::pipeline::host_pipeline(pipeline as This).map(|p| crate::host::intern_pipeline_name(&p.name))
                });
            }
            let _t = crate::hostcalls::issue(crate::hostcalls::Call::Draw);
            // SAFETY: an open list with everything set.
            unsafe {
                list.list
                    .DrawIndexedInstanced(indices, instances, first, base, first_instance)
            };
            #[cfg(feature = "diagnostics")]
            crate::passrec::after(list, recorded);
            #[cfg(feature = "diagnostics")]
            self.cells_after(list, cells);
            #[cfg(feature = "diagnostics")]
            self.note_views(list, false, None);
            DRAWN.fetch_add(1, Ordering::Relaxed);
        }
        self.queried(list, ran);
        if !ran {
            DROPPED.fetch_add(1, Ordering::Relaxed);
            #[cfg(feature = "diagnostics")]
            dropped(self.pipeline);
        }
    }
}

impl State {
    /// Indirect execution of a one-argument signature of `kind` (PC
    /// numbering: 0 draw, 1 indexed draw, 2 dispatch, 10 mesh dispatch) with
    /// records `stride` bytes apart at title address `arguments`, and the
    /// record count at `count` if the title gives one: the GPU reads them
    /// from the buffer's host copy, where earlier dispatches may have
    /// written them. False if it cannot run on the host.
    pub(crate) fn execute_indirect(
        &mut self,
        list: &HostList,
        (kind, stride, max): (u32, u32, u32),
        arguments: u64,
        count: Option<u64>,
    ) -> bool {
        // Skip before the argument clamp can mutate the indirect buffer.
        if crate::pipeline::is_skipped(self.pipeline as This) {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return false;
        }
        if crate::pipeline::is_builder(self.pipeline as This) {
            return false;
        }
        const DRAW: u32 = 0;
        const INDEXED: u32 = 1;
        const DISPATCH: u32 = 2;
        const MESH: u32 = 10;
        // (done: nothing of it exists)
        if kind != DISPATCH && self.masked_out() {
            return true;
        }
        #[cfg(feature = "diagnostics")]
        let why = |what: &str| crate::pipeline::note_why(format!("indirect kind {kind}: {what}"));
        #[cfg(not(feature = "diagnostics"))]
        let why = |_: &str| {};
        let Some(p) = crate::pipeline::host_pipeline(self.pipeline as This) else {
            #[cfg(feature = "diagnostics")]
            crate::pipeline::note_drop(self.pipeline as This);
            return false;
        };
        // Indirect rectangles (the title's tiled lighting, 256
        // indirect draws a frame, makes their corners from the vertex
        // number) are completed by the pipeline's geometry stage: the
        // arguments stay the title's, three vertices a rectangle. They
        // cannot be expanded on the CPU, which does not know their count.
        // shortcut: in a pipeline without that stage, a rectangle with no
        // per-vertex inputs is drawn as its first triangle (three vertices,
        // half of it), and one with vertex buffers is not drawn.
        let made_rects = !p.rects
            && kind == DRAW
            && self.topology == RECTANGLES
            && !p.inputs.iter().any(|e| !e.per_instance);
        if made_rects {
            once!("rectangles: indirect ones without vertex inputs drawn as their first triangle");
        }
        let matches_kind = match kind {
            DRAW | INDEXED => {
                (self.topology != RECTANGLES || made_rects || p.rects) && !p.compute && !p.mesh
            }
            MESH => !p.compute && p.mesh,
            DISPATCH => p.compute,
            _ => false,
        };
        if !matches_kind {
            // (Formatted only for the diagnostics that read it.)
            #[cfg(feature = "diagnostics")]
            why(&format!(
                "pipeline mismatch (compute {}, mesh {}, topology {})",
                p.compute, p.mesh, self.topology
            ));
            return false;
        }
        let len = u64::from(stride) * u64::from(max.max(1));
        let Some(args) = self.memo.find(arguments, len, Asker::Indirect) else {
            why("arguments outside title buffers");
            return false;
        };
        let counter = match count {
            Some(at) => match self.memo.find(at, 4, Asker::Indirect) {
                Some(s) => Some((s, at)),
                None => {
                    why("count outside title buffers");
                    return false;
                }
            },
            None => None,
        };
        let Some(signature) = matches!(kind, DRAW | INDEXED | DISPATCH | MESH)
            .then(|| host_signature(kind, stride))
            .flatten()
        else {
            why("no host signature");
            return false;
        };
        let offset = args.offset(arguments);
        // A dispatch by a program that takes the number of its first group,
        // which may have more groups than the host runs in one dimension:
        // in parts if its program's record can pass that
        // (`crate::indirect::bounded` says no), else as the title made it.
        let based = if kind == DISPATCH && max == 1 && count.is_none() {
            group_base(p)
        } else {
            None
        };
        let exempt = based
            .and(p.stages.first())
            .and_then(|stage| crate::indirect::bounded(stage.shader.hash.as_str()));
        let parts = based
            .filter(|_| exempt.is_none())
            .zip(host_signature(DISPATCH, crate::indirect::PART_BYTES as u32));
        let (bounded, at) = {
            args.refresh(list, arguments, len, Ask::sized(Who::Indirect, len));
            if let Some((s, at)) = &counter {
                s.refresh(list, *at, 4, Ask::sized(Who::Indirect, 4));
            }
            // The title's own record is executed where it is, in its host
            // copy: an indirect execution as the title made it. By the
            // title's ordering a record holds what its writer put there when
            // it is executed (its barrier to execute-indirect after the
            // write, passed through, or its wait for the writer's value: a
            // barrier at the start of the host list after it, `crate::list`
            // `cut`), and the title bounds nothing itself;
            // a clamp pass per such
            // record changed the counts of none. The list's budget does not
            // apply to it. Records executed in parts are clamped: a clamp
            // binds a compute pipeline of its own and copies clamped active
            // records into a place of a scratch buffer.
            let unclamped = parts.is_none();
            let bounded = if parts.is_some() {
                crate::indirect::bound_split(list, (&args.buffer, offset))
            } else {
                Some((args.buffer.clone(), offset))
            };
            let Some((bounded, at)) = bounded else {
                why("not bounded (no clamp, or arguments not 4-byte aligned)");
                return false;
            };
            #[cfg(feature = "diagnostics")]
            note_based(exempt, parts.is_some().then_some(p));
            // Diagnostics: whether a record executed as made by its count's
            // bound asks more than the host runs.
            #[cfg(feature = "diagnostics")]
            let checked = exempt.is_some() && {
                let tag = p.stages.first().and_then(|s| u32::from_str_radix(s.shader.hash.get(..8)?, 16).ok());
                crate::indirect::record_check(list, (&bounded, at), tag.unwrap_or(u32::MAX))
            };
            #[cfg(not(feature = "diagnostics"))]
            let checked = false;
            // (A clamp or a check bound its own compute pipeline and root.)
            if !unclamped || checked {
                self.host_pipeline = 0;
                self.host_roots[1] = 0;
            }
            // Where the record is in what the execution reads: in the
            // scratch buffer, or in the host copy itself.
            (bounded, at)
        };
        let ran = match kind {
            DRAW | INDEXED => self.prepare(list, kind == INDEXED),
            MESH => self.prepare_for(list, false, true),
            DISPATCH => self.bind(list, p, true),
            _ => false,
        };
        if !ran {
            why("prepare failed");
            return false;
        }
        if kind == DISPATCH {
            crate::cardmem::placeline::drawn();
        }
        #[cfg(feature = "diagnostics")]
        list.note_op(|| {
            self.op_text(format!("indirect kind {kind} max {max} at {arguments:#x}"), kind == DISPATCH)
        });
        #[cfg(not(feature = "diagnostics"))]
        list.note_program(|| self.program_text("indirect"));
        #[cfg(feature = "diagnostics")]
        self.draw_bytes(
            list,
            Some(crate::capture::ByteView {
                label: "indirect arguments".to_owned(),
                address: arguments,
                len,
                note: format!("kind {kind}, {max} record(s) of {stride} bytes, as the execution reads them"),
                host: if parts.is_some() {
                    Err("clamped into the scratch buffer in parts: not read".to_owned())
                } else {
                    Ok((bounded.clone(), at, format!("copy {} {}", args.id(), args.placement()), len))
                },
            }),
        );
        #[cfg(feature = "diagnostics")]
        let cells = if kind == DISPATCH { None } else { self.cells_before(list) };
        #[cfg(feature = "diagnostics")]
        let recorded = self.record_before(list, kind == DISPATCH, || {
            format!("indirect kind {kind} max {max} stride {stride} at {arguments:#x}{}", if parts.is_some() { " in parts" } else { "" })
        });
        // SAFETY: an open list with everything set; the scratch buffer and
        // host copies are kept alive by the list, and the signature is cached.
        unsafe {
            if let Some(((param, dword), signature)) = &parts {
                for part in 0..crate::indirect::SPLIT {
                    list.list.SetComputeRoot32BitConstant(*param, part * crate::indirect::PART, *dword);
                    let at = at + u64::from(part) * crate::indirect::PART_BYTES;
                    let _t = crate::hostcalls::issue(crate::hostcalls::Call::ExecuteIndirect);
                    list.list.ExecuteIndirect(signature, 1, &bounded, at, None, 0);
                }
                list.list.SetComputeRoot32BitConstant(*param, 0, *dword);
                self.sent.forget(true, *param);
            } else {
                let _t = crate::hostcalls::issue(crate::hostcalls::Call::ExecuteIndirect);
                list.list.ExecuteIndirect(
                    &signature,
                    max,
                    &bounded,
                    at,
                    counter.as_ref().map(|(s, _)| &s.buffer),
                    counter.as_ref().map_or(0, |(s, at)| s.offset(*at)),
                )
            }
        };
        #[cfg(feature = "diagnostics")]
        crate::passrec::after(list, recorded);
        #[cfg(feature = "diagnostics")]
        self.cells_after(list, cells);
        #[cfg(feature = "diagnostics")]
        self.note_views(list, kind == DISPATCH, Some(if parts.is_some() { None } else { Some((arguments, len)) }));
        if kind == DISPATCH {
            DISPATCHED.fetch_add(1, Ordering::Relaxed);
        } else {
            DRAWN.fetch_add(1, Ordering::Relaxed);
        }
        true
    }
}

/// The thread groups that hold `threads` threads in each dimension of a
/// compute pipeline's program: each count divided by the console program's
/// group size, rounded up. The host starts every lane of the last group.
fn groups_of(p: &HostPipeline, threads: [u32; 3]) -> [u32; 3] {
    let Some(stage) = p.stages.first() else { return threads };
    let Some(group) = stage.translated().threads.filter(|g| !g.contains(&0)) else {
        once!(
            pipeline = %p.name,
            "dispatch: counted in threads, of a program without a thread-group size; the counts are dispatched as \
             groups"
        );
        return threads;
    };
    std::array::from_fn(|d| threads[d].div_ceil(group[d]))
}

/// Diagnostics: indirect dispatches of programs with a group base executed
/// as made, by [`crate::indirect::Bound`], and those split, by program.
#[cfg(feature = "diagnostics")]
static BASED: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
#[cfg(feature = "diagnostics")]
static SPLIT_BY: std::sync::Mutex<Option<std::collections::HashMap<String, u64>>> = std::sync::Mutex::new(None);

/// Diagnostics: an indirect dispatch of a program with a group base,
/// executed as made by its count's bound (`exempt`), or split (`split`,
/// its pipeline).
#[cfg(feature = "diagnostics")]
fn note_based(exempt: Option<crate::indirect::Bound>, split: Option<&crate::pipeline::host::HostPipeline>) {
    if let Some(b) = exempt {
        BASED[b as usize].fetch_add(1, Ordering::Relaxed);
    }
    if let Some(p) = split {
        let hash = p.stages.first().map_or("?", |s| s.shader.hash.as_str());
        let mut by = SPLIT_BY.lock().unwrap_or_else(|e| e.into_inner());
        let by = by.get_or_insert_with(Default::default);
        match by.get_mut(hash) {
            Some(n) => *n += 1,
            None => {
                by.insert(hash.to_owned(), 1);
            }
        }
    }
}

/// The split lines (diagnostics): indirect dispatches of programs with a
/// group base, executed as made or in parts, and the check of those
/// executed as made, per frame.
#[cfg(feature = "diagnostics")]
fn split_report(frames: f64) {
    let [cpu, writer, screen, unread] = [0, 1, 2, 3].map(|i| BASED[i].swap(0, Ordering::Relaxed) as f64 / frames);
    let mut by: Vec<(String, u64)> =
        SPLIT_BY.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default().into_iter().collect();
    by.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let split = by.iter().map(|(_, n)| *n).sum::<u64>() as f64 / frames;
    let most: Vec<String> = by.iter().take(16).map(|(h, n)| format!("{h} {:.1}", *n as f64 / frames)).collect();
    tracing::debug!(
        "  indirect dispatches of programs that take their first group's number, per frame: {:.1} executed as the \
         title made them ({cpu:.1} bounded by the CPU's caps, {writer:.1} by their writer's groups, {screen:.1} by \
         the screen's tiles, {unread:.1} with no bound read and nothing read that passes the limit); {split:.1} \
         executed in two parts through our clamp pass ({} programs), by program, most first: {}",
        cpu + writer + screen + unread,
        by.len(),
        most.join(", "),
    );
    let asked = &crate::indirect::EXEMPT_ASKED;
    let [over, largest, tag] = [0, 1, 2].map(|i| asked[i].swap(0, Ordering::Relaxed));
    tracing::debug!(
        "  indirect records executed as made that asked more than 65,535 groups in a dimension (must be 0; a \
         program that does belongs in indirect.rs OVER): {:.1} per frame; the most groups in x one asked: \
         {largest}; a program one of them was of: {}",
        over as f64 / frames,
        if over == 0 { "none".to_owned() } else { format!("{tag:08x}") },
    );
}

/// Where a compute pipeline's program takes the number of its first thread
/// group (`larp_shader::emit::USER_GROUP_BASE`): the root parameter of
/// its user data and the dword in it.
fn group_base(p: &crate::pipeline::host::HostPipeline) -> Option<(u32, u32)> {
    let stage = p.stages.first().filter(|_| p.compute)?;
    let (param, _) = stage.user_data?;
    let base = RootType::Other(larp_shader::emit::USER_GROUP_BASE);
    let word = stage.translated().host.user_data.iter().find(|u| u.root == base)?;
    Some((param, word.index))
}

/// The host command signature for one argument of `kind` with records
/// `stride` bytes apart (no root arguments, so no root signature), made
/// once.
fn host_signature(kind: u32, stride: u32) -> Option<ID3D12CommandSignature> {
    type Made = Vec<((u32, u32), ID3D12CommandSignature)>;
    // Each thread keeps the ones it asked for: the lock is taken at a
    // thread's first ask of a kind only.
    thread_local! {
        static MINE: std::cell::RefCell<Made> = const { std::cell::RefCell::new(Vec::new()) };
    }
    let mine = MINE.with_borrow(|m| m.iter().find(|(k, _)| *k == (kind, stride)).map(|(_, s)| s.clone()));
    if mine.is_some() {
        return mine;
    }
    let signature = host_signature_made(kind, stride)?;
    MINE.with_borrow_mut(|m| m.push(((kind, stride), signature.clone())));
    Some(signature)
}

/// [`host_signature`], from the signatures every thread shares.
fn host_signature_made(kind: u32, stride: u32) -> Option<ID3D12CommandSignature> {
    static MADE: std::sync::Mutex<Vec<((u32, u32), ID3D12CommandSignature)>> =
        std::sync::Mutex::new(Vec::new());
    let mut made = MADE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((_, s)) = made.iter().find(|(k, _)| *k == (kind, stride)) {
        return Some(s.clone());
    }
    let argument = D3D12_INDIRECT_ARGUMENT_DESC {
        Type: D3D12_INDIRECT_ARGUMENT_TYPE(kind as i32),
        ..Default::default()
    };
    let desc = D3D12_COMMAND_SIGNATURE_DESC {
        ByteStride: stride,
        NumArgumentDescs: 1,
        pArgumentDescs: &argument,
        NodeMask: 0,
    };
    let mut signature: Option<ID3D12CommandSignature> = None;
    // SAFETY: a description of one argument; no root arguments.
    let result = unsafe {
        crate::host::host()?.device.CreateCommandSignature(
            &desc,
            None::<&ID3D12RootSignature>,
            &mut signature,
        )
    };
    if let Err(e) = result {
        once!(error = %e, kind, stride, "host command signature: refused");
        return None;
    }
    let signature = signature?;
    #[cfg(feature = "diagnostics")]
    crate::passes::signature(&signature, kind);
    made.push(((kind, stride), signature.clone()));
    Some(signature)
}

/// For the table at `table`, the entries among the shader's half places
/// there (`halves`, their dwords, `HostShader::half_views`) whose view has
/// an unsigned twin (`crate::halves::twin`): (entry, view, twin). Each half
/// place's view is counted by its format (`crate::halves::looked`).
fn half_twins(
    heap: &crate::descriptor::Heap,
    live: &crate::descriptor::stage::Live,
    table: u64,
    records: u64,
    halves: &[u32],
    twins: &mut Vec<(u32, View, View)>,
) {
    for &dword in halves {
        let k = dword / 8;
        let in_heap = heap.index(table + u64::from(k) * 32).is_some();
        let handle = records + u64::from(k) * 32;
        // (An entry past the heap's end has no record: the list names the null slot.)
        let view = if !in_heap {
            None
        } else if let Some(r) = crate::descriptor::staged_record(handle)
            && let Some(taken) = crate::descriptor::stage::find(&r, live)
        {
            Some(taken.view().clone())
        } else {
            crate::descriptor::view(handle)
        };
        if let Some(twin) = crate::halves::looked(view.as_ref())
            && let Some(view) = view
            && !twins.iter().any(|w: &(u32, View, View)| w.0 == k)
        {
            twins.push((k, view, twin));
        }
    }
}

/// The kind a list's entry is made readable as: its class in the table's
/// layout ([`Built::entries`]).
fn entry_kind(entry: u32) -> ResourceType {
    match entry >> crate::tablefill::CLASS_SHIFT & 3 {
        crate::tablefill::SRV => ResourceType::Srv,
        crate::tablefill::UAV => ResourceType::Uav,
        _ => ResourceType::Cbv,
    }
}

/// The word of the table entry at `handle` if its record carries bytes of
/// the fed heap (`crate::descriptor::stage::carried_bytes`): their place in
/// the heap view (`larp_shader::emit::BYTES_IN_HEAP`), and the list's
/// read of them noted, as for a table's constants ([`table_constants`]):
/// they are complete before the list is closed, and its submission goes
/// behind their copies. No view is made and nothing is held; the word
/// stands while the list does. None for any other record, and for bytes the
/// heap view does not show on 16 bytes (or with no heap view): that entry
/// is a view like any other.
#[cfg(feature = "diagnostics")]
fn bytes_word(list: &HostList, host: &crate::descriptor::host::HostHeap, handle: u64) -> Option<u32> {
    let r = crate::descriptor::staged_record(handle)?;
    let (at, len) = crate::descriptor::stage::carried_bytes(&r)?;
    bytes_word_of(list, host, at, len)
}

fn bytes_word_of(list: &HostList, host: &crate::descriptor::host::HostHeap, at: u64, len: u32) -> Option<u32> {
    let units = host.heap_view(at, len)?;
    let copy = crate::heapfeed::copy_holding(at, u64::from(len))?;
    copy.refresh(list, at, u64::from(len), Ask::sized(Who::TableSrv, u64::from(len)));
    Some(larp_shader::emit::BYTES_IN_HEAP | units)
}

/// A list's entry (its index and class) with what a walk found: what its
/// word is ([`Own`]), whether its work is owed again ([`OWED`]) and how long
/// the work done stands ([`Lasts`]).
fn walked(entry: u32, found: &Entry) -> u32 {
    entry & !(3 << OWN_SHIFT | OWED | 3 << LASTS_SHIFT | IS_TEX)
        | (found.own as u32) << OWN_SHIFT
        | if found.owed { OWED } else { 0 }
        | (found.lasts as u32) << LASTS_SHIFT
        | if found.is_tex { IS_TEX } else { 0 }
}

impl Built {
    fn invalidate(&mut self) {
        self.made = false;
        self.uploaded = false;
        self.words_version = 0;
    }

    #[cfg(test)]
    fn usable(&self, lists: bool) -> bool {
        self.made && (!lists || self.uploaded)
    }

    fn record_upload(&mut self, chunk: usize, offset: u64, packed: bool, shifts_gen: u64, version: u64) {
        (self.chunk, self.offset, self.has_packed_shifts) = (chunk, offset, packed);
        self.uploaded = true;
        self.shifts_gen = shifts_gen;
        self.words_version = version;
    }

    fn needs_upload(&self, changed: bool) -> bool {
        !self.uploaded || changed
    }

    fn finish_words(&mut self, upload: bool, changed: bool, shifts_gen: u64) {
        if !upload && changed {
            self.uploaded = false;
        }
        if upload || !self.uploaded {
            self.shifts_gen = shifts_gen;
        }
    }

    /// The entries by table slot, packed for `crate::tablereuse`'s
    /// entry-level compare (its kind and host word), into the reused buffer.
    fn slots(&mut self) -> &[u64] {
        self.slots.clear();
        for &e in &self.entries {
            let k = e & crate::tablefill::INDEX;
            let word = self.words.get(k as usize).copied().unwrap_or(0);
            let kind = if e & IS_TEX != 0 {
                crate::tablereuse::TEXTURE
            } else {
                match Own::of(e) {
                    Own::Place => crate::tablereuse::CONSTANT,
                    Own::Refused => crate::tablereuse::OTHER,
                    Own::None | Own::View => crate::tablereuse::BUFFER,
                }
            };
            self.slots.push(crate::tablereuse::pack_slot(k, kind, e & OWED != 0, word));
        }
        self.slots.sort_unstable();
        &self.slots
    }

    /// `crate::tablereuse`'s hash of `records`, worked out once and kept
    /// until a record changes.
    fn records_sig(&mut self) -> u64 {
        if let Some(sig) = self.records_sig {
            return sig;
        }
        let sig = crate::tablereuse::records_hash(&self.records);
        self.records_sig = Some(sig);
        sig
    }

    /// Sets `owed` and `owing` by the entries that are [`OWED`].
    fn owe(&mut self) {
        self.owing.clear();
        self.owing.resize(self.words.len().div_ceil(64), 0);
        self.owed = 0;
        for &e in &self.entries {
            if e & OWED != 0 {
                let k = (e & crate::tablefill::INDEX) as usize;
                self.owing[k / 64] |= 1 << (k % 64);
                self.owed += 1;
            }
        }
    }

    /// Whether the entry at slot `k` of the table is owed.
    fn owes(&self, k: u32) -> bool {
        self.owing.get(k as usize / 64).is_some_and(|w| w & 1 << (k % 64) != 0)
    }
}

#[test]
fn cpu_standing_list_requires_upload_only_for_list_readers() {
    let mut built = Built::default();
    assert!(!built.usable(false));
    built.made = true;
    assert!(built.usable(false));
    assert!(!built.usable(true));
    assert!(built.needs_upload(false));
    built.uploaded = true;
    assert!(built.usable(false));
    assert!(built.usable(true));
    assert!(!built.needs_upload(false));
    assert!(built.needs_upload(true));
    built.shifts_gen = 1;
    built.finish_words(false, false, 2);
    assert!(built.uploaded);
    assert_eq!(built.shifts_gen, 1);
    built.finish_words(false, true, 2);
    assert!(!built.uploaded);
    assert_eq!(built.shifts_gen, 2);
    assert!(built.needs_upload(false));
    built.uploaded = true;
    built.finish_words(true, false, 3);
    assert_eq!(built.shifts_gen, 3);
    built.invalidate();
    assert_eq!(built.words_version, 0);
    assert!(!built.uploaded);
    assert!(!built.usable(false));
    assert!(!built.usable(true));
}

#[test]
fn built_versions_survive_clear_and_lazy_upload() {
    let mut state = State::default();
    let mut built = Built::default();
    assert_eq!(state.next_built_version(), 1);
    built.words_version = state.next_built_version();
    built.made = true;
    assert!(built.usable(false));
    assert!(!built.usable(true));
    assert!(built.needs_upload(false));
    built.record_upload(123, 456, true, 9, state.next_built_version());
    assert!(built.usable(true));
    assert_eq!(built.words_version, 3);
    assert_eq!((built.chunk, built.offset, built.has_packed_shifts, built.shifts_gen), (123, 456, true, 9));
    built.invalidate();
    assert_eq!(built.words_version, 0);
    state.clear_inner();
    assert_eq!(state.next_built_version(), 4);
    state.built_version = u64::MAX;
    assert_eq!(state.next_built_version(), 1);
}

#[test]
fn cached_byte_views_for_relocation_follow_named_slots() {
    let built = Built {
        words: vec![10, 11, 12, 13],
        bytes: vec![0, 1, 2, 3],
        at: vec![1, 2, 3, 4],
        entries: vec![
            crate::tablefill::SRV << crate::tablefill::CLASS_SHIFT,
            crate::tablefill::SRV << crate::tablefill::CLASS_SHIFT,
            crate::tablefill::UAV << crate::tablefill::CLASS_SHIFT,
            crate::tablefill::SRV << crate::tablefill::CLASS_SHIFT,
        ],
        ..Default::default()
    };
    let table = crate::pipeline::host::TablePlan {
        slot: 0,
        direct_range: 0..0,
        used: vec![],
        named: vec![Some(ResourceType::Srv), None, Some(ResourceType::Uav), Some(ResourceType::Srv)],
        named_bits: vec![0b1101],
        indexed: vec![],
        halves: vec![],
        half_dwords: vec![],
        slot_bits: vec![0b0111],
        every_slot: false,
        #[cfg(feature = "diagnostics")]
        constant_reads: vec![],
    };
    let patches: Vec<_> = cached_byte_views(&built, &table).collect();
    assert_eq!(patches, [(0, ResourceType::Srv), (2, ResourceType::Uav)]);
    let mut copy = built.words.clone();
    for (slot, _) in patches {
        copy[slot as usize] = 100 + slot;
    }
    assert_eq!(copy, [100, 11, 102, 13]);
}

#[test]
fn viewed_keep_gated_condition() {
    let built = Built {
        bytes: vec![0, 1, 2],
        at: vec![1, 2, 3],
        entries: vec![crate::tablefill::SRV << crate::tablefill::CLASS_SHIFT; 3],
        ..Default::default()
    };
    let mut table = crate::pipeline::host::TablePlan {
        slot: 0,
        direct_range: 0..0,
        used: vec![],
        named: vec![Some(ResourceType::Srv); 3],
        named_bits: vec![7],
        indexed: vec![],
        halves: vec![],
        half_dwords: vec![],
        slot_bits: vec![],
        every_slot: false,
        #[cfg(feature = "diagnostics")]
        constant_reads: vec![],
    };
    let picks = [];
    let reads = Reads { named: &table.named, bits: &table.named_bits, picks: &picks };
    assert!(viewed_keep_gated(&built, &table));
    assert_eq!(viewed_byte_entries(&built, &table, reads).count(), 0);
    table.every_slot = true;
    let reads = Reads { named: &table.named, bits: &table.named_bits, picks: &picks };
    assert!(!viewed_keep_gated(&built, &table));
    assert_eq!(viewed_byte_entries(&built, &table, reads).count(), 3);
    table.every_slot = false;
    table.slot_bits = vec![2];
    let reads = Reads { named: &table.named, bits: &table.named_bits, picks: &picks };
    assert!(!viewed_keep_gated(&built, &table));
    assert_eq!(viewed_byte_entries(&built, &table, reads).count(), 1);
    assert!(viewed_keep_gated(&Built::default(), &table));
}

/// How long the work of `readable`'s answer stands; with none, it is owed
/// at every read.
fn lasts_of(steady: Option<Steady>) -> Lasts {
    steady.map_or(Lasts::Counts, Steady::lasts)
}

/// What a depth view does with its texture: `DEPTH_READ` if the view
/// writes no plane the format has (the title's read-only flags, with
/// which the host view is made), else `DEPTH_WRITE`
/// (`State::targets_used` notes each).
fn depth_state(texture: &ID3D12Resource, desc: Option<&D3D12_DEPTH_STENCIL_VIEW_DESC>) -> u32 {
    // D16_UNORM and D32_FLOAT: depth formats without a stencil plane.
    const ONE_PLANE: [i32; 2] = [55, 40];
    let Some(desc) = desc else {
        return DEPTH_WRITE;
    };
    let format = if desc.Format.0 == 0 {
        // SAFETY: a live texture; a view without a format has its own.
        unsafe { texture.GetDesc() }.Format.0
    } else {
        desc.Format.0
    };
    let mut needed = D3D12_DSV_FLAG_READ_ONLY_DEPTH.0;
    if !ONE_PLANE.contains(&format) {
        needed |= D3D12_DSV_FLAG_READ_ONLY_STENCIL.0;
    }
    if desc.Flags.0 & needed == needed {
        DEPTH_READ
    } else {
        DEPTH_WRITE
    }
}

/// `staged`: the staged view the list took for `view`. What its making
/// resolved is used in place of resolving the view again: a buffer view's
/// copy (`crate::descriptor::stage`'s `Answer`), and what a use of a texture
/// view finds it to be (`crate::descriptor::host::TextureUse`: the view a
/// placed one stands for, the host copy, a cast, an alias). What is left
/// here is the list's and the command's: the note of the use, an alias's
/// copy, the cast's read or write, the twin's hold. Returns what a later use
/// of the view in the same list needs ([`Steady`]); none: all of this again.
///
/// A buffer view's copy whose card buffer is the layer's
/// (`Shadow::only_held`: the fed heap, pieces, memory the GPU owns, a
/// buffer object's copy) needs of the list only that it hold the copy
/// (`Shadow::owned_use`), so the answer stands while the list does; of a
/// buffer object's copy, until a write lock on an object opens (the use
/// under an open lock is noted, `crate::bufobj::opened`). Any other copy
/// gets its refresh step, which stands until the list's refreshes are
/// emptied. Shaders' writes through a copy whose writes do not stay are
/// declared at every use.
fn readable(
    list: &HostList,
    kind: ResourceType,
    view: &View,
    staged: Option<&crate::descriptor::stage::Taken>,
) -> Option<Steady> {
    #[cfg(feature = "diagnostics")]
    use crate::descriptor::host::drawstat;
    #[cfg(feature = "diagnostics")]
    let _timed = drawstat::span(drawstat::READABLE, drawstat::READABLE_T);
    #[cfg(feature = "diagnostics")]
    crate::texevents::picked(view);
    #[cfg(feature = "diagnostics")]
    if let View::Shader(resource, _) = view
        && crate::descriptor::host::is_texture_view(view)
    {
        crate::texevents::drawn_object(*resource as crate::object::This);
    }
    // Diagnostics: what the ask found.
    #[cfg(feature = "diagnostics")]
    let mut found = drawstat::OTHER;
    const UNORDERED_ACCESS: u32 = 0x8;
    // A view of nothing: nothing to make readable, now or later.
    if crate::descriptor::stage::of_nothing(view) {
        #[cfg(feature = "diagnostics")]
        drawstat::add(found, 1);
        return Some(Steady::Any);
    }
    let mut steady = None;
    // A texture view's resolution, kept by its staged view.
    let kept = staged.and_then(crate::descriptor::stage::Taken::texture);
    #[cfg(feature = "diagnostics")]
    if let Some(kept) = kept {
        use crate::descriptor::host::texture_check;
        drawstat::add(drawstat::TEXTURE_KEPT, 1);
        texture_check::compare(view, kept);
    }
    let fresh_placed;
    let placed = match kept {
        Some(kept) => kept.placed.as_ref(),
        None => {
            fresh_placed = crate::descriptor::host::placed_texture(view);
            fresh_placed.as_ref()
        }
    };
    let view = placed.unwrap_or(view);
    // Buffer views read title memory: their range is copied at submission;
    // what shaders write through unordered access goes back to it after.
    let fresh;
    let copy = match staged.and_then(crate::descriptor::stage::Taken::answer) {
        Some((resolved, _stamp, _range)) => {
            #[cfg(feature = "diagnostics")]
            {
                drawstat::add(drawstat::RESOLVED_STAGED, 1);
                let (shadow, address, len) = resolved;
                let now = crate::descriptor::host::buffer_copy(view);
                resolved_check::compare(
                    Asker::TableView.words(),
                    "the staged view",
                    address,
                    len,
                    _stamp,
                    Some(_range),
                    Some((shadow, address, len)),
                    now.as_ref().map(|(s, a, l)| (&**s, *a, *l)),
                );
            }
            resolved.0.used_again();
            Some(resolved)
        }
        // A view of a texture has no buffer copy.
        None if kept.is_some() => None,
        None => {
            #[cfg(feature = "diagnostics")]
            if crate::descriptor::host::buffer_range(view).is_some_and(|r| r.1 > 0) {
                drawstat::add(drawstat::FINDS + Asker::TableView as usize, 1);
            }
            fresh = crate::descriptor::host::buffer_copy(view);
            fresh.as_ref().map(|(copy, address, len)| (&**copy, *address, *len))
        }
    };
    if let Some((shadow, address, len)) = copy {
        let who = match kind {
            ResourceType::Srv => Who::TableSrv,
            ResourceType::Uav => Who::TableUav,
            ResourceType::Cbv => Who::TableCbv,
            _ => Who::TableOther,
        };
        // Shaders' writes through it stay in the buffer, with nothing to
        // declare: the fed heap. Through any other copy they are declared at
        // every use.
        let declared = kind == ResourceType::Uav && !shadow.writes_stay();
        if shadow.only_held() {
            let _first = shadow.owned_use(list, address, len, Ask::sized(who, len));
            steady = match (shadow.uploaded(), declared) {
                (_, true) => None,
                (true, false) => Some(Steady::Object),
                (false, false) => Some(Steady::Held { writes: shadow.writes_stay() }),
            };
            #[cfg(feature = "diagnostics")]
            {
                found = drawstat::BUFFER_OWNED;
                drawstat::add(if _first { drawstat::OWNED_FIRST } else { drawstat::OWNED_AGAIN }, 1);
                drawstat::add(drawstat::OWNED_OBJECT, u64::from(matches!(steady, Some(Steady::Object))));
            }
        } else {
            shadow.refresh(list, address, len, Ask::sized(who, len));
            if !declared {
                steady = Some(Steady::Read);
            }
            #[cfg(feature = "diagnostics")]
            {
                found = drawstat::BUFFER_REFRESH;
                drawstat::add(drawstat::REFRESHES, 1);
            }
        }
        #[cfg(feature = "diagnostics")]
        drawstat::add(drawstat::UNORDERED_DECLARED, u64::from(declared));
        if kind == ResourceType::Uav {
            // A shader that cannot store to buffers leaves the range as
            // the title has it: nothing to find afterwards.
            if STORES.get() {
                shadow.gpu_writes(list, address, len);
            } else {
                #[cfg(feature = "diagnostics")]
                {
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOut, 1);
                    crate::copystat::add(crate::copystat::C::GpuWritesLeftOutBytes, len);
                }
            }
        }
    }
    #[cfg(feature = "diagnostics")]
    if found == drawstat::OTHER && view.is_buffer() {
        found = drawstat::BUFFER_NONE;
    }
    // A texture view's host side, asked by the uses below that read it
    // (`crate::descriptor::host::TextureSide`) unless it was kept.
    let mut asked = None;
    match (view, kind) {
        (View::Shader(resource, _), ResourceType::Srv) => {
            #[cfg(feature = "diagnostics")]
            if found == drawstat::OTHER {
                found = drawstat::TEXTURE;
            }
            let this = *resource as This;
            // Its host side: whether it is a view the title placed in
            // another format that is a view of the texture the host writes
            // there (`crate::formatviews`), its host copy, and an alias.
            let side = match kept {
                Some(kept) => &kept.side,
                None => &*asked.insert(crate::descriptor::host::TextureSide::of(view, placed.is_some())),
            };
            #[cfg(feature = "diagnostics")]
            drawstat::add(drawstat::TEXTURE_RESOLVED, u64::from(side.copy.is_some()));
            // A view the title placed, in another format, in the memory of
            // a texture the host writes: that texture's texels, copied on
            // the host (title memory does not have them).
            let alias = side.alias.map(|source| source as This);
            let aliased = alias.is_some_and(|source| crate::texture::alias(list, this, source));
            // Diagnostics: a use of a texture the title fills.
            #[cfg(feature = "diagnostics")]
            if !aliased
                && let Some(copy) = &side.copy
                && copy.title_written()
            {
                crate::texture::used(this);
            }
            #[cfg(not(feature = "diagnostics"))]
            let _ = aliased;
            if let Some(copy) = &side.copy {
                // Read through a view in another format by a command that
                // also writes it (`CS_ScreenProbes_PrefilterRadianceMips`):
                // the command's use of it is the write, as the console
                // reads the memory as it is.
                let written_here = side.cast && CAST_USE.with_borrow_mut(|c| c.read(*resource));
                if !written_here {
                    const SHADER_READ: u32 = 0x40 | 0x80;
                    list.uses(this, copy, SHADER_READ);
                }
                // Read again in the list, the note stands until a texture
                // of the list is written: but a view placed by the title,
                // an alias's copy, and a depth texture (a draw between may
                // write it) are asked at every use.
                const DEPTH_STENCIL: u32 = 0x2;
                if placed.is_none() && alias.is_none() && copy.flags() & DEPTH_STENCIL == 0 {
                    steady = Some(Steady::Texture(crate::host::tex_bloom_idx(
                        std::sync::Arc::as_ptr(copy) as usize,
                    )));
                }
            }
            #[cfg(feature = "diagnostics")]
            if let Some(copy) = &side.copy {
                // SAFETY: a live resource.
                let d = unsafe { copy.texture.GetDesc() };
                crate::skinstat::read(*resource as usize, &d);
                if d.Flags.0 & 7 == 0 {
                    tracing::trace!(
                        resource = format_args!("{resource:#x}"),
                        ?d,
                        "texture read: a shader reads a texture the title fills"
                    );
                }
            }
        }
        (View::Unordered(resource, _, _), ResourceType::Uav) => {
            #[cfg(feature = "diagnostics")]
            if found == drawstat::OTHER {
                found = drawstat::TEXTURE_UNORDERED;
            }
            #[cfg(feature = "diagnostics")]
            crate::capture::note_target(*resource as This);
            // Its host side: its host copy and a depth texture's twin.
            let side = match kept {
                Some(kept) => &kept.side,
                None => &*asked.insert(crate::descriptor::host::TextureSide::of(view, placed.is_some())),
            };
            #[cfg(feature = "diagnostics")]
            if let Some(copy) = &side.copy {
                drawstat::add(drawstat::TEXTURE_RESOLVED, 1);
                // SAFETY: a live resource.
                let d = unsafe { copy.texture.GetDesc() };
                crate::skinstat::written(*resource as usize, &d);
            }
            if let Some(copy) = &side.copy {
                list.uses(*resource as This, copy, UNORDERED_ACCESS);
                match &side.twin {
                    // Unordered access to a depth texture is its colour
                    // twin's, which holds what the texture does from the
                    // title's barrier into that layout on
                    // (`HostList::twin_in`).
                    Some(twin) => list.holds_twin(twin),
                    None => CAST_USE.with_borrow_mut(|c| c.wrote(*resource)),
                }
            }
        }
        _ => {}
    }
    #[cfg(feature = "diagnostics")]
    drawstat::add(found, 1);
    steady
}

/// A view in a few words (diagnostics builds).
#[cfg(feature = "diagnostics")]
fn describe(view: Option<&View>) -> String {
    let texture = |r: This| {
        crate::resource::host_made(r).map(|t| {
            // SAFETY: a live resource.
            let d = unsafe { t.GetDesc() };
            format!("{}x{} f{} flags {:#x} of {r:?}", d.Width, d.Height, d.Format.0, d.Flags.0)
        })
    };
    match view {
        None => "no view".into(),
        // A ray-tracing structure (dimension 11): its location.
        Some(View::Shader(0, Some(d))) if d[1] == 11 => {
            format!("structure at {:#x}", u64::from(d[4]) | u64::from(d[5]) << 32)
        }
        Some(v @ View::Shader(r, _)) => texture(*r as This)
            .unwrap_or_else(|| format!("buffer {:?}", crate::descriptor::host::buffer_range(v))),
        Some(v @ View::Unordered(r, ..)) => match texture(*r as This) {
            Some(t) => format!("uav texture {t}"),
            None => format!(
                "uav resource {r:#x} buffer {:?}",
                crate::descriptor::host::buffer_range(v)
            ),
        },
        Some(View::Placed(u, r, d)) => format!(
            "placed uav={u} dim {} {}x{} f{} layout {:#x} at {:#x}",
            r[0],
            u64::from(r[4]) | u64::from(r[5]) << 32,
            r[6],
            r[8],
            r[11],
            u64::from(d[10]) | u64::from(d[11]) << 32
        ),
        // The first four values, as a colour rectangle's constants are.
        Some(View::Constant(address, size))
            if *size >= 16 && crate::texture::committed(*address as *const u8, 16) =>
        {
            // Read through the kernel, not in place.
            let mut bytes = [0u8; 16];
            crate::host::read_into(*address as *const u8, &mut bytes);
            let v: [f32; 4] = std::array::from_fn(|i| f32::from_le_bytes(bytes[4 * i..4 * i + 4].try_into().unwrap_or_default()));
            format!("Constant({address:#x}, {size}) {v:?}")
        }
        Some(v) => format!("{v:?}").chars().take(60).collect(),
    }
}

/// The console's own primitive topologies.
const TRIANGLE_FAN: u32 = 6;
const RECTANGLES: u32 = 17;
const LINE_LOOP: u32 = 18;
const QUADS: u32 = 19;
const QUAD_STRIP: u32 = 20;

/// What one draw or dispatch does with textures it may also read through
/// a view in another format ([`CAST_USE`]).
struct CastUse {
    written: Vec<usize>,
    /// Diagnostics: those read through such a view, and whether one is
    /// both (counted, `crate::formatviews::both_ways`).
    #[cfg(feature = "diagnostics")]
    read: Vec<usize>,
    #[cfg(feature = "diagnostics")]
    both: bool,
}

impl CastUse {
    fn clear(&mut self) {
        self.written.clear();
        #[cfg(feature = "diagnostics")]
        {
            self.read.clear();
            self.both = false;
        }
    }

    /// The command reads `texture` through a view in another format:
    /// whether it moved it to unordered access already.
    fn read(&mut self, texture: usize) -> bool {
        let written = self.written.contains(&texture);
        #[cfg(feature = "diagnostics")]
        {
            self.read.push(texture);
            self.both |= written;
        }
        written
    }

    /// The command moves `texture` to unordered access.
    fn wrote(&mut self, texture: usize) {
        self.written.push(texture);
        #[cfg(feature = "diagnostics")]
        if !self.read.is_empty() && self.read.contains(&texture) {
            self.both = true;
        }
    }
}

/// Fixed-function state, straight onto the host list.
pub(crate) fn viewports(list: &HostList, viewports: &[D3D12_VIEWPORT]) {
    if !crate::computegate::helper_takes(list) {
        return;
    }
    let _t = crate::hostcalls::issue(crate::hostcalls::Call::RsViewport);
    // SAFETY: an open list.
    unsafe { list.list.RSSetViewports(viewports) };
}

pub(crate) fn scissors(list: &HostList, rects: &[RECT]) {
    if !crate::computegate::helper_takes(list) {
        return;
    }
    let _t = crate::hostcalls::issue(crate::hostcalls::Call::RsScissor);
    // SAFETY: an open list.
    unsafe { list.list.RSSetScissorRects(rects) };
}

pub(crate) fn blend_factor(list: &HostList, factor: Option<&[f32; 4]>) {
    if !crate::computegate::helper_takes(list) {
        return;
    }
    let _t = crate::hostcalls::issue(crate::hostcalls::Call::OmBlend);
    // SAFETY: an open list.
    unsafe { list.list.OMSetBlendFactor(factor) };
}

pub(crate) fn stencil_ref(list: &HostList, reference: u32) {
    if !crate::computegate::helper_takes(list) {
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || format!("STENCIL REF {reference:#x}"));
    let _t = crate::hostcalls::issue(crate::hostcalls::Call::OmStencil);
    // SAFETY: an open list.
    unsafe { list.list.OMSetStencilRef(reference) };
}

pub(crate) fn depth_bounds(list: &HostList, min: f32, max: f32) {
    if !crate::computegate::helper_takes(list) {
        return;
    }
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        format!("DEPTH BOUNDS {min}..{max}")
    });
    if crate::host::host().is_some_and(|h| h.depth_bounds()) {
        // SAFETY: an open list on a device that supports depth bounds.
        unsafe { list.list7.OMSetDepthBounds(min, max) };
    }
}
fn emit_topology(list: &HostList, topology: u32) {
    let host = match topology {
        RECTANGLES => 4,
        TRIANGLE_FAN | LINE_LOOP | QUADS | QUAD_STRIP => {
            once!(topology, "topology: a console topology is drawn as a triangle list");
            4
        }
        t => t,
    };
    if !crate::computegate::helper_takes(list) {
        return;
    }
    let _t = crate::hostcalls::issue(crate::hostcalls::Call::IaTopology);
    // SAFETY: an open list.
    unsafe { list.list.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY(host as i32)) };
}

fn f32_array_eq<const N: usize>(a: &[f32; N], b: &[f32; N]) -> bool {
    a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

fn viewports_eq(a: &[D3D12_VIEWPORT], b: &[D3D12_VIEWPORT]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| {
        x.TopLeftX.to_bits() == y.TopLeftX.to_bits()
            && x.TopLeftY.to_bits() == y.TopLeftY.to_bits()
            && x.Width.to_bits() == y.Width.to_bits()
            && x.Height.to_bits() == y.Height.to_bits()
            && x.MinDepth.to_bits() == y.MinDepth.to_bits()
            && x.MaxDepth.to_bits() == y.MaxDepth.to_bits()
    })
}

fn rects_eq(a: &[RECT], b: &[RECT]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| {
        x.left == y.left && x.top == y.top && x.right == y.right && x.bottom == y.bottom
    })
}

#[cfg(test)]
mod lane_table_tests {
    use super::*;

    #[test]
    fn a_table_bound_with_a_copy_of_its_records_is_read_there_until_another_is_bound() {
        let mut state = State::default();
        // A fill's bind run behind its thread: the note and the copy come with it.
        state.set_table_noted(false, 3, 0x1000, Some(0x77), 0x9000);
        let at = &state.table_slots[0][3];
        assert_eq!((at.table, at.records, at.described), (0x1000, 0x9000, Described::Transient(0x77)));
        assert_eq!(state.table_records(false, 3, 0x1000), 0x9000);
        // Bound again with no fill: the same table, the same records.
        state.set_table_noted(false, 3, 0x1000, None, 0);
        let at = &state.table_slots[0][3];
        assert_eq!((at.table, at.records, at.described), (0x1000, 0x9000, Described::Transient(0x77)));
        // Filled anew at the same address: the new copy.
        state.set_table_noted(false, 3, 0x1000, Some(0x77), 0xA000);
        assert_eq!(state.table_slots[0][3].records, 0xA000);
        // Another table with no fill: nothing of the copy is left to read.
        state.set_table_noted(false, 3, 0x2000, None, 0);
        let at = &state.table_slots[0][3];
        assert_eq!((at.table, at.records), (0x2000, 0));
        assert_eq!(state.table_records(false, 3, 0x2000), 0x2000);
        // The compute side has its own slots.
        assert!(state.table_slots[1].is_empty());
    }

    #[test]
    fn a_clear_forgets_every_slot_by_its_count_and_a_slot_written_after_it_stands() {
        let mut state = State::default();
        state.set_table_noted(false, 3, 0x1000, Some(0x77), 0x9000);
        state.set_table_noted(true, 1, 0x3000, Some(0x78), 0xB000);
        state.table_slots[0][3].built.made = true;
        state.clear();
        // Nothing was walked: the slot still holds its words but reads as forgotten.
        assert_ne!(state.table_slots[0][3].table_gen, state.clear_gen);
        assert_eq!(state.table_records(false, 3, 0x1000), 0x1000);
        assert_eq!(state.table_records(true, 1, 0x3000), 0x3000);
        // Written again: the slot is forgotten first (its old list is not a prior), then stands.
        state.set_table_noted(false, 3, 0x1000, None, 0);
        let at = &state.table_slots[0][3];
        assert_eq!(at.table_gen, state.clear_gen);
        assert_eq!((at.table, at.records, at.built.made), (0x1000, 0, false));
        state.set_table_noted(false, 3, 0x1000, Some(0x79), 0xC000);
        assert_eq!(state.table_records(false, 3, 0x1000), 0xC000);
        // The next clear forgets it again.
        state.clear();
        assert_eq!(state.table_records(false, 3, 0x1000), 0x1000);
        assert_eq!(state.built_mut(false, At::Slot(3)).made, false);
    }

    #[test]
    fn the_count_wrapping_forgets_every_slot_once() {
        let mut state = State::default();
        state.clear_gen = u32::MAX - 1;
        state.set_table_noted(false, 2, 0x1000, Some(0x77), 0x9000);
        state.clear(); // MAX
        assert_eq!(state.clear_gen, u32::MAX);
        assert_eq!(state.table_records(false, 2, 0x1000), 0x1000);
        state.set_table_noted(false, 2, 0x1000, Some(0x77), 0xA000);
        assert_eq!(state.table_records(false, 2, 0x1000), 0xA000);
        state.clear(); // wraps to 0: walked once, the slot reads as forgotten under 0
        assert_eq!(state.clear_gen, 0);
        assert_eq!(state.table_records(false, 2, 0x1000), 0x1000);
        assert_eq!(state.table_slots[0][2].table, 0);
        assert_eq!(state.table_slots[0][2].described, Described::None);
        state.set_table_noted(false, 2, 0x1000, Some(0x77), 0xD000);
        assert_eq!(state.table_records(false, 2, 0x1000), 0xD000);
    }
}

#[cfg(test)]
mod detach_tests {
    use super::*;

    fn dirty() -> State {
        let mut state = State::default();
        // (A heap no list registered: giving its slots back is a no-op here.)
        state.dynamic.push((0x10, 0, 4));
        state.part = 7;
        state.topology = 4;
        state.pipeline = 0x55;
        state
    }

    #[test]
    fn detach_takes_the_lifetimes_and_leaves_the_clearing_to_the_reset_which_runs_it_once() {
        let mut state = dirty();
        let before = state.clear_gen;
        let retained = state.detach();
        assert_eq!(retained.dynamic, vec![(0x10, 0, 4)]);
        assert!(state.dynamic.is_empty());
        // Not cleared yet.
        assert!(state.needs_clear);
        assert_eq!((state.part, state.topology, state.clear_gen), (7, 4, before));
        state.reset(0x99 as This);
        assert!(!state.needs_clear);
        assert_eq!((state.part, state.topology, state.pipeline), (0, 0, 0x99));
        // Exactly one clear for the detach (the count moved once).
        assert_eq!(state.clear_gen, before.wrapping_add(1));
    }

    #[test]
    fn a_reset_of_a_state_nothing_detached_clears_it_in_full() {
        let mut state = dirty();
        let before = state.clear_gen;
        state.reset(0x99 as This);
        assert!(state.dynamic.is_empty());
        assert_eq!((state.part, state.pipeline), (0, 0x99));
        assert_eq!(state.clear_gen, before.wrapping_add(1));
    }

    #[test]
    fn a_state_used_after_its_detach_is_cleared_first_and_then_reset_in_full() {
        let mut state = dirty();
        let before = state.clear_gen;
        drop(state.detach());
        state.settle_detached();
        assert_eq!((state.part, state.clear_gen, state.needs_clear), (0, before.wrapping_add(1), false));
        state.settle_detached(); // nothing to do
        assert_eq!(state.clear_gen, before.wrapping_add(1));
        state.dynamic.push((0x10, 4, 4));
        state.reset(1 as This);
        assert!(state.dynamic.is_empty());
    }

    #[test]
    fn a_second_detach_without_a_reset_takes_nothing() {
        let mut state = dirty();
        let first = state.detach();
        assert_eq!(first.dynamic.len(), 1);
        let second = state.detach();
        assert!(second.dynamic.is_empty());
        assert!(second._held.is_empty());
        assert_eq!(second._live.serial(), 0);
        assert!(state.needs_clear);
        state.reset(std::ptr::null());
        assert!(!state.needs_clear);
    }
}

#[cfg(test)]
mod fast_stand_tests {
    use super::*;

    const CONST_WORD: u32 = larp_shader::emit::CONSTANTS_IN_HEAP | 5;

    fn rec(n: u64) -> [u64; 4] {
        [n, n + 1, n + 2, n + 3]
    }

    /// A build from a list before of `n` entries: entry `i` is table slot `i`,
    /// its record `rec(i)`; entries 3 and 5 name bytes (place), 6 a constant
    /// view's place, 7 an own single slot (`Own::View`).
    fn built(n: usize) -> Built {
        let mut b = Built::default();
        b.words = (0..n as u32).map(|k| if k == 6 { CONST_WORD } else { 0x100 + k }).collect();
        b.records = (0..n as u64).map(|i| Some(rec(i))).collect();
        b.entries = (0..n as u32).collect();
        b.before = (0..n as u32)
            .map(|k| match k {
                3 | 5 | 6 => (Own::Place as u32) << OWN_SHIFT | k,
                7 => (Own::View as u32) << OWN_SHIFT | k,
                _ => (Lasts::List as u32) << LASTS_SHIFT | k,
            })
            .collect();
        b.before_bytes = vec![3, 5];
        b.bytes_bits = vec![0; n.div_ceil(64).max(1)];
        b
    }

    /// The per-entry decision of `State::stand` for entry `i` of a carried
    /// run, as it stood before the tight run (flags: what emptied).
    fn slow(b: &mut Built, i: usize, now: &[[u64; 4]], next_bytes: &mut usize, flags: (bool, bool, bool)) -> bool {
        let (buf_emptied, tex_emptied, opened) = flags;
        let k = b.entries[i] & crate::tablefill::INDEX;
        let record = Some(now[k as usize]);
        let before = (b.records[i] == record).then(|| b.before[i]);
        let was_bytes = b.before_bytes.get(*next_bytes) == Some(&k);
        *next_bytes += usize::from(was_bytes);
        let carries = |old: u32| match Own::of(old) {
            Own::None => true,
            Own::Place => was_bytes || b.words[k as usize] & larp_shader::emit::CONSTANTS_IN_HEAP != 0,
            Own::View | Own::Refused => false,
        };
        match before {
            Some(old) if carries(old) => {
                b.entries[i] = match Lasts::of(old) {
                    Lasts::Counts if (old & IS_TEX != 0 && tex_emptied) || (old & IS_TEX == 0 && buf_emptied) => old | OWED,
                    Lasts::Opening if opened => old | OWED,
                    _ => old,
                };
                if was_bytes {
                    b.bytes.push(k);
                    b.bytes_bits[(k / 64) as usize] |= 1u64 << (k % 64);
                }
                true
            }
            _ => false,
        }
    }

    /// Fast run with the slow path for the entries it stops at, as the loop
    /// of `State::stand` does it; the result against the slow path alone.
    fn both(n: usize, now: Vec<[u64; 4]>, in_heap: u32) {
        let mut fast_b = built(n);
        let mut slow_b = built(n);
        let (mut nb_f, mut nb_s, mut carried) = (0, 0, 0u64);
        let (mut resume, mut slow_carried_f) = (0, 0u64);
        for i in 0..n {
            if i >= resume {
                resume = carry_run(i, in_heap, &mut nb_f, &mut carried, &mut fast_b, |k| now[k as usize], |_, _, _, _| {});
            }
            if i < resume {
                continue;
            }
            // (An entry past the heap's end has no record: not carried.)
            let k = fast_b.entries[i] & crate::tablefill::INDEX;
            if k < in_heap {
                slow_carried_f += u64::from(slow(&mut fast_b, i, &now, &mut nb_f, (false, false, false)));
            } else {
                nb_f += usize::from(fast_b.before_bytes.get(nb_f) == Some(&k));
            }
        }
        let mut slow_carried = 0u64;
        for i in 0..n {
            let k = slow_b.entries[i] & crate::tablefill::INDEX;
            if k < in_heap {
                slow_carried += u64::from(slow(&mut slow_b, i, &now, &mut nb_s, (false, false, false)));
            } else {
                nb_s += usize::from(slow_b.before_bytes.get(nb_s) == Some(&k));
            }
        }
        assert_eq!(fast_b.entries, slow_b.entries);
        assert_eq!(fast_b.bytes, slow_b.bytes);
        assert_eq!(fast_b.bytes_bits, slow_b.bytes_bits);
        assert_eq!(nb_f, nb_s);
        assert_eq!(carried + slow_carried_f, slow_carried);
    }

    fn unchanged(n: usize) -> Vec<[u64; 4]> {
        (0..n as u64).map(rec).collect()
    }

    #[test]
    fn the_run_equals_the_per_entry_path_for_unchanged_one_changed_and_all_changed() {
        both(12, unchanged(12), 12);
        let mut one = unchanged(12);
        one[4] = rec(900);
        both(12, one, 12);
        let mut first = unchanged(12);
        first[0] = rec(900);
        both(12, first, 12);
        let mut last = unchanged(12);
        last[11] = rec(900);
        both(12, last, 12);
        both(12, (0..12).map(|i| rec(1000 + i)).collect(), 12);
        // The heap ends before the table does.
        both(12, unchanged(12), 4);
    }

    #[test]
    fn the_run_stops_at_an_own_slot_and_notes_bytes_places() {
        let mut b = built(12);
        let (mut nb, mut carried) = (0, 0);
        let end = carry_run(0, 12, &mut nb, &mut carried, &mut b, |k| rec(u64::from(k)), |_, _, _, _| {});
        // Entry 7 owns a single slot of the list's: taken again by the full path.
        assert_eq!((end, carried, nb), (7, 7, 2));
        assert_eq!(b.bytes, vec![3, 5]);
        assert_eq!(b.bytes_bits[0], 1 << 3 | 1 << 5);
        // An entry that carries nothing in the run leaves the run's counts alone.
        let (mut nb, mut carried) = (0, 0);
        assert_eq!(carry_run(7, 12, &mut nb, &mut carried, &mut b, |k| rec(u64::from(k)), |_, _, _, _| {}), 7);
        assert_eq!((nb, carried), (0, 0));
    }

    #[test]
    fn the_run_applies_only_with_nothing_emptied_or_opened_and_the_switch_on() {
        assert!(fast_carry_ok(true, true, false, false, false));
        assert!(!fast_carry_ok(true, false, false, false, false));
        assert!(!fast_carry_ok(true, true, true, false, false));
        assert!(!fast_carry_ok(true, true, false, true, false));
        assert!(!fast_carry_ok(true, true, false, false, true));
        assert!(!fast_carry_ok(false, true, false, false, false));
    }

    #[test]
    fn the_switch_is_off_only_for_zero() {
        use std::ffi::OsStr;
        assert!(fast_stand_parse(None));
        assert!(fast_stand_parse(Some(OsStr::new("1"))));
        assert!(fast_stand_parse(Some(OsStr::new(""))));
        assert!(!fast_stand_parse(Some(OsStr::new("0"))));
    }

    #[test]
    fn the_per_entry_path_owes_work_the_run_is_never_asked_to_do() {
        // With a count emptied the run is not used: the per-entry path marks
        // the entries that lasted until it as owed.
        let mut b = built(4);
        let mut nb = 0;
        let now = unchanged(4);
        let old = b.before[0];
        assert!(Lasts::of(old) == Lasts::List);
        assert!(slow(&mut b, 0, &now, &mut nb, (true, true, true)));
        assert_eq!(b.entries[0], old);
        let mut b = built(4);
        b.before[1] = (Lasts::Counts as u32) << LASTS_SHIFT | 1;
        assert!(slow(&mut b, 1, &now, &mut 0, (true, false, false)));
        assert_ne!(b.entries[1] & OWED, 0);
    }
}

/// Per host view heap (by its address): the [`Picks`] the buffer-view pass
/// keeps from pass to pass.
static HEAP_PICKS: std::sync::Mutex<Option<std::collections::HashMap<usize, Picks>>> =
    std::sync::Mutex::new(None);

/// Forgets what the buffer-view pass kept for the host heap at `at`, as the
/// heap goes: a heap made later at the same address must not take its slots.
pub(crate) fn forget_heap(at: usize) {
    if let Some(kept) = HEAP_PICKS.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
        kept.remove(&at);
    }
}

/// Offline pricing of the table entry walk for `perdrawbench` (no device):
/// what `State::stand` does per entry of a table built from the list before,
/// the tight carry run on the unchanged ones and the per-entry path (a
/// 32-byte record read, its decode, a kept-view probe and the word's write)
/// on the rest. The probe stands in for `stage::take`'s kept entry: a hash of
/// the record's bytes, exactly as the real one is found by them.
#[cfg(test)]
pub(crate) mod bench_walk {
    use std::collections::HashMap;

    use super::*;

    fn tsc() -> u64 {
        // SAFETY: reads the counter, no memory.
        unsafe { core::arch::x86_64::_rdtsc() }
    }

    fn hz() -> f64 {
        let at = std::time::Instant::now();
        let before = tsc();
        while at.elapsed() < std::time::Duration::from_millis(100) {
            std::hint::spin_loop();
        }
        (tsc() - before) as f64 / at.elapsed().as_secs_f64()
    }

    /// A record of a staged view, the tag and kind the title's heap gives it
    /// (`i` and `generation`; kind 0, a table entry).
    fn rec(i: u64) -> [u64; 4] {
        let tag = u64::from(u32::from_le_bytes(*b"vVIE"));
        [tag | (i << 32), 1, 0x1234_5678_9abc_def0, 0x0f0f_0f0f_0f0f_0f0f]
    }

    /// A build from a list before of `n` entries: entry `i` is table slot `i`,
    /// its record `rec(i)`.
    fn built(n: usize) -> Built {
        let mut b = Built::default();
        b.made = true;
        b.count = n as u32;
        b.words = (0..n as u32).map(|k| 0x100 + k).collect();
        b.at = (0..n).map(|i| i as u16 + 1).collect();
        b.records = (0..n as u64).map(|i| Some(rec(i))).collect();
        b.entries = (0..n as u32).collect();
        b.before = (0..n as u32).map(|k| (Lasts::List as u32) << LASTS_SHIFT | k).collect();
        b.bytes_bits = vec![0; n.div_ceil(64).max(1)];
        b
    }

    /// One build's walk: the tight run on unchanged entries, the per-entry
    /// path on the rest; `now` are the records read from the table's slots.
    fn one(b: &mut Built, now: &[[u64; 4]], kept: &mut HashMap<[u64; 4], u32>, sink: &mut u64) {
        let n = b.entries.len();
        let mut next_bytes = 0usize;
        let mut carried = 0u64;
        let mut i = 0usize;
        while i < n {
            i = carry_run(i, n as u32, &mut next_bytes, &mut carried, b, |k| now[k as usize], |_, _, _, _| {});
            if i >= n {
                break;
            }
            // The per-entry path: the record is read again from the heap, the
            // view it names found by its bytes, the word written.
            let k = (b.entries[i] & crate::tablefill::INDEX) as usize;
            // SAFETY: the record's slot in the synthetic heap image, live for
            // the call.
            let raw = crate::descriptor::read_raw_record(now.as_ptr().wrapping_add(k) as u64, false);
            match crate::descriptor::decode_raw_record(raw) {
                crate::descriptor::DecodedRecord::Staged(_) => {}
                _ => unreachable!("a synthetic record names a staged view"),
            }
            let word = match kept.get(&raw) {
                Some(&w) => w,
                None => {
                    let w = 0x100 + k as u32;
                    kept.insert(raw, w);
                    w
                }
            };
            b.words[k] = word;
            b.records[i] = Some(raw);
            b.records_sig = None;
            *sink = sink.wrapping_add(u64::from(word));
            i += 1;
        }
    }

    /// `rounds` builds of an `n`-entry table, `changed` of its entries new
    /// since the list before (so the run stops at each): (ns an entry over
    /// the walk, ns one build).
    pub(crate) fn walk(n: usize, changed: usize, rounds: usize) -> (f64, f64) {
        let hz = hz();
        let now: Vec<[u64; 4]> = (0..n).map(|i| if i < changed { rec(9000 + i as u64) } else { rec(i as u64) }).collect();
        let fresh = built(n);
        let mut kept: HashMap<[u64; 4], u32> = HashMap::new();
        let mut sink = 0u64;
        let mut per_entry = Vec::with_capacity(rounds);
        for _ in 0..rounds {
            let mut b = built(n);
            let t0 = tsc();
            one(&mut b, &now, &mut kept, &mut sink);
            let ticks = (tsc() - t0) as u64;
            per_entry.push(ticks as f64 * 1e9 / hz / n as f64);
        }
        per_entry.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
        std::hint::black_box((fresh, sink));
        (per_entry[per_entry.len() / 2], per_entry[per_entry.len() / 2] * n as f64)
    }
}

#[cfg(test)]
mod fast_stage_and_span_tests {
    use super::*;

    #[test]
    fn fast_stage_mode_defaults_off_and_parses_values() {
        assert_eq!(parse_fast_stage_mode(None), FastStageMode::Off);
        assert_eq!(parse_fast_stage_mode(Some("")), FastStageMode::Off);
        assert_eq!(parse_fast_stage_mode(Some("0")), FastStageMode::Off);
        assert_eq!(parse_fast_stage_mode(Some("1")), FastStageMode::On);
        assert_eq!(parse_fast_stage_mode(Some("on")), FastStageMode::On);
        assert_eq!(parse_fast_stage_mode(Some("verify")), FastStageMode::Verify);
        assert_eq!(parse_fast_stage_mode(Some("report")), FastStageMode::Verify);
    }

    #[test]
    fn span_memo_mode_defaults_off_and_parses_values() {
        assert_eq!(parse_span_memo_mode(None), SpanMemoMode::Off);
        assert_eq!(parse_span_memo_mode(Some("0")), SpanMemoMode::Off);
        assert_eq!(parse_span_memo_mode(Some("1")), SpanMemoMode::On);
        assert_eq!(parse_span_memo_mode(Some("verify")), SpanMemoMode::Verify);
        assert_eq!(parse_span_memo_mode(Some("report")), SpanMemoMode::Verify);
    }

    #[test]
    fn watch_slots_inline_dedup_remove_and_spill() {
        let mut ws = WatchSlots::default();
        assert!(ws.is_empty());
        for s in 0..7 {
            ws.insert(s);
            ws.insert(s);
        }
        assert!(matches!(ws, WatchSlots::Inline { len: 7, .. }));
        ws.remove(&3);
        let mut out = Vec::new();
        ws.extend_into(&mut out);
        out.sort_unstable();
        assert_eq!(out, vec![0, 1, 2, 4, 5, 6]);
        ws.insert(3);
        ws.insert(7);
        assert!(matches!(ws, WatchSlots::Many(_)));
        out.clear();
        ws.extend_into(&mut out);
        assert_eq!(out, vec![0, 1, 2, 3, 4, 5, 6, 7]);
        for s in 0..8 {
            ws.remove(&s);
        }
        assert!(ws.is_empty());
    }
}
