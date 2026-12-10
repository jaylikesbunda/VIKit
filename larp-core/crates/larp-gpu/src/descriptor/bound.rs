//! The views of placed memory the layer keeps for the run, and their bound
//! (RESEARCH-HEAP-GROWER-6DEC.md: builds G0 and G2). Every switch is off by
//! default.
//!
//! A view of placed memory is named in its record by its address and the
//! number of its shape (`super::Views::shape`); the shapes are kept for the
//! run, and the route makes 200-420 new ones a frame, so the table of them
//! is full at about frame 16,000. From then on a placed view with a new
//! shape is an entry of the global view table, which nothing frees, and its
//! record carried none of the fast paths (`super::stage::carry`).
//!
//! - `LARP_HEAP_BOUND=report` (G0): a line a minute and one at exit (the
//!   shapes and how fast they come, which words of the new shapes vary, the
//!   view table, the records carried and not, the binds by what they found
//!   or made and their time, the stage tables). No behaviour change; the
//!   counting is thread-local, the word sampling one in [`SAMPLE`] new
//!   shapes, the time two time-stamp reads a bind.
//! - `LARP_CAP_GUARD=verify|1` (G2), with the line of `report`:
//!   - the records of placed buffer views that are table entries (the shapes
//!     full) carry as a shape's do: the slot of the view of per-frame memory
//!     made at the write, or (`1` only) the place of the bytes of the fed
//!     heap; `1` binds by them (`super::stage::take`, `quick`, `find`),
//!     `verify` binds as before and compares, at each bind of such a record,
//!     the carried view with the table's (MUST BE ZERO: views differing);
//!   - the view table's entries of placed views are bounded: past
//!     [`BOUND`] of them, an entry no write, read or bind used for [`AGE`]
//!     frames ends (`1`: its generation moves, as a released resource's
//!     views do, so a record still naming it names no view, never another;
//!     `verify`: only marked). MUST BE ZERO: binds of a record whose entry
//!     the bound ended (`verify`: would have ended).
//! - `LARP_SHAPE_CAP=<n>`: the shape table is full at `n` shapes instead of
//!   4,194,304, so a short flight reaches the capped state (a test hook;
//!   500000 is reached at about minute 2 of a flight).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use super::Shape;

/// The view table's entries of placed views kept before the bound ends the
/// idle ones (about 112 MB of entries and index).
pub(super) const BOUND: usize = 1 << 19;
/// Frames an entry of a placed view must be unused before the bound may end
/// it (10 s at 30 frames a second; a view of per-frame memory is dead after
/// one frame).
pub(super) const AGE: u64 = 300;
/// One new shape in this many has its words sampled for the distinct counts.
const SAMPLE: u64 = 8;
/// Views of entries the bound ended kept for the records that still name
/// them (`super::Views::grave`, `1`), by the records' words: each kept
/// [`GRAVE_FRAMES`] frames after its end, at least [`GRAVE_MIN`] of them
/// (~37 MB) and at most this many (~290 MB, only at an end rate far past
/// the route's). `verify` judges whether one would be there by this count.
pub(super) const GRAVE: usize = 1 << 21;
pub(super) const GRAVE_MIN: usize = 1 << 18;
/// Two minutes at 30 frames a second.
pub(super) const GRAVE_FRAMES: u64 = 3600;
/// An entry of a placed view used more than this many frames after the
/// frame it was made in is no view of one frame's memory: the bound keeps it
/// for good (`super::Views::bound_placed`).
pub(super) const SPAN: u64 = 4;

/// Ages, in frames since the entry's end, of: binds of a record whose view
/// the bound ended and nothing had (the must-be-zero); views found in the
/// grave (then pinned). Buckets below 300, 1,800, 3,600, 7,200, 18,000,
/// 36,000 frames, and more.
#[derive(Clone, Copy)]
pub(super) enum Ages {
    Lost,
    GraveHit,
}
const AGE_EDGES: [u64; 6] = [300, 1800, 3600, 7200, 18_000, 36_000];
static AGES: [[AtomicU64; 7]; 2] = [const { [const { AtomicU64::new(0) }; 7] }; 2];

