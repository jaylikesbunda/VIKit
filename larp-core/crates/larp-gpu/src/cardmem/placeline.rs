//! `LARP_PLACE_LINE=report|<percent>` and `LARP_PLACE_MOVE=1`: the copies of
//! title memory that [`super::may_place`] leaves in the PC's memory, which
//! shaders then read over the bus. Unset: nothing here runs (one cached load
//! per ask of such a copy, none per draw past a cached load), and the line
//! stays four fifths of the budget.
//!
//! - `report`: an INFO line every 5 s and at exit, and four frame CSV
//!   columns ([`HEADER`]): copies refused card placement (title buffers' 1 MiB
//!   and larger, `crate::shadow` `card_for`, and windows outside buffers,
//!   `window_mapped_for`) since the start and alive now, by why (the line,
//!   the copies' own cap, the runtime) and by class (who first asked for
//!   the copy: vertex and index buffers; constant views; shader-read
//!   buffers: root SRV/UAV, table SRV/UAV, views picked from the heap; ray
//!   tracing: builder ranges and memory reached by address; other: indirect
//!   arguments, copies, fills); the draws and dispatches a frame that asked
//!   at least one such copy, and how many such copies (and MB) were asked a
//!   frame. A binding that stands across draws without being asked again
//!   counts only at the draw that asked it: vertex and index buffers are
//!   noted at every draw (exact), root views and tables only where the
//!   bind path asks again (a lower bound).
//! - `<percent>` (50 to 99): the same, and [`super::may_place`] places while
//!   the use stays under that share of the budget instead of 80 %.
//! - `LARP_PLACE_MOVE=1` (with `LARP_PLACE_LINE` set): once a frame, before
//!   a submission starts, copies left in the PC's memory that a draw asked
//!   in the last two frames, that no shader ever wrote and that have room
//!   under the line (and under the copies' caps) are let go from their
//!   table, as a copy replaced is (`crate::descriptor::stage::changed`: views
//!   and draw states find the copy again); the next ask makes the copy anew,
//!   on the card if `may_place` still says so, filled from title memory as
//!   any new copy. At most `LARP_PLACE_MOVE_MB` (default 64) a frame. The old
//!   copy is held up to [`HOLD_FRAMES`] frames and compared, by sampled
//!   pages neither copy has missed a title write of, with the new one.
//!
//! Must be zero: looks at the system (one a frame) with the use over the
//! budget, card placements the runtime refused after `may_place` allowed
//! them, moved copies whose sampled bytes differ from the new copy's.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use crate::askwhy::Who;
use crate::shadow::Shadow;

/// What `LARP_PLACE_LINE` asks.
#[derive(Clone, Copy)]
enum Mode {
    Report,
    /// The line in percent of the budget.
    Line(u64),
}

fn mode() -> Option<Mode> {
    static SET: OnceLock<Option<Mode>> = OnceLock::new();
    *SET.get_or_init(|| {
        let v = std::env::var("LARP_PLACE_LINE").unwrap_or_default().trim().to_ascii_lowercase();
        let mode = match v.as_str() {
            "" | "0" | "off" => return None,
            "report" => Mode::Report,
            n => match n.trim_end_matches('%').parse::<u64>() {
                Ok(p) if (50..=99).contains(&p) => Mode::Line(p),
                _ => {
                    tracing::warn!("LARP_PLACE_LINE: {v:?} is not report or a percent of 50 to 99; off");
                    return None;
                }
            },
        };
        tracing::info!(
            "LARP_PLACE_LINE={v}: {}; an INFO line every 5 s and at exit, frame CSV columns{}",
            match mode {
                Mode::Report => "report only (the placement line stays 80 % of the budget)".to_owned(),
                Mode::Line(p) => format!("copies of title memory are placed on the card while the use stays under {p} % of the budget"),
            },
            HEADER.replace(',', " ")
        );
        crate::stall::on_exit(|| line(true));
        let spawned = std::thread::Builder::new().name("larp-placeline-report".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(5));
                line(false);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "LARP_PLACE_LINE: the report thread was not started (line at exit only)");
        }
        Some(mode)
    })
}

/// Whether `LARP_PLACE_LINE` is set (report or a line).
#[inline]
pub(crate) fn on() -> bool {
    mode().is_some()
}

