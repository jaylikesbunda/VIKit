//! Content-keyed permanent view descriptors, the prototype of the bindless
//! cut (`LARP_BINDLESS_VIEWS`), in report mode.
//!
//! A draw's table entry is resolved at every fill and every bind
//! ([`crate::draw`]'s `State::stand`): the 32-byte record at the title's slot
//! is read, the host view it names is found among the staged ones
//! ([`crate::descriptor::stage`]) or made, and the resource's copy is asked
//! for readiness. The record's bytes are what chooses the view: the same 32
//! bytes always mean the same descriptor. This module holds that identity:
//! one permanent index per distinct record (a hash map from the bytes), given
//! on first sight and returned at every later one, held while a list names
//! it, and freed by generation once nothing has asked for it for
//! [`keep_frames`] frames.
//!
//! Switches (`LARP_BINDLESS_VIEWS`, off by default):
//!
//! * unset, `0`, `off` — nothing is read, nothing is counted.
//! * `report` — every resolved table entry is noted: the content hits (a
//!   permanent descriptor would serve the entry without a resolve), the new
//!   keys, and the entries a permanent descriptor cannot serve, by reason.
//!   The `bindless:` line of the 5 s report carries them. Nothing a bind
//!   reads changes.
//! * `1`/`on` — the full mode the indices are for. A bind does **not** use
//!   them yet: they lie in an index range the host view heap does not hold
//!   ([`INDEX_BASE`]), and passing one would be a heap index past the heap's
//!   end. The switch says so once and stays in report mode; the mode is
//!   counted in the line so a run can be told from a plain `report`.
//!
//! The rest of the cut (for the note): the descriptor has to exist in the
//! bound view heap at that index (a permanent region of [`crate::descriptor::host`]'s
//! heap after the staged slots), a bind has to use the index without resolving
//! the entry (the entry walk's `stage::take` and `readable` for a hit), and
//! readiness has to move from the per-entry ask to the descriptor's
//! publication. That is the multi-week part; this module is the keying,
//! eviction and accounting it rests on.

use std::collections::HashMap;
use std::ffi::OsStr;
use std::hash::BuildHasherDefault;
use std::sync::{Mutex, OnceLock};

use crate::descriptor::View;
use crate::descriptor::stage::KeyHasher;

/// The first index of the prototype's permanent range. Far past every host
/// view heap's clamp (`larp_shader::emit::view_heap_limit`), so an index of
/// this module is never mistaken for a slot the layer can bind: the full mode
/// needs a real region of the heap at a base the heap holds.
pub(crate) const INDEX_BASE: u32 = 0x0F00_0000;

/// The most permanent descriptors (a power of two, at most [`MOST`]).
const DEFAULT_SLOTS: u32 = 1 << 16;
const MOST: u32 = 1 << 20;

/// What kind of view a record names, from the view a bind took for it. The
/// kinds that carry an address or per-frame memory ([`Kind::Constant`],
/// [`Kind::Placed`]) or that have a heap of their own ([`Kind::Sampler`]) are
/// not content-stable: a permanent descriptor cannot serve them, and they are
/// counted as fallbacks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Shader,
    Unordered,
    Constant,
    Placed,
    Sampler,
}

impl Kind {
    pub(crate) fn of(view: &View) -> Kind {
        match view {
            View::Shader(..) => Kind::Shader,
            View::Unordered(..) => Kind::Unordered,
            View::Constant(..) => Kind::Constant,
            View::Placed(..) => Kind::Placed,
            View::Sampler(..) | View::ConsoleSampler(..) => Kind::Sampler,
        }
    }

    /// Whether a permanent descriptor can serve a record of this kind.
    fn permanent(self) -> bool {
        matches!(self, Kind::Shader | Kind::Unordered)
    }

    fn why(self) -> usize {
        match self {
            Kind::Constant => Why::Constant as usize,
            Kind::Placed => Why::Placed as usize,
            Kind::Sampler => Why::Sampler as usize,
            Kind::Shader | Kind::Unordered => Why::Other as usize,
        }
    }
}

/// Why a resolved entry got no permanent descriptor, for the line.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Why {
    Constant = 0,
    Placed,
    Sampler,
    Other,
    /// The map had no free index: `LARP_BINDLESS_SLOTS` is what a run takes.
    Full,
}
const WHYS: usize = 5;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Report,
    /// `LARP_BINDLESS_VIEWS=1`: the indices are the point, but a bind does
    /// not use them yet (see the module's note).
    Full,
}

