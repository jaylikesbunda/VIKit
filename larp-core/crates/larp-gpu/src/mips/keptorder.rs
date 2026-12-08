//! `LARP_KEPT_ORDER`: the kept store's evictions ordered by the title's own
//! signals (B4 of the eviction design, 6 Dec).
//!
//! Unset (or `0`, `off`): nothing here runs but one cached load where the
//! store keeps, finds or drops a texture; the store is today's (least
//! recently kept first, `super::Store::drop_oldest`).
//!
//! **The signal.** A mip handle's range carries the title's mip slot of its
//! texinfo (`super::TitleSlot`: the slot index, the u16 at texinfo+6, and the
//! class's level entries). The slot (16 bytes in the array whose pointer is
//! the title's `g_tex_mip_slots`) says what the title's streamer wants now:
//! +0 the texture (0: released), +11 loads in flight, +12 the levels it
//! requests, +14 the levels resident. A kept texture of first level entry
//! `f` holds `entries - f` levels; a change is answered from it only when the
//! title asks for exactly that count again. So each kept texture is put in a
//! tier, read when a decision is taken (plain reads; a hint, it may tear):
//!
//! - [`REQUESTED`]: the slot requests exactly its levels and they are not
//!   resident, or a load is in flight to them: the next ask is this one.
//! - [`NEAR`]: requested one level away, or its count is the resident one.
//! - [`UNKNOWN`]: no slot (no name for the range, a loaded texture), or the
//!   title's addresses were refused.
//! - [`FAR`]: the slot's texture is released, nothing requested, or the
//!   request is two levels or more away.
//!
//! Evicted first: the lowest tier, then the least recently kept. A decision
//! scans the kept side oldest first, at least [`SCAN_MIN`] textures and until
//! what is not [`REQUESTED`] covers the bytes to free, at most [`SCAN_MAX`];
//! past the scan it is today's order (counted). A [`REQUESTED`] texture is
//! dropped only when the budget asks for more than everything else scanned
//! (counted: must be zero in a normal flight).
//!
//! The addresses: the slot array pointer comes from the front end's mip
//! table (`larp_game::mips`, keyed by the image's hash, every replaced entry
//! compared byte for byte at install) and must equal the hook table's
//! (`larp_game::hooks` `MipCounts::slots`, keyed by the same hash): two
//! tables of this exact image. Otherwise the signals are refused with a line
//! and `1` keeps today's order. The starved flag and the pressure byte
//! (`MipCounts::starved`, `pressure`) are read once a frame as alarms.
//!
//! **`report`**: no change of behaviour. Every keep, ask (a change answered
//! from a kept texture, or not found), supersede, drop and the store's size
//! after each trim are queued (a leaf lock; at most [`EVENTS_MAX`], the rest
//! counted lost) and replayed on a thread of their own ("larp-kept-order",
//! every 100 ms) into model stores of names and bytes:
//!
//! - two at the store's own size (cut to the real store's bytes after every
//!   trim that dropped): today's order (its hits checked against the real
//!   ones: the replay's own error) and the title's order. The difference is
//!   what the new order would have done: hits gained, MB of makes and
//!   uploads saved (the found textures' bytes; uploads are at most that),
//!   and the make time behind them (mean frame-thread make from
//!   `LARP_TEX_MAKE=report` when set, else the Z11 anchor of 0.54 ms for 21
//!   makes, said which);
//! - eight at fixed caps (256, 512, 1,024, 1,536 MB) under each order: the
//!   curve of hit rate against the store's size (card room decisions);
//! - every real drop with the tier the new order gave it at the drop, and
//!   every later ask of a dropped name (an eviction regretted), by tier.
//!
//! **`1`**: the store's drops (the budget's trim and `LARP_KEPT_CAP_MB`'s
//! cap) in the title's order; the replay runs as in `report` (its "today's
//! order" model is then the counterfactual).
//!
//! Must be zero (both modes, in the line): a kept texture handed back with
//! another description (the store's existing check, `super::KEPT_OTHER_DESC`)
//! or different bytes (`LARP_KEPT_CHECK`, diagnostics builds); with `1`, a
//! drop decision that took more than 50 us (timed: every trim and cap pass
//! that dropped, on whatever thread runs it: submit or stream tick). A line
//! every 5 s and at exit. No picture change: only which released textures
//! stay cached.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::{Name, TitleSlot};