/// The placement line for `budget`: what [`super::may_place`] keeps the
/// use, with what it allowed since the look, at or under.
#[inline]
pub(crate) fn line_for(budget: u64) -> u64 {
    match mode() {
        Some(Mode::Line(p)) => budget / 100 * p,
        _ => budget / 10 * 8,
    }
}

/// `LARP_PLACE_MOVE=1` and its bytes a frame (`LARP_PLACE_MOVE_MB`, default
/// 64, 1 to 1024); off without `LARP_PLACE_LINE`.
fn move_bytes() -> Option<u64> {
    static SET: OnceLock<Option<u64>> = OnceLock::new();
    *SET.get_or_init(|| {
        let v = std::env::var("LARP_PLACE_MOVE").unwrap_or_default();
        if v.trim() != "1" {
            if !v.trim().is_empty() && v.trim() != "0" {
                tracing::warn!("LARP_PLACE_MOVE: {v:?} is not 1; off");
            }
            return None;
        }
        if !on() {
            tracing::warn!("LARP_PLACE_MOVE=1 needs LARP_PLACE_LINE (report or a percent); off");
            return None;
        }
        let mb = match std::env::var("LARP_PLACE_MOVE_MB").ok().map(|t| t.trim().parse::<u64>()) {
            None => 64,
            Some(Ok(mb)) if (1..=1024).contains(&mb) => mb,
            Some(_) => {
                tracing::warn!("LARP_PLACE_MOVE_MB: not 1 to 1024; 64");
                64
            }
        };
        tracing::info!(
            "LARP_PLACE_MOVE=1: copies left in the PC's memory that draws still ask, that no shader wrote, are made \
             again on the card when there is room under the line, at most {mb} MB a frame"
        );
        Some(mb << 20)
    })
}

// ---------------------------------------------------------------------------
// The mark each copy carries.

/// Why a copy is in the PC's memory.
pub(crate) const WHY_LINE: u8 = 1;
/// The copies' own cap (`crate::shadow` `CARD_MOST`, `WINDOW_MAPPED_MOST`).
pub(crate) const WHY_CAP: u8 = 2;
/// The runtime refused the card buffer.
pub(crate) const WHY_RUNTIME: u8 = 3;

/// Classes by who first asked (module comment); [`NOT_ASKED`] until then.
const CLASSES: usize = 6;
const CLASS_WORDS: [&str; CLASSES] =
    ["vertex/index", "constants", "shader-read buffers", "ray tracing", "other", "not asked yet"];
const NOT_ASKED: u8 = 5;

fn class_of(who: Who) -> u8 {
    match who {
        Who::Vertex | Who::Index => 0,
        Who::RootCbv | Who::TableCbv => 1,
        Who::RootSrvSized | Who::RootSrv | Who::RootUav | Who::TableSrv | Who::TableUav | Who::TableOther | Who::HeapViews => 2,
        Who::RtRange | Who::RtWhole => 3,
        Who::Indirect | Who::CopySource | Who::CopyDest | Who::Fill => 4,
    }
}

/// Whether an ask by `who` is a draw's or a dispatch's binding (not a copy,
/// a fill or the structure builder's input).
fn binds(who: Who) -> bool {
    !matches!(who, Who::CopySource | Who::CopyDest | Who::Fill | Who::RtRange)
}

/// A copy's mark: whether it was refused card placement, and what it was
/// asked for since. All zero for every copy with the switch off.
pub(crate) struct Mark {
    why: AtomicU8,
    class: AtomicU8,
    bytes: AtomicU64,
    /// The frame it was last asked in, plus one (0: never).
    frame: AtomicU64,
    /// A shader write was declared for it: never moved.
    written: AtomicBool,
}

impl Mark {
    pub(crate) const fn new() -> Mark {
        Mark {
            why: AtomicU8::new(0),
            class: AtomicU8::new(NOT_ASKED),
            bytes: AtomicU64::new(0),
            frame: AtomicU64::new(0),
            written: AtomicBool::new(false),
        }
    }

