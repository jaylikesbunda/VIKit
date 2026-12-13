//! `LARP_DRAW_TIMES=report`: where a draw's recording CPU goes.
//!
//! The offline benches price the pieces that can be built without a title
//! (`crate::perdrawbench`); the rest of a draw's cost is in the layer's own
//! per-entry resolve, readiness and bind bookkeeping, which needs the title's
//! memory and resources to run. This module measures those in place: a TSC
//! reading before and after a section, one call in [`SAMPLE`], added to the
//! section's total. The sampling keeps the reading off 63 of every 64 calls,
//! and `report` (or `1`) is off by default, so a run without it behaves as
//! before.
//!
//! The `draw times:` line of the 5 s report carries the sums per frame, in
//! microseconds across all recording threads. `bind` is the whole of
//! `State::bind` and the rest are its parts (and, for an entry, the resolve
//! and readiness of one table entry), so the parts' shares of `bind` are what
//! the note's table quotes.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The sections, in the order the line prints them.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
pub(crate) enum Section {
    /// A whole `State::bind` of a draw or dispatch.
    Bind = 0,
    /// One table entry's resolve and readiness (`State::list_entry`).
    Entry,
    /// One table's list build (`State::stand`).
    Stand,
    /// A stage's tables (`State::stage_lists`).
    Tables,
    /// One root argument sent or found the same (`draw::Sent`).
    Roots,
    /// The vertex and index buffers of a draw (`State::input_buffers`).
    Input,
    /// The render targets and depth of a draw (`State::targets_used`).
    Targets,
    /// A table entry reused from the memo (`LARP_TABLE_REUSE=1`).
    Reuse,
}
const SECTIONS: usize = Section::Reuse as usize + 1;

/// One call in this many is timed.
const SAMPLE: u64 = 64;

fn on() -> bool {
    use std::sync::OnceLock;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let Some(v) = std::env::var_os("LARP_DRAW_TIMES") else { return false };
        let text = v.to_string_lossy();
        match text.trim().to_ascii_lowercase().as_str() {
            "report" | "1" | "on" => {
                tracing::info!("LARP_DRAW_TIMES: draw sections timed, one call in {SAMPLE}; the 5 s line prints them");
                true
            }
            "0" | "off" | "" => false,
            other => {
                tracing::warn!(value = other, "LARP_DRAW_TIMES: not one of report, 1, 0; draw sections are not timed");
                false
            }
        }
    })
}

/// Whether the sections are timed at all (cheap: one atomic load).
#[inline]
pub(crate) fn enabled() -> bool {
    on()
}

