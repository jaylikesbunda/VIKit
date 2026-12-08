//! `LARP_CARD_FRAME_MS=report`: the card's own time for each game frame,
//! as frame CSV columns (`crate::host` `frame_log`, [`HEADER`]) and a 5 s
//! INFO line. Unset: nothing here runs (one cached load in
//! `crate::cardzones`' gates).
//!
//! From the card's timestamps (`crate::cardzones`, light mode: with this
//! switch alone a list takes two, at its first marked work, a draw,
//! dispatch or work of the layer's own, and at its close, read back with
//! the list as the profiler's are): each list that lands is tagged with the
//! frame (`crate::frame::current`) at its close. A frame's figures are
//! final when the graphics queue lands a list of a later frame.
//!
//! - `card_frame_ms`: the graphics queue, first timestamp of the frame's
//!   first list to the last of its last.
//! - `card_busy_ms`: of that, the time inside the frame's lists (their
//!   union); `card_idle_ms` the rest (the queue between two of the frame's
//!   lists: lists with no timestamp, the layer's own sends, waits for the
//!   other queue or the copy queue, nothing sent).
//! - `card_gap_ms`: the end of the frame before's last list to the start
//!   of this frame's first: the card waiting for the frame's work.
//! - `card_compute_ms`: the compute queue's lists of the frame, summed (they
//!   run beside the graphics queue).
//! - `card_lists`: lists with timestamps of the frame, both queues.
//! - `card_frame_lag`: how many frames the frame is behind the one begun at
//!   the present whose row carries it (the card runs behind; one row per
//!   present carries the oldest final frame not yet written).
//!
//! Not seen: lists of a submission waited for at once (they land nothing,
//! `crate::cardzones`), lists with no marked work, the copy queue (it takes
//! no timestamps). The marks are the first work of a list, so what a list
//! records before it (barriers, clears) is in the time before.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

/// Whether the switch is on; read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let text = std::env::var("LARP_CARD_FRAME_MS").unwrap_or_default().trim().to_ascii_lowercase();
        match text.as_str() {
            "" | "0" | "off" => false,
            "report" => {
                tracing::info!(
                    "LARP_CARD_FRAME_MS=report: the card's time per game frame from two timestamps a list (first marked \
                     work, close), frame CSV columns card_frame_ms,card_busy_ms,card_idle_ms,card_gap_ms,card_compute_ms,\
                     card_lists,card_frame_lag after the last ones, an INFO line every 5 s; no change of behaviour"
                );
                crate::stall::on_exit(|| line(true));
                let spawned = std::thread::Builder::new().name("larp-cardframe-report".into()).spawn(|| {
                    loop {
                        std::thread::sleep(Duration::from_secs(5));
                        line(false);
                    }
                });
                if let Err(e) = spawned {
                    tracing::warn!(error = %e, "LARP_CARD_FRAME_MS: the report thread was not started (line at exit only)");
                }
                true
            }
            other => {
                tracing::warn!("LARP_CARD_FRAME_MS: {other:?} is not report; off");
                false
            }
        }
    })
}

/// The CSV header of the columns, after the last columns the file has.
pub(crate) const HEADER: &str = ",card_frame_ms,card_busy_ms,card_idle_ms,card_gap_ms,card_compute_ms,card_lists,card_frame_lag";
/// The number of those columns.
pub(crate) const COLUMNS: usize = 7;

/// A frame's lists so far: graphics spans (start, end ticks), compute
/// ticks, lists.
#[derive(Default)]
struct Open {
    spans: Vec<(u64, u64)>,
    compute: u64,
    lists: u32,
}

/// A final frame's figures, ms.
#[derive(Clone, Copy)]
struct Done {
    frame: u64,
    span: f32,
    busy: f32,
    gap: f32,
    compute: f32,
    lists: u32,
}

#[derive(Default)]
struct State {
    open: BTreeMap<u64, Open>,
    /// The graphics queue's last list end of the last final frame (0: none).
    prev_end: u64,
    /// The newest final frame.
    last_final: u64,
    /// Final frames not yet written to a row, oldest first.
    done: VecDeque<Done>,
    /// The 5 s window's final frames.
    window: Vec<Done>,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);
/// Lists that landed for a frame already final; final frames no row
/// carried (more than [`BACKLOG`] waiting); lists landed in all.
static LATE: AtomicU64 = AtomicU64::new(0);
static UNWRITTEN: AtomicU64 = AtomicU64::new(0);
static LISTS: AtomicU64 = AtomicU64::new(0);
const BACKLOG: usize = 16;

/// The timestamp frequency of host queue `queue`, ticks a second (asked once).
fn hz(queue: usize) -> f64 {
    static HZ: [OnceLock<f64>; 2] = [const { OnceLock::new() }; 2];
    *HZ[queue.min(1)].get_or_init(|| {
        crate::host::host().and_then(|h| h.queue_clock(queue)).map_or(0.0, |(_, hz)| hz as f64)
    })
}