fn read_mode(v: Option<&OsStr>) -> Mode {
    let Some(v) = v else { return Mode::Off };
    let text = v.to_string_lossy();
    match text.trim().to_ascii_lowercase().as_str() {
        "report" => Mode::Report,
        "1" | "on" => Mode::Full,
        "" | "0" | "off" => Mode::Off,
        other => {
            tracing::warn!(value = other, "LARP_BINDLESS_VIEWS: not one of report, 1, 0; permanent descriptors stay off");
            Mode::Off
        }
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = read_mode(std::env::var_os("LARP_BINDLESS_VIEWS").as_deref());
        if mode == Mode::Full {
            tracing::warn!(
                "LARP_BINDLESS_VIEWS=1: permanent descriptors are counted, not bound yet (their indices are outside \
                 the view heap); the bindless: line is the report's"
            );
        }
        if mode != Mode::Off {
            tracing::info!(
                mode = match mode {
                    Mode::Report => "report",
                    Mode::Full | Mode::Off => "1 (report only)",
                },
                slots = capacity(),
                keep = keep_frames(),
                "LARP_BINDLESS_VIEWS: content-keyed permanent descriptors"
            );
        }
        mode
    })
}

/// Whether a resolved entry is noted at all (the switch is on).
#[inline]
pub(crate) fn on() -> bool {
    mode() != Mode::Off
}

fn capacity() -> u32 {
    static CAP: OnceLock<u32> = OnceLock::new();
    *CAP.get_or_init(|| {
        std::env::var("LARP_BINDLESS_SLOTS")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .map_or(DEFAULT_SLOTS, |n| n.clamp(1, MOST))
    })
}

/// Frames a key may go unasked before its index is given back.
fn keep_frames() -> u64 {
    static KEEP: OnceLock<u64> = OnceLock::new();
    *KEEP.get_or_init(|| {
        std::env::var("LARP_BINDLESS_KEEP")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(3)
    })
}

struct Slot {
    index: u32,
    /// The frame of its last ask (`crate::frame::current`).
    used: u64,
    kind: Kind,
}

/// The keying, allocation and eviction, without the global lock: the tests
/// drive it directly, [`noted`] under the process's one state.
pub(crate) struct State {
    map: HashMap<[u64; 4], Slot, BuildHasherDefault<KeyHasher>>,
    /// Indices given back by [`State::sweep`], taken again before new ones.
    free: Vec<u32>,
    /// How many indices of the range were ever taken (the next is
    /// [`INDEX_BASE`] + this).
    next: u32,
    cap: u32,
    live: u64,
    peak: u64,
    /// Of the window: entries noted, content hits, keys given an index,
    /// keys freed by a sweep, and the fallbacks by [`Why`].
    entries: u64,
    hits: u64,
    made: u64,
    freed: u64,
    fall: [u64; WHYS],
}

impl State {
    pub(crate) fn new(cap: u32) -> Self {
        Self {
            map: HashMap::with_hasher(BuildHasherDefault::default()),
            free: Vec::new(),
            next: 0,
            cap: cap.clamp(1, MOST),
            live: 0,
            peak: 0,
            entries: 0,
            hits: 0,
            made: 0,
            freed: 0,
            fall: [0; WHYS],
        }
    }

    /// Notes one resolved entry whose record's bytes are `bytes` and whose
    /// view is `kind`: the permanent index that serves it (a hit, or a key
    /// given one now), or none with the reason counted.
    pub(crate) fn note(&mut self, bytes: [u64; 4], kind: Kind, now: u64) -> Option<u32> {
        self.entries += 1;
        if let Some(slot) = self.map.get_mut(&bytes) {
            slot.used = now;
            // (The kind is the record's: a hit always of its first one.)
            debug_assert_eq!(slot.kind, kind);
            self.hits += 1;
            return Some(slot.index);
        }
        if !kind.permanent() {
            self.fall[kind.why()] += 1;
            return None;
        }
        let index = match self.free.pop() {
            Some(index) => index,
            None if self.next < self.cap => {
                let index = INDEX_BASE + self.next;
                self.next += 1;
                index
            }
            None => {
                self.fall[Why::Full as usize] += 1;
                return None;
            }
        };
        self.map.insert(bytes, Slot { index, used: now, kind });
        self.made += 1;
        self.live += 1;
        self.peak = self.peak.max(self.live);
        Some(index)
    }

    /// Gives back the indices of the keys nothing asked for in `keep`
    /// frames: their descriptors are free to be another key's.
    pub(crate) fn sweep(&mut self, now: u64, keep: u64) {
        let mut freed = Vec::new();
        let (keep, now) = (keep.max(1), now);
        self.map.retain(|_, slot| {
            if now.saturating_sub(slot.used) > keep {
                freed.push(slot.index);
                false
            } else {
                true
            }
        });
        if !freed.is_empty() {
            self.live -= freed.len() as u64;
            self.freed += freed.len() as u64;
            self.free.extend(freed);
            // A sweep may run from the report thread while a recording thread
            // notes: the free list is the map's lock, so this is one order.
        }
    }