fn tsc() -> u64 {
    // SAFETY: reads the counter, no memory.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Whether this call is one the sampler times (a per-thread count per
/// section: no shared atomic on the recording path). Each section has its own
/// counter because sections nest: a shared one would make a `bind` sample
/// also advance `entry`, `stand` and the rest, so their call counts and
/// per-frame totals would depend on how often their parent was sampled.
#[inline]
fn sampled(section: Section) -> bool {
    use std::cell::Cell;
    thread_local! {
        static N: Cell<[u64; SECTIONS]> = const { Cell::new([0; SECTIONS]) };
    }
    N.with(|n| {
        let mut counts = n.get();
        let i = section as usize;
        counts[i] = counts[i].wrapping_add(1);
        n.set(counts);
        counts[i] % SAMPLE == 0
    })
}

static TICKS: [AtomicU64; SECTIONS] = [const { AtomicU64::new(0) }; SECTIONS];
static CALLS: [AtomicU64; SECTIONS] = [const { AtomicU64::new(0) }; SECTIONS];
/// All entry walks timed since start, and how many: unlike the windowed
/// counters above these are kept when `LARP_DRAW_TIMES` itself is off, so
/// `LARP_TABLE_REUSE=1` can price what its reused entries avoided.
static ENTRY_TICKS_ALL: AtomicU64 = AtomicU64::new(0);
static ENTRY_CALLS_ALL: AtomicU64 = AtomicU64::new(0);

/// The TSC ticks one table entry walk cost on average (0 if none was timed).
/// The caller converts with its own calibrated TSC rate.
pub(crate) fn entry_ticks_per_call() -> f64 {
    let calls = ENTRY_CALLS_ALL.load(Relaxed);
    if calls == 0 { 0.0 } else { ENTRY_TICKS_ALL.load(Relaxed) as f64 / calls as f64 }
}

/// The timer of one sampled section: [`end`] at the scope's drop, so an
/// early return (`bind` has several) is timed too. Nothing when the switch
/// is off or this call is not the sample.
pub(crate) struct Timed(Option<(Section, u64)>);

impl Drop for Timed {
    fn drop(&mut self) {
        if let Some((section, at)) = self.0 {
            let taken = tsc().wrapping_sub(at);
            TICKS[section as usize].fetch_add(taken, Relaxed);
            CALLS[section as usize].fetch_add(1, Relaxed);
            if section == Section::Entry {
                ENTRY_TICKS_ALL.fetch_add(taken, Relaxed);
                ENTRY_CALLS_ALL.fetch_add(1, Relaxed);
            }
        }
    }
}

/// Starts timing `section` if this call is a sample.
#[inline]
pub(crate) fn start(section: Section) -> Timed {
    // Table reuse prices its saving even when the rest of draw timing is
    // off: only entry walks are sampled then, one in SAMPLE as here.
    if !(on() || (section == Section::Entry && crate::tablereuse::reusing())) || !sampled(section) {
        return Timed(None);
    }
    Timed(Some((section, tsc())))
}

/// The `draw times:` line of the 5 s report, and a new window. Nothing is
/// printed with the switch off.
pub(crate) fn report(frames: f64) {
    use std::sync::OnceLock;
    if !on() || frames <= 0.0 {
        return;
    }
    // The TSC rate, measured once on this thread (a sleeping thread ticks 0).
    static HZ: OnceLock<f64> = OnceLock::new();
    let hz = *HZ.get_or_init(|| {
        let at = std::time::Instant::now();
        let before = tsc();
        while at.elapsed() < std::time::Duration::from_millis(50) {
            std::hint::spin_loop();
        }
        (tsc() - before) as f64 / at.elapsed().as_secs_f64()
    });
    let per_frame = |i: usize| {
        let ticks = TICKS[i].swap(0, Relaxed);
        let calls = CALLS[i].swap(0, Relaxed);
        scale_per_frame(ticks, calls, hz, frames)
    };
    let names = ["bind", "entry", "stand", "tables", "roots", "input", "targets", "reuse"];
    let mut text = String::new();
    for (i, name) in names.iter().enumerate() {
        let (us, calls) = per_frame(i);
        if i > 0 {
            text.push_str(", ");
        }
        text.push_str(&format!("{name} {us:.1} us ({calls:.0} calls)"));
    }
    tracing::info!(
        "draw times (LARP_DRAW_TIMES) per frame, the last 5 s ({frames:.0} frames), one call in {SAMPLE} timed (scaled x{SAMPLE}): {text}"
    );
}

/// Converts 1-in-`SAMPLE` accumulated TSC ticks and sampled call count over a
/// window of `frames` frames into estimated total per-frame microseconds and
/// calls across all recording threads.
#[inline]
fn scale_per_frame(ticks: u64, calls: u64, hz: f64, frames: f64) -> (f64, f64) {
    let scale = SAMPLE as f64;
    (ticks as f64 * scale * 1e6 / hz / frames, calls as f64 * scale / frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_switch_is_off_only_for_zero_and_unset() {
        fn parse(v: Option<&std::ffi::OsStr>) -> bool {
            match v {
                None => false,
                Some(v) => !matches!(v.to_string_lossy().trim().to_ascii_lowercase().as_str(), "0" | "off" | ""),
            }
        }
        use std::ffi::OsStr;
        assert!(!parse(None));
        assert!(!parse(Some(OsStr::new("0"))));
        assert!(!parse(Some(OsStr::new("off"))));
        assert!(parse(Some(OsStr::new("report"))));
        assert!(parse(Some(OsStr::new("1"))));
    }

    #[test]
    fn one_call_in_sixty_four_is_sampled() {
        // The sampler counts on the calling thread, so a run of SAMPLE calls
        // holds exactly one sample wherever the count starts.
        let hits = (0..SAMPLE).filter(|_| sampled(Section::Bind)).count();
        assert_eq!(hits, 1);
        // ... and SAMPLE * SAMPLE of them, SAMPLE samples.
        let hits = (0..SAMPLE * SAMPLE).filter(|_| sampled(Section::Bind)).count();
        assert_eq!(hits as u64, SAMPLE);
    }

    #[test]
    fn nested_sections_do_not_share_a_count() {
        // A `bind` sample in the middle of 63 `entry` calls must not change
        // how often `entry` is sampled: each section counts its own calls.
        let mut entries = 0;
        for _ in 0..SAMPLE {
            let _ = sampled(Section::Bind);
            if sampled(Section::Entry) {
                entries += 1;
            }
        }
        assert_eq!(entries, 1);
        // And the parent's own count is unaffected by the children: the loop
        // made SAMPLE bind calls, so the next SAMPLE of them hold one sample.
        let hits = (0..SAMPLE).filter(|_| sampled(Section::Bind)).count();
        assert_eq!(hits, 1);
    }

    #[test]
    fn scale_per_frame_multiplies_by_sample_rate() {
        // 1 GHz TSC, 100 frames in 5 s, 100 sampled calls taking 1000 ticks (1 us) each
        // => 64 calls/frame * 1 us = 64 us/frame.
        let (us, calls) = scale_per_frame(100_000, 100, 1e9, 100.0);
        assert!((us - 64.0).abs() < 1e-6, "expected 64.0 us, got {us}");
        assert!((calls - 64.0).abs() < 1e-6, "expected 64.0 calls, got {calls}");
    }
}
