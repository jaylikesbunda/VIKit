//! `LARP_VIEW_SHAPES=report|verify|1` (G1 of RESEARCH-HEAP-GROWER-6DEC.md):
//! views of per-frame memory named for their frame, not by a shape kept for
//! the run.
//!
//! A placed buffer view's record names it by its address and the number of
//! its shape (`super::Views::shape`), and the shapes are kept for the run:
//! the route makes 200-420 never-seen shapes a frame, nearly all of views
//! of per-frame memory (memory the title hands out anew every frame), and
//! the table is full at about frame 16,000. Here such a view, whose shape
//! has no number and has not been seen in an earlier frame, is named
//! instead by a slot of a ring of [`RING`] views and that slot's epoch: its
//! record is of the placed kind with the reserved shape number
//! [`FRAMED_SHAPE`], and the 40 bits of the address hold the slot and the
//! epoch. The slot holds the whole view. A slot is taken again only when no
//! write, read or making of its view has used it for [`AGE`] frames (a view
//! of per-frame memory is dead after its frame; its record's carried slot,
//! `super::stage::carry`, serves its binds meanwhile), under a new epoch:
//! a record of the old epoch names no view from then on, never another, and
//! two records with the same words always name the same view (what the host
//! keys its slots and kept views by). A shape seen again in a later frame
//! is numbered as today ([`recurring`]): only shapes of one frame are named
//! so. Views outside the per-frame memory, textures, mip handles keep their
//! shapes.
//!
//! - `report`: the choice is made and counted; every record as today.
//! - `verify`: records as today (shapes numbered), and each view that `1`
//!   would name gets its ring slot too, kept beside its record's words; at
//!   each bind of such a record the ring's view is compared with the view
//!   its words name. MUST BE ZERO: views differing; binds of a record whose
//!   ring slot was taken again (with `1` that bind would find no view).
//! - `1`: such views are named by the ring. MUST BE ZERO: binds of a record
//!   whose ring slot was taken again (a null view).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::sync::{Mutex, OnceLock};

use super::View;
use super::bound::{C, add, add_now};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Off,
    Report,
    Verify,
    On,
}

pub(super) fn mode() -> Mode {
    static M: OnceLock<Mode> = OnceLock::new();
    *M.get_or_init(|| {
        let mode = match std::env::var("LARP_VIEW_SHAPES").map(|v| v.trim().to_ascii_lowercase()).as_deref() {
            Ok("report") => Mode::Report,
            Ok("verify") => Mode::Verify,
            Ok("1" | "on") => Mode::On,
            _ => Mode::Off,
        };
        if mode != Mode::Off {
            tracing::info!(
                "LARP_VIEW_SHAPES={mode:?}: placed buffer views of per-frame memory whose shape is new and of one frame \
                 are named by a ring of {RING} views (a slot taken again after {AGE} idle frames) instead of a shape \
                 kept for the run"
            );
        }
        mode
    })
}

/// The shape number reserved for records named by the ring (never given to
/// a shape while the switch is set, `super::Views::shape`).
pub(super) const FRAMED_SHAPE: u32 = (super::SHAPES - 1) as u32;
const RING_BITS: u32 = 20;
/// Views the ring can hold (about 147 MB at most); it uses [`LIMIT`] of
/// them, from 262,144 (about 37 MB), doubled when no slot near the cursor
/// is idle long enough (F12: 14 % of namings found none at 262,144).
const RING: usize = 1 << RING_BITS;
static LIMIT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1 << 18);
const EPOCH_BITS: u32 = super::PLACED_ADDRESS_BITS - RING_BITS;
/// Frames a slot's view must be unused before the slot is taken again.
pub(super) const AGE: u64 = 300;
const PAGE: usize = 1 << 10;
/// A placed view as words: whether unordered, the resource description,
/// the view's description.
const WORDS: usize = 31;

struct Slot {
    /// The epoch times two, plus one while its view is written.
    seq: AtomicU64,
    /// The frame of the last use plus one.
    used: AtomicU64,
    words: [AtomicU32; WORDS],
    /// (`verify`) The record words the view was written with.
    old: AtomicU64,
}

static PAGES: [OnceLock<Box<[Slot]>>; RING / PAGE] = [const { OnceLock::new() }; RING / PAGE];
static CURSOR: AtomicU64 = AtomicU64::new(0);
/// Ring slots given since the start.
static GIVEN: AtomicU64 = AtomicU64::new(0);

