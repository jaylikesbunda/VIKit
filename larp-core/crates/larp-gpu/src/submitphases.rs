//! `LARP_SUBMIT_PHASES=report` and `LARP_HEAP_FEED_CUT=report` (7 Dec 2026;
//! brief P and F of RESEARCH-SUBMIT-JUMPS-7DEC.md). Both measure only:
//! nothing here changes what is sent, when, or in what order. Unset, each
//! hook costs one cached load.
//!
//! Phases: the places and stages `crate::submitzones` already brackets
//! (`enter`, `to`, `submission`, the guard's drop) are timed on the thread
//! that is in them: a thread-local (current place, since) and, at each
//! change, the time since added to that place's counter (relaxed atomics,
//! all threads). Inside the heap feed's send (`crate::heapfeed::send`) the
//! wait for the feed's lock and `Host::copy_send` are timed apart, with
//! its copies, bytes and copy-queue runs (one list + Close +
//! ExecuteCommandLists each). The title's `ExecuteCommandLists` and present
//! (outermost) are timed whole. At each origin event (`crate::frame::wait`,
//! the submit thread beginning a frame) the counters become the row of the
//! frame that ends; a line every 5 s and at exit, and one for each frame
//! whose submit time (title ExecuteCommandLists + present, wall) is 8 ms or
//! more over the median of the 31 before (at most 5 such lines a 5 s).
//!
//! Heap-feed cut, report: each queued copy carries the number of frames the
//! render thread had begun when it was queued (`crate::reflex::frame_posted`
//! with a new token, at the render thread's frame begin). At each origin the
//! cut is that number then: frame N's token was posted before its origin, so
//! a copy stamped above the cut was queued after the render thread began a
//! later frame than N (a lower bound of what belongs to a later frame: if the
//! render thread had begun N+1 before N's origin, N+1's copies are under the
//! cut; counted as `render_ahead_at_origin`). Each send counts what a frame
//! cut would hold back (copies, bytes, by announcement kind, at the present's
//! own submission), the copy-queue runs today against with the cut, and the
//! copies of the submitting frame that later-frame copies in the same send
//! overlap (in part, or whole: these `copy_runs` drops today, so the
//! submitting frame's lists read the later frame's bytes).

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Places `crate::submitzones::Place` has, at most.
pub(crate) const PLACES: usize = 29;
/// No place.
const NONE: u8 = u8::MAX;

/// The places' names, in `crate::submitzones::Place`'s order.
const NAMES: [&str; PLACES] = [
    "lock", "plan", "blocked", "sweep", "begin", "askonce", "steps", "preludes", "flush", "snapshots", "pieces", "texture",
    "small", "card_before", "execute", "after", "sync", "queue", "join", "most", "land", "release", "present", "signal",
    "wait", "frame_wait", "feed", "sparse", "detach",
];
/// `Place::Queue`, `Place::Present` as numbers.
const QUEUE: u8 = 17;
const PRESENT: u8 = 22;

/// The heap feed's announcement kinds (`crate::heapfeed::Event` as u8) and
/// the first fill.
pub(crate) const EVENTS: usize = 10;
const EVENT_NAMES: [&str; EVENTS] =
    ["write_back", "flip", "transient_release", "transient_kick", "transient_retired", "material", "record_pool", "instance_lists", "layer", "fill"];