pub(super) fn age(which: Ages, frames: u64) {
    let b = AGE_EDGES.iter().position(|&e| frames < e).unwrap_or(AGE_EDGES.len());
    AGES[which as usize][b].fetch_add(1, Relaxed);
}

fn ages(which: Ages) -> String {
    let a = &AGES[which as usize];
    let mut s = String::new();
    for (k, c) in a.iter().enumerate() {
        let edge = if k < AGE_EDGES.len() { format!("<{}", AGE_EDGES[k]) } else { "more".to_owned() };
        s += &format!("{}{edge} {}", if k == 0 { "" } else { ", " }, c.load(Relaxed));
    }
    s
}

/// Of each table entry, the frame the bound last ended it in plus one.
static ENDED_AT: [OnceLock<Box<[AtomicU64]>>; 1 << 14] = [const { OnceLock::new() }; 1 << 14];

/// Frames since the bound last ended entry `i` (0 if never).
pub(super) fn since_end(i: u32) -> u64 {
    let at = ENDED_AT.get(i as usize / MARK_PAGE).and_then(OnceLock::get).map_or(0, |p| p[i as usize % MARK_PAGE].load(Relaxed));
    if at == 0 { 0 } else { (crate::frame::current() + 1).saturating_sub(at).max(1) }
}

/// Entries the bound ended (`verify`: would have) since the start.
static ENDS: AtomicU64 = AtomicU64::new(0);

/// Of each table entry, the generation the bound ended it at (`verify`:
/// would have) above, and the low 32 bits of [`ENDS`] then below; 0 none.
/// In pages made as entries reach them: lock-free for binds.
const MARK_PAGE: usize = 1 << 12;
static MARKS: [OnceLock<Box<[AtomicU64]>>; 1 << 14] = [const { OnceLock::new() }; 1 << 14];

/// The bound ends table entry `i` at `generation` (0: the mark cleared).
pub(super) fn mark(i: u32, generation: u32) {
    let Some(page) = MARKS.get(i as usize / MARK_PAGE) else { return };
    if generation == 0 {
        if let Some(p) = page.get() {
            p[i as usize % MARK_PAGE].store(0, Relaxed);
        }
        return;
    }
    let p = page.get_or_init(|| (0..MARK_PAGE).map(|_| AtomicU64::new(0)).collect());
    let n = ENDS.fetch_add(1, Relaxed) + 1;
    p[i as usize % MARK_PAGE].store(u64::from(generation) << 32 | (n & 0xFFFF_FFFF), Relaxed);
    if let Some(page) = ENDED_AT.get(i as usize / MARK_PAGE) {
        let p = page.get_or_init(|| (0..MARK_PAGE).map(|_| AtomicU64::new(0)).collect());
        p[i as usize % MARK_PAGE].store(crate::frame::current() + 1, Relaxed);
    }
}

/// Of each table entry, the frame of its last bind plus one, on every path a
/// bind takes (the table's, the carried slot's, the fed bytes' of
/// `crate::draw`): the bound's judge of use with the writes and reads
/// (`super::Views::used`). The stage table's own word is cleared when its
/// kept view is let go, and the carried paths never reach it.
static USED: [OnceLock<Box<[AtomicU64]>>; 1 << 14] = [const { OnceLock::new() }; 1 << 14];

/// A bind of table entry `i` now.
pub(super) fn touch(i: u32) {
    let Some(page) = USED.get(i as usize / MARK_PAGE) else { return };
    let p = page.get_or_init(|| (0..MARK_PAGE).map(|_| AtomicU64::new(0)).collect());
    let now = crate::frame::current() + 1;
    let used = &p[i as usize % MARK_PAGE];
    if used.load(Relaxed) != now {
        used.store(now, Relaxed);
    }
}

/// The frame of table entry `i`'s last bind plus one; 0 none.
pub(super) fn last_bind(i: u32) -> u64 {
    USED.get(i as usize / MARK_PAGE).and_then(OnceLock::get).map_or(0, |p| p[i as usize % MARK_PAGE].load(Relaxed))
}

