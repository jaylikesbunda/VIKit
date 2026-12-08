//! `LARP_SWEEP` (off by default): the sweep of idle host objects without the
//! forced settle every [`super::SWEEP_SETTLE_MS`].
//!
//! With the present sent ahead, a moment with nothing in the air is made for
//! the sweep: one submission waits until every flight has landed, card work
//! and copy-back included. The sweep's parts already let go only of what no
//! list holds (a list in the air keeps what it names until it is reset) and
//! drop it through [`super::retire`], which waits for the submissions started
//! when it was let go. So the sweep can run behind flights and let the
//! finished count free what it let go.
//!
//! - off (unset): as without the switch; two relaxed loads added (in
//!   `retire` and `bury`) and the mode read once.
//! - `report`: unchanged behaviour. Each forced settle is timed (count, mean,
//!   longest, ms a frame), with the flights in the air when it began; what
//!   the old sweep then lets go is split by whether a flight in the air named
//!   it before the settle: `would_retire` (a sweep behind the flights would
//!   have let it go at the same moment) or `would_wait` (it would have waited
//!   for a later sweep) [estimate: the names are what the flights' lists and
//!   notes hold, looked at under the line's lock].
//! - `verify`: at each forced settle the new sweep decides first, with the
//!   flights in the air (the windows it lets go are held, not dropped); then
//!   the old path acts: the settle, the drop of what was decided, and a pass
//!   of the old sweep for what only it lets go. Must be zero:
//!   `sweep_freed_while_referenced` (the new sweep let go of a window a
//!   flight in the air names, or one held by more than the table),
//!   `sweep_used_after_handoff` (a window let go was held again by the time
//!   it was dropped), `sweep_leak` (the old sweep let go of a window the new
//!   one skipped with no flight naming it, the clock unchanged and no landing
//!   under way; otherwise it counts as `old_only_unsure`).
//! - `1`: no forced settle; the sweep runs at every submission behind its own
//!   gates (as it does with nothing in the air). What it lets go is dropped
//!   once the submissions started then, plus `LARP_BURY_LAG` more (default
//!   64; for work recorded and held at queue waits, not yet started), have
//!   finished. Must be zero: `sweep_freed_while_referenced` (at the decision
//!   or at the drop), `sweep_used_after_handoff`, `sweep_never_freed` (held
//!   past twice the lag after its submissions finished), and a memory line.
//!
//! Every 10 s a line for the last interval and a `sweep summary` line since
//! the start (the last one in a log stands as the exit summary: the process
//! ends by TerminateProcess in larp-hle, past any hook of this crate).

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use windows::core::Interface;

use crate::shadow::Shadow;

pub(super) const OFF: u8 = 0;
pub(super) const REPORT: u8 = 1;
pub(super) const VERIFY: u8 = 2;
pub(super) const LIVE: u8 = 3;

/// The switch's value, read once.
pub(super) fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let v = std::env::var("LARP_SWEEP").unwrap_or_default();
        let m = match v.trim() {
            "" | "0" => OFF,
            "report" => REPORT,
            "verify" => VERIFY,
            "1" => LIVE,
            other => {
                tracing::warn!(value = other, "LARP_SWEEP: report, verify or 1; anything else is off");
                OFF
            }
        };
        if m != OFF {
            FIRST_FRAME.store(crate::frame::current(), Relaxed);
            crate::stall::on_exit(at_exit);
            tracing::info!(
                mode = name(m),
                settle_every_ms = super::SWEEP_SETTLE_MS,
                bury_lag = lag(),
                "sweep: {}",
                match m {
                    REPORT => "forced settles timed, behaviour unchanged",
                    VERIFY => "the new sweep decides behind the flights, the forced settle still acts",
                    _ => "no forced settle; what the sweep lets go waits for the finished count",
                }
            );
        }
        m
    })
}

fn name(m: u8) -> &'static str {
    match m {
        REPORT => "report",
        VERIFY => "verify",
        LIVE => "1",
        _ => "off",
    }
}

/// `LARP_BURY_LAG`: submissions beyond those started that what the sweep
/// lets go waits for, under `1`.
fn lag() -> u64 {
    static LAG: OnceLock<u64> = OnceLock::new();
    *LAG.get_or_init(|| std::env::var("LARP_BURY_LAG").ok().and_then(|v| v.trim().parse().ok()).unwrap_or(64))
}