    /// The index a key has now, if it has one.
    pub(crate) fn index_of(&self, bytes: &[u64; 4]) -> Option<u32> {
        self.map.get(bytes).map(|s| s.index)
    }

    pub(crate) fn live(&self) -> u64 {
        self.live
    }

    pub(crate) fn peak(&self) -> u64 {
        self.peak
    }

    pub(crate) fn hits(&self) -> u64 {
        self.hits
    }

    pub(crate) fn made(&self) -> u64 {
        self.made
    }

    pub(crate) fn fallback(&self, why: Why) -> u64 {
        self.fall[why as usize]
    }

    /// The window's counts, taken (the live ones stay).
    fn take_window(&mut self) -> Window {
        let window = Window {
            entries: self.entries,
            hits: self.hits,
            made: self.made,
            freed: self.freed,
            fall: self.fall,
            live: self.live,
            peak: self.peak,
            next: self.next,
        };
        self.entries = 0;
        self.hits = 0;
        self.made = 0;
        self.freed = 0;
        self.fall = [0; WHYS];
        window
    }
}

struct Window {
    entries: u64,
    hits: u64,
    made: u64,
    freed: u64,
    fall: [u64; WHYS],
    live: u64,
    peak: u64,
    next: u32,
}

fn state() -> std::sync::MutexGuard<'static, State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE
        .get_or_init(|| Mutex::new(State::new(capacity())))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Notes one resolved table entry, when the switch is on: the record's 32
/// bytes and the kind of view a bind took for it. Returns the permanent index
/// that would serve the entry (a bind does not use it yet: see the module's
/// note). Cheap with the switch off (one atomic load and compare).
#[inline]
pub(crate) fn noted(bytes: [u64; 4], kind: Kind) -> Option<u32> {
    if !on() {
        return None;
    }
    state().note(bytes, kind, crate::frame::current())
}