fn page(n: usize) -> &'static [Slot] {
    PAGES[n].get_or_init(|| {
        (0..PAGE)
            .map(|_| Slot {
                seq: AtomicU64::new(0),
                used: AtomicU64::new(0),
                words: [const { AtomicU32::new(0) }; WORDS],
                old: AtomicU64::new(0),
            })
            .collect()
    })
}

fn encode(view: &View) -> Option<[u32; WORDS]> {
    let View::Placed(unordered, resource, desc) = view else { return None };
    let mut w = [0u32; WORDS];
    w[0] = u32::from(*unordered);
    w[1..15].copy_from_slice(resource);
    w[15..].copy_from_slice(desc);
    Some(w)
}

fn decode(w: &[u32; WORDS]) -> View {
    let mut resource = [0u32; 14];
    let mut desc = [0u32; 16];
    resource.copy_from_slice(&w[1..15]);
    desc.copy_from_slice(&w[15..]);
    View::Placed(w[0] != 0, resource, desc)
}

fn now() -> u64 {
    crate::frame::current() + 1
}

/// A ring name for `view` (written with record words `old` in `verify`):
/// the 40 bits a record holds in the place of the address. None if no slot
/// near the cursor is idle long enough.
pub(super) fn name(view: &View, old: u64) -> Option<u64> {
    let words = encode(view)?;
    let now = now();
    for tries in 0..192 {
        // (No idle slot in 64 looks: the ring grows, while it can.)
        if tries > 0 && tries % 64 == 0 {
            let limit = LIMIT.load(Relaxed);
            if limit >= RING {
                break;
            }
            if LIMIT.compare_exchange(limit, limit * 2, Relaxed, Relaxed).is_ok() {
                add_now(C::NameRingGrown);
            }
        }
        let idx = CURSOR.fetch_add(1, Relaxed) as usize % LIMIT.load(Relaxed);
        let s = &page(idx / PAGE)[idx % PAGE];
        let seq = s.seq.load(Acquire);
        if seq & 1 != 0 {
            continue;
        }
        let used = s.used.load(Relaxed);
        if used != 0 && used + AGE > now {
            continue;
        }
        let epoch = match ((seq >> 1) + 1) & ((1 << EPOCH_BITS) - 1) {
            0 => 1,
            e => e,
        };
        if s.seq.compare_exchange(seq, epoch << 1 | 1, AcqRel, Relaxed).is_err() {
            continue;
        }
        let was = s.old.swap(old, Relaxed);
        if was != 0 {
            unmap(was, idx as u64);
        }
        for (a, w) in s.words.iter().zip(words) {
            a.store(w, Relaxed);
        }
        s.used.store(now, Relaxed);
        s.seq.store(epoch << 1, Release);
        GIVEN.fetch_add(1, Relaxed);
        return Some(epoch << RING_BITS | idx as u64);
    }
    add_now(C::NameRingFull);
    None
}

/// The view ring name `name` (40 bits) names; none if its slot was taken
/// again since (counted in `C::NameRead` as a use).
pub(super) fn view(name: u64) -> Option<View> {
    let idx = (name & (RING as u64 - 1)) as usize;
    let epoch = name >> RING_BITS;
    let s = PAGES[idx / PAGE].get()?.get(idx % PAGE)?;
    let seq = s.seq.load(Acquire);
    if seq != epoch << 1 {
        return None;
    }
    let w: [u32; WORDS] = std::array::from_fn(|k| s.words[k].load(Relaxed));
    std::sync::atomic::fence(Acquire);
    if s.seq.load(Relaxed) != seq {
        return None;
    }
    let now = now();
    if s.used.load(Relaxed) != now {
        s.used.store(now, Relaxed);
    }
    Some(decode(&w))
}

/// The slots the ring uses now.
pub(super) fn limit() -> usize {
    LIMIT.load(Relaxed)
}

/// Ring slots given since the start.
pub(super) fn given() -> u64 {
    GIVEN.load(Relaxed)
}

/// Of each shape hash's place, the top 32 bits of the hash, the number of
/// distinct frames it was seen in (8 bits, saturating) and the low 24 bits
/// of the frame it was last seen in, for [`recurring`].
const SEEN_BITS: u32 = 20;
static SEEN: [AtomicU64; 1 << SEEN_BITS] = [const { AtomicU64::new(0) }; 1 << SEEN_BITS];