// The counters, since the start.
const FORCED: usize = 0;
const SETTLE_US: usize = 1;
const FLIGHTS_AT_SETTLE: usize = 2;
const WOULD_RETIRE: usize = 3;
const WOULD_WAIT: usize = 4;
const OTHER: usize = 5;
const DECIDED: usize = 6;
const DECIDED_BYTES: usize = 7;
const OLD_ONLY_DEFERRED: usize = 8;
const OLD_ONLY_UNSURE: usize = 9;
const FREED_WHILE_REF: usize = 10;
const USED_AFTER_HANDOFF: usize = 11;
const LEAK: usize = 12;
const SWEEPS: usize = 13;
const SWEEP_US: usize = 14;
const LET_GO: usize = 15;
const LET_GO_BYTES: usize = 16;
const FREED: usize = 17;
const UNLOOKED: usize = 18;
const N: usize = 19;

static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// The longest settle and sweep (us): since the last line, and since the start.
static MAX_NOW: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static MAX_ALL: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The highest `sweep_never_freed` seen at a line.
static NEVER_FREED_MAX: AtomicU64 = AtomicU64::new(0);
static FIRST_FRAME: AtomicU64 = AtomicU64::new(0);

fn add(i: usize, n: u64) {
    TOTAL[i].fetch_add(n, Relaxed);
}

fn longest(i: usize, us: u64) {
    MAX_NOW[i].fetch_max(us, Relaxed);
    MAX_ALL[i].fetch_max(us, Relaxed);
}

/// Says a must-be-zero event, the first few times.
fn said(counter: &str, what: std::fmt::Arguments) {
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 40 {
        tracing::warn!("sweep (LARP_SWEEP={}): {counter}: {what}", name(mode()));
    }
}

// What a pass of the sweep handed to `retire` on this thread.

const NONE: u8 = 0;
/// Looked at and passed on to `retire` as without the switch.
const COUNT: u8 = 1;
/// Kept here, not retired.
const HOLD: u8 = 2;

/// An object a sweep let go, as it was when it was let go.
struct Taken {
    object: Option<super::Retired>,
    /// A host copy of title memory (`Arc<Shadow>`): its pointer, its
    /// buffer's, the buffer's `IUnknown`; 0 for anything else.
    shadow: usize,
    buffer: usize,
    unknown: usize,
    bytes: u64,
    /// Held by nothing else when let go (the copy's count and its buffer's).
    alone: bool,
}

thread_local! {
    static CAPTURE: Cell<u8> = const { Cell::new(NONE) };
    static TAKEN: RefCell<Vec<Taken>> = const { RefCell::new(Vec::new()) };
}
/// Threads in a pass: none, and `retire` looks no further.
static ARMED: AtomicUsize = AtomicUsize::new(0);

/// From [`super::retire`]: `object` back if it is to be retired as usual,
/// `None` if a pass of the sweep on this thread keeps it.
pub(super) fn taken<T: 'static>(object: T) -> Option<T> {
    if ARMED.load(Relaxed) == 0 {
        return Some(object);
    }
    let how = CAPTURE.with(Cell::get);
    if how == NONE {
        return Some(object);
    }
    let mut seen = look(&object);
    if how == HOLD {
        seen.object = Some(super::Retired(Box::new(object)));
        TAKEN.with(|t| t.borrow_mut().push(seen));
        return None;
    }
    TAKEN.with(|t| t.borrow_mut().push(seen));
    Some(object)
}

/// Whether only the table held the copy and only the copy its buffer.
fn alone(s: &Arc<Shadow>) -> bool {
    Arc::strong_count(s) == 1 && super::references(&s.buffer) == 1
}

/// The pointers a flight or list may name a copy by: the copy, its
/// buffer, the buffer's `IUnknown`.
fn pointers(s: &Arc<Shadow>) -> [usize; 3] {
    let unknown = s.buffer.cast::<windows::core::IUnknown>().map_or(0, |u| u.as_raw() as usize);
    [Arc::as_ptr(s) as usize, s.buffer.as_raw() as usize, unknown]
}