/// Tiers, evicted lowest first ([module comment](self)).
pub(super) const FAR: u8 = 0;
pub(super) const UNKNOWN: u8 = 1;
pub(super) const NEAR: u8 = 2;
pub(super) const REQUESTED: u8 = 3;
const TIER_NAMES: [&str; 4] = ["far", "unknown", "near", "requested now"];

/// A decision scans at least this many kept textures, and at most this many.
const SCAN_MIN: usize = 64;
const SCAN_MAX: usize = 1024;
/// Events queued at most between two replays.
const EVENTS_MAX: usize = 1 << 20;
/// A decision longer than this is counted (must be zero with `1`).
const LONG_NS: u64 = 50_000;
/// The caps of the curve, MB.
const CAPS_MB: [u64; 4] = [256, 512, 1024, 1536];
/// Names remembered as dropped (for the regret count) at most.
const GHOSTS_MAX: usize = 1 << 20;
/// A frame-thread make's mean when `LARP_TEX_MAKE=report` is not set: Z11,
/// 21 makes a frame took 0.54 ms [measured].
const ANCHOR_MAKE_NS: u64 = 540_000 / 21;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Mode {
    Report,
    Use,
}

static START: OnceLock<Instant> = OnceLock::new();

/// The switch, read once; with it set the report starts then.
pub(super) fn mode() -> Option<Mode> {
    static MODE: OnceLock<Option<Mode>> = OnceLock::new();
    *MODE.get_or_init(|| {
        let v = std::env::var("LARP_KEPT_ORDER").unwrap_or_default().trim().to_ascii_lowercase();
        let m = match v.as_str() {
            "" | "0" | "off" => return None,
            "report" => Mode::Report,
            "1" | "on" => Mode::Use,
            other => {
                tracing::warn!("LARP_KEPT_ORDER: {other:?} is neither report nor 1; off");
                return None;
            }
        };
        let _ = START.set(Instant::now());
        tracing::info!(
            "LARP_KEPT_ORDER={v}: {}; the store's events replayed into model stores (today's order and the title's, at \
             the store's own size and at {CAPS_MB:?} MB); a line every 5 s and at exit",
            match m {
                Mode::Report => "report only, the store's order is today's (least recently kept first)",
                Mode::Use => "the kept store drops in the title's order (lowest tier of the title's mip slot first, then \
                              least recently kept)",
            }
        );
        crate::stall::on_exit(|| {
            replay();
            line(true);
        });
        let spawned = std::thread::Builder::new().name("larp-kept-order".into()).spawn(|| {
            let mut said = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(100));
                replay();
                if said.elapsed() >= Duration::from_secs(5) {
                    said = Instant::now();
                    line(false);
                }
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "LARP_KEPT_ORDER: the replay thread was not started (nothing replayed)");
        }
        Some(m)
    })
}

#[inline]
fn on() -> bool {
    mode().is_some()
}

// ------------------------------------------------------------ the title

/// The title's addresses (absolute) the order reads.
#[derive(Clone, Copy)]
struct Title {
    /// `g_tex_mip_slots`: a pointer to the 16-byte slots.
    slots: usize,
    /// `g_mem_stream_starved`, `g_mem_stream_pressure` (u8 each).
    starved: usize,
    pressure: usize,
}

static TITLE: OnceLock<Title> = OnceLock::new();
static REFUSED: OnceLock<String> = OnceLock::new();

/// The front end's install (`apps/larp` `mips::install`, after its table
/// for this image's hash was found and every entry compared): the image at
/// `base`, its mip slot pointer at `slots_rva` by the mip table, and the
/// hook table's (slot pointer, starved flag, pressure byte) for the same
/// hash, none if that table does not know the image. Off: nothing.
pub fn order_signals(base: usize, slots_rva: usize, hooks: Option<(usize, usize, usize)>) {
    if !on() {
        return;
    }
    let refuse = |why: String| {
        tracing::warn!("LARP_KEPT_ORDER: the title's signals are refused: {why}; =1 keeps today's order");
        let _ = REFUSED.set(why);
    };
    match hooks {
        None => refuse("the hook table does not know this image (its hash)".into()),
        Some((s, ..)) if s != slots_rva => refuse(format!(
            "the two tables of this image disagree on the mip slot pointer (title+{slots_rva:#x} by the mip table, \
             title+{s:#x} by the hook table)"
        )),
        Some((_, starved, pressure)) => {
            let _ = TITLE.set(Title { slots: base + slots_rva, starved: base + starved, pressure: base + pressure });
            tracing::info!(
                "LARP_KEPT_ORDER: the title's mip slots read at title+{slots_rva:#x} (both tables of this image \
                 agree), the starved flag at title+{starved:#x} and the pressure byte at title+{pressure:#x}"
            );
        }
    }
}