    /// The copy of `bytes` was refused card placement for `why`. Counted
    /// with the switch on only.
    pub(crate) fn refused(&self, why: u8, bytes: u64) {
        if !on() || why == 0 {
            return;
        }
        self.bytes.store(bytes, Relaxed);
        self.why.store(why, Relaxed);
        add(&REFUSED[usize::from(why - 1)], bytes);
        add(&LIVE[usize::from(NOT_ASKED)], bytes);
    }

    /// Whether the copy is marked as refused.
    #[inline]
    pub(crate) fn marked(&self) -> bool {
        self.why.load(Relaxed) != 0
    }

    /// An ask by `who` for the copy (`Shadow::refresh` and its kin).
    #[inline]
    pub(crate) fn asked(&self, who: Who) {
        if self.why.load(Relaxed) != 0 {
            self.asked_marked(who);
        }
    }

    fn asked_marked(&self, who: Who) {
        let bytes = self.bytes.load(Relaxed);
        let class = class_of(who);
        if self.class.compare_exchange(NOT_ASKED, class, Relaxed, Relaxed).is_ok() {
            sub(&LIVE[usize::from(NOT_ASKED)], bytes);
            add(&LIVE[usize::from(class)], bytes);
            add(&ASKED[usize::from(class)], bytes);
        }
        if binds(who) {
            HIT.set(true);
        }
        let frame = crate::frame::current() + 1;
        if self.frame.swap(frame, Relaxed) != frame {
            let class = self.class.load(Relaxed);
            add(&BOUND[usize::from(class)], bytes);
        }
    }

    /// A shader write was declared for the copy.
    #[inline]
    pub(crate) fn wrote(&self) {
        if self.why.load(Relaxed) != 0 {
            self.written.store(true, Relaxed);
        }
    }
}

impl Default for Mark {
    fn default() -> Mark {
        Mark::new()
    }
}

impl Drop for Mark {
    fn drop(&mut self) {
        if *self.why.get_mut() != 0 {
            sub(&LIVE[usize::from(*self.class.get_mut())], *self.bytes.get_mut());
        }
    }
}

// ---------------------------------------------------------------------------
// Counts.

/// A count and its bytes.
type Pair = [AtomicU64; 2];

fn add(p: &Pair, bytes: u64) {
    p[0].fetch_add(1, Relaxed);
    p[1].fetch_add(bytes, Relaxed);
}

fn sub(p: &Pair, bytes: u64) {
    p[0].fetch_sub(1, Relaxed);
    p[1].fetch_sub(bytes, Relaxed);
}

fn get(p: &Pair) -> [u64; 2] {
    [p[0].load(Relaxed), p[1].load(Relaxed)]
}

const PAIR: Pair = [AtomicU64::new(0), AtomicU64::new(0)];