fn look<T: 'static>(object: &T) -> Taken {
    let any: &dyn std::any::Any = object;
    match any.downcast_ref::<Arc<Shadow>>() {
        Some(s) => {
            let alone = alone(s);
            let [shadow, buffer, unknown] = pointers(s);
            // SAFETY: a plain query of a live buffer.
            let bytes = unsafe { s.buffer.GetDesc() }.Width;
            Taken { object: None, shadow, buffer, unknown, bytes, alone }
        }
        None => Taken { object: None, shadow: 0, buffer: 0, unknown: 0, bytes: 0, alone: true },
    }
}

/// Runs `f` with this thread's retirements looked at (`how`), and returns
/// what it let go.
fn pass(how: u8, f: impl FnOnce()) -> Vec<Taken> {
    ARMED.fetch_add(1, Relaxed);
    CAPTURE.with(|c| c.set(how));
    f();
    CAPTURE.with(|c| c.set(NONE));
    ARMED.fetch_sub(1, Relaxed);
    TAKEN.with(|t| std::mem::take(&mut *t.borrow_mut()))
}

/// What the flights in the air, and the landed lists not yet reset, name:
/// the copies they declare and close, the copies and objects their touches
/// note, and what their lists hold.
struct Names {
    set: HashSet<usize>,
    /// Flights in the air.
    flights: u64,
    /// The relay was landing flights (out of the line, not yet landed: not
    /// in `set`).
    landing: bool,
}

impl Names {
    fn now() -> Names {
        let mut set = HashSet::new();
        let mut unlooked = 0u64;
        let (flights, landing) = {
            let line = super::line();
            let mut flights = 0;
            for item in &line.line {
                let super::Late::Run(flight) = item else { continue };
                flights += 1;
                set.extend(flight.back.iter().map(|(s, _)| Arc::as_ptr(s) as usize));
                for (copy, _, from) in &flight.closed {
                    set.insert(Arc::as_ptr(copy) as usize);
                    set.insert(Arc::as_ptr(from) as usize);
                }
                if let Some(touch) = &flight.touch {
                    set.extend(touch.reads.keys().copied());
                    set.extend(touch.writes.keys().copied());
                    set.extend(touch.steps.keys().copied());
                    set.extend(touch.held.iter().copied());
                    set.extend(touch.card.iter().copied());
                    set.extend(touch.fills.iter().copied());
                }
                for list in &flight.lists {
                    unlooked += list_names(list.host(), &mut set);
                }
            }
            for (_, lists, _) in &line.landed {
                for list in lists {
                    unlooked += list_names(list.host(), &mut set);
                }
            }
            set.extend(line.by_copy.iter().map(|&(owner, _, _)| owner));
            (flights, line.settling)
        };
        set.remove(&0);
        if unlooked > 0 {
            add(UNLOOKED, unlooked);
        }
        Names { set, flights, landing }
    }

    fn named(&self, pointers: [usize; 3]) -> bool {
        pointers[0] != 0 && pointers.iter().any(|p| *p != 0 && self.set.contains(p))
    }

    fn names(&self, t: &Taken) -> bool {
        self.named([t.shadow, t.buffer, t.unknown])
    }
}

/// What a list holds, into `set`; 1 if its state was busy (not looked at).
fn list_names(list: &super::HostList, set: &mut HashSet<usize>) -> u64 {
    let Ok(d) = list.deferred.try_lock() else { return 1 };
    set.extend(d.copies_held.keys().copied());
    set.extend(d.kept_ids.iter().copied());
    set.extend(d.readbacks.iter().map(|(s, _, _, _)| Arc::as_ptr(s) as usize));
    0
}

/// A forced settle under `report` or `verify`, from before it to after.
pub(super) struct Forced {
    mode: u8,
    names: Names,
    moment: u64,
    /// `verify`: what the new sweep let go before the settle, held.
    decided: Vec<Taken>,
}

/// Before a forced settle: `None` but under `report` and `verify`. Under
/// `verify` the new sweep decides here, with the flights in the air.
pub(super) fn forced_begins(mode: u8) -> Option<Forced> {
    if mode != REPORT && mode != VERIFY {
        return None;
    }
    let names = Names::now();
    let moment = super::moment();
    let mut decided = Vec::new();
    if mode == VERIFY {
        decided = pass(HOLD, crate::shadow::let_go_idle);
        for t in &decided {
            add(DECIDED, 1);
            add(DECIDED_BYTES, t.bytes);
            if t.shadow != 0 && (!t.alone || names.names(t)) {
                add(FREED_WHILE_REF, 1);
                said(
                    "sweep_freed_while_referenced",
                    format_args!(
                        "a window of {} KiB let go with {} flights in the air: held by others {}, named by a flight {}",
                        t.bytes >> 10,
                        names.flights,
                        !t.alone,
                        names.names(t)
                    ),
                );
            }
        }
    }
    Some(Forced { mode, names, moment, decided })
}