/// The generation the bound ended entry `i` at (0 none), and whether its
/// view is still among the last [`GRAVE`] ended (`1` finds it then).
pub(super) fn marked(i: u32) -> (u32, bool) {
    let Some(p) = MARKS.get(i as usize / MARK_PAGE).and_then(OnceLock::get) else { return (0, false) };
    let v = p[i as usize % MARK_PAGE].load(Relaxed);
    let since = (ENDS.load(Relaxed) & 0xFFFF_FFFF).wrapping_sub(v & 0xFFFF_FFFF) & 0xFFFF_FFFF;
    ((v >> 32) as u32, since < GRAVE as u64)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Guard {
    Off,
    Verify,
    On,
}

struct Switches {
    report: bool,
    guard: Guard,
    cap: usize,
}

fn read(name: &str) -> Option<String> {
    std::env::var(name).ok().map(|v| v.trim().to_ascii_lowercase()).filter(|v| !v.is_empty() && v != "0")
}

fn switches() -> &'static Switches {
    static S: OnceLock<Switches> = OnceLock::new();
    S.get_or_init(|| {
        let report = read("LARP_HEAP_BOUND").is_some_and(|v| v == "report" || v == "1");
        let guard = match read("LARP_CAP_GUARD").as_deref() {
            Some("verify") => Guard::Verify,
            Some("1" | "on") => Guard::On,
            _ => Guard::Off,
        };
        let cap = read("LARP_SHAPE_CAP")
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .map_or(super::SHAPES, |n| n.min(super::SHAPES));
        // (The last shape number names the ring's views, `super::setnames`.)
        let names = super::setnames::mode() != super::setnames::Mode::Off;
        let cap = if names { cap.min(super::SHAPES - 1) } else { cap };
        if report || guard != Guard::Off || cap != super::SHAPES || names {
            tracing::info!(
                "LARP_HEAP_BOUND={} LARP_CAP_GUARD={guard:?} LARP_SHAPE_CAP={cap}: placed views' shapes full at {cap} \
                 (of {}); the guard keeps the fast paths of records past the cap and bounds the view table's entries of \
                 placed views at {BOUND} (idle {AGE} frames); a line a minute and at exit",
                if report { "report" } else { "off" },
                super::SHAPES,
            );
            crate::stall::on_exit(at_exit);
        }
        Switches { report, guard, cap }
    })
}

/// Whether anything is counted (any switch of this module on).
pub(super) fn counting() -> bool {
    let s = switches();
    s.report || s.guard != Guard::Off || super::setnames::mode() != super::setnames::Mode::Off
}

pub(super) fn guard() -> Guard {
    switches().guard
}

/// The number of shapes at which the table is full.
pub(super) fn cap() -> usize {
    switches().cap
}