/// Distinct frames a shape of per-frame memory must be seen in before it is
/// numbered (`LARP_VIEW_SHAPES_FRAMES`, default 8; 2 was F15's rule). F15:
/// with 2, 15 shapes a frame were numbered, nearly all views of the fed heap
/// whose width and element count vary, seen in two frames and never again.
fn frames_to_number() -> u64 {
    static K: OnceLock<u64> = OnceLock::new();
    *K.get_or_init(|| {
        std::env::var("LARP_VIEW_SHAPES_FRAMES")
            .ok()
            .and_then(|v| v.trim().parse::<u64>().ok())
            .filter(|&k| k >= 2)
            .map_or(8, |k| k.min(255))
    })
}

/// Whether the shape whose hash is `h` has been seen in
/// [`frames_to_number`] distinct frames, this one included (and so is
/// numbered as today); notes it seen in this one. A collision of hashes
/// only numbers a shape, or names one more view by the ring.
pub(super) fn recurring(h: u64) -> bool {
    let place = &SEEN[(h >> 8) as usize & ((1 << SEEN_BITS) - 1)];
    let frame = crate::frame::current() & 0xFF_FFFF;
    let mine = h >> 32 << 32;
    let mut was = place.load(Relaxed);
    loop {
        let count = if was >> 32 << 32 != mine {
            1
        } else if was & 0xFF_FFFF == frame {
            (was >> 24) & 0xFF
        } else {
            (((was >> 24) & 0xFF) + 1).min(255)
        };
        match place.compare_exchange_weak(was, mine | count << 24 | frame, Relaxed, Relaxed) {
            Ok(_) => return count >= frames_to_number(),
            Err(now) => was = now,
        }
    }
}

/// (`verify`) Shapes numbered only because `verify` keeps records as today,
/// where `1` would have named the view by the ring: a later write of the
/// shape decides as if it had no number.
static SHADOW_ONLY: [AtomicU64; super::SHAPES / 64] = [const { AtomicU64::new(0) }; super::SHAPES / 64];

pub(super) fn shadow_only(n: u32) -> bool {
    SHADOW_ONLY[n as usize / 64].load(Relaxed) & 1 << (n % 64) != 0
}

pub(super) fn set_shadow_only(n: u32, on: bool) {
    let bit = 1u64 << (n % 64);
    if on {
        SHADOW_ONLY[n as usize / 64].fetch_or(bit, Relaxed);
    } else {
        SHADOW_ONLY[n as usize / 64].fetch_and(!bit, Relaxed);
    }
}

/// (`verify`) Ring names by the record words a view was written with.
const SHARDS: usize = 64;
static MAP: [Mutex<Option<HashMap<u64, u64>>>; SHARDS] = [const { Mutex::new(None) }; SHARDS];

fn shard(words: u64) -> &'static Mutex<Option<HashMap<u64, u64>>> {
    &MAP[(words.wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 58) as usize % SHARDS]
}

/// (`verify`) The record words `old` name a view `1` names by `name`.
pub(super) fn map(old: u64, name: u64) {
    shard(old).lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(old, name);
}

/// (`verify`) The slot `idx` taken again: the words written with its old
/// view no longer map to it.
fn unmap(old: u64, idx: u64) {
    let mut m = shard(old).lock().unwrap_or_else(|e| e.into_inner());
    if let Some(m) = m.as_mut()
        && m.get(&old).is_some_and(|n| n & (RING as u64 - 1) == idx)
    {
        m.remove(&old);
    }
}

/// (`verify`) At a bind of a record with words `old` naming `current` (its
/// view as today): if `1` would have named it by the ring, its view there
/// is compared (must be the same), and a slot taken again since is counted
/// (must be none).
pub(super) fn check(old: u64, current: impl FnOnce() -> Option<View>) {
    let name = {
        let m = shard(old).lock().unwrap_or_else(|e| e.into_inner());
        match m.as_ref().and_then(|m| m.get(&old)) {
            Some(&n) => n,
            None => return,
        }
    };
    add(C::NameChecked);
    match view(name) {
        None => add_now(C::NameGoneVerify),
        Some(v) => {
            if current().as_ref() != Some(&v) {
                add_now(C::NameDiffer);
            }
        }
    }
}