/// After the forced settle of `forced`, which took `settled`: the old
/// sweep, looked at.
pub(super) fn forced_settled(forced: Forced, settled: Duration) {
    let us = settled.as_micros().min(u128::from(u64::MAX)) as u64;
    add(FORCED, 1);
    add(SETTLE_US, us);
    add(FLIGHTS_AT_SETTLE, forced.names.flights);
    longest(0, us);
    if forced.mode == REPORT {
        for t in pass(COUNT, super::sweep) {
            add(
                match (t.shadow != 0, forced.names.names(&t)) {
                    (false, _) => OTHER,
                    (true, false) => WOULD_RETIRE,
                    (true, true) => WOULD_WAIT,
                },
                1,
            );
        }
        return;
    }
    // `verify`: the old path acts. Nothing is in the air: what the new
    // sweep let go is dropped as the old sweep's would be.
    for t in forced.decided {
        let Some(object) = t.object else { continue };
        if let Some(s) = object.0.downcast_ref::<Arc<Shadow>>()
            && !alone(s)
        {
            add(USED_AFTER_HANDOFF, 1);
            said("sweep_used_after_handoff", format_args!("a window of {} KiB was held again after it was let go", t.bytes >> 10));
        }
        super::retire(object);
    }
    // What only the old sweep lets go, with nothing in the air.
    let moved = super::moment() != forced.moment;
    for t in pass(COUNT, crate::shadow::let_go_idle) {
        if t.shadow == 0 {
            continue;
        }
        if forced.names.names(&t) {
            add(OLD_ONLY_DEFERRED, 1);
        } else if moved || forced.names.landing {
            add(OLD_ONLY_UNSURE, 1);
        } else {
            add(LEAK, 1);
            said(
                "sweep_leak",
                format_args!("the old sweep let go of a window of {} KiB the new one skipped, named by no flight", t.bytes >> 10),
            );
        }
    }
    super::sweep();
}

/// An object the sweep let go under `1`, until the submission `tag` has
/// finished.
struct Penned {
    tag: u64,
    object: super::Retired,
    bytes: u64,
}

static PEN: Mutex<Vec<Penned>> = Mutex::new(Vec::new());
static PEN_LEN: AtomicUsize = AtomicUsize::new(0);

/// `1`: the sweep, with flights in the air or not, at every submission
/// (its parts keep their own gates).
pub(super) fn live_sweep() {
    let at = std::time::Instant::now();
    let taken = pass(HOLD, super::sweep);
    let us = at.elapsed().as_micros().min(u128::from(u64::MAX)) as u64;
    add(SWEEPS, 1);
    add(SWEEP_US, us);
    longest(1, us);
    if taken.is_empty() {
        return;
    }
    let names = taken.iter().any(|t| t.shadow != 0).then(Names::now);
    let tag = super::STARTED.load(std::sync::atomic::Ordering::Acquire) + lag();
    let mut pen = PEN.lock().unwrap_or_else(|e| e.into_inner());
    for mut t in taken {
        add(LET_GO, 1);
        add(LET_GO_BYTES, t.bytes);
        if t.shadow != 0 && (!t.alone || names.as_ref().is_some_and(|n| n.names(&t))) {
            add(FREED_WHILE_REF, 1);
            said(
                "sweep_freed_while_referenced",
                format_args!("a window of {} KiB let go while held by others ({}) or named by a flight in the air", t.bytes >> 10, !t.alone),
            );
        }
        if let Some(object) = t.object.take() {
            pen.push(Penned { tag, object, bytes: t.bytes });
        }
    }
    PEN_LEN.store(pen.len(), Relaxed);
}

