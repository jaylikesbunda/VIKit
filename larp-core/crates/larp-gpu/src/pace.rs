//! `LARP_PACE_MS=<float>`: a least time between one present and the next,
//! kept by the thread that presents. Unset or 0: nothing is done (one cached
//! load at a present).
//!
//! The title's frame clock catches up after a long frame (an event that has
//! passed returns at once and lateness is not carried), so a long frame is
//! followed by a short one and frame times alternate. A floor under the
//! interval between presents turns that into a flat line.
//!
//! The wait is made where the title calls its present, before the layer
//! begins the present (no lock is held there that a recording or lane thread
//! takes; the thread waits alone): a high-resolution waitable timer until
//! about [`SPIN_US`] before the target, then a spin to it. The time is the
//! monotonic clock's (`Instant`, which is the performance counter on
//! Windows). The interval counts from the moment the last present began
//! (after its own wait), so a steady floor does not drift.
//!
//! The wait of a present is the `pace_wait_ms` column of the frame CSV
//! (`LARP_BENCH_CSV`); a line every 5 s says how many presents waited, the
//! mean and longest wait, and how many came after the floor already.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

/// The timer is set to fire this long before the target; the rest is spun.
const SPIN_US: u64 = 600;

/// The floor, in ns (0: none). Read once.
fn interval_ns() -> u64 {
    static INTERVAL: OnceLock<u64> = OnceLock::new();
    *INTERVAL.get_or_init(|| {
        let Ok(text) = std::env::var("LARP_PACE_MS") else { return 0 };
        match text.trim().parse::<f64>() {
            Ok(ms) if ms.is_finite() && ms > 0.0 && ms <= 1000.0 => {
                tracing::warn!(
                    "LARP_PACE_MS={ms}: a present waits until {ms} ms after the one before (a timer, then a spin for the last {SPIN_US} us)"
                );
                (ms * 1e6) as u64
            }
            Ok(0.0) => 0,
            _ => {
                tracing::warn!("LARP_PACE_MS={text:?}: not a number of milliseconds in (0, 1000]; presents are not paced");
                0
            }
        }
    })
}

/// Whether presents are paced.
pub(crate) fn on() -> bool {
    interval_ns() != 0
}

/// How long to wait (ns) for a present at `now` after one at `last`, to keep
/// `interval` between them: none for the first present, for one already late,
/// and for a clock that reads before `last` (a wrap or a reset).
pub(crate) fn wait_ns(last: Option<u64>, now: u64, interval: u64) -> u64 {
    let Some(last) = last else { return 0 };
    if now < last {
        return 0;
    }
    let target = last.saturating_add(interval);
    target.saturating_sub(now).min(interval)
}

/// Present's own time base: ns since the first present.
fn base() -> Instant {
    static BASE: OnceLock<Instant> = OnceLock::new();
    *BASE.get_or_init(Instant::now)
}

/// ns of the last present's start (0: none yet; times are made 1 or more).
static LAST: AtomicU64 = AtomicU64::new(0);
/// The wait of the present in hand, in us, for the CSV row (taken by [`column`]).
static THIS_US: AtomicU64 = AtomicU64::new(0);
/// Since the last line: presents that waited, their microseconds, the
/// longest, and presents that came late.
static WAITED: AtomicU64 = AtomicU64::new(0);
static WAITED_US: AtomicU64 = AtomicU64::new(0);
static LONGEST_US: AtomicU64 = AtomicU64::new(0);
static LATE: AtomicU64 = AtomicU64::new(0);
/// When the line was last said (ns, as [`LAST`]).
static LINE_AT: AtomicU64 = AtomicU64::new(0);

const LINE_EVERY: Duration = Duration::from_secs(5);

fn now_ns() -> u64 {
    base().elapsed().as_nanos() as u64 + 1
}

thread_local! {
    /// The calling thread's high-resolution timer (null: none could be made).
    static TIMER: std::cell::Cell<(bool, *mut core::ffi::c_void)> = const { std::cell::Cell::new((false, std::ptr::null_mut())) };
}

fn timer() -> *mut core::ffi::c_void {
    use windows_sys::Win32::System::Threading::{CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, TIMER_ALL_ACCESS};
    let (made, handle) = TIMER.get();
    if made {
        return handle;
    }
    // SAFETY: an unnamed timer, no attributes; the handle is the thread's for its life.
    let handle = unsafe { CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS) };
    TIMER.set((true, handle));
    handle
}