// The counters of a frame: places' ns first, then these.
const WALL_ECL: usize = PLACES;
const WALL_PRESENT: usize = PLACES + 1;
const SUBMISSIONS: usize = PLACES + 2;
const FEED_LOCK_NS: usize = PLACES + 3;
const COPY_SEND_NS: usize = PLACES + 4;
const FEED_SENDS: usize = PLACES + 5;
const FEED_COPIES: usize = PLACES + 6;
const FEED_BYTES: usize = PLACES + 7;
const FEED_RUNS: usize = PLACES + 8;
const AHEAD_SENDS: usize = PLACES + 9;
const AHEAD_COPIES: usize = PLACES + 10;
const AHEAD_BYTES: usize = PLACES + 11;
const AHEAD_AT_PRESENT: usize = PLACES + 12;
const RUNS_TODAY: usize = PLACES + 13;
const RUNS_CUT: usize = PLACES + 14;
const RUNS_AHEAD: usize = PLACES + 15;
const OVERLAPPED: usize = PLACES + 16;
const COVERED: usize = PLACES + 17;
const COVERED_BYTES: usize = PLACES + 18;
const OUT_OF_ORDER: usize = PLACES + 19;
const CUT_NS: usize = PLACES + 20;
const RENDER_AHEAD: usize = PLACES + 21;
const BY_EVENT: usize = PLACES + 22;
// `LARP_FEED_MERGE` (crate::heapfeed's merge plan): sends, ns and copies
// queued by today's path and by the plan's path; the plans counted (copies
// today sends and bytes, pieces and bytes, joins with gaps of up to 64 B and
// 4 KiB: blocks and gap bytes, the report's own planning ns, plans); the
// check (must-be-zero: bytes not covered, bytes not from the last copy,
// overlapping pieces, bytes no copy writes; then copies and bytes checked,
// sends checked, ns).
const M_TODAY_SENDS: usize = BY_EVENT + EVENTS;
const M_TODAY_NS: usize = M_TODAY_SENDS + 1;
const M_TODAY_QUEUED: usize = M_TODAY_SENDS + 2;
const M_PLAN_SENDS: usize = M_TODAY_SENDS + 3;
const M_PLAN_NS: usize = M_TODAY_SENDS + 4;
const M_PLAN_QUEUED: usize = M_TODAY_SENDS + 5;
const M_PLANNED: usize = M_TODAY_SENDS + 6;
const M_KEPT: usize = M_PLANNED;
const M_KEPT_BYTES: usize = M_PLANNED + 1;
const M_PIECES: usize = M_PLANNED + 2;
const M_PIECE_BYTES: usize = M_PLANNED + 3;
const M_NEAR: usize = M_PLANNED + 4;
const M_NEAR_BYTES: usize = M_PLANNED + 5;
const M_CLOSE: usize = M_PLANNED + 6;
const M_CLOSE_BYTES: usize = M_PLANNED + 7;
const M_REPORT_NS: usize = M_PLANNED + 8;
const M_PLANS: usize = M_PLANNED + 9;
const M_CHECK: usize = M_PLANNED + 10;
const M_CHECK_SENDS: usize = M_CHECK + 6;
const M_CHECK_NS: usize = M_CHECK + 7;
const N: usize = M_CHECK + 8;

static C: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];

fn add(at: usize, v: u64) {
    C[at].fetch_add(v, Relaxed);
}

fn switch_named(name: &str) -> String {
    std::env::var(name).unwrap_or_default().trim().to_ascii_lowercase()
}

/// `LARP_SUBMIT_PHASES=report`.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match switch_named("LARP_SUBMIT_PHASES").as_str() {
        "" | "0" | "off" => false,
        "report" | "1" => {
            tracing::info!(
                "LARP_SUBMIT_PHASES=report: the submitting threads' time by place and stage (submitzones), the heap feed's \
                 lock wait and copy_send apart; a line every 5 s, at exit and for frames whose submit time is 8 ms over the \
                 running median (at most 5 a 5 s). Measures only."
            );
            true
        }
        other => {
            tracing::warn!("LARP_SUBMIT_PHASES: {other:?} is not report; off");
            false
        }
    })
}

/// `LARP_HEAP_FEED_CUT=report` (verify and 1 are not built: they run as
/// report, said once).
pub(crate) fn cut_report() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| match switch_named("LARP_HEAP_FEED_CUT").as_str() {
        "" | "0" | "off" => false,
        "report" => {
            tracing::info!(
                "LARP_HEAP_FEED_CUT=report: each heap-feed send counts the copies queued after the render thread began a later \
                 frame than the one being submitted (what a frame cut would hold back), runs today and with the cut, and the \
                 submitting frame's copies they overlap. Nothing is held back."
            );
            true
        }
        other => {
            tracing::warn!(
                "LARP_HEAP_FEED_CUT={other}: only report is built (which copy a list reads is not known in this build: \
                 BUILD-HEAP-FEED-CUT-7DEC.md); running as report, nothing is held back"
            );
            true
        }
    })
}

fn any() -> bool {
    on() || cut_report() || crate::heapfeed::merge_on()
}

/// `LARP_FEED_MERGE`: a heap-feed send through the plan's path (`merged`)
/// or today's took `ns`, for `queued` copies queued.
pub(crate) fn merge_sent(merged: bool, ns: u64, queued: u64) {
    let at = if merged { M_PLAN_SENDS } else { M_TODAY_SENDS };
    add(at, 1);
    add(at + 1, ns);
    add(at + 2, queued);
}

