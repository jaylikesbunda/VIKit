//! `LARP_TEX_MAKE`: the making of host textures, measured and moved.
//!
//! Unset (or `0`, `off`): nothing here runs but one cached load where a
//! texture is made or let go; the code is today's. Values:
//!
//! - `report`: no change of behaviour. Every host texture placed in a heap
//!   (`crate::texheap::texture`) is timed in its parts (the device's size
//!   answers, the piece's allocation and whether it made a heap, the placed
//!   resource's creation), and a texture of the registry
//!   (`crate::texevents::Hosted::texture`) also by who needed it first and
//!   on which thread; the rest of its make (the queries after it, naming)
//!   is its own part. An INFO line every 5 s and at exit, the card account
//!   line with it, and per-frame columns in the frame CSV (`crate::host`
//!   `frame_log`, [`HEADER`]): what was made between two presents.
//! - `recycle` (item 3, [`park`]): as report, and a mip handle's texture let
//!   go is parked by shape (bounded by `LARP_TEX_RECYCLE_MB`, default 256)
//!   instead of retired; a make of the same shape takes a parked one with
//!   no allocation call.
//! - `ahead` (item 4, [`ahead`]): as recycle, and a mip handle's texture
//!   is made by a worker of ours as soon as its change opens without a
//!   kept texture, not at the first drain or bind that needs it.
//!
//! **Thread classes.** A make's thread is sorted by, in this order: the
//! submit split's class of the thread (`LARP_SUBMIT_SPLIT=report`,
//! `crate::reflex::split::this_class`); the title's own thread sort
//! (`crate::wcdemand::thread_class`, when a keep switch sorted the
//! threads); else inferred from who needed the texture (a drain runs in a
//! submission's preparing: submit; a bind or copy: other). Makes on the
//! texture thread of `crate::texevents` and on the ahead worker are off the
//! frame threads and counted apart. The line says how many were sorted by
//! each source.
//!
//! **Not timed here**: the making of the views that show a new texture
//! (`crate::descriptor`, after the make) and a first-fill wait: a mip
//! handle's uploads are queued and sent ahead of the next submission, so no
//! frame thread waits for them.

use std::cell::Cell;
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC;

/// The switch's value: 0 off, 1 report, 2 recycle, 3 ahead; read once, and
/// with it set the report starts then.
fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let text = std::env::var("LARP_TEX_MAKE").unwrap_or_default().trim().to_ascii_lowercase();
        let m = match text.as_str() {
            "" | "0" | "off" => return 0,
            "report" => 1,
            "recycle" => 2,
            "ahead" => 3,
            other => {
                tracing::warn!("LARP_TEX_MAKE: {other:?} is none of report, recycle and ahead; off");
                return 0;
            }
        };
        tracing::info!(
            "LARP_TEX_MAKE={text}: host texture makes timed by thread class and part, an INFO line every 5 s and at \
             exit with the card account, frame CSV columns after the last ones{}",
            match m {
                2 => format!(
                    "; recycle: a mip handle's texture let go is parked by shape (at most {} MB) and taken by the next \
                     make of its shape",
                    recycle_cap() >> 20
                ),
                3 => format!(
                    "; recycle (at most {} MB parked) and ahead: a mip handle's texture is made by a worker as its \
                     change opens without a kept texture",
                    recycle_cap() >> 20
                ),
                _ => "; no change of behaviour".to_owned(),
            }
        );
        let _ = START.set(Instant::now());
        crate::stall::on_exit(|| line(true));
        let spawned = std::thread::Builder::new().name("larp-texmake-report".into()).spawn(|| {
            loop {
                std::thread::sleep(EVERY);
                line(false);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "LARP_TEX_MAKE: the report thread was not started (line at exit only)");
        }
        m
    })
}

/// Whether makes are measured (any value of the switch).
#[inline]
pub(crate) fn report_on() -> bool {
    mode() != 0
}

/// Whether let-go mip textures are parked and taken (`recycle`, `ahead`).
#[inline]
pub(crate) fn recycle_on() -> bool {
    mode() >= 2
}

/// Whether mip textures are made ahead by the worker (`ahead`).
#[inline]
pub(crate) fn ahead_on() -> bool {
    mode() >= 3
}

/// `LARP_TEX_RECYCLE_MB` (default 256), in bytes.
fn recycle_cap() -> u64 {
    static CAP: OnceLock<u64> = OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("LARP_TEX_RECYCLE_MB")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&mb| mb < 1 << 20)
            .unwrap_or(256)
            << 20
    })
}

const EVERY: Duration = Duration::from_secs(5);
static START: OnceLock<Instant> = OnceLock::new();

/// A make "of a shape dropped lately": a texture of the same host
/// description was let go in the last this many frames (about 3 s).
const DROP_WINDOW: u64 = 90;

// ---------------------------------------------------------------- counts