/// From [`super::bury`]: drops what the sweep let go under `1` whose
/// submissions have finished, looked at once more.
pub(super) fn bury(finished: u64) {
    if PEN_LEN.load(Relaxed) == 0 {
        return;
    }
    let due: Vec<Penned> = {
        let mut pen = PEN.lock().unwrap_or_else(|e| e.into_inner());
        let (due, keep) = std::mem::take(&mut *pen).into_iter().partition(|p| p.tag <= finished);
        *pen = keep;
        PEN_LEN.store(pen.len(), Relaxed);
        due
    };
    if due.is_empty() {
        return;
    }
    let names = due.iter().any(|p| p.object.0.is::<Arc<Shadow>>()).then(Names::now);
    for p in due {
        if let Some(s) = p.object.0.downcast_ref::<Arc<Shadow>>() {
            if !alone(s) {
                add(USED_AFTER_HANDOFF, 1);
                said("sweep_used_after_handoff", format_args!("a window of {} KiB was held again after it was let go", p.bytes >> 10));
            }
            if names.as_ref().is_some_and(|n| n.named(pointers(s))) {
                add(FREED_WHILE_REF, 1);
                said(
                    "sweep_freed_while_referenced",
                    format_args!("a window of {} KiB dropped while a flight in the air names it", p.bytes >> 10),
                );
            }
        }
        add(FREED, 1);
        drop(p);
    }
}

/// The interval's line, the summary line and (under `1`) the memory line,
/// every 10 s. Called at each submission with the switch on.
pub(super) fn line_due() {
    static LINE_MS: AtomicU64 = AtomicU64::new(0);
    static SHOWN: Mutex<([u64; N], u64, u64)> = Mutex::new(([0; N], 0, 0));
    let now = super::now_ms();
    let last = LINE_MS.load(Relaxed);
    if now < last + 10_000 || LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let mode = mode();
    let total: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    let frame = crate::frame::current();
    let (d, frames, secs) = {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let d: [u64; N] = std::array::from_fn(|i| total[i].saturating_sub(shown.0[i]));
        let since = if shown.2 == 0 { FIRST_FRAME.load(Relaxed) } else { shown.1 };
        let secs = (if shown.2 == 0 { now } else { now.saturating_sub(shown.2) }) as f64 / 1e3;
        *shown = (total, frame, now.max(1));
        (d, frame.saturating_sub(since).max(1) as f64, secs)
    };
    let max_now = [MAX_NOW[0].swap(0, Relaxed), MAX_NOW[1].swap(0, Relaxed)];
    let ms = |us: u64| us as f64 / 1e3;
    let mean = |us: u64, n: u64| if n == 0 { 0.0 } else { us as f64 / 1e3 / n as f64 };
    let mb = |b: u64| b as f64 / (1 << 20) as f64;
    // The pen (under `1`): its objects, bytes, and those overdue.
    let (pen_n, pen_bytes, never_freed) = {
        let finished = super::FINISHED.load(Relaxed);
        let slack = 2 * lag().max(8);
        let pen = PEN.lock().unwrap_or_else(|e| e.into_inner());
        (
            pen.len() as u64,
            pen.iter().map(|p| p.bytes).sum::<u64>(),
            pen.iter().filter(|p| p.tag + slack <= finished).count() as u64,
        )
    };
    NEVER_FREED_MAX.fetch_max(never_freed, Relaxed);
    match mode {
        REPORT => tracing::info!(
            "sweep (LARP_SWEEP=report) last {secs:.0} s: forced_settles={} settle_mean_ms={:.2} settle_max_ms={:.2} \
             settle_ms_per_frame={:.3} frames={frames:.0} flights_at_settle_mean={:.1}; after the settles the old sweep let go \
             would_retire={} would_wait={} other_retired={} (windows by whether a flight in the air named them before the \
             settle, estimate) lists_unlooked={}",
            d[FORCED],
            mean(d[SETTLE_US], d[FORCED]),
            ms(max_now[0]),
            ms(d[SETTLE_US]) / frames,
            if d[FORCED] == 0 { 0.0 } else { d[FLIGHTS_AT_SETTLE] as f64 / d[FORCED] as f64 },
            d[WOULD_RETIRE],
            d[WOULD_WAIT],
            d[OTHER],
            d[UNLOOKED],
        ),
        VERIFY => tracing::info!(
            "sweep (LARP_SWEEP=verify) last {secs:.0} s: forced_settles={} settle_mean_ms={:.2} settle_max_ms={:.2} \
             settle_ms_per_frame={:.3} frames={frames:.0} decided={} decided_mb={:.1} old_only_deferred={} old_only_unsure={} \
             lists_unlooked={}; must be zero: sweep_freed_while_referenced={} sweep_used_after_handoff={} sweep_leak={}",
            d[FORCED],
            mean(d[SETTLE_US], d[FORCED]),
            ms(max_now[0]),
            ms(d[SETTLE_US]) / frames,
            d[DECIDED],
            mb(d[DECIDED_BYTES]),
            d[OLD_ONLY_DEFERRED],
            d[OLD_ONLY_UNSURE],
            d[UNLOOKED],
            d[FREED_WHILE_REF],
            d[USED_AFTER_HANDOFF],
            d[LEAK],
        ),
        _ => {
            tracing::info!(
                "sweep (LARP_SWEEP=1) last {secs:.0} s: forced_settles=0 sweeps={} sweep_ms_per_frame={:.3} sweep_max_ms={:.2} \
                 frames={frames:.0} let_go={} let_go_mb={:.1} freed={} pen={pen_n} pen_mb={:.1} bury_lag={} lists_unlooked={}; \
                 must be zero: sweep_freed_while_referenced={} sweep_used_after_handoff={} sweep_never_freed={never_freed}",
                d[SWEEPS],
                ms(d[SWEEP_US]) / frames,
                ms(max_now[1]),
                d[LET_GO],
                mb(d[LET_GO_BYTES]),
                d[FREED],
                mb(pen_bytes),
                lag(),
                d[UNLOOKED],
                d[FREED_WHILE_REF],
                d[USED_AFTER_HANDOFF],
            );
            let retired_waiting = super::RETIRED.lock().unwrap_or_else(|e| e.into_inner()).len();
            tracing::info!(
                "sweep memory (LARP_SWEEP=1): private_resident_mb={:.0} pen={pen_n} pen_mb={:.1} retired_waiting={retired_waiting} \
                 let_go_total={} let_go_total_mb={:.1} freed_total={} started={} finished={}",
                mb(super::private_resident()),
                mb(pen_bytes),
                total[LET_GO],
                mb(total[LET_GO_BYTES]),
                total[FREED],
                super::STARTED.load(Relaxed),
                super::FINISHED.load(Relaxed),
            );
        }
    }
    summary_line("");
}