/// Since the start: refused, by why.
static REFUSED: [Pair; 3] = [PAIR; 3];
/// Alive now, by class.
static LIVE: [Pair; CLASSES] = [PAIR; CLASSES];
/// Since the start, by the class of their first ask.
static ASKED: [Pair; CLASSES] = [PAIR; CLASSES];
/// Since the start: copies asked in a frame (each once a frame), by class.
static BOUND: [Pair; CLASSES] = [PAIR; CLASSES];
/// Since the start: draws and dispatches, and those that asked a refused copy.
static DRAWS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Since the start: copies moved (and bytes), of them made again on the card,
/// made again in the PC's memory; candidates held back: written by shaders
/// or with writes pending, no room under the line, a copies' cap.
static MOVED: Pair = PAIR;
static MOVE_LANDED: AtomicU64 = AtomicU64::new(0);
static MOVE_AGAIN_PC: AtomicU64 = AtomicU64::new(0);
static HELD_BACK: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Must be zero: looks with the use over the budget (and the most over,
/// bytes), placements refused by the runtime, moved copies whose sampled
/// bytes differ; and the pages compared, the moved copies compared.
static OVER: AtomicU64 = AtomicU64::new(0);
static OVER_MOST: AtomicU64 = AtomicU64::new(0);
static RUNTIME: AtomicU64 = AtomicU64::new(0);
static DIFFER: AtomicU64 = AtomicU64::new(0);
static COMPARED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

thread_local! {
    /// The recording thread asked a refused copy for a binding since its last draw.
    static HIT: Cell<bool> = const { Cell::new(false) };
    /// The thread's draws and hit draws not yet added to [`DRAWS`].
    static LOCAL_DRAWS: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
}

/// Draws a recording thread counts before it adds them to [`DRAWS`] (no
/// shared atomic at every draw; the figures lag by at most this per thread).
const DRAWS_BATCH: u32 = 64;

/// A draw, mesh dispatch or dispatch was recorded (`crate::draw`), its bindings set.
#[inline]
pub(crate) fn drawn() {
    if on() {
        let hit = u32::from(HIT.replace(false));
        let (n, h) = LOCAL_DRAWS.get();
        let (n, h) = (n + 1, h + hit);
        if n >= DRAWS_BATCH || hit != 0 {
            DRAWS[0].fetch_add(u64::from(n), Relaxed);
            DRAWS[1].fetch_add(u64::from(h), Relaxed);
            LOCAL_DRAWS.set((0, 0));
        } else {
            LOCAL_DRAWS.set((n, h));
        }
    }
}

/// The runtime refused a card buffer `may_place` allowed.
pub(crate) fn runtime_refused() {
    if on() {
        RUNTIME.fetch_add(1, Relaxed);
    }
}

/// A look at the system gave `f` (`super::look`, once a frame).
pub(crate) fn looked(f: &super::Figures) {
    if on() && f.used > f.budget {
        OVER.fetch_add(1, Relaxed);
        OVER_MOST.fetch_max(f.used - f.budget, Relaxed);
    }
}

// ---------------------------------------------------------------------------
// Moves.

/// Frames a moved copy is held for its compare.
const HOLD_FRAMES: u64 = 60;

/// Refused copies alive, for the mover (with `LARP_PLACE_MOVE` only).
static REFUSED_COPIES: Mutex<Vec<Weak<Shadow>>> = Mutex::new(Vec::new());

/// A moved copy held: the frame of its move, and whether its new copy was seen.
struct Held {
    old: Arc<Shadow>,
    at: u64,
    seen: bool,
}

static HELD: Mutex<Vec<Held>> = Mutex::new(Vec::new());
/// No move before this frame (a moved copy came back in the PC's memory).
static BACK_OFF: AtomicU64 = AtomicU64::new(0);

/// A refused copy stored in its table (`crate::shadow`).
pub(crate) fn note(copy: &Arc<Shadow>) {
    if !copy.place.marked() || move_bytes().is_none() {
        return;
    }
    // A copy made again after a move, and refused again: the move was for
    // nothing (the room was taken in between); moves pause.
    let (start, len) = copy.span();
    let again = HELD.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|h| !h.seen && h.old.span() == (start, len));
    if again {
        MOVE_AGAIN_PC.fetch_add(1, Relaxed);
        BACK_OFF.store(crate::frame::current() + 120, Relaxed);
    }
    REFUSED_COPIES.lock().unwrap_or_else(|e| e.into_inner()).push(Arc::downgrade(copy));
}

/// Once a frame, before a submission starts (`crate::shadow::let_go_idle`):
/// compares held copies, and moves what has room ([`move_bytes`]).
pub(crate) fn mover() {
    let Some(most) = move_bytes() else { return };
    let frame = crate::frame::current();
    static LAST: AtomicU64 = AtomicU64::new(u64::MAX);
    if LAST.swap(frame, Relaxed) == frame {
        return;
    }
    compare_held(frame);
    if frame < BACK_OFF.load(Relaxed) {
        return;
    }
    let Some(f) = super::figures() else { return };
    let mut room = line_for(f.budget).saturating_sub(f.used + super::placed_since()).min(most);
    if room == 0 {
        return;
    }
    let candidates: Vec<Arc<Shadow>> = {
        let mut all = REFUSED_COPIES.lock().unwrap_or_else(|e| e.into_inner());
        all.retain(|w| w.strong_count() > 0);
        all.iter()
            .filter_map(Weak::upgrade)
            .filter(|s| {
                let last = s.place.frame.load(Relaxed);
                last != 0 && last + 2 > frame
            })
            .collect()
    };
    let mut moved = Vec::new();
    for copy in candidates {
        if copy.place.written.load(Relaxed) || copy.writes_pending() {
            HELD_BACK[0].fetch_add(1, Relaxed);
            continue;
        }
        let bytes = copy.place.bytes.load(Relaxed);
        if bytes > room {
            HELD_BACK[1].fetch_add(1, Relaxed);
            continue;
        }
        if !crate::shadow::place_can_move(&copy, bytes) {
            HELD_BACK[2].fetch_add(1, Relaxed);
            continue;
        }
        if crate::shadow::place_move(&copy) {
            room -= bytes;
            add(&MOVED, bytes);
            moved.push(Held { old: copy, at: frame, seen: false });
        }
    }
    if !moved.is_empty() {
        HELD.lock().unwrap_or_else(|e| e.into_inner()).extend(moved);
    }
}