/// Thread classes of a make ([`class_now`]).
const RENDER: usize = 0;
const RECORDING: usize = 1;
const SUBMIT: usize = 2;
const OTHER: usize = 3;
/// Off the frame threads: the texture thread, the ahead worker.
const OFF: usize = 4;
const CLASS_NAMES: [&str; 5] = ["render", "recording", "submit", "other", "off frame threads"];

// Indexes of the counters ([`add`]): per class the count and ns, then
// the rest.
const N: usize = 0; // + class
const NS: usize = 5; // + class
const BYTES_FRAME: usize = 10;
const BYTES_OFF: usize = 11;
/// The parts of the frame threads' makes, ns, and the heaps made.
const NS_INFO: usize = 12;
const NS_ALLOC: usize = 13;
const NS_CREATE: usize = 14;
const N_HEAP: usize = 15;
const NS_HEAP: usize = 16;
const NS_REST: usize = 17;
/// The same parts for every make (frame and off).
const NS_INFO_ALL: usize = 18;
const NS_ALLOC_ALL: usize = 19;
const NS_CREATE_ALL: usize = 20;
const N_HEAP_ALL: usize = 21;
const NS_HEAP_ALL: usize = 22;
const NS_REST_ALL: usize = 23;
/// Makes of a shape let go in the last [`DROP_WINDOW`] frames: of mip
/// handles (what recycling can take), of other registry textures.
const N_RECYCLABLE: usize = 24;
const N_RECYCLABLE_OTHER: usize = 25;
/// Kept-store misses (`crate::mips` `Store::find`), and mip handle makes
/// (each such texture is described at a miss).
const N_MISS: usize = 26;
const N_FROM_MISS: usize = 27;
/// By who needed it (`crate::texevents::Maker`), and none (outside the
/// registry).
const N_BY: usize = 28; // + 0 thread, 1 drain, 2 slot, 3 none
/// By the source of the thread class: split, title sort, maker, none.
const N_SRC: usize = 32; // + 0..4
/// Placed in a heap made past the target; given a heap of their own;
/// refused.
const N_PAST_TARGET: usize = 36;
const N_OWN_HEAP: usize = 37;
const N_REFUSED: usize = 38;
/// Of kind: mip handle, loaded handle, placed view, outside the registry.
const N_KIND: usize = 39; // + 0..4
/// Recycle: taken from the park, parked, evicted (cap, budget), and the
/// must-be-zero ones: a parked texture still referenced at its take, a
/// taken texture whose description differs, a state not one of the two a
/// parked texture can be in.
const N_TAKEN: usize = 43;
const NS_TAKEN: usize = 44;
const N_PARKED: usize = 45;
const N_EVICT_CAP: usize = 46;
const N_EVICT_BUDGET: usize = 47;
const N_STILL_REFERENCED: usize = 48;
const N_DESC_DIFFERS: usize = 49;
const N_STATE_MISMATCH: usize = 50;
/// A let-go texture not parked: copies still queued into it (its state
/// not known).
const N_PARK_UNSURE: usize = 51;
/// Ahead: handed to the worker, made by it, made by another first (the
/// worker found it made), the worker's makes let go before any drain
/// (made for nothing), handed and gone before the worker came to it.
const N_AHEAD_SENT: usize = 52;
const N_AHEAD_MADE: usize = 53;
const N_AHEAD_BEATEN: usize = 54;
const N_AHEAD_WASTED: usize = 55;
const N_AHEAD_GONE: usize = 56;
/// Frame-thread makes by length: under 0.5 ms, 0.5-2, 2-8, 8-30, 30+.
const N_HIST: usize = 57; // + 0..5
const COUNTS: usize = 62;

/// Between two presents ([`frame_columns`]), since the last line, since
/// the start.
static FRAME: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static WINDOW: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
static TOTAL: [AtomicU64; COUNTS] = [const { AtomicU64::new(0) }; COUNTS];
/// The longest frame-thread make, ns, in each.
static LONG: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn add(i: usize, n: u64) {
    if n == 0 {
        return;
    }
    FRAME[i].fetch_add(n, Relaxed);
    WINDOW[i].fetch_add(n, Relaxed);
    TOTAL[i].fetch_add(n, Relaxed);
}

// ------------------------------------------------------------ a make

/// A make of the registry's under way on this thread ([`begin`]), and what
/// the heap's part of it said ([`placed`]).
#[derive(Clone, Copy)]
struct Cur {
    from: Instant,
    maker: u8,
    kind: u8,
    timed: [u64; 5],
    bytes: u64,
    how: u32,
    placed: bool,
}

thread_local! {
    static CUR: Cell<Option<Cur>> = const { Cell::new(None) };
    /// This thread is the ahead worker.
    static WORKER: Cell<bool> = const { Cell::new(false) };
}

/// Who needed a registry texture first (`crate::texevents::Maker` as a
/// number), and none: made outside the registry.
pub(crate) const BY_NONE: u8 = 3;
/// Kinds of texture ([`begin`]).
pub(crate) const KIND_MIP: u8 = 0;
pub(crate) const KIND_LOADED: u8 = 1;
pub(crate) const KIND_PLACED: u8 = 2;
const KIND_OUTSIDE: u8 = 3;