/// `LARP_FEED_MERGE`: a send's plan (`crate::heapfeed::merge_counted`'s
/// order), and the report's own time planning it.
pub(crate) fn merge_planned(v: [u64; 8], report_ns: u64) {
    for (i, x) in v.into_iter().enumerate() {
        add(M_PLANNED + i, x);
    }
    add(M_REPORT_NS, report_ns);
    add(M_PLANS, 1);
}

/// `LARP_FEED_MERGE=verify`: a send's check (not covered, not last,
/// overlapping, extra, copies, bytes) and its time.
pub(crate) fn merge_checked(v: [u64; 6], ns: u64) {
    for (i, x) in v.into_iter().enumerate() {
        add(M_CHECK + i, x);
    }
    add(M_CHECK_SENDS, 1);
    add(M_CHECK_NS, ns);
}

fn base() -> Instant {
    static BASE: OnceLock<Instant> = OnceLock::new();
    *BASE.get_or_init(Instant::now)
}

fn now() -> u64 {
    base().elapsed().as_nanos() as u64
}

thread_local! {
    /// The place this thread is in, and since when.
    static CUR: Cell<(u8, u64)> = const { Cell::new((NONE, 0)) };
    /// The outermost timed place of this thread (the title's
    /// ExecuteCommandLists or present), [`NONE`] outside them.
    static OUTER: Cell<u8> = const { Cell::new(NONE) };
}

/// What a place's guard restores (`crate::submitzones::Opened`).
#[derive(Clone, Copy)]
pub(crate) struct Mark {
    active: bool,
    prev: u8,
    /// The wall clock of an outermost ExecuteCommandLists or present.
    outer: u8,
    since: u64,
}

impl Mark {
    pub(crate) const OFF: Mark = Mark { active: false, prev: NONE, outer: NONE, since: 0 };
}

/// This thread is in `to` from now on: the time since the last change goes
/// to the place it was in. The place it was in comes back.
fn switch(to: u8) -> u8 {
    CUR.with(|c| {
        let (cur, t) = c.get();
        let n = now();
        if cur != NONE {
            add(cur as usize, n.saturating_sub(t));
        }
        c.set((to, n));
        cur
    })
}

/// `crate::submitzones::to`.
pub(crate) fn to(place: u8) {
    // Outside any place entered (not expected) nothing is timed: the time
    // would run on until this thread enters one.
    if on() && CUR.get().0 != NONE {
        switch(place);
    }
}

/// `crate::submitzones::enter` (and `submission`, with `Place::Lock`).
pub(crate) fn enter(place: u8, submission: bool) -> Mark {
    if !on() {
        return Mark::OFF;
    }
    if submission {
        add(SUBMISSIONS, 1);
    }
    let prev = switch(place);
    let mut mark = Mark { active: true, prev, outer: NONE, since: 0 };
    if (place == QUEUE || place == PRESENT) && OUTER.get() == NONE {
        OUTER.set(place);
        mark.outer = place;
        mark.since = now();
    }
    mark
}

/// The guard of a place goes.
pub(crate) fn leave(mark: Mark) {
    if !mark.active {
        return;
    }
    switch(mark.prev);
    if mark.outer != NONE {
        OUTER.set(NONE);
        add(if mark.outer == QUEUE { WALL_ECL } else { WALL_PRESENT }, now().saturating_sub(mark.since));
    }
}

/// The heap feed's send waited `ns` for the feed's lock.
pub(crate) fn feed_locked(ns: u64) {
    add(FEED_LOCK_NS, ns);
}

/// The heap feed's send gave `copies` copies of `bytes` to `copy_send`,
/// which took `ns`.
pub(crate) fn feed_sent(ns: u64, copies: u64, bytes: u64) {
    add(COPY_SEND_NS, ns);
    add(FEED_SENDS, 1);
    add(FEED_COPIES, copies);
    add(FEED_BYTES, bytes);
}

/// `copy_send` of the heap feed's copies made `runs` lists.
pub(crate) fn feed_runs(runs: u64) {
    if on() {
        add(FEED_RUNS, runs);
    }
}

/// Frames the render thread has begun ([`render_frame_begins`]).
static RENDER: AtomicU64 = AtomicU64::new(0);
/// [`RENDER`] at the last origin event: copies stamped above it belong to a
/// later frame than the one being submitted.
static CUT: AtomicU64 = AtomicU64::new(0);

/// The render thread begins a new frame (its token posted with token 0).
pub(crate) fn render_frame_begins() {
    if cut_report() {
        RENDER.fetch_add(1, Relaxed);
    }
}