/// The slot array's address now; 0 with no title or no array yet.
fn slot_base() -> usize {
    let Some(t) = TITLE.get() else { return 0 };
    // SAFETY: the title's global pointer (its address checked above).
    unsafe { std::ptr::read_volatile(t.slots as *const usize) }
}

/// The slot base for a decision in the title's order: with `1` and the
/// title's addresses taken, and its array made.
pub(super) fn use_base() -> Option<usize> {
    (mode() == Some(Mode::Use)).then(slot_base).filter(|&b| b != 0)
}

/// The tier of a kept texture of first level entry `first` whose range had
/// `slot` ([module comment](self)), the slot array at `base` (not 0).
fn tier(base: usize, slot: Option<TitleSlot>, first: u32) -> u8 {
    let Some(s) = slot else { return UNKNOWN };
    if base == 0 || s.entries <= first {
        return UNKNOWN;
    }
    let k = (s.entries - first).min(255) as u8;
    let at = base + 16 * usize::from(s.index);
    // SAFETY: the title's slot array and an index the title gave (the u16 at
    // a live texinfo+6, as its own code reads it); plain reads of a slot it
    // may be changing: a hint.
    let (texture, pending, requested, resident) = unsafe {
        (
            std::ptr::read_volatile(at as *const u64),
            std::ptr::read_volatile((at + 11) as *const u8),
            std::ptr::read_volatile((at + 12) as *const u8),
            std::ptr::read_volatile((at + 14) as *const u8),
        )
    };
    if texture == 0 || requested == 0 {
        return FAR;
    }
    if requested == k && (resident != k || pending > 0) {
        return REQUESTED;
    }
    if requested.abs_diff(k) <= 1 || resident == k {
        return NEAR;
    }
    FAR
}

/// The kept textures to drop for `need` bytes, in the title's order: from
/// `kept` (oldest first: since, bytes, slot, first level), scanned as the
/// module comment says; (tier, since) in drop order. The caller drops past
/// the list in today's order.
pub(super) fn victims(
    base: usize,
    kept: impl Iterator<Item = (u64, u64, Option<TitleSlot>, u32)>,
    need: u64,
) -> Vec<(u8, u64)> {
    let mut v: Vec<(u8, u64)> = Vec::new();
    let mut covered = 0u64;
    for (since, bytes, slot, first) in kept {
        if v.len() >= SCAN_MAX {
            break;
        }
        let t = tier(base, slot, first);
        if t < REQUESTED {
            covered += bytes;
        }
        v.push((t, since));
        if v.len() >= SCAN_MIN && covered >= need {
            break;
        }
    }
    v.sort_unstable();
    v
}

// ------------------------------------------------------------ the store's calls

static DECISIONS: AtomicU64 = AtomicU64::new(0);
static DECISIONS_LONG: AtomicU64 = AtomicU64::new(0);
static DECISION_MAX_NS: AtomicU64 = AtomicU64::new(0);
static DECISION_NS: AtomicU64 = AtomicU64::new(0);
/// With `1`: drops in the title's order, past the scan in today's order, and
/// of a texture the title requests now.
static ORDERED: AtomicU64 = AtomicU64::new(0);
static FELL_BACK: AtomicU64 = AtomicU64::new(0);
static DROPPED_REQUESTED: AtomicU64 = AtomicU64::new(0);
/// Frames sampled; with the title's starved flag, with its pressure byte.
static FRAMES: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static LAST_FRAME: AtomicU64 = AtomicU64::new(u64::MAX);
/// The real store's kept bytes after its last change of size we saw.
static REAL_KEPT: AtomicU64 = AtomicU64::new(0);

/// The start of a decision (a trim or cap pass that may drop): `None` off.
#[inline]
pub(super) fn begin() -> Option<Instant> {
    on().then(Instant::now)
}