/// The thread class of a make on this thread, and the source of it (0
/// split, 1 title sort, 2 maker, 3 none).
fn class_now(maker: u8) -> (usize, usize) {
    if WORKER.get() || maker == 0 {
        return (OFF, 2);
    }
    match crate::reflex::split::this_class() {
        4 => return (RENDER, 0),
        3 => return (RECORDING, 0),
        5 => return (SUBMIT, 0),
        1 | 2 => return (OTHER, 0),
        _ => {}
    }
    match crate::wcdemand::thread_class() {
        1 => return (RENDER, 1),
        2 => return (RECORDING, 1),
        3 => return (SUBMIT, 1),
        0 | 4 | 5 => return (OTHER, 1),
        _ => {}
    }
    match maker {
        1 => (SUBMIT, 2),
        2 => (OTHER, 2),
        _ => (OTHER, 3),
    }
}

/// A registry texture's make begins on this thread: `maker` who needs it
/// (`crate::texevents::Maker` as a number), `kind` one of the `KIND_`.
/// Off: nothing.
pub(crate) fn begin(maker: u8, kind: u8) {
    if !report_on() {
        return;
    }
    CUR.set(Some(Cur { from: Instant::now(), maker, kind, timed: [0; 5], bytes: 0, how: 0, placed: false }));
}

/// `crate::texheap::texture` placed one: begun at `from`, the shim's
/// `timed` parts, the piece's `bytes` and `how`, made or not. Inside a
/// registry make ([`begin`]) it is that make's; else a make of its own,
/// outside the registry.
pub(crate) fn placed(from: Instant, timed: [u64; 5], bytes: u64, how: u32, ok: bool) {
    if let Some(mut cur) = CUR.get() {
        cur.timed = timed;
        cur.bytes = bytes;
        cur.how = how;
        cur.placed = ok;
        CUR.set(Some(cur));
        return;
    }
    let cur = Cur { from, maker: BY_NONE, kind: KIND_OUTSIDE, timed, bytes, how, placed: ok };
    record(cur, from.elapsed().as_nanos() as u64, ok, None);
}

/// The registry make [`begin`] began ends: made or not, the texture's
/// host description.
pub(crate) fn end(made: bool, desc: &D3D12_RESOURCE_DESC) {
    let Some(cur) = CUR.take() else { return };
    let ns = cur.from.elapsed().as_nanos() as u64;
    record(cur, ns, made && cur.placed, Some(desc));
}

fn record(cur: Cur, ns: u64, ok: bool, desc: Option<&D3D12_RESOURCE_DESC>) {
    if !ok {
        add(N_REFUSED, 1);
        return;
    }
    let (class, source) = class_now(cur.maker);
    add(N + class, 1);
    add(NS + class, ns);
    add(N_SRC + source, 1);
    add(N_BY + usize::from(cur.maker.min(BY_NONE)), 1);
    add(N_KIND + usize::from(cur.kind.min(KIND_OUTSIDE)), 1);
    let [info, alloc, create, heaps, heap_ns] = cur.timed;
    let rest = ns.saturating_sub(info + alloc + create);
    add(NS_INFO_ALL, info);
    add(NS_ALLOC_ALL, alloc);
    add(NS_CREATE_ALL, create);
    add(N_HEAP_ALL, heaps);
    add(NS_HEAP_ALL, heap_ns);
    add(NS_REST_ALL, rest);
    match cur.how & 3 {
        1 => add(N_PAST_TARGET, 1),
        2 => add(N_OWN_HEAP, 1),
        _ => {}
    }
    if class == OFF {
        add(BYTES_OFF, cur.bytes);
    } else {
        add(BYTES_FRAME, cur.bytes);
        add(NS_INFO, info);
        add(NS_ALLOC, alloc);
        add(NS_CREATE, create);
        add(N_HEAP, heaps);
        add(NS_HEAP, heap_ns);
        add(NS_REST, rest);
        let bucket = match ns {
            0..500_000 => 0,
            500_000..2_000_000 => 1,
            2_000_000..8_000_000 => 2,
            8_000_000..30_000_000 => 3,
            _ => 4,
        };
        add(N_HIST + bucket, 1);
        for long in &LONG {
            long.fetch_max(ns, Relaxed);
        }
    }
    if cur.kind == KIND_MIP {
        add(N_FROM_MISS, 1);
    }
    if let Some(desc) = desc
        && dropped_lately(key(desc))
    {
        add(if cur.kind == KIND_MIP { N_RECYCLABLE } else { N_RECYCLABLE_OTHER }, 1);
    }
}

/// Frame-thread makes since the start and their ns (`crate::mips`
/// `keptorder`'s make time per miss); none with the switch off.
pub(crate) fn frame_makes() -> Option<(u64, u64)> {
    if !report_on() {
        return None;
    }
    let n = (RENDER..=OTHER).map(|c| TOTAL[N + c].load(Relaxed)).sum();
    let ns = (RENDER..=OTHER).map(|c| TOTAL[NS + c].load(Relaxed)).sum();
    Some((n, ns))
}