/// The `bindless:` line of the 5 s report: what the last window's entries
/// would have found. Nothing is printed with the switch off.
pub(crate) fn report(frames: f64) {
    if !on() {
        return;
    }
    let mut state = state();
    state.sweep(crate::frame::current(), keep_frames());
    let w = state.take_window();
    let share = if w.entries == 0 { 0.0 } else { 100.0 * w.hits as f64 / w.entries as f64 };
    tracing::info!(
        "permanent descriptors (LARP_BINDLESS_VIEWS) per frame, the last 5 s ({frames:.0} frames): entries {:.0}, \
         content hits {:.0} ({share:.1}%), new keys {:.0}; fallbacks: constants {:.1}, placed {:.1}, samplers {:.1}, \
         other {:.1}, map full {:.1}; slots live {}, peak {}, freed per frame {:.1} of {} (indices {:#x}..)",
        w.entries as f64 / frames,
        w.hits as f64 / frames,
        w.made as f64 / frames,
        w.fall[Why::Constant as usize] as f64 / frames,
        w.fall[Why::Placed as usize] as f64 / frames,
        w.fall[Why::Sampler as usize] as f64 / frames,
        w.fall[Why::Other as usize] as f64 / frames,
        w.fall[Why::Full as usize] as f64 / frames,
        w.live,
        w.peak,
        w.freed as f64 / frames,
        w.next,
        INDEX_BASE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: u64) -> [u64; 4] {
        [n, n + 1, n + 2, n + 3]
    }

    #[test]
    fn the_same_bytes_get_one_index_for_ever_and_other_bytes_another() {
        let mut state = State::new(64);
        let a = state.note(key(1), Kind::Shader, 1).expect("an index");
        assert_eq!(a, INDEX_BASE);
        assert_eq!(state.hits(), 0);
        assert_eq!(state.made(), 1);
        // A later frame, the same bytes: the same index, counted a hit.
        let again = state.note(key(1), Kind::Shader, 2).expect("the index again");
        assert_eq!(again, a);
        assert_eq!(state.hits(), 1);
        assert_eq!(state.made(), 1);
        assert_eq!(state.live(), 1);
        let b = state.note(key(2), Kind::Unordered, 2).expect("another index");
        assert_ne!(b, a);
        assert_eq!(state.made(), 2);
        assert_eq!(state.peak(), 2);
    }

    #[test]
    fn a_constant_placed_or_sampler_view_falls_back_and_is_counted() {
        let mut state = State::new(64);
        assert_eq!(state.note(key(1), Kind::Constant, 1), None);
        assert_eq!(state.note(key(2), Kind::Placed, 1), None);
        assert_eq!(state.note(key(3), Kind::Sampler, 1), None);
        assert_eq!(state.fallback(Why::Constant), 1);
        assert_eq!(state.fallback(Why::Placed), 1);
        assert_eq!(state.fallback(Why::Sampler), 1);
        assert_eq!(state.made(), 0, "no index for a kind that cannot be permanent");
        // Asked again: still counted, still no index.
        assert_eq!(state.note(key(1), Kind::Constant, 2), None);
        assert_eq!(state.fallback(Why::Constant), 2);
    }

    #[test]
    fn a_key_unasked_for_keep_frames_is_freed_and_its_index_given_again() {
        let mut state = State::new(3);
        let a = state.note(key(1), Kind::Shader, 1).expect("an index");
        let b = state.note(key(2), Kind::Shader, 1).expect("an index");
        assert_eq!((a, b), (INDEX_BASE, INDEX_BASE + 1));
        // Nothing asks for key 1 at frames 6 or 7; with 3 frames of keep it is
        // still there at 4 and gone at 6.
        state.sweep(4, 3);
        assert_eq!(state.live(), 2);
        assert_eq!(state.index_of(&key(1)), Some(a));
        // (Key 2 is asked at 5, so it keeps its index at 6.)
        assert_eq!(state.note(key(2), Kind::Shader, 5), Some(b));
        state.sweep(6, 3);
        assert_eq!(state.live(), 1);
        assert_eq!(state.index_of(&key(1)), None);
        assert_eq!(state.index_of(&key(2)), Some(b));
        // The freed index comes back before a new one.
        assert_eq!(state.note(key(3), Kind::Shader, 6), Some(a));
        assert_eq!(state.note(key(4), Kind::Shader, 6), Some(INDEX_BASE + 2));
        assert_eq!(state.live(), 3);
    }

    #[test]
    fn the_capacity_bounds_the_map_and_refills_from_the_free_list_only() {
        let mut state = State::new(2);
        assert!(state.note(key(1), Kind::Shader, 1).is_some());
        assert!(state.note(key(2), Kind::Shader, 1).is_some());
        assert_eq!(state.note(key(3), Kind::Shader, 1), None);
        assert_eq!(state.fallback(Why::Full), 1);
        assert_eq!(state.live(), 2);
        state.sweep(100, 3);
        assert_eq!(state.live(), 0);
        assert!(state.note(key(4), Kind::Shader, 100).is_some());
        assert!(state.note(key(5), Kind::Shader, 100).is_some());
        assert_eq!(state.note(key(6), Kind::Shader, 100), None);
        assert_eq!(state.fallback(Why::Full), 2);
    }

    #[test]
    fn a_hit_keeps_the_key_alive_past_a_sweep() {
        let mut state = State::new(4);
        let a = state.note(key(1), Kind::Shader, 1).expect("an index");
        state.sweep(10, 3);
        assert_eq!(state.index_of(&key(1)), None);
        // (Noted again: a new key at the free index; the content is the map's,
        // the descriptor is the same bytes'.)
        let again = state.note(key(1), Kind::Shader, 11).expect("an index");
        assert_eq!(again, a);
        assert_eq!(state.note(key(1), Kind::Shader, 12), Some(a));
        state.sweep(13, 3);
        assert!(state.index_of(&key(1)).is_some(), "asked at 12, three frames of keep");
    }

    #[test]
    fn the_switch_is_off_for_unset_and_zero_and_report_for_report() {
        use std::ffi::OsStr;
        assert!(read_mode(None) == Mode::Off);
        assert!(read_mode(Some(OsStr::new("0"))) == Mode::Off);
        assert!(read_mode(Some(OsStr::new("off"))) == Mode::Off);
        assert!(read_mode(Some(OsStr::new(""))) == Mode::Off);
        assert!(read_mode(Some(OsStr::new("report"))) == Mode::Report);
        assert!(read_mode(Some(OsStr::new("REPORT"))) == Mode::Report);
        assert!(read_mode(Some(OsStr::new("1"))) == Mode::Full);
        assert!(read_mode(Some(OsStr::new("on"))) == Mode::Full);
        assert!(read_mode(Some(OsStr::new("yes"))) == Mode::Off);
    }

    #[test]
    fn the_line_counts_what_a_window_found_and_keeps_the_live_slots() {
        // The text itself goes to the log; what it is made from is here.
        let mut state = State::new(8);
        state.note(key(1), Kind::Shader, 1);
        state.note(key(1), Kind::Shader, 2);
        state.note(key(2), Kind::Shader, 2);
        state.note(key(3), Kind::Constant, 2);
        let w = state.take_window();
        assert_eq!((w.entries, w.hits, w.made, w.live), (4, 1, 2, 2));
        assert_eq!(w.fall[Why::Constant as usize], 1);
        // The next window starts empty; the slots stay.
        let w = state.take_window();
        assert_eq!((w.entries, w.hits, w.made, w.live), (0, 0, 0, 2));
    }
}