/// A decision begun at `from` dropped `n` textures (`0`: not counted), in
/// the title's order `ordered` of them, past the scan `fell_back`, of them
/// requested now `requested`; the store keeps `kept` bytes after it.
pub(super) fn decided(from: Option<Instant>, n: u64, ordered: u64, fell_back: u64, requested: u64, kept: u64) {
    let Some(from) = from else { return };
    if n == 0 {
        return;
    }
    let ns = from.elapsed().as_nanos() as u64;
    DECISIONS.fetch_add(1, Relaxed);
    DECISION_NS.fetch_add(ns, Relaxed);
    DECISION_MAX_NS.fetch_max(ns, Relaxed);
    if ns > LONG_NS {
        DECISIONS_LONG.fetch_add(1, Relaxed);
    }
    ORDERED.fetch_add(ordered, Relaxed);
    FELL_BACK.fetch_add(fell_back, Relaxed);
    DROPPED_REQUESTED.fetch_add(requested, Relaxed);
    REAL_KEPT.store(kept, Relaxed);
    note(Ev::Size { bytes: kept });
}

/// Once a frame (the store's look at the card, `super::submission`): the
/// title's starved flag and pressure byte sampled.
pub(super) fn frame_sample(frame: u64) {
    if !on() || LAST_FRAME.swap(frame, Relaxed) == frame {
        return;
    }
    let Some(t) = TITLE.get() else { return };
    // SAFETY: the title's globals (addresses checked at install).
    let (starved, pressure) =
        unsafe { (std::ptr::read_volatile(t.starved as *const u8), std::ptr::read_volatile(t.pressure as *const u8)) };
    FRAMES[0].fetch_add(1, Relaxed);
    FRAMES[1].fetch_add(u64::from(starved != 0), Relaxed);
    FRAMES[2].fetch_add(u64::from(pressure != 0), Relaxed);
}

/// What the replay takes from the store.
enum Ev {
    /// A texture of `name` went to the kept side.
    Kept { name: Name, bytes: u64, slot: Option<TitleSlot> },
    /// A change asked for `name`: answered from a kept texture of `bytes`,
    /// or not found (`bytes` 0).
    Ask { name: Name, hit: bool, bytes: u64 },
    /// A kept texture of `name` was replaced by a new one of its name.
    Gone { name: Name },
    /// The store dropped a kept texture; the tier the title's order gave it.
    Dropped { name: Name, bytes: u64, tier: u8 },
    /// The store's kept bytes after a decision that dropped.
    Size { bytes: u64 },
}

static EVENTS: Mutex<Vec<Ev>> = Mutex::new(Vec::new());
static EVENTS_LOST: AtomicU64 = AtomicU64::new(0);

fn note(ev: Ev) {
    let mut q = EVENTS.lock().unwrap_or_else(|e| e.into_inner());
    if q.len() >= EVENTS_MAX {
        EVENTS_LOST.fetch_add(1, Relaxed);
        return;
    }
    q.push(ev);
}

/// `name`'s texture of `bytes` went to the kept side; `kept` the store's
/// bytes now.
pub(super) fn kept(name: Name, bytes: u64, slot: Option<TitleSlot>, kept: u64) {
    if on() {
        REAL_KEPT.store(kept, Relaxed);
        note(Ev::Kept { name, bytes, slot });
    }
}

/// A change asked for `name`: found kept (`bytes`), or not found.
pub(super) fn asked(name: Name, hit: bool, bytes: u64) {
    if on() {
        note(Ev::Ask { name, hit, bytes });
    }
}

/// A kept texture of `name` was replaced by a new texture of its name.
pub(super) fn gone(name: Name) {
    if on() {
        note(Ev::Gone { name });
    }
}

/// The store dropped `name`'s kept texture; `tier` if the decision gave it
/// one, else read now.
pub(super) fn dropped(name: Name, bytes: u64, slot: Option<TitleSlot>, tier_given: Option<u8>) {
    if !on() {
        return;
    }
    let t = tier_given.unwrap_or_else(|| tier(slot_base(), slot, name.first));
    note(Ev::Dropped { name, bytes, tier: t });
}

// ------------------------------------------------------------ the replay