/// A kept-store miss (`crate::mips` `Store::find` found no texture).
pub(crate) fn kept_miss() {
    if report_on() {
        add(N_MISS, 1);
    }
}

// ------------------------------------------------- shapes let go lately

/// A host texture's shape: what its making is decided by (the host
/// description but for its alignment, which the heap's part picks).
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Key {
    dimension: i32,
    width: u64,
    height: u32,
    depth: u16,
    mips: u16,
    format: i32,
    samples: u32,
    layout: i32,
    flags: i32,
}

fn key(d: &D3D12_RESOURCE_DESC) -> Key {
    Key {
        dimension: d.Dimension.0,
        width: d.Width,
        height: d.Height,
        depth: d.DepthOrArraySize,
        mips: d.MipLevels,
        format: d.Format.0,
        samples: d.SampleDesc.Count,
        layout: d.Layout.0,
        flags: d.Flags.0,
    }
}

/// Registry textures let go, by shape: the frames they went at, oldest
/// first, within [`DROP_WINDOW`].
static DROPS: Mutex<Option<HashMap<Key, VecDeque<u64>>>> = Mutex::new(None);

/// Whether a texture of `k` was let go in the last [`DROP_WINDOW`] frames:
/// one such going is taken by this make.
fn dropped_lately(k: Key) -> bool {
    let frame = crate::frame::current();
    let mut drops = DROPS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(at) = drops.as_mut().and_then(|d| d.get_mut(&k)) else { return false };
    while at.front().is_some_and(|&f| f + DROP_WINDOW < frame) {
        at.pop_front();
    }
    at.pop_front().is_some()
}

/// A registry texture of host description `desc` was let go (made).
fn note_drop(desc: &D3D12_RESOURCE_DESC) {
    let frame = crate::frame::current();
    let mut drops = DROPS.lock().unwrap_or_else(|e| e.into_inner());
    let at = drops.get_or_insert_with(HashMap::new).entry(key(desc)).or_default();
    while at.front().is_some_and(|&f| f + DROP_WINDOW < frame) {
        at.pop_front();
    }
    at.push_back(frame);
}

/// Shapes whose goings all left the window go (once a line).
fn prune_drops() {
    let frame = crate::frame::current();
    let mut drops = DROPS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(d) = drops.as_mut() {
        d.retain(|_, at| {
            while at.front().is_some_and(|&f| f + DROP_WINDOW < frame) {
                at.pop_front();
            }
            !at.is_empty()
        });
    }
}

/// A registry texture of `kind` (one of the `KIND_`), host description
/// `desc`, made and now let go (`crate::texevents::Hosted`'s drop).
/// Counted for the report.
pub(crate) fn let_go(desc: &D3D12_RESOURCE_DESC) {
    if report_on() {
        note_drop(desc);
    }
}

// ------------------------------------------------------- frame columns

/// The CSV header of the columns ([`frame_columns`]), after the last
/// columns the file has.
pub(crate) const HEADER: &str = ",tex_make_n,tex_make_mb,tex_make_ms,tex_make_long_ms,tex_make_render_n,tex_make_rec_n,\
tex_make_submit_n,tex_make_other_n,tex_make_render_ms,tex_make_rec_ms,tex_make_submit_ms,tex_make_other_ms,\
tex_make_off_n,tex_make_off_ms,tex_make_alloc_ms,tex_make_heap_n,tex_make_heap_ms,tex_make_create_ms,\
tex_make_rest_ms,tex_make_recyclable_n,tex_kept_miss_n,tex_make_from_miss_n,tex_park_taken_n,tex_parked_mb";
/// The number of those columns.
pub(crate) const COLUMNS: usize = 24;

/// At a present: what was made since the last one, on the frame threads
/// (but where named off); `None` with the switch off.
pub(crate) fn frame_columns() -> Option<[f32; COLUMNS]> {
    if !report_on() {
        return None;
    }
    let c: [u64; COUNTS] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed));
    let long = LONG[0].swap(0, Relaxed);
    let ms = |ns: u64| ns as f32 / 1e6;
    let n: u64 = (0..OFF).map(|k| c[N + k]).sum();
    let ns: u64 = (0..OFF).map(|k| c[NS + k]).sum();
    Some([
        n as f32,
        c[BYTES_FRAME] as f32 / (1 << 20) as f32,
        ms(ns),
        ms(long),
        c[N + RENDER] as f32,
        c[N + RECORDING] as f32,
        c[N + SUBMIT] as f32,
        c[N + OTHER] as f32,
        ms(c[NS + RENDER]),
        ms(c[NS + RECORDING]),
        ms(c[NS + SUBMIT]),
        ms(c[NS + OTHER]),
        c[N + OFF] as f32,
        ms(c[NS + OFF]),
        ms(c[NS_ALLOC]),
        c[N_HEAP] as f32,
        ms(c[NS_HEAP]),
        ms(c[NS_CREATE]),
        ms(c[NS_REST] + c[NS_INFO]),
        c[N_RECYCLABLE] as f32,
        c[N_MISS] as f32,
        c[N_FROM_MISS] as f32,
        c[N_TAKEN] as f32,
        parked_bytes() as f32 / (1 << 20) as f32,
    ])
}