/// The stamp of a copy queued now (0 without the cut's report).
pub(crate) fn stamp() -> u64 {
    if cut_report() { RENDER.load(Relaxed) } else { 0 }
}

/// What the cut's report needs of a queued copy.
pub(crate) struct CopySeen {
    pub(crate) frame: u64,
    pub(crate) event: u8,
    pub(crate) at: u64,
    pub(crate) len: u64,
}

/// A send of the heap feed's copies `queued`, in the order queued: what a
/// frame cut would hold back. `runs`: `crate::host::copy_runs` over (buffer,
/// at, len).
pub(crate) fn cut_seen(queued: &[CopySeen], runs: impl Fn(&[(usize, u64, u64)]) -> usize) {
    let cut = CUT.load(Relaxed);
    if !queued.iter().any(|q| q.frame > cut) {
        return;
    }
    let began = Instant::now();
    add(AHEAD_SENDS, 1);
    // Stamps grow in the order queued: a copy of the submitting frame after
    // one of a later frame is counted (it would be sent ahead of it).
    let first = queued.iter().position(|q| q.frame > cut).unwrap_or(queued.len());
    add(OUT_OF_ORDER, queued[first..].iter().filter(|q| q.frame <= cut).count() as u64);
    let (mut now_, mut ahead): (Vec<(usize, u64, u64)>, Vec<(usize, u64, u64)>) = (Vec::new(), Vec::new());
    let mut all: Vec<(usize, u64, u64)> = Vec::with_capacity(queued.len());
    for q in queued {
        all.push((0, q.at, q.len));
        if q.frame > cut {
            ahead.push((0, q.at, q.len));
            add(AHEAD_COPIES, 1);
            add(AHEAD_BYTES, q.len);
            add(BY_EVENT + usize::from(q.event).min(EVENTS - 1), 1);
        } else {
            now_.push((0, q.at, q.len));
        }
    }
    if OUTER.get() == PRESENT {
        add(AHEAD_AT_PRESENT, ahead.len() as u64);
    }
    add(RUNS_TODAY, runs(&all) as u64);
    add(RUNS_CUT, runs(&now_) as u64);
    add(RUNS_AHEAD, runs(&ahead) as u64);
    // The later frame's ranges, sorted and joined.
    let mut spans: Vec<(u64, u64)> = ahead.iter().map(|&(_, a, l)| (a, a + l)).collect();
    spans.sort_unstable();
    let mut joined: Vec<(u64, u64)> = Vec::with_capacity(spans.len());
    for (a, b) in spans {
        match joined.last_mut() {
            Some(last) if a <= last.1 => last.1 = last.1.max(b),
            _ => joined.push((a, b)),
        }
    }
    for &(_, a, l) in &now_ {
        let b = a + l;
        let i = joined.partition_point(|&(_, e)| e <= a);
        if let Some(&(s, e)) = joined.get(i)
            && s < b
        {
            add(OVERLAPPED, 1);
            if s <= a && e >= b {
                add(COVERED, 1);
                add(COVERED_BYTES, l);
            }
        }
    }
    add(CUT_NS, began.elapsed().as_nanos() as u64);
}

/// The submit thread's origin event (`crate::frame::wait`): the frame
/// before ends here.
pub(crate) fn origin() {
    if !any() {
        return;
    }
    if cut_report() {
        let render = RENDER.load(Relaxed);
        let before = CUT.swap(render, Relaxed);
        if render >= before + 2 {
            add(RENDER_AHEAD, 1);
        }
    }
    let row: [u64; N] = std::array::from_fn(|i| C[i].swap(0, Relaxed));
    report().lock().unwrap_or_else(|e| e.into_inner()).add(row);
}

/// Frames and lines.
struct Report {
    since: Option<Instant>,
    rows: Vec<[u64; N]>,
    /// Submit time (ms) of the frames before.
    recent: VecDeque<f64>,
    late_said: u32,
    late_seen: u32,
    total: [u64; N],
    frames: u64,
    late_total: u64,
}

fn report() -> &'static Mutex<Report> {
    static R: OnceLock<Mutex<Report>> = OnceLock::new();
    R.get_or_init(|| {
        crate::stall::on_exit(at_exit);
        Mutex::new(Report {
            since: None,
            rows: Vec::new(),
            recent: VecDeque::new(),
            late_said: 0,
            late_seen: 0,
            total: [0; N],
            frames: 0,
            late_total: 0,
        })
    })
}

const LATE_MS: f64 = 8.0;
const RUNNING: usize = 31;
const LATE_LINES: u32 = 5;