/// A model store: names and bytes, no textures.
struct Model {
    title: bool,
    /// Fixed cap, bytes; none: cut to the real store's size.
    cap: Option<u64>,
    map: HashMap<Name, (u64, u64, Option<TitleSlot>)>,
    by: BTreeMap<u64, Name>,
    bytes: u64,
    tick: u64,
    hits: u64,
    hit_bytes: u64,
    misses: u64,
    /// Asks of a name this model dropped.
    regret: u64,
    ghosts: HashMap<Name, ()>,
}

impl Model {
    fn new(title: bool, cap: Option<u64>) -> Model {
        Model {
            title,
            cap,
            map: HashMap::new(),
            by: BTreeMap::new(),
            bytes: 0,
            tick: 0,
            hits: 0,
            hit_bytes: 0,
            misses: 0,
            regret: 0,
            ghosts: HashMap::new(),
        }
    }

    fn take(&mut self, name: &Name) -> Option<u64> {
        let (since, bytes, _) = self.map.remove(name)?;
        self.by.remove(&since);
        self.bytes = self.bytes.saturating_sub(bytes);
        Some(bytes)
    }

    fn kept(&mut self, name: Name, bytes: u64, slot: Option<TitleSlot>, base: usize) {
        self.take(&name);
        self.ghosts.remove(&name);
        if self.cap.is_some_and(|c| bytes > c) {
            return;
        }
        self.tick += 1;
        self.map.insert(name, (self.tick, bytes, slot));
        self.by.insert(self.tick, name);
        self.bytes += bytes;
        if let Some(c) = self.cap {
            self.shrink_to(c, base);
        }
    }

    /// An ask: the bytes found, none for a miss.
    fn ask(&mut self, name: &Name) -> Option<u64> {
        match self.take(name) {
            Some(b) => {
                self.hits += 1;
                self.hit_bytes += b;
                Some(b)
            }
            None => {
                self.misses += 1;
                if self.ghosts.remove(name).is_some() {
                    self.regret += 1;
                }
                None
            }
        }
    }

    fn evict(&mut self, since: u64) {
        let Some(name) = self.by.remove(&since) else { return };
        if let Some((_, b, _)) = self.map.remove(&name) {
            self.bytes = self.bytes.saturating_sub(b);
        }
        if self.ghosts.len() >= GHOSTS_MAX {
            self.ghosts.clear();
        }
        self.ghosts.insert(name, ());
    }

    fn shrink_to(&mut self, target: u64, base: usize) {
        if self.bytes <= target {
            return;
        }
        if self.title {
            let need = self.bytes - target;
            let order = victims(
                base,
                self.by.iter().filter_map(|(&s, n)| self.map.get(n).map(|e| (s, e.1, e.2, n.first))),
                need,
            );
            for (_, since) in order {
                if self.bytes <= target {
                    break;
                }
                self.evict(since);
            }
        }
        while self.bytes > target {
            let Some((&since, _)) = self.by.first_key_value() else { break };
            self.evict(since);
        }
    }
}

/// Everything the replay counts, since the start.
#[derive(Clone, Copy, Default)]
struct Tot {
    asks: u64,
    real_hits: u64,
    real_hit_bytes: u64,
    /// Real drops and their bytes, by the tier the title's order gave them.
    dropped: [u64; 4],
    dropped_bytes: u64,
    /// Asks of a name the real store dropped, by that tier, and their bytes
    /// (the dropped texture's).
    regret: [u64; 4],
    regret_bytes: u64,
    /// The two models at the store's own size: hits, hit bytes, regrets.
    same: [[u64; 3]; 2],
}

struct Replay {
    same: [Model; 2],
    caps: Vec<Model>,
    ghosts: HashMap<Name, (u8, u64)>,
    tot: Tot,
    /// The line's last totals and when.
    last: Tot,
    last_at: Instant,
}

static REPLAY: Mutex<Option<Replay>> = Mutex::new(None);