/// What is counted.
#[derive(Clone, Copy)]
pub(super) enum C {
    /// Records of placed views at the title's write (`super::stage::carry`):
    /// carrying the slot of a view of per-frame memory, the place of bytes
    /// of the fed heap, an entry of a piece of a streamed buffer, an entry
    /// of a placed texture or mip handle; none, because the record is a
    /// table entry (the shapes full); none for another reason.
    CarryFramed,
    CarryBytes,
    CarryPieces,
    CarryNamed,
    CarryLost,
    CarryNone,
    /// The same, of the records written with a shape new at that write.
    NewFramed,
    NewBytes,
    NewPieces,
    NewNamed,
    NewLost,
    NewNone,
    /// Of the guard: table-entry records given carried words (the slot; the
    /// bytes' place, `1` only; bytes it would have carried, `verify`).
    GuardFramed,
    GuardBytes,
    GuardBytesWould,
    /// Binds (`super::stage::take`): found by the carried slot, in the
    /// table (a table entry's kept view), in the entries of placed memory
    /// whose end is told, the thread's own or by address; made in the
    /// table (of them views of placed memory), in the entries, the thread's
    /// own or by address; at a single slot; refused; no view; a view the
    /// list makes itself.
    TakeCarried,
    TakeTable,
    TakeEntry,
    TakeFallback,
    MadeTable,
    MadeTablePlaced,
    MadeEntry,
    MadeFallback,
    TakeDirect,
    TakeRefused,
    TakeGone,
    TakeOther,
    /// Binds of table-entry records of placed views found in the table.
    TakeTablePlaced,
    /// Time-stamp ticks: all binds, binds that made a view, binds that made
    /// a table entry's view of placed memory.
    TicksAll,
    TicksMade,
    TicksMadePlaced,
    /// Guard: binds of table-entry records served by their carried slot
    /// (`1`); checked against the table's view (`verify`).
    GuardServed,
    GuardChecked,
    /// New shapes whose words differ from the thread's previous new shape,
    /// by group ([`GROUPS`]), and none differing (a hash's collision).
    Differ0,
    Differ1,
    Differ2,
    Differ3,
    Differ4,
    Differ5,
    Differ6,
    Differ7,
    Differ8,
    DifferNone,
    /// Entries of placed views ended (`verify`: marked) by the bound; looked
    /// at and kept for their use.
    BoundEnded,
    BoundKept,
    /// MUST BE ZERO: binds whose carried view differs from the table's
    /// (`verify`); binds of a record whose entry the bound ended or would
    /// have ended.
    GuardDiffer,
    BoundUsed,
    /// Reads of such a record elsewhere (a copy of it, the write's mirror)
    /// that found no view.
    BoundRead,
    /// Binds and reads of a record whose entry the bound ended whose view
    /// the grave still had (`1`: served from it), or would have (`verify`).
    BoundRecovered,
    BoundWouldRecover,
    /// Views the grave let go (kept long enough).
    GraveLeft,
    /// Entries the bound keeps for good (used past [`SPAN`] frames after
    /// their making); views found in the grave and pinned.
    BoundLongLived,
    GravePinned,
    /// Shapes the table did not number as it was full, distinct in the
    /// minute: the would-be new shapes.
    WouldShape,
    /// `LARP_VIEW_SHAPES` (`super::setnames`): writes of a view of per-frame
    /// memory with a new shape of one frame, named by the ring (`1`, and
    /// `verify` beside today's record) or that would be (`report`); shapes
    /// numbered as seen again in a later frame; no ring slot idle enough
    /// (numbered as today); binds checked (`verify`).
    NameMade,
    NameWould,
    NamePromoted,
    NameRingFull,
    NameRingGrown,
    NameChecked,
    /// MUST BE ZERO: the ring's view differs from the record's (`verify`);
    /// a bind of a record whose ring slot was taken again (`verify`: would
    /// be; `1`: a null view).
    NameDiffer,
    NameGoneVerify,
    NameGone,
    End,
}

const N: usize = C::End as usize;
static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

struct Local {
    counts: [Cell<u64>; N],
    adds: Cell<u32>,
}

thread_local! {
    static LOCAL: Local = const { Local { counts: [const { Cell::new(0) }; N], adds: Cell::new(0) } };
    /// The shape the thread's last write numbered was new ([`new_shape`]),
    /// until its record's carry is counted ([`carried`]).
    static NEW: Cell<bool> = const { Cell::new(false) };
    /// The groups of the thread's previous new shape.
    static PREVIOUS: RefCell<Option<[u64; GROUPS]>> = const { RefCell::new(None) };
}

/// A thread's counts go to the totals after this many adds.
const TOGETHER: u32 = 256;

pub(super) fn add(c: C) {
    add_n(c, 1);
}

pub(super) fn add_n(c: C, n: u64) {
    let _ = LOCAL.try_with(|l| {
        let k = &l.counts[c as usize];
        k.set(k.get() + n);
        l.adds.set(l.adds.get() + 1);
        if l.adds.get() >= TOGETHER {
            l.adds.set(0);
            for (total, mine) in TOTAL.iter().zip(&l.counts) {
                match mine.replace(0) {
                    0 => {}
                    v => {
                        total.fetch_add(v, Relaxed);
                    }
                }
            }
        }
    });
}

/// Straight to the totals: the must-be-zero counts and the rare ones.
pub(super) fn add_now(c: C) {
    TOTAL[c as usize].fetch_add(1, Relaxed);
}