/// A list of frame `frame` ran on host queue `queue` from tick `start` to
/// tick `end` (`crate::cardzones`, at its landing).
pub(crate) fn landed(queue: usize, frame: u64, start: u64, end: u64) {
    if end < start || frame == 0 {
        return;
    }
    LISTS.fetch_add(1, Relaxed);
    let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let s = state.get_or_insert_with(State::default);
    if frame <= s.last_final {
        LATE.fetch_add(1, Relaxed);
        return;
    }
    let graphics = queue == crate::queues::GRAPHICS;
    let o = s.open.entry(frame).or_default();
    o.lists += 1;
    if graphics {
        o.spans.push((start, end));
    } else {
        o.compute += end - start;
    }
    if !graphics {
        return;
    }
    // The graphics queue runs in order: every frame before this one is final.
    let ms = 1e3 / hz(crate::queues::GRAPHICS).max(1.0);
    let ms_compute = 1e3 / hz(crate::queues::COMPUTE).max(1.0);
    while let Some((&f, _)) = s.open.first_key_value() {
        if f >= frame {
            break;
        }
        let Some((f, mut o)) = s.open.pop_first() else { break };
        s.last_final = f;
        if o.spans.is_empty() {
            // Compute lists only: no graphics span to measure.
            continue;
        }
        o.spans.sort_unstable();
        let first = o.spans[0].0;
        let last = o.spans.iter().map(|x| x.1).max().unwrap_or(first);
        let mut busy = 0u64;
        let (mut at, mut to) = o.spans[0];
        for &(a, b) in &o.spans[1..] {
            if a > to {
                busy += to - at;
                (at, to) = (a, b);
            } else {
                to = to.max(b);
            }
        }
        busy += to - at;
        let gap = if s.prev_end == 0 { f64::NAN } else { (first as f64 - s.prev_end as f64) * ms };
        s.prev_end = last;
        let d = Done {
            frame: f,
            span: ((last - first) as f64 * ms) as f32,
            busy: (busy as f64 * ms) as f32,
            gap: gap as f32,
            compute: (o.compute as f64 * ms_compute) as f32,
            lists: o.lists,
        };
        if s.done.len() >= BACKLOG {
            s.done.pop_front();
            UNWRITTEN.fetch_add(1, Relaxed);
        }
        s.done.push_back(d);
        s.window.push(d);
    }
}

/// At a present: the oldest final frame not yet written (NaN where none);
/// `None` with the switch off.
pub(crate) fn columns() -> Option<[f32; COLUMNS]> {
    if !on() {
        return None;
    }
    let d = STATE.lock().unwrap_or_else(|e| e.into_inner()).as_mut().and_then(|s| s.done.pop_front());
    Some(match d {
        Some(d) => [
            d.span,
            d.busy,
            d.span - d.busy,
            d.gap,
            d.compute,
            d.lists as f32,
            crate::frame::current().saturating_sub(d.frame) as f32,
        ],
        None => [f32::NAN; COLUMNS],
    })
}

/// The 5 s line (or the totals' part at exit): medians of the window's
/// final frames.
fn line(exit: bool) {
    let mut w = {
        let mut state = STATE.lock().unwrap_or_else(|e| e.into_inner());
        state.as_mut().map(|s| std::mem::take(&mut s.window)).unwrap_or_default()
    };
    if w.is_empty() {
        tracing::info!(
            "card frame time (LARP_CARD_FRAME_MS){}: no frame final; lists landed {}, late {}",
            if exit { " at exit" } else { "" },
            LISTS.load(Relaxed),
            LATE.load(Relaxed)
        );
        return;
    }
    let n = w.len();
    let median = |f: fn(&Done) -> f32| {
        let mut v: Vec<f32> = w.iter().map(f).filter(|x| x.is_finite()).collect();
        v.sort_unstable_by(f32::total_cmp);
        let at = |q: f64| v.get(((v.len().max(1) - 1) as f64 * q).round() as usize).copied().unwrap_or(f32::NAN);
        (at(0.5), at(0.99))
    };
    let span = median(|d| d.span);
    let busy = median(|d| d.busy);
    let idle = median(|d| d.span - d.busy);
    let gap = median(|d| d.gap);
    let compute = median(|d| d.compute);
    let lists = median(|d| d.lists as f32);
    w.clear();
    tracing::info!(
        "card frame time (LARP_CARD_FRAME_MS){}: {n} frames final; median (99th) card frame {:.2} ({:.2}) ms, busy {:.2} \
         ({:.2}), idle inside the frame {:.2} ({:.2}), gap before the frame {:.2} ({:.2}), compute queue {:.2} ({:.2}); \
         lists with timestamps a frame {:.0}; since the start: lists landed {}, landed after their frame was final {}, \
         final frames no row carried {}",
        if exit { " at exit, the last window" } else { "" },
        span.0,
        span.1,
        busy.0,
        busy.1,
        idle.0,
        idle.1,
        gap.0,
        gap.1,
        compute.0,
        compute.1,
        lists.0,
        LISTS.load(Relaxed),
        LATE.load(Relaxed),
        UNWRITTEN.load(Relaxed),
    );
}
