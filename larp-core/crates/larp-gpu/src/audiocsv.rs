//! `LARP_AUDIO_REPORT=gaps` (`larp-hle` audio, `modules/audio/gaps.rs`):
//! its columns at the end of each frames.csv row ([`HEADER`], after every
//! other column). `larp-hle` adds into the counters as audio gaps close; the
//! present that takes the row empties them, so each row holds the gaps that
//! closed during that frame. Off (no columns, nothing counted) unless the
//! variable is `gaps`.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The columns, in this order: device dry-outs (the speaker's buffer ran
/// empty) and their summed ms; voice rings left empty long enough to be
/// heard (5.3 ms or more) and the longest; the longest silence of the
/// title's WASAPI feeder; the least device padding seen (ms of audio queued
/// at the speaker; empty when not seen); the most XMA blocks the decoder
/// owed at a pass; samples of an audio thread found waiting on a page.
pub const HEADER: &str =
    ",aud_dry_n,aud_dry_ms,aud_voice_gap_n,aud_voice_gap_long_ms,aud_feed_silent_ms,aud_pad_min_ms,aud_xma_owed,aud_page_waits";
pub const COLUMNS: usize = 8;

/// Column indices for [`add`], [`max`] and [`min`].
pub const DRY_N: usize = 0;
pub const DRY_US: usize = 1;
pub const VOICE_GAP_N: usize = 2;
pub const VOICE_GAP_LONG_US: usize = 3;
pub const FEED_SILENT_US: usize = 4;
pub const PAD_MIN_US: usize = 5;
pub const XMA_OWED: usize = 6;
pub const PAGE_WAITS: usize = 7;

/// Columns kept in microseconds (written as ms).
const IN_US: [bool; COLUMNS] = [false, true, false, true, true, true, false, false];

static V: [AtomicU64; COLUMNS] = [const { AtomicU64::new(0) }; COLUMNS];
static PAD_MIN: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether `LARP_AUDIO_REPORT=gaps` (read once; both crates read the same variable).
pub fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_AUDIO_REPORT").is_ok_and(|v| v.trim().eq_ignore_ascii_case("gaps")))
}

pub fn add(column: usize, by: u64) {
    if let Some(v) = V.get(column) {
        v.fetch_add(by, Relaxed);
    }
}

pub fn max(column: usize, value: u64) {
    if let Some(v) = V.get(column) {
        v.fetch_max(value, Relaxed);
    }
}

/// Only [`PAD_MIN_US`] keeps a least value.
pub fn min(column: usize, value: u64) {
    if column == PAD_MIN_US {
        PAD_MIN.fetch_min(value, Relaxed);
    }
}

/// The columns since the last present ([`HEADER`]), emptied; `None` with
/// the switch off. NaN (an empty field) for a padding not seen.
pub(crate) fn columns() -> Option<[f32; COLUMNS]> {
    if !on() {
        return None;
    }
    Some(std::array::from_fn(|i| {
        if i == PAD_MIN_US {
            let us = PAD_MIN.swap(u64::MAX, Relaxed);
            return if us == u64::MAX { f32::NAN } else { us as f32 / 1000.0 };
        }
        let v = V[i].swap(0, Relaxed);
        if IN_US[i] { v as f32 / 1000.0 } else { v as f32 }
    }))
}