/// The processor's tick count.
pub(super) fn ticks() -> u64 {
    // SAFETY: reads the time stamp counter.
    #[allow(unused_unsafe)]
    unsafe {
        core::arch::x86_64::_rdtsc()
    }
}

/// The word groups of a shape, as hashes: width, FirstElement,
/// NumElements, stride, format, flags, the view's other words, the resource
/// description's other words, the console words after the address.
const GROUPS: usize = 9;
const GROUP_NAMES: [&str; GROUPS] =
    ["width", "FirstElement", "NumElements", "stride", "format", "flags", "other view words", "other resource words", "console words"];

fn groups(shape: &Shape) -> [u64; GROUPS] {
    let (unordered, res, rest) = shape;
    let h = |words: &[u32]| words.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &w| (h ^ u64::from(w)).wrapping_mul(0x100_0000_01b3));
    // The view's words but the address (`super::shape_of`): a shader view's
    // format, dimension, mapping, pad, FirstElement (two), NumElements,
    // stride, flags, pad; an unordered view's format, dimension,
    // FirstElement (two), NumElements, stride, counter offset (two), flags,
    // pad; then the console words.
    let (first, num, stride, other): (&[u32], u32, u32, [u32; 4]) = if *unordered {
        (&rest[2..4], rest[4], rest[5], [rest[1], rest[6], rest[7], rest[9]])
    } else {
        (&rest[4..6], rest[6], rest[7], [rest[1], rest[2], rest[3], rest[9]])
    };
    let mut res_other = *res;
    (res_other[4], res_other[5]) = (0, 0);
    [
        h(&res[4..6]),
        h(first),
        u64::from(num),
        u64::from(stride),
        u64::from(rest[0]),
        u64::from(rest[8]),
        h(&other) ^ u64::from(*unordered),
        h(&res_other),
        h(&rest[10..14]),
    ]
}

/// The distinct values of the sampled new shapes' groups and addresses
/// since the last line.
struct Distinct {
    sampled: u64,
    sets: Vec<HashSet<u64>>,
}
static DISTINCT: Mutex<Option<Distinct>> = Mutex::new(None);
static NEW_SEEN: AtomicU64 = AtomicU64::new(0);

/// The calling thread numbered `shape` new (`super::Views::shape`), for a
/// view at `address`.
pub(super) fn new_shape(shape: &Shape, address: u64) {
    if !counting() {
        return;
    }
    let _ = NEW.try_with(|n| n.set(true));
    let g = groups(shape);
    let _ = PREVIOUS.try_with(|p| {
        let mut p = p.borrow_mut();
        if let Some(prev) = p.as_ref() {
            let mut any = false;
            for (k, (a, b)) in g.iter().zip(prev).enumerate() {
                if a != b {
                    any = true;
                    add_n(differ(k), 1);
                }
            }
            if !any {
                add(C::DifferNone);
            }
        }
        *p = Some(g);
    });
    if NEW_SEEN.fetch_add(1, Relaxed) % SAMPLE != 0 {
        return;
    }
    let Ok(mut d) = DISTINCT.try_lock() else { return };
    let d = d.get_or_insert_with(|| Distinct { sampled: 0, sets: vec![HashSet::new(); GROUPS + 1] });
    d.sampled += 1;
    for (k, v) in g.iter().enumerate() {
        d.sets[k].insert(*v);
    }
    d.sets[GROUPS].insert(address);
}

/// The shapes the full table refused this minute (hashes), for the would-be
/// new shapes.
static REFUSED: Mutex<Option<HashSet<u64>>> = Mutex::new(None);

/// The table is full and did not number `shape` (hash `h`), of a view at
/// `address`: the first time in the minute it counts and is sampled as a
/// new shape would be.
pub(super) fn would_shape(shape: &Shape, h: u64, address: u64) {
    if !counting() {
        return;
    }
    let fresh = match REFUSED.try_lock() {
        Ok(mut s) => s.get_or_insert_with(HashSet::new).insert(h),
        Err(_) => false,
    };
    if fresh {
        add(C::WouldShape);
        new_shape(shape, address);
    }
}