/// The held copies: each compared with its new copy once that is on the
/// card and holds sampled pages; let go when compared or [`HOLD_FRAMES`] on.
fn compare_held(frame: u64) {
    // Taken out of the lock and put back after: the peeks and compares take
    // the tables' locks and the write-watch journal, and `note` takes this
    // lock (after the windows' table is let go); none is held under it.
    let mut held = std::mem::take(&mut *HELD.lock().unwrap_or_else(|e| e.into_inner()));
    let done: Vec<Arc<Shadow>> = {
        let mut done = Vec::new();
        let mut i = 0;
        while i < held.len() {
            let h = &mut held[i];
            let mut finished = frame >= h.at + HOLD_FRAMES;
            if let Some(new) = crate::shadow::place_peek(&h.old) {
                if !h.seen && !new.place.marked() {
                    h.seen = true;
                    MOVE_LANDED.fetch_add(1, Relaxed);
                }
                if h.seen
                    && let Some((pages, differ)) = crate::shadow::place_compare(&h.old, &new)
                {
                    COMPARED[0].fetch_add(1, Relaxed);
                    COMPARED[1].fetch_add(pages, Relaxed);
                    if differ > 0 {
                        let n = DIFFER.fetch_add(1, Relaxed);
                        if n < 8 {
                            let (start, len) = h.old.span();
                            tracing::warn!(
                                "LARP_PLACE_MOVE: a moved copy {start:#x}+{len:#x}: {differ} of {pages} sampled pages differ from its new copy"
                            );
                        }
                    }
                    finished = true;
                }
            }
            if finished {
                done.push(held.swap_remove(i).old);
            } else {
                i += 1;
            }
        }
        done
    };
    HELD.lock().unwrap_or_else(|e| e.into_inner()).extend(held);
    for old in done {
        crate::host::retire(old);
    }
}

// ---------------------------------------------------------------------------
// The line and the CSV.

/// The CSV header of the columns, after the last columns the file has:
/// draws and dispatches that asked a refused copy, refused copies asked
/// (each once) and their MB, MB moved; all since the last row.
pub(crate) const HEADER: &str = ",place_pc_draws,place_pc_copies,place_pc_mb,place_moved_mb";
/// The number of those columns.
pub(crate) const COLUMNS: usize = 4;

/// The row's columns since the last row; `None` with the switch off.
pub(crate) fn columns() -> Option<[f32; COLUMNS]> {
    if !on() {
        return None;
    }
    static LAST: Mutex<[u64; 4]> = Mutex::new([0; 4]);
    let bound = BOUND.iter().map(get).fold([0, 0], |a, b| [a[0] + b[0], a[1] + b[1]]);
    let now = [DRAWS[1].load(Relaxed), bound[0], bound[1], MOVED[1].load(Relaxed)];
    let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
    let d: [u64; 4] = std::array::from_fn(|i| now[i].saturating_sub(last[i]));
    *last = now;
    let mb = |b: u64| b as f32 / (1 << 20) as f32;
    Some([d[0] as f32, d[1] as f32, mb(d[2]), mb(d[3])])
}