/// Takes the queued events into the models.
fn replay() {
    let events = std::mem::take(&mut *EVENTS.lock().unwrap_or_else(|e| e.into_inner()));
    let mut g = REPLAY.lock().unwrap_or_else(|e| e.into_inner());
    let r = g.get_or_insert_with(|| Replay {
        same: [Model::new(false, None), Model::new(true, None)],
        caps: CAPS_MB.iter().flat_map(|&mb| [Model::new(false, Some(mb << 20)), Model::new(true, Some(mb << 20))]).collect(),
        ghosts: HashMap::new(),
        tot: Tot::default(),
        last: Tot::default(),
        last_at: *START.get().unwrap_or(&Instant::now()),
    });
    if events.is_empty() {
        return;
    }
    let base = slot_base();
    for ev in events {
        match ev {
            Ev::Kept { name, bytes, slot } => {
                r.ghosts.remove(&name);
                for m in r.same.iter_mut().chain(r.caps.iter_mut()) {
                    m.kept(name, bytes, slot, base);
                }
            }
            Ev::Ask { name, hit, bytes } => {
                r.tot.asks += 1;
                if hit {
                    r.tot.real_hits += 1;
                    r.tot.real_hit_bytes += bytes;
                } else if let Some((t, b)) = r.ghosts.remove(&name) {
                    r.tot.regret[usize::from(t.min(3))] += 1;
                    r.tot.regret_bytes += b;
                }
                for m in r.same.iter_mut().chain(r.caps.iter_mut()) {
                    m.ask(&name);
                }
            }
            Ev::Gone { name } => {
                for m in r.same.iter_mut().chain(r.caps.iter_mut()) {
                    m.take(&name);
                }
            }
            Ev::Dropped { name, bytes, tier } => {
                r.tot.dropped[usize::from(tier.min(3))] += 1;
                r.tot.dropped_bytes += bytes;
                if r.ghosts.len() >= GHOSTS_MAX {
                    r.ghosts.clear();
                }
                r.ghosts.insert(name, (tier, bytes));
            }
            Ev::Size { bytes } => {
                for m in &mut r.same {
                    m.shrink_to(bytes, base);
                }
            }
        }
    }
    for (i, m) in r.same.iter().enumerate() {
        r.tot.same[i] = [m.hits, m.hit_bytes, m.regret];
    }
}

/// The mean frame-thread make in ns and where it comes from.
fn make_ns() -> (u64, &'static str) {
    match crate::texheap::make::frame_makes() {
        Some((n, ns)) if n > 0 => (ns / n, "measured (LARP_TEX_MAKE=report)"),
        _ => (ANCHOR_MAKE_NS, "the Z11 anchor, 0.54 ms for 21 makes; set LARP_TEX_MAKE=report to measure"),
    }
}

/// The premise counts that must stay zero: a name found with another
/// description, a found texture's bytes different (`LARP_KEPT_CHECK`).
fn wrong() -> (u64, u64) {
    (super::WRONG[super::KEPT_OTHER_DESC].load(Relaxed), super::WRONG[super::KEPT_DIFFERENT].load(Relaxed))
}