/// Waits until `target` (ns): the timer to [`SPIN_US`] before it, then a spin.
fn wait_until(target: u64) {
    let remaining = target.saturating_sub(now_ns());
    let coarse = remaining.saturating_sub(SPIN_US * 1000);
    if coarse > 0 {
        let timer = timer();
        if timer.is_null() {
            // No high-resolution timer: a sleep that leaves a longer spin.
            std::thread::sleep(Duration::from_nanos(coarse.saturating_sub(1_000_000)));
        } else {
            use windows_sys::Win32::System::Threading::{SetWaitableTimer, WaitForSingleObject};
            // Relative, in 100 ns units.
            let due = -((coarse / 100).max(1) as i64);
            // SAFETY: the thread's own timer; no completion routine. The wait is bounded.
            unsafe {
                if SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) != 0 {
                    WaitForSingleObject(timer, (coarse / 1_000_000 + 2) as u32);
                }
            }
        }
    }
    while now_ns() < target {
        std::hint::spin_loop();
    }
}

/// At the title's present, before the layer's own: waits for the floor.
/// Takes no lock; does nothing without `LARP_PACE_MS`.
pub(crate) fn before_present() {
    let interval = interval_ns();
    if interval == 0 {
        return;
    }
    let now = now_ns();
    let last = LAST.load(Relaxed);
    let wait = wait_ns((last != 0).then_some(last), now, interval);
    let mut at = now;
    if wait == 0 {
        if last != 0 {
            LATE.fetch_add(1, Relaxed);
        }
    } else {
        wait_until(now + wait);
        at = now_ns();
        let us = (at - now) / 1000;
        WAITED.fetch_add(1, Relaxed);
        WAITED_US.fetch_add(us, Relaxed);
        LONGEST_US.fetch_max(us, Relaxed);
        THIS_US.store(us, Relaxed);
    }
    LAST.store(at, Relaxed);
    line(at);
}

/// The 5 s line, from the presenting thread.
fn line(at: u64) {
    let last = LINE_AT.load(Relaxed);
    if last == 0 {
        LINE_AT.store(at, Relaxed);
        return;
    }
    if at.saturating_sub(last) < LINE_EVERY.as_nanos() as u64 || LINE_AT.compare_exchange(last, at, Relaxed, Relaxed).is_err() {
        return;
    }
    let waited = WAITED.swap(0, Relaxed);
    let us = WAITED_US.swap(0, Relaxed);
    let longest = LONGEST_US.swap(0, Relaxed);
    let late = LATE.swap(0, Relaxed);
    tracing::info!(
        "pace (LARP_PACE_MS={:.2}): {waited} presents paced, wait mean {:.2} ms, longest {:.2} ms; {late} presents came late (no wait)",
        interval_ns() as f64 / 1e6,
        us as f64 / 1000.0 / waited.max(1) as f64,
        longest as f64 / 1000.0,
    );
}

/// The frame CSV's `pace_wait_ms` header (written only with the switch on).
pub(crate) const HEADER: &str = ",pace_wait_ms";

/// The wait of the present just made, ms (0 for none); `None` without the switch.
pub(crate) fn column() -> Option<f32> {
    on().then(|| THIS_US.swap(0, Relaxed) as f32 / 1000.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    const MS: u64 = 1_000_000;

    #[test]
    fn a_present_before_the_floor_waits_for_the_rest() {
        assert_eq!(wait_ns(Some(100 * MS), 110 * MS, 33 * MS), 23 * MS);
        assert_eq!(wait_ns(Some(100 * MS), 100 * MS, 33 * MS), 33 * MS);
    }

    #[test]
    fn a_late_present_does_not_wait() {
        assert_eq!(wait_ns(Some(100 * MS), 133 * MS, 33 * MS), 0);
        assert_eq!(wait_ns(Some(100 * MS), 200 * MS, 33 * MS), 0);
    }

    #[test]
    fn the_first_present_and_a_clock_that_went_back_do_not_wait() {
        assert_eq!(wait_ns(None, 5 * MS, 33 * MS), 0);
        assert_eq!(wait_ns(Some(100 * MS), 40 * MS, 33 * MS), 0);
        // A last time near the end of the range: no overflow, the wait saturates.
        assert_eq!(wait_ns(Some(u64::MAX - 5), u64::MAX - 4, 33 * MS), 4);
    }

    #[test]
    fn a_wait_is_never_longer_than_the_interval() {
        for now in [0, 50 * MS, 99 * MS, 100 * MS, 120 * MS] {
            assert!(wait_ns(Some(100 * MS), now, 33 * MS) <= 33 * MS);
        }
    }
}