/// The bytes parked now ([`park`]); 0 without recycling.
fn parked_bytes() -> u64 {
    PARKED_BYTES.load(Relaxed)
}

// ------------------------------------------------------ ahead (item 4)
//
// A mip handle's change opened without a kept texture (`crate::mips`
// `open_change`) describes a texture that today is made by the first that
// needs it: the drain of the submission that sends its uploads
// (`Host::mips_send`, the submitting thread) or a bind that makes a slot
// showing it. With `ahead` the description is handed to a worker of ours
// at once, which makes it (or takes a parked one) while the change's reads
// are under way. Nothing shows the texture before its change completes
// and its copies are sent, as today; a drain or bind that comes first
// makes it itself, as today, or waits for the worker's make under way
// (the make is one, `Hosted::texture`). What is drawn and when is not
// changed: only the thread the make runs on.

static AHEAD: OnceLock<Option<Mutex<std::sync::mpsc::Sender<std::sync::Weak<crate::texevents::Hosted>>>>> =
    OnceLock::new();

/// `hosted`, a mip handle's texture described at a kept-store miss: to the
/// worker (with `ahead`; else nothing).
pub(crate) fn ahead(hosted: &std::sync::Arc<crate::texevents::Hosted>) {
    if !ahead_on() {
        return;
    }
    let tx = AHEAD.get_or_init(|| {
        let (tx, rx) = std::sync::mpsc::channel::<std::sync::Weak<crate::texevents::Hosted>>();
        let spawned = std::thread::Builder::new().name("larp-texmake-ahead".into()).spawn(move || {
            WORKER.set(true);
            for weak in rx {
                let Some(h) = weak.upgrade() else {
                    add(N_AHEAD_GONE, 1);
                    continue;
                };
                if h.made().is_some() || h.unmade() {
                    add(N_AHEAD_BEATEN, 1);
                    continue;
                }
                h.make_ahead();
            }
        });
        match spawned {
            Ok(_) => Some(Mutex::new(tx)),
            Err(e) => {
                tracing::warn!(error = %e, "LARP_TEX_MAKE=ahead: the worker was not started; makes stay where they are");
                None
            }
        }
    });
    if let Some(tx) = tx
        && tx.lock().unwrap_or_else(|e| e.into_inner()).send(std::sync::Arc::downgrade(hosted)).is_ok()
    {
        add(N_AHEAD_SENT, 1);
    }
}

/// Whether this thread is the ahead worker.
pub(crate) fn on_worker() -> bool {
    WORKER.get()
}

/// The worker made a texture (`Hosted::make_ahead`).
pub(crate) fn ahead_made() {
    add(N_AHEAD_MADE, 1);
}

/// A texture the worker made was let go before any drain moved it.
pub(crate) fn ahead_wasted() {
    add(N_AHEAD_WASTED, 1);
}

// ---------------------------------------------------- recycle (item 3)
//
// A mip handle's texture let go (`crate::texevents::Hosted`'s drop: no
// handle shows it, no slot holds it, no op is queued into it, the kept
// store dropped it or never had it) is parked by shape with the number of
// the last submission started at its going, and the state it is in: its
// resting state if a drain moved it there, else the state it was made or
// taken in. A make of the same shape (`Hosted::texture`) takes the oldest
// parked one whose submission has finished (the card is done with it, the
// rule `crate::host::retire` lets a texture go by) instead of placing a new
// one: no allocation, no creation. Its contents are undefined, as a new
// piece's are (a heap's piece holds what the texture before it held,
// `crate::texheap`): every level a mip texture shows is uploaded or copied
// on the card before its first view. The taker records the state the
// texture is in (`Hosted::first_state`); the drain's first move of it
// starts there (`Host::mips_send`), as it starts at the copy destination
// for a texture just made. Loaded handles' textures (moved by title lists
// under a resource object) and placed views' are not parked.

struct Parked {
    seq: u64,
    texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    bytes: u64,
    /// The last submission started at its going.
    started: u64,
    state: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
}

#[derive(Default)]
struct Park {
    by: HashMap<Key, VecDeque<Parked>>,
    /// Oldest first: seq to shape.
    order: std::collections::BTreeMap<u64, Key>,
    seq: u64,
    bytes: u64,
}

// SAFETY: D3D12 resources are free-threaded.
unsafe impl Send for Park {}

static PARK: Mutex<Option<Park>> = Mutex::new(None);
static PARKED_BYTES: AtomicU64 = AtomicU64::new(0);
static PARKED_PEAK: AtomicU64 = AtomicU64::new(0);
static PARKED_COUNT: AtomicU64 = AtomicU64::new(0);