/// The line: the window since the last one (per minute), or at exit the
/// totals since the start; the curve since the start in both.
fn line(exit: bool) {
    let Some(mode) = mode() else { return };
    let got = if exit { REPLAY.try_lock().ok() } else { Some(REPLAY.lock().unwrap_or_else(|e| e.into_inner())) };
    let mut g = match got {
        Some(g) => g,
        None => {
            tracing::info!("kept order (LARP_KEPT_ORDER) at exit: the replay is busy; no line");
            return;
        }
    };
    let Some(r) = g.as_mut() else { return };
    let now = Instant::now();
    let (base, since) = if exit {
        (Tot::default(), *START.get().unwrap_or(&r.last_at))
    } else {
        (r.last, r.last_at)
    };
    let t = r.tot;
    r.last = t;
    r.last_at = now;
    let minutes = now.duration_since(since).as_secs_f64().max(1.0) / 60.0;
    let d = |a: u64, b: u64| a.saturating_sub(b);
    let asks = d(t.asks, base.asks);
    let real = d(t.real_hits, base.real_hits);
    let real_mb = d(t.real_hit_bytes, base.real_hit_bytes) as f64 / 1048576.0;
    let today = d(t.same[0][0], base.same[0][0]);
    let title = d(t.same[1][0], base.same[1][0]);
    let today_mb = d(t.same[0][1], base.same[0][1]) as f64 / 1048576.0;
    let title_mb = d(t.same[1][1], base.same[1][1]) as f64 / 1048576.0;
    let pct = |h: u64| if asks == 0 { 0.0 } else { 100.0 * h as f64 / asks as f64 };
    let gained = title as i64 - today as i64;
    let gained_mb = title_mb - today_mb;
    let (make, make_from) = make_ns();
    let make_ms = gained as f64 * make as f64 / 1e6;
    let dropped: Vec<u64> = (0..4).map(|i| d(t.dropped[i], base.dropped[i])).collect();
    let regret: Vec<u64> = (0..4).map(|i| d(t.regret[i], base.regret[i])).collect();
    let tiers = |v: &Vec<u64>| (0..4).map(|i| format!("{} {}", TIER_NAMES[i], v[i])).collect::<Vec<_>>().join(", ");
    let curve: Vec<String> = CAPS_MB
        .iter()
        .enumerate()
        .map(|(i, mb)| {
            let (a, b) = (&r.caps[2 * i], &r.caps[2 * i + 1]);
            let all = (a.hits + a.misses).max(1) as f64;
            format!("{mb} MB {:.1} / {:.1}", 100.0 * a.hits as f64 / all, 100.0 * b.hits as f64 / all)
        })
        .collect();
    let decisions = DECISIONS.load(Relaxed);
    let mean_us = DECISION_NS.load(Relaxed) as f64 / decisions.max(1) as f64 / 1e3;
    let (other_desc, different) = wrong();
    let frames = [FRAMES[0].load(Relaxed), FRAMES[1].load(Relaxed), FRAMES[2].load(Relaxed)];
    let signals = match (TITLE.get(), REFUSED.get()) {
        (Some(_), _) => "the title's mip slots read".to_owned(),
        (None, Some(why)) => format!("REFUSED ({why})"),
        (None, None) => "not yet given (no install)".to_owned(),
    };
    tracing::info!(
        "kept order (LARP_KEPT_ORDER={}){}: signals: {signals}; {}: kept-store asks {asks} (real: from a kept texture \
         {real} = {:.1} %, {real_mb:.1} MB; missed {:.1} %); replay at the store's own size: today's order {today} hits \
         ({:.1} %, replay check against the real {real}), the title's order {title} ({:.1} %): {gained:+} hits, \
         {gained_mb:+.1} MB of makes and uploads saved ({:+.1} MB a minute), {make_ms:+.1} ms of make time ({:+.2} ms a \
         minute; {:.1} us a make, {make_from}); real drops {} ({:.1} MB) by the title's tier at the drop: {}; later asked \
         again (regretted) {} ({:.1} MB): {}; the title-order model's regrets {}, today's model's {}; decisions that \
         dropped since the start {decisions} (mean {mean_us:.1} us, longest {:.1} us, over 50 us {} [must be 0 with =1]); \
         with =1 drops in the title's order {}, past the scan in today's order {}, of a texture requested now {} [must be \
         0]; must be 0: names found with another description {other_desc}, found bytes different (LARP_KEPT_CHECK) \
         {different}; title alarms since the start: frames {}, starved {}, under pressure {}; kept now {} MB; events \
         lost {}; cap curve since the start, hit % today's order / the title's: {}",
        match mode {
            Mode::Report => "report",
            Mode::Use => "1",
        },
        if exit { " at exit" } else { "" },
        if exit { "since the start" } else { "since the last line" },
        pct(real),
        100.0 - pct(real),
        pct(today),
        pct(title),
        gained_mb / minutes,
        make_ms / minutes,
        make as f64 / 1e3,
        dropped.iter().sum::<u64>(),
        d(t.dropped_bytes, base.dropped_bytes) as f64 / 1048576.0,
        tiers(&dropped),
        regret.iter().sum::<u64>(),
        d(t.regret_bytes, base.regret_bytes) as f64 / 1048576.0,
        tiers(&regret),
        d(t.same[1][2], base.same[1][2]),
        d(t.same[0][2], base.same[0][2]),
        DECISION_MAX_NS.load(Relaxed) as f64 / 1e3,
        DECISIONS_LONG.load(Relaxed),
        ORDERED.load(Relaxed),
        FELL_BACK.load(Relaxed),
        DROPPED_REQUESTED.load(Relaxed),
        frames[0],
        frames[1],
        frames[2],
        REAL_KEPT.load(Relaxed) >> 20,
        EVENTS_LOST.load(Relaxed),
        curve.join("; "),
    );
}