/// The end-of-run summary (`crate::stall::exit_summaries`, registered when
/// the switch is on): the `sweep summary` line once more, at exit.
fn at_exit() {
    summary_line(" (at exit)");
}

/// The `sweep summary (LARP_SWEEP=x) since start` line; `when` follows
/// `since start`.
fn summary_line(when: &str) {
    let mode = mode();
    let total: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    let frame = crate::frame::current();
    let ms = |us: u64| us as f64 / 1e3;
    let mean = |us: u64, n: u64| if n == 0 { 0.0 } else { us as f64 / 1e3 / n as f64 };
    let all_frames = frame.saturating_sub(FIRST_FRAME.load(Relaxed)).max(1) as f64;
    tracing::info!(
        "sweep summary (LARP_SWEEP={}) since start{when}:forced_settles={} settle_total_ms={:.1} settle_mean_ms={:.2} \
         settle_max_ms={:.2} settle_ms_per_frame={:.3} frames={all_frames:.0} would_retire={} would_wait={} other_retired={} \
         decided={} old_only_deferred={} old_only_unsure={} sweeps={} sweep_total_ms={:.1} sweep_max_ms={:.2} let_go={} \
         freed={} lists_unlooked={}; must be zero: sweep_freed_while_referenced={} sweep_used_after_handoff={} sweep_leak={} \
         sweep_never_freed_max={}",
        name(mode),
        total[FORCED],
        ms(total[SETTLE_US]),
        mean(total[SETTLE_US], total[FORCED]),
        ms(MAX_ALL[0].load(Relaxed)),
        ms(total[SETTLE_US]) / all_frames,
        total[WOULD_RETIRE],
        total[WOULD_WAIT],
        total[OTHER],
        total[DECIDED],
        total[OLD_ONLY_DEFERRED],
        total[OLD_ONLY_UNSURE],
        total[SWEEPS],
        ms(total[SWEEP_US]),
        ms(MAX_ALL[1].load(Relaxed)),
        total[LET_GO],
        total[FREED],
        total[UNLOOKED],
        total[FREED_WHILE_REF],
        total[USED_AFTER_HANDOFF],
        total[LEAK],
        NEVER_FREED_MAX.load(Relaxed),
    );
}