impl Park {
    /// The oldest parked texture leaves (its bytes and the texture).
    fn pop_oldest(&mut self) -> Option<Parked> {
        let (seq, k) = self.order.pop_first()?;
        let q = self.by.get_mut(&k)?;
        let i = q.iter().position(|p| p.seq == seq)?;
        let p = q.remove(i)?;
        if q.is_empty() {
            self.by.remove(&k);
        }
        self.bytes -= p.bytes;
        Some(p)
    }

    fn publish(&self) {
        PARKED_BYTES.store(self.bytes, Relaxed);
        PARKED_PEAK.fetch_max(self.bytes, Relaxed);
        PARKED_COUNT.store(self.order.len() as u64, Relaxed);
    }
}

/// A registry texture of `kind`, host description `desc`, `bytes` on the
/// card, in `state`, with `queued` copies into it not drained, is let go:
/// parked (`None`), or handed back to be retired as today (`Some`).
pub(crate) fn park(
    kind: u8,
    desc: &D3D12_RESOURCE_DESC,
    texture: windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    bytes: u64,
    state: windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES,
    queued: u32,
) -> Option<windows::Win32::Graphics::Direct3D12::ID3D12Resource> {
    if !recycle_on() || kind != KIND_MIP {
        return Some(texture);
    }
    if queued > 0 {
        add(N_PARK_UNSURE, 1);
        return Some(texture);
    }
    let cap = recycle_cap();
    if bytes == 0 || bytes > cap {
        return Some(texture);
    }
    let k = key(desc);
    let mut evicted = Vec::new();
    {
        let mut park = PARK.lock().unwrap_or_else(|e| e.into_inner());
        let park = park.get_or_insert_with(Park::default);
        park.seq += 1;
        let seq = park.seq;
        park.by.entry(k).or_default().push_back(Parked { seq, texture, bytes, started: crate::host::started(), state });
        park.order.insert(seq, k);
        park.bytes += bytes;
        while park.bytes > cap {
            let Some(p) = park.pop_oldest() else { break };
            evicted.push(p.texture);
        }
        park.publish();
    }
    add(N_PARKED, 1);
    add(N_EVICT_CAP, evicted.len() as u64);
    for t in evicted {
        crate::host::retire(t);
    }
    None
}

/// For a make of `kind` and host description `desc` on this thread: a
/// parked texture of its shape the card is done with, its bytes and the
/// state it is in; `None`: none (make one). A take is not a make: the
/// registry make begun on this thread is not counted as one.
pub(crate) fn take(
    kind: u8,
    desc: &D3D12_RESOURCE_DESC,
) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, u64, windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_STATES)>
{
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE,
        D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE, D3D12_RESOURCE_STATES,
    };
    use windows::core::Interface;
    if !recycle_on() || kind != KIND_MIP {
        return None;
    }
    let from = Instant::now();
    let k = key(desc);
    let finished = crate::host::finished();
    let p = {
        let mut park = PARK.lock().unwrap_or_else(|e| e.into_inner());
        let park = park.as_mut()?;
        let q = park.by.get_mut(&k)?;
        let i = q.iter().position(|p| p.started <= finished)?;
        let p = q.remove(i)?;
        if q.is_empty() {
            park.by.remove(&k);
        }
        park.order.remove(&p.seq);
        park.bytes -= p.bytes;
        park.publish();
        p
    };
    // Must-be-zero checks; a texture failing one is retired as today.
    // SAFETY: a live resource; the probe's reference is given back at once.
    let refs = unsafe {
        let raw = p.texture.as_raw();
        let vtable = p.texture.vtable();
        (vtable.base__.base__.base__.base__.AddRef)(raw);
        (vtable.base__.base__.base__.base__.Release)(raw)
    };
    // SAFETY: a plain query of a live resource.
    let made = unsafe { p.texture.GetDesc() };
    let rest = D3D12_RESOURCE_STATES(D3D12_RESOURCE_STATE_PIXEL_SHADER_RESOURCE.0 | D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE.0);
    let failed = if refs != 1 {
        Some(N_STILL_REFERENCED)
    } else if key(&made) != k {
        Some(N_DESC_DIFFERS)
    } else if p.state != D3D12_RESOURCE_STATE_COPY_DEST && p.state != rest {
        Some(N_STATE_MISMATCH)
    } else {
        None
    };
    if let Some(what) = failed {
        add(what, 1);
        static SAID: std::sync::Once = std::sync::Once::new();
        SAID.call_once(|| {
            tracing::error!(
                refs,
                state = p.state.0,
                "LARP_TEX_MAKE=recycle: a parked texture failed a check at its take (still referenced, another \
                 description, or a state not its own): retired, a new one made (said once; counted)"
            );
        });
        crate::host::retire(p.texture);
        return None;
    }
    // Not a make: the make begun on this thread is dropped uncounted.
    CUR.take();
    add(N_TAKEN, 1);
    add(NS_TAKEN, from.elapsed().as_nanos() as u64);
    Some((p.texture, p.bytes, p.state))
}