fn ms(ns: u64) -> f64 {
    ns as f64 / 1e6
}

/// The places with time, per frame (ms; the counters are ns), heaviest
/// first.
fn places(v: &[f64; N]) -> String {
    let mut p: Vec<(usize, f64)> = (0..PLACES).map(|i| (i, v[i] / 1e6)).filter(|&(_, x)| x >= 0.005).collect();
    p.sort_unstable_by(|a, b| b.1.total_cmp(&a.1));
    p.iter().map(|&(i, x)| format!("{} {x:.2}", NAMES[i])).collect::<Vec<_>>().join(", ")
}

fn by_event(v: &[f64; N]) -> String {
    (0..EVENTS)
        .filter(|&i| v[BY_EVENT + i] > 0.0)
        .map(|i| format!("{} {:.1}", EVENT_NAMES[i], v[BY_EVENT + i]))
        .collect::<Vec<_>>()
        .join(", ")
}

/// One line of `v` (per-frame means; ns fields in ns).
fn body(v: &[f64; N]) -> String {
    let m = |i: usize| v[i] / 1e6;
    let mut s = String::new();
    if on() {
        let sum: f64 = (0..PLACES).filter(|&i| NAMES[i] != "frame_wait").map(|i| v[i]).sum::<f64>() / 1e6;
        s.push_str(&format!(
            "title ExecuteCommandLists {:.2} ms + present {:.2} ms (wall), {:.1} submissions; by place (ms, all submitting threads, \
             frame_wait apart; sum {sum:.2}): {}; heap feed: lock wait {:.3} ms, copy_send {:.2} ms ({:.1} sends, {:.1} copies, \
             {:.3} MB, {:.1} copy-queue lists); 256-lists wait = most {:.2} ms, submission lock = lock {:.2} ms, driver \
             ExecuteCommandLists = execute {:.2} ms",
            m(WALL_ECL),
            m(WALL_PRESENT),
            v[SUBMISSIONS],
            places(v),
            m(FEED_LOCK_NS),
            m(COPY_SEND_NS),
            v[FEED_SENDS],
            v[FEED_COPIES],
            v[FEED_BYTES] / 1e6,
            v[FEED_RUNS],
            m(19),
            m(0),
            m(14),
        ));
    }
    if cut_report() {
        if !s.is_empty() {
            s.push_str("; ");
        }
        s.push_str(&format!(
            "feed cut (report): sends with later-frame copies {:.2}, later-frame copies {:.1} ({:.3} MB; at the present's own \
             submission {:.1}; by kind: {}), copy-queue lists of those sends today {:.1} / with the cut {:.1} now + {:.1} \
             later; submitting-frame copies overlapped by later-frame ones {:.2} (wholly {:.2}, {:.3} MB: dropped today), \
             out of order {:.2}; origins with the render thread 2+ frames on {:.3}; report's own time {:.3} ms",
            v[AHEAD_SENDS],
            v[AHEAD_COPIES],
            v[AHEAD_BYTES] / 1e6,
            v[AHEAD_AT_PRESENT],
            by_event(v),
            v[RUNS_TODAY],
            v[RUNS_CUT],
            v[RUNS_AHEAD],
            v[OVERLAPPED],
            v[COVERED],
            v[COVERED_BYTES] / 1e6,
            v[OUT_OF_ORDER],
            v[RENDER_AHEAD],
            m(CUT_NS),
        ));
    }
    if crate::heapfeed::merge_on() {
        if !s.is_empty() {
            s.push_str("; ");
        }
        let per = |ns: usize, sends: usize| if v[sends] > 0.0 { v[ns] / v[sends] / 1e3 } else { 0.0 };
        // Per-copy scaling only (estimate): today's copy_send per copy sent
        // times the pieces.
        let today_per_copy = if v[M_TODAY_QUEUED] > 0.0 { v[M_TODAY_NS] / v[M_TODAY_QUEUED] } else { 0.0 };
        s.push_str(&format!(
            "feed merge ({}): copy_send BEFORE (today's runs) {:.3} ms in {:.2} sends ({:.1} us a send, {:.1} copies queued), \
             AFTER (one list a send) {:.3} ms in {:.2} sends ({:.1} us a send, {:.1} copies queued); planned sends {:.2}: copies \
             today {:.1} ({:.3} MB) in {:.1} lists (copy-queue lists above, today's path only) -> after {:.1} pieces ({:.3} MB) \
             in {:.2} lists, est. copy_send by copy count alone {:.3} ms; NOT LEGAL, gap bytes not the heap's: joined over \
             gaps <= 64 B {:.1} copies (+{:.1} KB), <= 4 KB {:.1} copies (+{:.3} MB); report's own planning {:.3} ms; check: \
             sends {:.2} ({:.1} copies, {:.3} MB), must be zero (per frame): bytes not covered {:.3}, bytes not from the last \
             copy {:.3}, overlapping pieces {:.3}, bytes no copy writes {:.3}; check's time {:.3} ms",
            crate::heapfeed::merge_words(),
            m(M_TODAY_NS),
            v[M_TODAY_SENDS],
            per(M_TODAY_NS, M_TODAY_SENDS),
            v[M_TODAY_QUEUED],
            m(M_PLAN_NS),
            v[M_PLAN_SENDS],
            per(M_PLAN_NS, M_PLAN_SENDS),
            v[M_PLAN_QUEUED],
            v[M_PLANS],
            v[M_KEPT],
            v[M_KEPT_BYTES] / 1e6,
            v[FEED_RUNS],
            v[M_PIECES],
            v[M_PIECE_BYTES] / 1e6,
            v[M_PLANS],
            today_per_copy * v[M_PIECES] / 1e6,
            v[M_NEAR],
            v[M_NEAR_BYTES] / 1e3,
            v[M_CLOSE],
            v[M_CLOSE_BYTES] / 1e6,
            m(M_REPORT_NS),
            v[M_CHECK_SENDS],
            v[M_CHECK + 4],
            v[M_CHECK + 5] / 1e6,
            v[M_CHECK],
            v[M_CHECK + 1],
            v[M_CHECK + 2],
            v[M_CHECK + 3],
            m(M_CHECK_NS),
        ));
    }
    s
}

