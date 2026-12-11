//! The pipelines made at their first draw while the world is drawn
//! (`warm::in_play`), counted for the whole run and said in one line at its
//! end, on stdout where the launcher reads it:
//!
//! `pipelines      in play: N made at first draw (C compiled, B from saved blobs), waited W ms, D draws dropped`
//!
//! A pipeline counts once, when a draw or dispatch asks for it in the world
//! and it is not made. "Compiled" are those the host driver compiled (no
//! saved blob, or one it refused); "from saved blobs" those created from a
//! blob on disk. A pipeline whose making is not known by the end of the
//! run is in `N` only. `W` is the time the asking threads spent in those
//! asks, `D` the draws and dispatches that still had no pipeline when the
//! ask ended and were dropped. Atomics only; no switch.

use std::io::Write;
use std::sync::Once;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::Duration;

use super::Pending;
use crate::pipeline::blobs::Parts;

/// [`Pending::how`]: made from a saved blob, compiled by the driver.
pub(super) const HOW_BLOB: u8 = 1;
pub(super) const HOW_COMPILED: u8 = 2;

/// [`Pending::play_seen`] bits: counted in `N`, counted in `C` or `B`.
const COUNTED: u8 = 1;
const CLASSED: u8 = 2;

static MADE: AtomicU64 = AtomicU64::new(0);
static COMPILED: AtomicU64 = AtomicU64::new(0);
static FROM_BLOB: AtomicU64 = AtomicU64::new(0);
static WAIT_US: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);

/// Adds the run-end line to the end-of-run summaries, once.
pub(crate) fn register() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| crate::stall::on_exit(at_exit));
}

/// How a making went, from this thread's [`Parts`] before and after it:
/// whether the driver compiled (a compile's time, or no blob to load
/// from), or created from a blob; 0 if no creation was called.
pub(super) fn how(before: Parts, after: Parts) -> u8 {
    // The thread's parts are taken (set to nothing) between makings.
    let (calls, compile_us) = if after.calls >= before.calls {
        (after.calls - before.calls, after.compile_us.saturating_sub(before.compile_us))
    } else {
        (after.calls, after.compile_us)
    };
    if calls == 0 {
        0
    } else if compile_us > 0 || after.found != "blob" {
        HOW_COMPILED
    } else {
        HOW_BLOB
    }
}

/// An ask for `p`, in the world, found it not made, and took `waited`;
/// `dropped`: it ended with the pipeline still not made.
pub(super) fn note(p: &Pending, waited: Duration, dropped: bool) {
    if p.play_seen.fetch_or(COUNTED, Relaxed) & COUNTED == 0 {
        MADE.fetch_add(1, Relaxed);
    }
    WAIT_US.fetch_add(waited.as_micros() as u64, Relaxed);
    if dropped {
        DROPPED.fetch_add(1, Relaxed);
    } else if p.made.get().is_some() {
        classify(p);
    }
}

/// `p` was made: if it is counted, counted as compiled or from a blob.
pub(super) fn classify(p: &Pending) {
    if p.play_seen.load(Relaxed) & COUNTED == 0 || p.play_seen.fetch_or(CLASSED, Relaxed) & CLASSED != 0 {
        return;
    }
    match p.how.load(Relaxed) {
        HOW_BLOB => FROM_BLOB.fetch_add(1, Relaxed),
        HOW_COMPILED => COMPILED.fetch_add(1, Relaxed),
        _ => 0,
    };
}

/// The line, from its numbers.
pub(crate) fn format_line(made: u64, compiled: u64, from_blobs: u64, waited_ms: u64, dropped: u64) -> String {
    format!(
        "pipelines      in play: {made} made at first draw ({compiled} compiled, {from_blobs} from saved blobs), \
         waited {waited_ms} ms, {dropped} draws dropped"
    )
}

/// The numbers of [`format_line`]'s line, in its order, if `line` is one.
#[cfg(test)]
pub(crate) fn parse_line(line: &str) -> Option<[u64; 5]> {
    let rest = line.strip_prefix("pipelines      in play: ")?;
    let nums: Vec<u64> = rest
        .split(|c: char| !c.is_ascii_digit())
        .filter(|t| !t.is_empty())
        .map(|t| t.parse().ok())
        .collect::<Option<_>>()?;
    nums.try_into().ok()
}

fn at_exit() {
    let line = if !super::warm::tracks_play() {
        // No phases without the later makes' thread: nothing was counted.
        "pipelines      in play: not tracked (LARP_WARM is not used)".to_owned()
    } else {
        format_line(
            MADE.load(Relaxed),
            COMPILED.load(Relaxed),
            FROM_BLOB.load(Relaxed),
            WAIT_US.load(Relaxed) / 1000,
            DROPPED.load(Relaxed),
        )
    };
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parts(calls: u32, compile_us: u64, found: &'static str) -> Parts {
        Parts { calls, compile_us, found, ..Parts::default() }
    }

    #[test]
    fn line_round_trips() {
        let line = format_line(120, 45, 70, 9876, 3);
        assert_eq!(
            line,
            "pipelines      in play: 120 made at first draw (45 compiled, 70 from saved blobs), waited 9876 ms, 3 draws dropped"
        );
        assert_eq!(parse_line(&line), Some([120, 45, 70, 9876, 3]));
        assert_eq!(parse_line(&format_line(0, 0, 0, 0, 0)), Some([0; 5]));
        assert_eq!(parse_line("warm           skipped"), None);
    }

    #[test]
    fn label_is_padded_like_the_other_lines() {
        assert_eq!(&format_line(0, 0, 0, 0, 0)[..15], "pipelines      ");
    }

    #[test]
    fn how_a_making_went() {
        assert_eq!(how(parts(2, 100, "blob"), parts(2, 100, "blob")), 0);
        assert_eq!(how(parts(0, 0, ""), parts(1, 0, "blob")), HOW_BLOB);
        assert_eq!(how(parts(0, 0, ""), parts(1, 5_000, "no blob")), HOW_COMPILED);
        assert_eq!(how(parts(0, 0, ""), parts(1, 0, "refused")), HOW_COMPILED);
        // A blob created, then (a second creation) one compiled.
        assert_eq!(how(parts(1, 0, "blob"), parts(2, 8_000, "blob")), HOW_COMPILED);
        // The thread's parts were taken in between.
        assert_eq!(how(parts(7, 900, "blob"), parts(1, 0, "blob")), HOW_BLOB);
    }
}