/// For the card's budget (`crate::mips` `Store::trim`, before a kept
/// texture is dropped): the oldest parked texture is retired; its bytes.
pub(crate) fn evict_for_budget() -> Option<u64> {
    if !recycle_on() {
        return None;
    }
    let p = {
        let mut park = PARK.lock().unwrap_or_else(|e| e.into_inner());
        let park = park.as_mut()?;
        let p = park.pop_oldest()?;
        park.publish();
        p
    };
    add(N_EVICT_BUDGET, 1);
    let bytes = p.bytes;
    crate::host::retire(p.texture);
    Some(bytes)
}

// ------------------------------------------------------------- the line

/// The 5 s line (the window since the last) or, at exit, the totals; with
/// the card account.
fn line(exit: bool) {
    let start = *START.get_or_init(Instant::now);
    static LAST: Mutex<Option<Instant>> = Mutex::new(None);
    let now = Instant::now();
    let since = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let since = if exit { start } else { last.unwrap_or(start) };
        *last = Some(now);
        since
    };
    let seconds = now.duration_since(since).as_secs_f64().max(0.001);
    let c: [u64; COUNTS] = if exit {
        std::array::from_fn(|i| TOTAL[i].load(Relaxed))
    } else {
        std::array::from_fn(|i| WINDOW[i].swap(0, Relaxed))
    };
    let long = if exit { LONG[2].load(Relaxed) } else { LONG[1].swap(0, Relaxed) };
    if !exit {
        prune_drops();
    }
    let ms = |ns: u64| ns as f64 / 1e6;
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    let n: u64 = (0..OFF).map(|k| c[N + k]).sum();
    let ns: u64 = (0..OFF).map(|k| c[NS + k]).sum();
    let by_class = |of: usize, f: &dyn Fn(u64) -> String| {
        (0..OFF).map(|k| format!("{} {}", CLASS_NAMES[k], f(c[of + k]))).collect::<Vec<_>>().join(", ")
    };
    let recycle = if recycle_on() { recycle_part(&c) } else { String::new() };
    let ahead = if ahead_on() {
        format!(
            "; ahead: handed to the worker {}, made by it {} (made by another first {}, gone before it came {}), its \
             makes let go before any drain {}",
            c[N_AHEAD_SENT], c[N_AHEAD_MADE], c[N_AHEAD_BEATEN], c[N_AHEAD_GONE], c[N_AHEAD_WASTED]
        )
    } else {
        String::new()
    };
    tracing::info!(
        "host texture makes (LARP_TEX_MAKE){}: {:.1} s; on frame threads {n} ({}), {:.1} MB, {:.2} ms ({}), longest \
         {:.2} ms, by length under 0.5 ms {}, 0.5-2 {}, 2-8 {}, 8-30 {}, 30+ {}; off frame threads (texture thread, \
         ahead worker) {}, {:.1} MB, {:.2} ms; where the frame threads' ms went: device size answers {:.2}, piece \
         allocation {:.2} (of it {} allocations that made a heap, {:.2} ms), placed resource creation {:.2}, the rest of \
         the make (queries, naming) {:.2}; all makes: size answers {:.2}, allocation {:.2} ({} heaps made, {:.2} ms), \
         creation {:.2}, rest {:.2}; placed in a heap made past the target {}, given a heap of their own {}, refused {}; \
         by who needed it: texture thread {}, drain {}, bind or copy {}, outside the registry {}; thread class from \
         the submit split {}, from the title's thread sort {}, inferred from who needed it {}, none {}; of kind: mip \
         handle {}, loaded handle {}, placed view {}, outside the registry {}; kept-store misses {}, mip handle \
         textures made (each described at a miss) {}; makes of a shape let go in the last {DROP_WINDOW} frames: mip \
         handle {}, other {}{recycle}{ahead}",
        if exit { " at exit, since the start" } else { ", the last" },
        seconds,
        by_class(N, &|v| v.to_string()),
        mb(c[BYTES_FRAME]),
        ms(ns),
        by_class(NS, &|v| format!("{:.2}", ms(v))),
        ms(long),
        c[N_HIST],
        c[N_HIST + 1],
        c[N_HIST + 2],
        c[N_HIST + 3],
        c[N_HIST + 4],
        c[N + OFF],
        mb(c[BYTES_OFF]),
        ms(c[NS + OFF]),
        ms(c[NS_INFO]),
        ms(c[NS_ALLOC]),
        c[N_HEAP],
        ms(c[NS_HEAP]),
        ms(c[NS_CREATE]),
        ms(c[NS_REST]),
        ms(c[NS_INFO_ALL]),
        ms(c[NS_ALLOC_ALL]),
        c[N_HEAP_ALL],
        ms(c[NS_HEAP_ALL]),
        ms(c[NS_CREATE_ALL]),
        ms(c[NS_REST_ALL]),
        c[N_PAST_TARGET],
        c[N_OWN_HEAP],
        c[N_REFUSED],
        c[N_BY],
        c[N_BY + 1],
        c[N_BY + 2],
        c[N_BY + 3],
        c[N_SRC],
        c[N_SRC + 1],
        c[N_SRC + 2],
        c[N_SRC + 3],
        c[N_KIND],
        c[N_KIND + 1],
        c[N_KIND + 2],
        c[N_KIND + 3],
        c[N_MISS],
        c[N_FROM_MISS],
        c[N_RECYCLABLE],
        c[N_RECYCLABLE_OTHER],
    );
    account_line(exit);
}