fn mean(rows: &[[u64; N]]) -> [f64; N] {
    let n = rows.len().max(1) as f64;
    std::array::from_fn(|i| rows.iter().map(|r| r[i] as f64).sum::<f64>() / n)
}

impl Report {
    fn add(&mut self, row: [u64; N]) {
        let at = Instant::now();
        let since = *self.since.get_or_insert(at);
        self.frames += 1;
        for (t, v) in self.total.iter_mut().zip(row) {
            *t += v;
        }
        let submit = ms(row[WALL_ECL] + row[WALL_PRESENT]);
        if on() && self.recent.len() >= RUNNING / 2 {
            let mut r: Vec<f64> = self.recent.iter().copied().collect();
            r.sort_unstable_by(f64::total_cmp);
            let median = r[r.len() / 2];
            if submit >= median + LATE_MS {
                self.late_seen += 1;
                self.late_total += 1;
                if self.late_said < LATE_LINES {
                    self.late_said += 1;
                    let v: [f64; N] = row.map(|x| x as f64);
                    tracing::info!(
                        "LARP_SUBMIT_PHASES: late submit frame: {submit:.2} ms against the median {median:.2} of the {} before: {}",
                        self.recent.len(),
                        body(&v)
                    );
                }
            }
        }
        if on() {
            self.recent.push_back(submit);
            if self.recent.len() > RUNNING {
                self.recent.pop_front();
            }
        }
        self.rows.push(row);
        if at - since >= std::time::Duration::from_secs(5) {
            let mut s: Vec<f64> = self.rows.iter().map(|r| ms(r[WALL_ECL] + r[WALL_PRESENT])).collect();
            s.sort_unstable_by(f64::total_cmp);
            let median = s[s.len() / 2];
            tracing::info!(
                "LARP_SUBMIT_PHASES / LARP_HEAP_FEED_CUT / LARP_FEED_MERGE per frame over {} frames (submit time median {median:.2} ms; late \
                 submit frames {}, said {}): {}",
                self.rows.len(),
                self.late_seen,
                self.late_said,
                body(&mean(&self.rows))
            );
            self.rows.clear();
            self.since = Some(at);
            self.late_said = 0;
            self.late_seen = 0;
        }
    }
}

fn at_exit() {
    let r = report().lock().unwrap_or_else(|e| e.into_inner());
    if r.frames == 0 {
        return;
    }
    let n = r.frames as f64;
    let v: [f64; N] = std::array::from_fn(|i| r.total[i] as f64 / n);
    tracing::info!(
        "LARP_SUBMIT_PHASES / LARP_HEAP_FEED_CUT / LARP_FEED_MERGE summary at exit, per frame over {} frames (late submit frames {}): {}",
        r.frames,
        r.late_total,
        body(&v)
    );
}