/// The line: every 5 s (since the last) and at exit (since the start).
fn line(exit: bool) {
    const N: usize = 4 + 2 * CLASSES;
    static LAST: Mutex<([u64; N], u64)> = Mutex::new(([0; N], 0));
    let Some(mode) = mode() else { return };
    let mb = |b: u64| b >> 20;
    let frame = crate::frame::current();
    let mut now = [0u64; N];
    now[0] = DRAWS[0].load(Relaxed);
    now[1] = DRAWS[1].load(Relaxed);
    for (c, p) in BOUND.iter().enumerate() {
        let [n, b] = get(p);
        now[2] += n;
        now[3] += b;
        now[4 + 2 * c] = n;
        now[5 + 2 * c] = b;
    }
    let (before, frames) = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let before = if exit { ([0; N], 0) } else { *last };
        *last = (now, frame);
        (before.0, frame.saturating_sub(before.1).max(1))
    };
    let d: [u64; N] = std::array::from_fn(|i| now[i].saturating_sub(before[i]));
    let per = |v: u64| v as f64 / frames as f64;
    let figures = super::figures();
    let kept = if exit { crate::mips::kept_bytes_now() } else { Some(crate::mips::kept_bytes()) };
    let budget = figures.map_or(String::from("no figures from the system"), |f| {
        format!(
            "the line {} MB ({}), budget {}, in use {}, target {}, reserve {}, kept textures {}",
            mb(line_for(f.budget)),
            match mode {
                Mode::Report => "80 % of the budget, today's".to_owned(),
                Mode::Line(p) => format!("{p} % of the budget"),
            },
            mb(f.budget),
            mb(f.used),
            mb(f.target()),
            mb(f.reserve()),
            kept.map_or("(lock busy)".to_owned(), |k| format!("{} MB", mb(k))),
        )
    });
    let classes = |pairs: &[Pair; CLASSES]| {
        (0..CLASSES)
            .map(|c| {
                let [n, b] = get(&pairs[c]);
                format!("{} {n} ({} MB)", CLASS_WORDS[c], mb(b))
            })
            .collect::<Vec<_>>()
            .join(", ")
    };
    let bound_classes = (0..CLASSES - 1)
        .map(|c| format!("{} {:.1} ({:.1} MB)", CLASS_WORDS[c], per(d[4 + 2 * c]), per(d[5 + 2 * c]) / (1 << 20) as f64))
        .collect::<Vec<_>>()
        .join(", ");
    let [line_n, line_b] = get(&REFUSED[0]);
    let [cap_n, cap_b] = get(&REFUSED[1]);
    let [rt_n, rt_b] = get(&REFUSED[2]);
    let [moved_n, moved_b] = get(&MOVED);
    tracing::info!(
        "card placement (LARP_PLACE_LINE{}){}: {budget}; copies left in the PC's memory since the start: by the line {line_n} \
         ({} MB), by the copies' cap {cap_n} ({} MB), by the runtime {rt_n} ({} MB); by the class of their first ask: {}; \
         alive now: {}; a frame over {frames} frames: {:.1} of {:.1} draws and dispatches asked a copy in the PC's memory, \
         {:.1} such copies asked ({:.1} MB; by class: {bound_classes}); moves{}: {moved_n} since the start ({} MB), {} made \
         again on the card, {} made again in the PC's memory, held back: written by shaders {}, no room {}, a cap {}; \
         compared {} ({} pages); must be zero: looks with the use over the budget {} (most over {} MB), placements refused \
         by the runtime {}, moved copies whose sampled bytes differ {}",
        match mode {
            Mode::Report => "=report".to_owned(),
            Mode::Line(p) => format!("={p}"),
        },
        if exit { " at exit, a frame since the start" } else { "" },
        mb(line_b),
        mb(cap_b),
        mb(rt_b),
        classes(&ASKED),
        classes(&LIVE),
        per(d[1]),
        per(d[0]),
        per(d[2]),
        per(d[3]) / (1 << 20) as f64,
        match move_bytes() {
            Some(b) => format!(" (LARP_PLACE_MOVE, {} MB a frame)", mb(b)),
            None => " (off)".to_owned(),
        },
        mb(moved_b),
        MOVE_LANDED.load(Relaxed),
        MOVE_AGAIN_PC.load(Relaxed),
        HELD_BACK[0].load(Relaxed),
        HELD_BACK[1].load(Relaxed),
        HELD_BACK[2].load(Relaxed),
        COMPARED[0].load(Relaxed),
        COMPARED[1].load(Relaxed),
        OVER.load(Relaxed),
        mb(OVER_MOST.load(Relaxed)),
        RUNTIME.load(Relaxed),
        DIFFER.load(Relaxed),
    );
}