/// The recycle part of the line.
fn recycle_part(c: &[u64; COUNTS]) -> String {
    format!(
        "; recycle: taken from the park {} ({:.2} ms), parked {}, evicted for the cap {} and for the card's budget {}, \
         not parked (copies still queued into it) {}; parked now {} textures, {:.1} MB, peak {:.1} MB (cap {} MB); must \
         be zero: a parked texture still referenced at its take {}, a taken texture of another description {}, a \
         state not one a parked texture can be in {}",
        c[N_TAKEN],
        c[NS_TAKEN] as f64 / 1e6,
        c[N_PARKED],
        c[N_EVICT_CAP],
        c[N_EVICT_BUDGET],
        c[N_PARK_UNSURE],
        PARKED_COUNT.load(Relaxed),
        PARKED_BYTES.load(Relaxed) as f64 / (1 << 20) as f64,
        PARKED_PEAK.load(Relaxed) as f64 / (1 << 20) as f64,
        recycle_cap() >> 20,
        c[N_STILL_REFERENCED],
        c[N_DESC_DIFFERS],
        c[N_STATE_MISMATCH],
    )
}

/// The card account at INFO: what the layer holds on the card by class,
/// with the budget, the target and the reserve (`crate::hostmem`'s line has
/// it at debug level only). At exit the kept textures are read only if the
/// handles' lock is free.
fn account_line(exit: bool) {
    use crate::hostmem::{Place, Pool};
    let mb = |b: u64| b >> 20;
    let a = crate::hostmem::now();
    let card = |p: Pool| a.pools[p as usize][Place::Card as usize];
    let pc = |p: Pool| a.pools[p as usize][Place::Pc as usize];
    let kept = if exit { crate::mips::kept_bytes_now() } else { Some(crate::mips::kept_bytes()) };
    let streamed = card(Pool::Streamed);
    let parked = parked_bytes();
    let (kept_text, in_use) = match kept {
        Some(k) => (mb(k).to_string(), streamed.saturating_sub(k + parked)),
        None => ("not read (store busy)".to_owned(), streamed.saturating_sub(parked)),
    };
    let total = a.total(Place::Card);
    let figures = crate::cardmem::figures();
    let system = figures.map_or_else(
        || "the system reports no figures".to_owned(),
        |f| {
            format!(
                "in use on the card {} (by the system's count), not in any pool of the layer's {} (the runtime's and \
                 the driver's: pipelines, descriptor heaps, the swap chain, DLSS; pipelines are not counted apart); budget \
                 {} (the system's {}), target {} (margin {}), reserve {} (the texture heaps' free space asked for near the \
                 target), the use {} the target by {}",
                mb(f.used),
                (f.used as i64 - total as i64) / (1 << 20),
                mb(f.budget),
                mb(f.system),
                mb(f.target()),
                mb(f.budget.saturating_sub(f.target())),
                mb(f.reserve()),
                if f.used > f.target() { "over" } else { "under" },
                mb(f.used.abs_diff(f.target()))
            )
        },
    );
    let heaps = crate::texheap::blocks().map_or(String::new(), |[blocks, pooled, all]| {
        format!("; texture heaps: {blocks} of {} MB, {} MB in heaps of one texture", mb(crate::texheap::BLOCK), mb(all.saturating_sub(pooled)))
    });
    tracing::info!(
        "card account (LARP_TEX_MAKE), MB on the card: title texture objects' host copies {}, title memory copies {}, \
         alias pool {}, streamed textures in use {}, kept textures {kept_text}, parked for recycling {}, texture \
         heaps' free space {}, other layer heaps' free space {}, upload and staging {} (in the PC's memory {}), \
         geometry {}, fed graphics heap {}, ray tracing {}, bind scratch and tables {}, frame generation {}, sharpening \
         {}, read-backs {} (in the PC's memory {}), diagnostics {}; the layer's total {}; {system}{heaps}",
        mb(card(Pool::Textures)),
        mb(card(Pool::Copies)),
        mb(card(Pool::AliasPool)),
        mb(in_use),
        mb(parked),
        mb(a.streamed_free),
        mb(a.free[Place::Card as usize].saturating_sub(a.streamed_free)),
        mb(card(Pool::Upload)),
        mb(pc(Pool::Upload)),
        mb(card(Pool::Geometry)),
        mb(card(Pool::FedHeap)),
        mb(card(Pool::RayTracing)),
        mb(card(Pool::Bind)),
        mb(card(Pool::FrameGen)),
        mb(card(Pool::Sharpen)),
        mb(card(Pool::ReadBack)),
        mb(pc(Pool::ReadBack)),
        mb(card(Pool::Diagnostics)),
        mb(total),
    );
}