fn differ(k: usize) -> C {
    [C::Differ0, C::Differ1, C::Differ2, C::Differ3, C::Differ4, C::Differ5, C::Differ6, C::Differ7, C::Differ8][k]
}

/// What a record's carry was, at the title's write.
#[derive(Clone, Copy)]
pub(super) enum Carry {
    Framed,
    Bytes,
    Pieces,
    Named,
    Lost,
    None,
}

/// Counts a record's carry (and, if the write numbered a new shape, the
/// new shape's).
pub(super) fn carried(c: Carry) {
    if !counting() {
        return;
    }
    let new = NEW.try_with(|n| n.replace(false)).unwrap_or(false);
    let (all, fresh) = match c {
        Carry::Framed => (C::CarryFramed, C::NewFramed),
        Carry::Bytes => (C::CarryBytes, C::NewBytes),
        Carry::Pieces => (C::CarryPieces, C::NewPieces),
        Carry::Named => (C::CarryNamed, C::NewNamed),
        Carry::Lost => (C::CarryLost, C::NewLost),
        Carry::None => (C::CarryNone, C::NewNone),
    };
    add(all);
    if new {
        add(fresh);
    }
}

/// Shapes WARNed at: the quarters of the cap reached.
pub(super) fn shapes_reached(shapes: usize) {
    let cap = cap();
    for (k, percent) in [50usize, 75, 90, 100].into_iter().enumerate() {
        let at = cap / 100 * percent;
        if shapes == at.max(1) || (percent == 100 && shapes == cap) {
            static ONCE: [std::sync::Once; 4] = [const { std::sync::Once::new() }; 4];
            ONCE[k].call_once(|| {
                tracing::warn!(
                    shapes,
                    cap,
                    frame = crate::frame::current(),
                    "placed views' shapes {percent} % of the cap{}",
                    if percent == 100 {
                        match guard() {
                            Guard::Off => ": new shapes are table entries from now on, without fast paths, kept for the run",
                            Guard::Verify => ": new shapes are table entries; the guard carries their slots and checks them (verify)",
                            Guard::On => ": new shapes are table entries; the guard keeps their fast paths and bounds them",
                        }
                    } else {
                        ""
                    }
                )
            });
        }
    }
}

/// The figures of a line, and of the line before.
struct Line {
    at: std::time::Instant,
    started: std::time::Instant,
    tsc: u64,
    frame: u64,
    totals: [u64; N],
    shapes: u64,
    list: u64,
    placed: u64,
}
static LAST: Mutex<Option<Line>> = Mutex::new(None);

/// Every few frames, from the submitting thread (`super::stage::sweep`): the
/// line once a minute.
pub(crate) fn tick() {
    if !counting() {
        return;
    }
    let now = std::time::Instant::now();
    {
        let Ok(mut last) = LAST.try_lock() else { return };
        match last.as_ref() {
            Some(l) if now.duration_since(l.at).as_secs() < 60 => return,
            Some(_) => {}
            None => {
                *last = Some(Line {
                    at: now,
                    started: now,
                    tsc: ticks(),
                    frame: crate::frame::current(),
                    totals: [0; N],
                    shapes: 0,
                    list: 0,
                    placed: 0,
                });
                return;
            }
        }
    }
    line(false);
}

fn at_exit() {
    line(true);
}

fn line(exit: bool) {
    let now = std::time::Instant::now();
    let tsc = ticks();
    let frame = crate::frame::current();
    let totals: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    // The view table (lengths only).
    // (At exit a thread ended in it may hold the lock: then no line.)
    let (shapes, list, index, free, placed, queued, list_bytes, placed_all, grave, (kept_good, pinned, placed_free)) = {
        let v = match super::VIEWS.try_lock() {
            Ok(v) => v,
            Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) if exit => return,
            Err(std::sync::TryLockError::WouldBlock) => super::VIEWS.lock().unwrap_or_else(|e| e.into_inner()),
        };
        (
            v.shapes as u64,
            v.list.len() as u64,
            v.index.len() as u64,
            v.free.len() as u64,
            v.placed_live as u64,
            v.placed_queue.len() as u64,
            v.list.capacity() as u64 * size_of::<(super::View, u32)>() as u64
                + v.index.len() as u64 * size_of::<(super::View, u32)>() as u64 * 3 / 2
                + v.used.capacity() as u64 * 8
                + v.grave.capacity() as u64 * size_of::<(u32, u32, u64, super::View)>() as u64
                + v.grave_index.as_ref().map_or(0, |g| g.capacity() as u64 * 24),
            v.placed_all as u64,
            v.grave.len() as u64,
            (v.placed_kept as u64, v.pinned.as_ref().map_or(0, |p| p.len() as u64), v.placed_free.len() as u64),
        )
    };
    let [table_pages, placed_pages, waiting, live, sets] = super::stage::bound_figures();
    let distinct = DISTINCT.try_lock().ok().and_then(|mut d| d.take());
    if let Ok(mut r) = REFUSED.try_lock() {
        *r = None;
    }
    let Ok(mut last) = LAST.try_lock() else { return };
    let prev = last.take().unwrap_or(Line {
        at: now,
        started: now,
        tsc,
        frame,
        totals: [0; N],
        shapes: 0,
        list: 0,
        placed: 0,
    });
    let secs = now.duration_since(prev.at).as_secs_f64().max(1e-3);
    let frames = frame.saturating_sub(prev.frame).max(1) as f64;
    let tick_ms = secs * 1e3 / (tsc.wrapping_sub(prev.tsc).max(1) as f64);
    let d = |c: C| totals[c as usize].wrapping_sub(prev.totals[c as usize]);
    let per = |c: C| d(c) as f64 / frames;
    let ms = |c: C| d(c) as f64 * tick_ms / frames;
    let cap = cap() as u64;
    let new_shapes = shapes.saturating_sub(prev.shapes);
    let rate = new_shapes as f64 / frames;
    let to_cap = if shapes >= cap {
        "reached".to_owned()
    } else if rate > 0.0 {
        let f = (cap - shapes) as f64 / rate;
        format!("in ~{f:.0} frames (~{:.1} min at this minute's frame rate)", f / frames * secs / 60.0)
    } else {
        "never at this rate".to_owned()
    };
    let words = distinct.map_or_else(
        || "none sampled".to_owned(),
        |d| {
            let mut s = format!("{} sampled (1 in {SAMPLE}): distinct", d.sampled);
            for (k, name) in GROUP_NAMES.iter().enumerate() {
                s += &format!(" {name} {},", d.sets[k].len());
            }
            s + &format!(" addresses {}", d.sets[GROUPS].len())
        },
    );
    let mut differ = String::new();
    for (k, name) in GROUP_NAMES.iter().enumerate() {
        differ += &format!(" {name} {},", d(self::differ(k)));
    }
    let guard = guard();
    let changed_per_frame = super::stage::take_changed_calls() as f64 / frames;
    tracing::info!(
        "heap bound (LARP_HEAP_BOUND){}, minute {:.1}, frame {frame} (+{frames:.0}): SHAPES {shapes} of {cap} ({:.1} %, \
         {} MiB), +{new_shapes} = {rate:.0} a frame, cap {to_cap} | NEW SHAPES: {words}; differing from the thread's \
         previous new shape:{differ} none {}; by the record's carry: per-frame slot {:.1}, fed bytes {:.1}, piece {:.1}, \
         texture entry {:.1}, lost at the cap {:.1}, other {:.1} a frame | VIEW TABLE: {list} entries (+{}), index \
         {index}, free {free}, placed entries {placed} (+{}; queued {queued}; bound {BOUND}), ~{} MB | RECORDS a frame: \
         carried slot {:.0}, fed bytes {:.0}, piece entry {:.1}, texture entry {:.1}, LOST AT THE CAP {:.0}, none {:.0} \
         | BINDS a frame: carried {:.0}, table found {:.0} (placed {:.0}), told entries found {:.0}, own or by address \
         found {:.0}; MADE in the table {:.1} (placed views {:.1}), told entries {:.1}, own or by address {:.1}; single \
         slot {:.1}, refused {:.1}, gone {:.1}, list's own {:.0}; ms a frame in binds {:.2}, in binds that made a view \
         {:.2} (table entries' placed views {:.2}) | STAGE: table pages {table_pages}, told-entry pages {placed_pages}, \
         ended waiting {waiting}, live lists {live}, sets alive {sets}, changed {changed_per_frame:.1}/f | GUARD {guard:?}: carried slot {:.1}, bytes \
         {:.1} (would {:.1}), served {:.1}, checked {:.1}, VIEWS DIFFERING {} (must be 0); bound ended {} (kept for use \
         {}), BINDS OF ENDED ENTRIES NOT RECOVERED {} (must be 0), reads elsewhere not recovered {}, recovered from the \
         grave {} (would {}), grave holds {grave} (let go {} this minute), pinned {pinned}, kept for good \
         {kept_good} (used past {SPAN} frames after making), placed entries free {placed_free}; AGES in frames since \
         the end: NOT RECOVERED [{}], grave hits [{}]; would-be new shapes past the cap {:.1} a frame; entries not of placed views {} | SET NAMES {:?} (LARP_VIEW_SHAPES): named by \
         the ring {:.1} a frame (would be {:.1}), shapes seen again and numbered {:.1}, ring slots given {}, ring full \
         {} (fell back to a numbered shape), ring uses {} slots (grown {} times); TABLE GROWTH {:.1} shapes a frame this \
         minute; binds checked {:.1} a frame, RING VIEWS DIFFERING {} (must be 0), BINDS OF RETAKEN NAMES {} verify / {} \
         live (must be 0)",
        if exit { " at exit" } else { "" },
        now.duration_since(prev.started).as_secs_f64() / 60.0,
        shapes as f64 * 100.0 / cap.max(1) as f64,
        shapes.next_multiple_of(1024) * 120 >> 20,
        d(C::DifferNone),
        per(C::NewFramed),
        per(C::NewBytes),
        per(C::NewPieces),
        per(C::NewNamed),
        per(C::NewLost),
        per(C::NewNone),
        list as i64 - prev.list as i64,
        placed as i64 - prev.placed as i64,
        list_bytes >> 20,
        per(C::CarryFramed),
        per(C::CarryBytes),
        per(C::CarryPieces),
        per(C::CarryNamed),
        per(C::CarryLost),
        per(C::CarryNone),
        per(C::TakeCarried),
        per(C::TakeTable),
        per(C::TakeTablePlaced),
        per(C::TakeEntry),
        per(C::TakeFallback),
        per(C::MadeTable),
        per(C::MadeTablePlaced),
        per(C::MadeEntry),
        per(C::MadeFallback),
        per(C::TakeDirect),
        per(C::TakeRefused),
        per(C::TakeGone),
        per(C::TakeOther),
        ms(C::TicksAll),
        ms(C::TicksMade),
        ms(C::TicksMadePlaced),
        per(C::GuardFramed),
        per(C::GuardBytes),
        per(C::GuardBytesWould),
        per(C::GuardServed),
        per(C::GuardChecked),
        totals[C::GuardDiffer as usize],
        totals[C::BoundEnded as usize],
        totals[C::BoundKept as usize],
        totals[C::BoundUsed as usize],
        totals[C::BoundRead as usize],
        totals[C::BoundRecovered as usize],
        totals[C::BoundWouldRecover as usize],
        d(C::GraveLeft),
        ages(Ages::Lost),
        ages(Ages::GraveHit),
        per(C::WouldShape),
        list.saturating_sub(free).saturating_sub(placed_all),
        super::setnames::mode(),
        per(C::NameMade),
        per(C::NameWould),
        per(C::NamePromoted),
        super::setnames::given(),
        totals[C::NameRingFull as usize],
        super::setnames::limit(),
        totals[C::NameRingGrown as usize],
        rate,
        per(C::NameChecked),
        totals[C::NameDiffer as usize],
        totals[C::NameGoneVerify as usize],
        totals[C::NameGone as usize],
    );
    *last = Some(Line { at: now, started: prev.started, tsc, frame, totals, shapes, list, placed });
}
