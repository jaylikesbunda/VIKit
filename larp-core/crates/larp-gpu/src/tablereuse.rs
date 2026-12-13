//! `LARP_TABLE_REUSE=report`: how much of the table work a frame repeats.
//!
//! A table's host list is built by [`crate::draw`]'s `State::stand` and found
//! again at later binds only while the same host list, live serial and view
//! heap stand (the list is per-list scratch memory). Across lists and frames
//! the same title table is walked anew even when nothing it depends on has
//! changed. This module keeps, per recording thread, a cheap memo of each
//! title table address and what its last build produced, and at the next
//! build or bind of that table asks whether anything named in the existing
//! change logs has touched it since:
//!
//! * the title wrote the table (the 32-byte records it walked differ, or a
//!   persistent table's count of device writes moved);
//! * a resource was released ([`crate::descriptor::ended_in`]);
//! * a host copy of memory an entry reads changed
//!   ([`crate::descriptor::stage::changes_in`]);
//! * or one of those logs overflowed, so the answer is unknown.
//!
//! It counts what a later reuse could have saved, never reuses anything: the
//! memo is report-only and nothing a bind reads changes. The `table reuse:`
//! line of the 5 s report carries the counts, the memo's size and the part of
//! a call the memo itself costs (one call in [`SAMPLE`] timed).
//!
//! A first sight at a new address is also matched by content: the memo's
//! entries are indexed by (layout, hash of the records), so a table the title
//! wrote into a new place of a per-frame ring is counted as a content match,
//! and how many of those name unchanged resources is counted too. Repeats of
//! one address are counted by the gap in frames between them (the ring's
//! size).
//!
//! The memo is thread-local (no lock on the recording path). A would-be
//! reuse whose last build was in another host list is counted too: its list
//! lives in that list's scratch memory, which is recycled when the list ends,
//! so it cannot be bound here without long-lived slots. That is the reason
//! Stage B would need them for a cross-list reuse.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;

use crate::descriptor::stage;

/// One call in this many is timed for the memo's own cost.
const SAMPLE: u64 = 64;
/// One bind in this many has its reuse checked in verify mode.
const VERIFY_SAMPLE: u64 = 64;
/// Title tables the memo keeps per thread; the oldest is dropped past it.
const MOST: usize = 1 << 14;
/// Watched ranges kept per table; a table with more is compared to all
/// changes (conservative: counted as changed when any change is told).
const WATCHES_MOST: usize = 256;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Report,
    Verify,
    Reuse,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let Some(v) = std::env::var_os("LARP_TABLE_REUSE") else { return Mode::Off };
        let text = v.to_string_lossy();
        match text.trim().to_ascii_lowercase().as_str() {
            "report" => {
                tracing::info!(
                    "LARP_TABLE_REUSE=report: table builds and binds are compared with a memo of their last build; \
                     the 5 s line counts what a reuse would have saved (nothing is reused)"
                );
                Mode::Report
            }
            "verify" => {
                tracing::info!(
                    "LARP_TABLE_REUSE=verify: as report, and one bind in {VERIFY_SAMPLE} whose memo says it would \
                     reuse has its descriptors and readiness compared with the walk's (nothing is reused)"
                );
                Mode::Verify
            }
            "1" | "on" => {
                tracing::info!(
                    "LARP_TABLE_REUSE=1: texture/sampler entries are reused from the memo when it says unchanged \
                     and their kind still matches; buffer and constant entries are redone and readiness runs for \
                     every entry"
                );
                Mode::Reuse
            }
            "0" | "off" | "" => Mode::Off,
            other => {
                tracing::warn!(
                    value = other,
                    "LARP_TABLE_REUSE: not one of report, verify, 1, 0; table reuse is not counted"
                );
                Mode::Off
            }
        }
    })
}

/// Whether the memo is kept at all (cheap: one cached bool).
#[inline]
pub(crate) fn on() -> bool {
    mode() != Mode::Off
}

/// Whether one bind in [`VERIFY_SAMPLE`] is checked against the memo (under
/// `verify`, and under `1` too: the sampled bind takes the full path).
#[inline]
fn verifying() -> bool {
    matches!(mode(), Mode::Verify | Mode::Reuse)
}

/// Whether this bind is the verify sample. Taken once per bind.
#[inline]
pub(crate) fn verify_now() -> bool {
    verifying() && verify_sampled()
}

/// Whether texture/sampler entries may be reused.
#[inline]
pub(crate) fn reusing() -> bool {
    mode() == Mode::Reuse
}

fn tsc() -> u64 {
    // SAFETY: reads the counter, no memory.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// This call's number in the per-thread sample sequence (a per-thread count:
/// no shared atomic on the recording path).
#[inline]
fn sample_count() -> u64 {
    use std::cell::Cell;
    thread_local! {
        static N: Cell<u64> = const { Cell::new(0) };
    }
    N.with(|n| {
        let next = n.get().wrapping_add(1);
        n.set(next);
        next
    })
}

/// Why a table's last build could or could not have been reused, for the
/// line. [`Reason::Reuse`] is the only one a reuse would serve.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Reason {
    Reuse = 0,
    /// No memo of the table: its first build seen.
    First,
    /// The same title address with another layout.
    Layout,
    /// The title wrote the table since: the records differ, or a persistent
    /// table's device writes moved.
    Written,
    /// A change log overflowed since: the answer is unknown.
    Overflow,
    /// A release ended a view one of the table's entries names.
    Released,
    /// A host copy of memory one of the table's entries reads changed.
    Memory,
    /// A count the walk stands under moved (a staged slot, an emptied bit,
    /// a buffer object's lock): the standing list is taken again.
    CountMoved,
}
const REASONS: usize = Reason::CountMoved as usize + 1;

static SEEN: AtomicU64 = AtomicU64::new(0);
static REASON: [AtomicU64; REASONS] = [const { AtomicU64::new(0) }; REASONS];
/// Builds of persistent tables seen (of [`SEEN`]).
static PERSISTENT: AtomicU64 = AtomicU64::new(0);
/// Would-be reuses (of [`Reason::Reuse`]) of a transient table last built in
/// another host list: its list is in that list's scratch memory, recycled
/// when the list ends, so it cannot be bound here without long-lived slots.
static OTHER_LIST: AtomicU64 = AtomicU64::new(0);
/// First sights at a new address whose layout and records hash match a memo
/// entry, and how those classify against it (whether the resources it names
/// are unchanged).
static CONTENT: AtomicU64 = AtomicU64::new(0);
static CONTENT_WHY: [AtomicU64; REASONS] = [const { AtomicU64::new(0) }; REASONS];
/// Entry-level compares at a first sight with no content match: tables
/// compared with the nearest entry of the same layout, first sights with no
/// such entry, differing entries by kind, and tables whose only differences
/// are buffer windows or constant addresses (their texture entries match).
static NEAREST_TABLES: AtomicU64 = AtomicU64::new(0);
static NEAREST_NONE: AtomicU64 = AtomicU64::new(0);
static NEAREST_DIFF: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
static NEAREST_ONLY_BC: AtomicU64 = AtomicU64::new(0);
/// Of those compares, the entries in the union and those that match.
static NEAREST_ENTRIES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// The same at a repeat of one address (a standing-list bind or a rebuild).
static BIND_TABLES: AtomicU64 = AtomicU64::new(0);
static BIND_DIFF: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
static BIND_ONLY_BC: AtomicU64 = AtomicU64::new(0);
static BIND_ENTRIES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
/// Verify mode: binds checked whose memo said reuse, and of them the ones with
/// no mismatch; mismatches by [`VERIFY_NAMES`].
static VERIFY_TABLES: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
const VERIFY_NAMES: [&str; 5] = ["word", "owed", "kind", "only in the memo", "only now"];
static VERIFY_WHY: [AtomicU64; VERIFY_NAMES.len()] = [const { AtomicU64::new(0) }; VERIFY_NAMES.len()];
/// The word mismatches by the kind now there, and the kind mismatches by the
/// memo's kind and the now kind.
static VERIFY_WORD_KIND: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
static VERIFY_KIND: [[AtomicU64; KINDS]; 2] = [
    [const { AtomicU64::new(0) }; KINDS],
    [const { AtomicU64::new(0) }; KINDS],
];

/// Repeats of one title address by the gap in frames, in [`GAP_NAMES`].
static GAP: [AtomicU64; GAP_NAMES.len()] = [const { AtomicU64::new(0) }; GAP_NAMES.len()];
const GAP_NAMES: [&str; 13] = ["1", "2", "3", "4", "5", "6", "7", "8", "9-16", "17-32", "33-64", "65-128", ">128"];
/// Entries the thread memos hold now, and the most they have held.
static MEMO: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
/// Cost of detailed samples and of cheap calls, kept apart: the two paths
/// deliberately do different amounts of work now.
static TICKS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static CALLS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The bucket of [`GAP`] a repeat after `frames` frames falls in.
fn gap_bucket(frames: u64) -> usize {
    match frames {
        0 | 1 => 0,
        2..=8 => frames as usize - 1,
        9..=16 => 8,
        17..=32 => 9,
        33..=64 => 10,
        65..=128 => 11,
        _ => 12,
    }
}

/// What a memo entry is compared against at the next build or bind.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Now {
    pub(crate) seq: u64,
    pub(crate) ended: u64,
    pub(crate) writes: u64,
    pub(crate) counts: [u64; 4],
}

/// What the memo keeps of one title table.
#[derive(Clone)]
pub(crate) struct Entry {
    layout: u64,
    /// The host list it was built in.
    list: u64,
    /// The host table it produced: the scratch chunk and the byte offset.
    /// (Kept for the reuse of a later stage; the report reads none of it.)
    #[allow(dead_code)]
    host: (usize, u64),
    /// The change-log positions when the build began, and the title's
    /// device writes of a persistent table then.
    seq: u64,
    ended: u64,
    writes: u64,
    /// A hash of the 32-byte records the walk read, in entry order.
    records: u64,
    counts: [u64; 4],
    /// The frame it was last met in (0: never), for the repeat gaps.
    last: u64,
    /// Whether `entries` and `watches` are worked out (they are on the
    /// second sight, so a table met once costs none of that).
    filled: bool,
    /// The view table entries its records name, sorted.
    entries: Vec<u32>,
    /// The title memory ranges its entries read, sorted and joined.
    watches: Vec<(u64, u64)>,
    /// Fast rejection stamps of `watches` and `entries`: the page-generation
    /// sum of the watched ranges (`None`: one spans too many pages for the
    /// filter), the large-change generation, and the release-generation sum
    /// of the entries. Equal stamps prove an unrelated change or release did
    /// not touch this entry without scanning either ring.
    watch_gen: Option<u64>,
    large_gen: u64,
    entries_gen: u64,
    /// By table slot, what the entry became: [`pack_slot`]'s kind and word,
    /// sorted by slot. What an entry-level compare aligns. Filled only by a
    /// detailed (sampled or verify) walk; `slots_records` says which records
    /// hash it belongs to, so a cheap walk in between cannot make it look current.
    slots: Vec<u64>,
    slots_records: Option<u64>,
}

/// What an entry of a table is, for the entry-level compare.
pub(crate) const TEXTURE: u32 = 0;
pub(crate) const BUFFER: u32 = 1;
pub(crate) const CONSTANT: u32 = 2;
pub(crate) const OTHER: u32 = 3;
pub(crate) const KINDS: usize = 4;

/// A table slot's entry for the compare: the slot (16 bits), the kind
/// ([`TEXTURE`], [`BUFFER`], [`CONSTANT`], [`OTHER`]), whether its work was
/// owed, and the host word it became.
pub(crate) fn pack_slot(slot: u32, kind: u32, owed: bool, word: u32) -> u64 {
    u64::from(slot & 0xFFFF) << 48
        | u64::from(kind & 0xF) << 40
        | u64::from(owed) << 39
        | u64::from(word)
}

fn slot_kind(packed: u64) -> usize {
    ((packed >> 40) & 0xF) as usize
}
fn slot_owed(packed: u64) -> bool {
    packed >> 39 & 1 != 0
}
fn slot_word(packed: u64) -> u32 {
    packed as u32
}

/// The per-thread memo, its eviction order and its content index.
#[derive(Default)]
pub(crate) struct Memo {
    map: crate::host::FastMap<u64, Entry>,
    /// (layout, records hash) of a filled entry to its address: a first sight
    /// at a new address finds the same table's earlier place.
    content: crate::host::FastMap<(u64, u64), u64>,
    /// The last filled address of each layout: a first sight with no content
    /// match compares its entries with it.
    by_layout: crate::host::FastMap<u64, u64>,
    /// (layout, slot) of a texture/sampler entry to its record hash and the
    /// host word it resolved to: what `=1` reuses.
    kept: crate::host::FastMap<(u64, u32), (u64, u32)>,
    order: VecDeque<u64>,
    cap: usize,
}

impl Drop for Memo {
    fn drop(&mut self) {
        MEMO.fetch_sub(self.map.len() as u64, Relaxed);
    }
}

impl Memo {
    fn new(cap: usize) -> Self {
        Memo {
            map: crate::host::FastMap::default(),
            content: crate::host::FastMap::default(),
            by_layout: crate::host::FastMap::default(),
            kept: crate::host::FastMap::default(),
            order: VecDeque::new(),
            cap,
        }
    }

    /// The filled entry with this layout and records hash, if one stands.
    fn content_at(&self, layout: u64, records: u64) -> Option<&Entry> {
        let address = *self.content.get(&(layout, records))?;
        let entry = self.map.get(&address)?;
        (entry.layout == layout && entry.records == records).then_some(entry)
    }

    /// Notes a sighting of `table` under `layout` and the records hash, with
    /// its change-log positions `now`, its host list and table, in `frame`.
    /// An entry already there is updated in place (no allocation); the oldest
    /// is evicted past the cap.
    fn note(
        &mut self,
        table: u64,
        layout: u64,
        records: u64,
        now: Now,
        list: u64,
        host: (usize, u64),
        frame: u64,
        count_gap: bool,
        index_content: bool,
    ) {
        let old = self.map.get(&table).map(|e| (e.layout, e.records, e.filled, e.last));
        if let Some((was_layout, was_records, _, was_last)) = old {
            if count_gap && was_last != 0 && frame > was_last {
                GAP[gap_bucket(frame - was_last)].fetch_add(1, Relaxed);
            }
            if index_content {
                if (was_layout, was_records) != (layout, records)
                    && self.content.get(&(was_layout, was_records)) == Some(&table)
                {
                    self.content.remove(&(was_layout, was_records));
                }
                if was_layout != layout && self.by_layout.get(&was_layout) == Some(&table) {
                    self.by_layout.remove(&was_layout);
                }
            }
            let filled = self.map[&table].filled;
            if filled && index_content {
                self.content.insert((layout, records), table);
                self.by_layout.insert(layout, table);
            }
            let e = self.map.get_mut(&table).unwrap();
            e.layout = layout;
            e.list = list;
            e.host = host;
            e.seq = now.seq;
            e.ended = now.ended;
            e.writes = now.writes;
            e.records = records;
            e.counts = now.counts;
            e.last = frame.max(was_last);
            return;
        }
        self.order.push_back(table);
        let n = MEMO.fetch_add(1, Relaxed) + 1;
        PEAK.fetch_max(n, Relaxed);
        self.map.insert(
            table,
            Entry {
                layout,
                list,
                host,
                seq: now.seq,
                ended: now.ended,
                writes: now.writes,
                records,
                counts: now.counts,
                last: frame,
                filled: false,
                entries: Vec::new(),
                watches: Vec::new(),
                watch_gen: None,
                large_gen: 0,
                entries_gen: 0,
                slots: Vec::new(),
                slots_records: None,
            },
        );
        while self.map.len() > self.cap {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(gone) = self.map.remove(&old) {
                MEMO.fetch_sub(1, Relaxed);
                if index_content {
                    if self.content.get(&(gone.layout, gone.records)) == Some(&old) {
                        self.content.remove(&(gone.layout, gone.records));
                    }
                    if self.by_layout.get(&gone.layout) == Some(&old) {
                        self.by_layout.remove(&gone.layout);
                    }
                }
            }
        }
    }
}

/// Whether one of `joined`'s ranges meets `[start, end)`.
fn meets(joined: &[(u64, u64)], (start, end): (u64, u64)) -> bool {
    let k = joined.partition_point(|r| r.1 <= start);
    joined.get(k).is_some_and(|r| r.0 < end)
}

/// `ranges` in order, those that meet joined.
fn joined(mut ranges: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    ranges.sort_unstable();
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(ranges.len());
    for (start, end) in ranges {
        match out.last_mut() {
            Some(last) if start <= last.1 => last.1 = last.1.max(end),
            _ => out.push((start, end)),
        }
    }
    out
}

/// Why `entry` (the memo of this table, none if first sight) could not be
/// reused now: the layout, records and writes it was built with against what
/// stands now, and whether the memory and release logs since its positions
/// met what it covers (`None`: overflowed). The pure part, driven by the
/// tests.
fn classify(
    entry: Option<&Entry>,
    layout: u64,
    records: u64,
    writes: u64,
    counts: [u64; 4],
    memory: Option<bool>,
    released: Option<bool>,
) -> Reason {
    let Some(e) = entry else { return Reason::First };
    if e.layout != layout {
        return Reason::Layout;
    }
    if e.records != records || e.writes != writes {
        return Reason::Written;
    }
    let (Some(memory), Some(released)) = (memory, released) else { return Reason::Overflow };
    if released {
        return Reason::Released;
    }
    if memory {
        return Reason::Memory;
    }
    if e.counts != counts {
        return Reason::CountMoved;
    }
    Reason::Reuse
}

/// Whether the host-copy changes and releases in `(e.seq, now.seq]` and
/// `(e.ended, now.ended]` meet what `e` covers. Each answer is an early-exit
/// scan of the lock-free ring; equal counts cost two comparisons and no scan.
fn log_state(e: &Entry, now: Now) -> (Option<bool>, Option<bool>) {
    let memory = if now.seq == e.seq {
        Some(false)
    } else if e.large_gen == stage::large_changes()
        && e.watch_gen.is_some_and(|before| stage::watch_generation_sum(&e.watches) == Some(before))
    {
        Some(false)
    } else {
        stage::any_change_in(e.seq, now.seq, |start, end| meets(&e.watches, (start, end)))
    };
    let released = if now.ended == e.ended {
        Some(false)
    } else if crate::descriptor::ended_generation_sum(&e.entries) == e.entries_gen {
        Some(false)
    } else {
        crate::descriptor::any_ended_in(e.ended, now.ended, |x| e.entries.binary_search(&x).is_ok())
    };
    (memory, released)
}

/// [`classify`] against the live rings.
fn classify_live(e: &Entry, now: Now, layout: u64, records: u64) -> Reason {
    let (memory, released) = log_state(e, now);
    classify(Some(e), layout, records, now.writes, now.counts, memory, released)
}

/// [`log_state`] for the reuse path, moving the entry's positions and fast
/// rejection stamps forward after a precise scan found nothing of theirs in
/// the interval. A collision or large change then costs one scan, not one at
/// every later bind.
fn clean_log_state(e: &mut Entry, now: Now) -> (Option<bool>, Option<bool>) {
    let state = log_state(e, now);
    if state.0 == Some(false) {
        e.seq = now.seq;
        e.watch_gen = stage::watch_generation_sum(&e.watches);
        e.large_gen = stage::large_changes();
    }
    if state.1 == Some(false) {
        e.ended = now.ended;
        e.entries_gen = crate::descriptor::ended_generation_sum(&e.entries);
    }
    state
}

/// A hash of the records read, in entry order (a word mix, not SipHash: it
/// is the memo's own key, and a difference is a changed table).
pub(crate) fn records_hash(records: &[Option<[u64; 4]>]) -> u64 {
    let mut h = records.len() as u64;
    let mut word = |x: u64| {
        h = (h ^ x).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
    };
    for r in records {
        match r {
            None => word(0),
            Some(raw) => {
                for &w in raw {
                    word(w);
                }
            }
        }
    }
    h
}

/// The view table entries the records name, sorted.
fn entries_of(records: &[Option<[u64; 4]>]) -> Vec<u32> {
    let mut entries: Vec<u32> = records
        .iter()
        .flatten()
        .filter_map(|&raw| crate::descriptor::raw_record_entry(raw))
        .collect();
    entries.sort_unstable();
    entries.dedup();
    entries
}

/// The memory ranges the records read where it is free to say: a constant
/// view's constants, and the bytes of the fed heap a record carries.
fn watches_of(records: &[Option<[u64; 4]>], mut watches: Vec<(u64, u64)>) -> Vec<(u64, u64)> {
    for raw in records.iter().flatten() {
        match crate::descriptor::decode_raw_record(*raw) {
            crate::descriptor::DecodedRecord::Constant(address, size) if size != 0 => {
                watches.push((address, address + u64::from(size)));
            }
            crate::descriptor::DecodedRecord::Staged(rec) => {
                if let Some((at, len)) = stage::carried_bytes(&rec) {
                    watches.push((at, at + u64::from(len)));
                }
            }
            _ => {}
        }
    }
    watches.sort_unstable();
    watches.dedup();
    joined(watches)
}

/// Whether this bind is the verify sample.
fn verify_sampled() -> bool {
    use std::cell::Cell;
    thread_local! {
        static N: Cell<u64> = const { Cell::new(0) };
    }
    N.with(|n| {
        let next = n.get().wrapping_add(1);
        n.set(next);
        next % VERIFY_SAMPLE == 0
    })
}

/// What verify found of one memo and one walk.
#[derive(Default)]
struct Verified {
    /// Mismatches by [`VERIFY_NAMES`].
    why: [u64; VERIFY_NAMES.len()],
    /// The word mismatches by the kind now there.
    word_kind: [u64; KINDS],
    /// The kind mismatches by the memo's kind and by the now kind.
    kind_old: [u64; KINDS],
    kind_new: [u64; KINDS],
    /// Up to eight mismatches: the slot, the memo and now packed entries and
    /// which of [`VERIFY_NAMES`] it was.
    samples: Vec<(u32, u64, u64, usize)>,
}

/// Compares the memo's slots with the walk's for verify mode, and whether
/// the two agree.
fn verify_slots(old: &[u64], new: &[u64]) -> (Verified, bool) {
    let mut v = Verified::default();
    let (mut i, mut j) = (0, 0);
    let mut note = |slot: u32, o: u64, n: u64, why: usize| {
        if v.samples.len() < 8 {
            v.samples.push((slot, o, n, why));
        }
    };
    while i < old.len() || j < new.len() {
        let (o, n) = (old.get(i).copied(), new.get(j).copied());
        let (ko, kn) = (o.map_or(u64::MAX, |x| x >> 48), n.map_or(u64::MAX, |x| x >> 48));
        match (o, n) {
            (Some(o), Some(n)) if ko == kn => {
                let (sk, sn) = (slot_kind(o), slot_kind(n));
                if sk != sn {
                    v.why[2] += 1;
                    v.kind_old[sk] += 1;
                    v.kind_new[sn] += 1;
                    note(ko as u32, o, n, 2);
                } else if slot_word(o) != slot_word(n) {
                    v.why[0] += 1;
                    v.word_kind[sn] += 1;
                    note(ko as u32, o, n, 0);
                } else if slot_owed(o) != slot_owed(n) {
                    v.why[1] += 1;
                }
                i += 1;
                j += 1;
            }
            (Some(_), _) if ko < kn => {
                v.why[3] += 1;
                i += 1;
            }
            (_, Some(_)) => {
                v.why[4] += 1;
                j += 1;
            }
            (Some(_), None) => {
                v.why[3] += 1;
                i += 1;
            }
            (None, None) => break,
        }
    }
    let same = v.why.iter().all(|&n| n == 0);
    (v, same)
}

/// What a host word encodes, for a verify sample.
fn word_text(word: u32) -> String {
    let constants = larp_shader::emit::CONSTANTS_IN_HEAP;
    let bytes = larp_shader::emit::BYTES_IN_HEAP;
    if word & constants != 0 {
        format!("{word:#010x} (in-place constants, unit {})", u64::from(word & !constants))
    } else if word & bytes != 0 {
        format!("{word:#010x} (fed-heap bytes, unit {})", u64::from(word & !bytes))
    } else {
        format!("{word:#010x} (heap slot)")
    }
}
const KIND_NAMES: [&str; KINDS] = ["texture/sampler", "buffer window", "constant address", "other"];

/// What an entry-level compare of two tables of one layout found.
#[derive(Default, Clone, Copy)]
struct Compared {
    /// Entries in the union of the two tables' slots.
    compared: u64,
    /// Those whose kind and host word are the same.
    matched: u64,
    /// Differing entries by the kind of the entry that is there now (or the
    /// one that is only on the other side).
    diff: [u64; KINDS],
}

impl Compared {
    /// Whether something differed and no texture or other entry did: the
    /// differences are only buffer windows or constant addresses.
    fn only_buffer_constant(&self) -> bool {
        self.diff.iter().sum::<u64>() != 0 && self.diff[TEXTURE as usize] == 0 && self.diff[OTHER as usize] == 0
    }
}

/// `old` and `new` are [`pack_slot`] lists, sorted by slot.
fn compare_slots(old: &[u64], new: &[u64]) -> Compared {
    let mut c = Compared::default();
    let (mut i, mut j) = (0, 0);
    while i < old.len() || j < new.len() {
        let (o, n) = (old.get(i).copied(), new.get(j).copied());
        let (ko, kn) = (o.map_or(u64::MAX, |x| x >> 48), n.map_or(u64::MAX, |x| x >> 48));
        c.compared += 1;
        match (o, n) {
            (Some(o), Some(n)) if ko == kn => {
                if o == n {
                    c.matched += 1;
                } else {
                    c.diff[slot_kind(n)] += 1;
                }
                i += 1;
                j += 1;
            }
            (Some(o), _) if ko < kn => {
                c.diff[slot_kind(o)] += 1;
                i += 1;
            }
            (Some(o), None) => {
                c.diff[slot_kind(o)] += 1;
                i += 1;
            }
            (_, Some(n)) => {
                c.diff[slot_kind(n)] += 1;
                j += 1;
            }
            (None, None) => unreachable!("the loop ends before both sides are out"),
        }
    }
    c
}

/// Entries reused by `=1`, counted.
static REUSED: AtomicU64 = AtomicU64::new(0);

/// Counts a reused entry.
pub(crate) fn reused() {
    REUSED.fetch_add(1, Relaxed);
}

/// A cheap hash of one 32-byte record, to tell an entry's record from another's.
pub(crate) fn record_hash(raw: [u64; 4]) -> u64 {
    let mut h = 0x9E37_79B9_7F4A_7C15u64;
    for w in raw {
        h = (h ^ w).wrapping_mul(0x9E37_79B9_7F4A_7C15);
        h ^= h >> 29;
    }
    h
}

/// Whether the memo of `table` says nothing it covers changed since its last
/// build, with the same layout, counts and device writes: the precondition of
/// a per-entry reuse. The per-entry record is checked again at the entry.
pub(crate) fn clean_for(table: u64, layout: u64, counts: [u64; 4], writes: u64) -> bool {
    if !reusing() {
        return false;
    }
    MEMOS.with(|cell| {
        let mut memo = cell.borrow_mut();
        let Some(e) = memo.map.get_mut(&table).filter(|e| e.filled) else { return false };
        if e.layout != layout || e.counts != counts || e.writes != writes {
            return false;
        }
        let now = Now { seq: stage::seq(), ended: crate::descriptor::ended_count(), writes, counts };
        let (memory, released) = clean_log_state(e, now);
        clean_entry(e, layout, counts, writes, memory, released)
    })
}

/// The pure part of [`clean_for`].
fn clean_entry(
    e: &Entry,
    layout: u64,
    counts: [u64; 4],
    writes: u64,
    memory: Option<bool>,
    released: Option<bool>,
) -> bool {
    if e.layout != layout || e.counts != counts || e.writes != writes {
        return false;
    }
    matches!((memory, released), (Some(false), Some(false)))
}

/// Keeps a texture/sampler entry's record hash and word for `=1`.
pub(crate) fn keep(layout: u64, slot: u32, hash: u64, word: u32) {
    if !reusing() {
        return;
    }
    MEMOS.with(|cell| {
        let mut memo = cell.borrow_mut();
        if memo.kept.len() > (1 << 18) {
            memo.kept.clear();
        }
        memo.kept.insert((layout, slot), (hash, word));
    });
}

/// The kept word of a texture/sampler entry whose record is still `hash`.
pub(crate) fn kept(layout: u64, slot: u32, hash: u64) -> Option<u32> {
    MEMOS.with(|cell| {
        let memo = cell.borrow();
        memo.kept.get(&(layout, slot)).filter(|(h, _)| *h == hash).map(|(_, w)| *w)
    })
}

thread_local! {
    static MEMOS: RefCell<Memo> = RefCell::new(Memo::new(MOST));
    /// The memory ranges the entries of the build under way read (the ones a
    /// staged view's answer carries, noted by `crate::draw`'s `list_entry`).
    static WATCHES: RefCell<Vec<(u64, u64)>> = const { RefCell::new(Vec::new()) };
    /// More ranges were read than [`WATCHES_MOST`] keeps.
    static WATCHES_FULL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// One build or bind of a table, from its start to its end: what the memo is
/// compared against and, if it is timed, whether it is.
pub(crate) struct Probe {
    table: u64,
    layout: u64,
    list: u64,
    now: Now,
    at: Option<u64>,
    /// Whether this one-in-[`SAMPLE`] call also pays for the report's
    /// content and entry-level bookkeeping. The rest of the calls only keep
    /// the memo itself.
    detailed: bool,
    active: bool,
}

impl Probe {
    /// Whether the walk must pack its slots for this probe (the detailed
    /// sample, or the verify sample whose full path is compared).
    pub(crate) fn slots_needed(&self, verify: bool) -> bool {
        self.active && (self.detailed || verify)
    }
}

/// Starts a probe of the table at `table`, `layout` describing it, bound in
/// the host list `list`, under `now`.
pub(crate) fn start(table: u64, layout: u64, list: u64, now: Now) -> Probe {
    if !on() {
        return Probe { table, layout, list, now, at: None, detailed: false, active: false };
    }
    WATCHES.with(|w| w.borrow_mut().clear());
    WATCHES_FULL.with(|f| f.set(false));
    let n = sample_count();
    let detailed = n % SAMPLE == 0;
    // Half-way between two detailed samples one cheap call is timed too, so
    // the report can price both paths rather than taking the expensive one
    // as every call's cost.
    let timed = detailed || n % SAMPLE == SAMPLE / 2;
    Probe { table, layout, list, now, at: timed.then(tsc), detailed, active: true }
}

/// Notes title memory `[start, end)` read by an entry of the build under way.
#[inline]
pub(crate) fn watch(start: u64, end: u64) {
    if !on() || start >= end {
        return;
    }
    WATCHES.with(|w| {
        let mut w = w.borrow_mut();
        if w.len() < WATCHES_MOST {
            w.push((start, end));
        } else {
            WATCHES_FULL.with(|f| f.set(true));
        }
    });
}

/// Ends the probe of a build that produced `records` (the 32-byte records it
/// walked) and the host table at `host` (`(chunk, offset)`), `ok` false if
/// the build failed. Counts the outcome and keeps the memo for the next.
pub(crate) fn finish(
    probe: Option<Probe>,
    records: &[Option<[u64; 4]>],
    records_sig: Option<u64>,
    slots: &[u64],
    verify: bool,
    host: (usize, u64),
    ok: bool,
) {
    let Some(probe) = probe else { return };
    if !probe.active {
        return;
    }
    let mut watches: Vec<(u64, u64)> = WATCHES.with(|w| std::mem::take(&mut *w.borrow_mut()));
    let full = WATCHES_FULL.with(|f| f.replace(false));
    if !ok {
        return;
    }
    let t0 = probe.at.map(|_| tsc());
    if full {
        // More ranges read than kept: any change may meet one of them.
        watches.push((0, u64::MAX));
    }
    let detailed = probe.detailed;
    let slots_read = probe.slots_needed(verify);
    let records_h = records_sig.unwrap_or_else(|| records_hash(records));
    let content = MEMOS.with(|cell| {
        let mut memo = cell.borrow_mut();
        // A first sight at a new address: the same content may stand at an
        // earlier one (the title's per-frame ring). This is report bookkeeping,
        // so only the detailed sample looks (and not in `=1`, which keeps no
        // content index: it needs only the table's own memo).
        let content = if detailed && !reusing() && !memo.map.contains_key(&probe.table) {
            memo.content_at(probe.layout, records_h).map(|e| classify_live(e, probe.now, e.layout, records_h))
        } else {
            None
        };
        // Entry level, on the detailed sample only: at a repeat, against the
        // same address's last detailed build; at a first sight with no content
        // match, against the nearest filled entry of the same layout. A slots
        // vector is used only while its records hash says it is current.
        if detailed {
            if memo.map.contains_key(&probe.table) {
                if let Some(e) = memo
                    .map
                    .get(&probe.table)
                    .filter(|e| e.filled && e.slots_records == Some(e.records))
                {
                    let c = compare_slots(&e.slots, slots);
                    BIND_TABLES.fetch_add(1, Relaxed);
                    for (n, d) in BIND_DIFF.iter().zip(c.diff) {
                        n.fetch_add(d, Relaxed);
                    }
                    BIND_ENTRIES[0].fetch_add(c.compared, Relaxed);
                    BIND_ENTRIES[1].fetch_add(c.matched, Relaxed);
                    if c.only_buffer_constant() {
                        BIND_ONLY_BC.fetch_add(1, Relaxed);
                    }
                }
            } else if content.is_none() && !reusing() {
                match memo
                    .by_layout
                    .get(&probe.layout)
                    .and_then(|address| memo.map.get(address))
                    .filter(|e| e.filled && e.slots_records == Some(e.records))
                {
                    Some(e) => {
                        let c = compare_slots(&e.slots, slots);
                        NEAREST_TABLES.fetch_add(1, Relaxed);
                        for (n, d) in NEAREST_DIFF.iter().zip(c.diff) {
                            n.fetch_add(d, Relaxed);
                        }
                        NEAREST_ENTRIES[0].fetch_add(c.compared, Relaxed);
                        NEAREST_ENTRIES[1].fetch_add(c.matched, Relaxed);
                        if c.only_buffer_constant() {
                            NEAREST_ONLY_BC.fetch_add(1, Relaxed);
                        }
                    }
                    None => {
                        // Nothing of this layout yet: its entries are counted as
                        // not known reusable (the conservative side).
                        NEAREST_NONE.fetch_add(1, Relaxed);
                        NEAREST_ENTRIES[0].fetch_add(slots.len() as u64, Relaxed);
                    }
                }
            }
        }
        // The vectors a cleanliness check needs are worked out on the second
        // sight, or when the layout or the records changed, and kept
        // otherwise. This is what `=1` needs; it runs whether or not this call
        // is a report sample. The entry-level slots are separate: they are
        // refreshed only by a detailed or verify walk.
        let needs = memo
            .map
            .get(&probe.table)
            .is_some_and(|e| !e.filled || e.layout != probe.layout || e.records != records_h);
        if needs {
            let entries = entries_of(records);
            let watched = watches_of(records, std::mem::take(&mut watches));
            if let Some(e) = memo.map.get_mut(&probe.table) {
                e.entries.clear();
                e.entries.extend_from_slice(&entries);
                e.watches.clear();
                e.watches.extend(watched);
                e.watch_gen = stage::watch_generation_sum(&e.watches);
                e.large_gen = stage::large_changes();
                e.entries_gen = crate::descriptor::ended_generation_sum(&e.entries);
                e.slots_records = None;
                e.filled = true;
            }
        }
        // The reason is needed by the detailed report sample and by a verify
        // sample. Cheap calls do not ask the rings at all.
        let reason = (detailed || verify).then(|| match memo.map.get(&probe.table) {
            None => Reason::First,
            Some(e) => classify_live(e, probe.now, probe.layout, records_h),
        });
        // Verify: one bind in 64 the memo would reuse is compared with what
        // the walk actually produced (its words and readiness). Compare the
        // memo's previous slots, then refresh them below.
        if verify
            && reason == Some(Reason::Reuse)
            && let Some(e) = memo
                .map
                .get(&probe.table)
                .filter(|e| e.filled && e.slots_records == Some(records_h))
        {
            let (v, same) = verify_slots(&e.slots, slots);
            VERIFY_TABLES[0].fetch_add(1, Relaxed);
            if same {
                VERIFY_TABLES[1].fetch_add(1, Relaxed);
            }
            for (n, d) in VERIFY_WHY.iter().zip(v.why) {
                n.fetch_add(d, Relaxed);
            }
            for k in 0..KINDS {
                VERIFY_WORD_KIND[k].fetch_add(v.word_kind[k], Relaxed);
                VERIFY_KIND[0][k].fetch_add(v.kind_old[k], Relaxed);
                VERIFY_KIND[1][k].fetch_add(v.kind_new[k], Relaxed);
            }
            static SAID: AtomicU64 = AtomicU64::new(0);
            for (slot, old, now, why) in v.samples {
                if SAID.fetch_add(1, Relaxed) < 20 {
                    tracing::info!(
                        slot,
                        memo = %word_text(slot_word(old)),
                        now = %word_text(slot_word(now)),
                        kind = KIND_NAMES[slot_kind(now)],
                        what = VERIFY_NAMES[why],
                        "table reuse verify sample (the first 20)"
                    );
                }
            }
        }
        if slots_read && let Some(e) = memo.map.get_mut(&probe.table) {
            e.slots.clear();
            e.slots.extend_from_slice(slots);
            e.slots_records = Some(records_h);
        }
        if detailed {
            let reason = reason.unwrap_or(Reason::Overflow);
            SEEN.fetch_add(1, Relaxed);
            REASON[reason as usize].fetch_add(1, Relaxed);
            if probe.layout >> 63 != 0 {
                PERSISTENT.fetch_add(1, Relaxed);
            } else if reason == Reason::Reuse && memo.map.get(&probe.table).is_some_and(|e| e.list != probe.list) {
                OTHER_LIST.fetch_add(1, Relaxed);
            }
        }
        memo.note(
            probe.table,
            probe.layout,
            records_h,
            probe.now,
            probe.list,
            host,
            crate::frame::current(),
            detailed,
            !reusing(),
        );
        content
    });
    if let Some(outcome) = content {
        CONTENT.fetch_add(1, Relaxed);
        CONTENT_WHY[outcome as usize].fetch_add(1, Relaxed);
    }
    if let Some(t0) = t0 {
        let kind = usize::from(detailed);
        TICKS[kind].fetch_add(tsc().wrapping_sub(t0), Relaxed);
        CALLS[kind].fetch_add(1, Relaxed);
    }
}

/// The `table reuse:` line of the 5 s report, and a new window. Nothing is
/// printed with the switch off.
pub(crate) fn report(seconds: f64) {
    if !on() || seconds <= 0.0 {
        return;
    }
    static HZ: OnceLock<f64> = OnceLock::new();
    let hz = *HZ.get_or_init(|| {
        let at = std::time::Instant::now();
        let before = tsc();
        while at.elapsed() < std::time::Duration::from_millis(50) {
            std::hint::spin_loop();
        }
        (tsc() - before) as f64 / at.elapsed().as_secs_f64()
    });
    let per_frame = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / seconds;
    let share = |a: f64, b: f64| if b > 0.0 { a / b * 100.0 } else { 0.0 };
    let seen = per_frame(&SEEN) * SAMPLE as f64;
    let reuse = SAMPLE as f64 * per_frame(&REASON[Reason::Reuse as usize]);
    let written = SAMPLE as f64 * per_frame(&REASON[Reason::Written as usize]);
    let released = SAMPLE as f64 * per_frame(&REASON[Reason::Released as usize]);
    let memory = SAMPLE as f64 * per_frame(&REASON[Reason::Memory as usize]);
    let overflow = SAMPLE as f64 * per_frame(&REASON[Reason::Overflow as usize]);
    let layout = SAMPLE as f64 * per_frame(&REASON[Reason::Layout as usize]);
    let first = SAMPLE as f64 * per_frame(&REASON[Reason::First as usize]);
    let count = SAMPLE as f64 * per_frame(&REASON[Reason::CountMoved as usize]);
    let matches = SAMPLE as f64 * per_frame(&CONTENT);
    let c_reuse = SAMPLE as f64 * per_frame(&CONTENT_WHY[Reason::Reuse as usize]);
    let c_count = SAMPLE as f64 * per_frame(&CONTENT_WHY[Reason::CountMoved as usize]);
    let c_released = SAMPLE as f64 * per_frame(&CONTENT_WHY[Reason::Released as usize]);
    let c_memory = SAMPLE as f64 * per_frame(&CONTENT_WHY[Reason::Memory as usize]);
    let c_overflow = SAMPLE as f64 * per_frame(&CONTENT_WHY[Reason::Overflow as usize]);
    let c_written = SAMPLE as f64 * per_frame(&CONTENT_WHY[Reason::Written as usize]);
    let gaps = GAP
        .iter()
        .zip(GAP_NAMES)
        .filter_map(|(n, name)| {
            let n = n.swap(0, Relaxed) as f64 * SAMPLE as f64 / seconds;
            (n > 0.0).then(|| format!("{name}: {n:.0}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let sample_us = |i: usize| TICKS[i].swap(0, Relaxed) as f64 * 1e6 / hz / seconds;
    let sample_calls = |i: usize| CALLS[i].swap(0, Relaxed) as f64 / seconds;
    let detail_us = sample_us(1);
    let detail_calls = sample_calls(1);
    let cheap_us = sample_us(0);
    let cheap_calls = sample_calls(0);
    let detail_call = if detail_calls > 0.0 { detail_us / detail_calls } else { 0.0 };
    let cheap_call = if cheap_calls > 0.0 { cheap_us / cheap_calls } else { 0.0 };
    // Every detailed call is timed (they are already only one in SAMPLE),
    // while the one cheap sample stands for the SAMPLE - 1 cheap calls
    // around it. Cheap and detailed calls are priced separately: scaling
    // the detailed sample as if it were every call was the old line's error.
    let cost_us = detail_us + cheap_us * (SAMPLE - 1) as f64;
    static LAST_FRAME: AtomicU64 = AtomicU64::new(0);
    let frame_now = crate::frame::current();
    let frame_before = LAST_FRAME.swap(frame_now, Relaxed);
    let fps = frame_now.saturating_sub(frame_before) as f64 / seconds;
    let cost_ms_frame = if fps > 0.0 { cost_us / 1000.0 / fps } else { 0.0 };
    tracing::info!(
        "table reuse (LARP_TABLE_REUSE) per second (wall clock), the last {seconds:.1} s: {seen:.0} table builds and \
         binds; {reuse:.0} would reuse ({reuse_share:.1}%), {other:.0} of them in another host list (per-list slots: \
         not reusable there without long-lived ones); changed: {written:.0} the table was written, {released:.0} a \
         resource was released, {memory:.0} a host copy changed, {overflow:.0} a change log overflowed, {layout:.0} \
         another layout, {first:.0} first sight, {count:.0} a count moved (the list is taken again); content matches \
         at a new address: {matches:.0}, {c_reuse:.0} with their resources unchanged ({match_share:.1}%), \
         {c_count:.0} with only a count moved, {c_released:.0} released, {c_memory:.0} memory changed, \
         {c_overflow:.0} overflowed, {c_written:.0} written; repeats by frame gap: {gaps}; {persistent:.0} of \
         persistent tables; memo {memo} entries (peak {peak}), {cost_ms_frame:.3} ms a frame ({cheap_call:.2} us a cheap \
         call, {detail_call:.2} us a detailed one; one in {SAMPLE} of each timed)",
        reuse_share = share(reuse, seen),
        match_share = share(c_reuse, matches),
        other = SAMPLE as f64 * per_frame(&OTHER_LIST),
        persistent = SAMPLE as f64 * per_frame(&PERSISTENT),
        memo = MEMO.load(Relaxed),
        peak = PEAK.load(Relaxed),
    );
    // Entry level: which entries of a table of the same layout differ.
    let nearest = SAMPLE as f64 * per_frame(&NEAREST_TABLES);
    let nearest_none = SAMPLE as f64 * per_frame(&NEAREST_NONE);
    let nearest_diff: [f64; KINDS] = std::array::from_fn(|k| SAMPLE as f64 * per_frame(&NEAREST_DIFF[k]));
    let nearest_bc = SAMPLE as f64 * per_frame(&NEAREST_ONLY_BC);
    let nearest_entries = [SAMPLE as f64 * per_frame(&NEAREST_ENTRIES[0]), SAMPLE as f64 * per_frame(&NEAREST_ENTRIES[1])];
    let binds = SAMPLE as f64 * per_frame(&BIND_TABLES);
    let bind_diff: [f64; KINDS] = std::array::from_fn(|k| SAMPLE as f64 * per_frame(&BIND_DIFF[k]));
    let bind_bc = SAMPLE as f64 * per_frame(&BIND_ONLY_BC);
    let bind_entries = [SAMPLE as f64 * per_frame(&BIND_ENTRIES[0]), SAMPLE as f64 * per_frame(&BIND_ENTRIES[1])];
    tracing::info!(
        "table reuse entries (LARP_TABLE_REUSE) per second (wall clock): first sights with no content match: {nearest:.0} \
         compared with the nearest entry of their layout ({nearest_none:.0} had none), differing entries: \
         {nt:.0} texture/sampler, {nb:.0} buffer window, {nc:.0} constant address, {no:.0} other; {nearest_bc:.0} \
         tables whose only differences are buffer or constant (their texture entries match); entries reusable at \
         entry level: {nm:.0} of {nx:.0} ({nshare:.1}%). Standing binds: {binds:.0} tables compared, differing \
         entries: {bt:.0} texture/sampler, {bb:.0} buffer window, {bc:.0} constant address, {bo:.0} other; \
         {bind_bc:.0} tables only buffer or constant; entries reusable: {bm:.0} of {bx:.0} ({bshare:.1}%)",
        nt = nearest_diff[TEXTURE as usize],
        nb = nearest_diff[BUFFER as usize],
        nc = nearest_diff[CONSTANT as usize],
        no = nearest_diff[OTHER as usize],
        nm = nearest_entries[1],
        nx = nearest_entries[0],
        nshare = share(nearest_entries[1], nearest_entries[0]),
        bt = bind_diff[TEXTURE as usize],
        bb = bind_diff[BUFFER as usize],
        bc = bind_diff[CONSTANT as usize],
        bo = bind_diff[OTHER as usize],
        bm = bind_entries[1],
        bx = bind_entries[0],
        bshare = share(bind_entries[1], bind_entries[0]),
    );
    if verifying() {
        let checked = per_frame(&VERIFY_TABLES[0]);
        let matched = per_frame(&VERIFY_TABLES[1]);
        let why: Vec<String> = VERIFY_WHY
            .iter()
            .zip(VERIFY_NAMES)
            .filter_map(|(n, name)| {
                let n = per_frame(n);
                (n > 0.0).then(|| format!("{name} {n:.0}"))
            })
            .collect();
        let word_kind = VERIFY_WORD_KIND
            .iter()
            .zip(KIND_NAMES)
            .filter_map(|(n, name)| {
                let n = per_frame(n);
                (n > 0.0).then(|| format!("{name} {n:.0}"))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let kind = (0..KINDS)
            .filter_map(|k| {
                let (o, n) = (per_frame(&VERIFY_KIND[0][k]), per_frame(&VERIFY_KIND[1][k]));
                (o + n > 0.0).then(|| format!("{} {} -> {} {}", KIND_NAMES[k], o, KIND_NAMES[k], n))
            })
            .collect::<Vec<_>>()
            .join(", ");
        let reused = per_frame(&REUSED);
        tracing::info!(
            "table reuse verify (LARP_TABLE_REUSE) per second (wall clock): {checked:.0} binds the memo would reuse \
             checked, one in {VERIFY_SAMPLE}; {matched:.0} matched; mismatched: {}; word mismatches by kind: {}; kind \
             mismatches (memo -> now): {}; {reused:.0} entries reused, about {saved:.1} us saved a second",
            if why.is_empty() { "none".to_owned() } else { why.join(", ") },
            if word_kind.is_empty() { "none".to_owned() } else { word_kind },
            if kind.is_empty() { "none".to_owned() } else { kind },
            saved = crate::drawtime::entry_ticks_per_call() * 1e6 / hz * reused
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(
        layout: u64,
        list: u64,
        records: u64,
        seq: u64,
        ended: u64,
        counts: [u64; 4],
        entries: &[u32],
        watches: &[(u64, u64)],
    ) -> Entry {
        Entry {
            layout,
            list,
            host: (1, 0),
            seq,
            ended,
            writes: 0,
            records,
            counts,
            last: 0,
            filled: true,
            entries: entries.to_vec(),
            watches: watches.to_vec(),
            watch_gen: None,
            large_gen: 0,
            entries_gen: 0,
            slots: Vec::new(),
            slots_records: None,
        }
    }

    #[test]
    fn slots_compare_by_slot_kind_and_word() {
        let old = [pack_slot(1, TEXTURE, false, 10), pack_slot(2, BUFFER, false, 20), pack_slot(3, CONSTANT, false, 30)];
        // Slot 1 the same, slot 2 another buffer word, slot 3 gone, slot 4 new.
        let new = [pack_slot(1, TEXTURE, false, 10), pack_slot(2, BUFFER, false, 21), pack_slot(4, BUFFER, false, 40)];
        let c = compare_slots(&old, &new);
        assert_eq!(c.compared, 4);
        assert_eq!(c.matched, 1);
        assert_eq!(c.diff, [0, 2, 1, 0]);
        assert!(c.only_buffer_constant());
        // A differing texture stops it.
        let c = compare_slots(&[pack_slot(1, TEXTURE, false, 10)], &[pack_slot(1, TEXTURE, false, 11)]);
        assert_eq!(c.diff[TEXTURE as usize], 1);
        assert!(!c.only_buffer_constant());
        // No difference at all is not "only buffer or constant".
        let c = compare_slots(&old, &old);
        assert_eq!((c.compared, c.matched), (3, 3));
        assert!(!c.only_buffer_constant());
    }

    #[test]
    fn a_table_never_seen_is_first_sight() {
        assert_eq!(classify(None, 1, 1, 0, [0; 4], Some(false), Some(false)), Reason::First);
    }

    #[test]
    fn nothing_named_since_is_a_reuse() {
        let e = entry(7, 3, 0xabc, 10, 20, [1, 2, 3, 4], &[5, 9], &[(0x100, 0x200)]);
        assert_eq!(classify(Some(&e), 7, 0xabc, 0, [1, 2, 3, 4], Some(false), Some(false)), Reason::Reuse);
    }

    #[test]
    fn another_layout_is_named() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[], &[]);
        assert_eq!(classify(Some(&e), 8, 0, 0, [0; 4], Some(false), Some(false)), Reason::Layout);
    }

    #[test]
    fn changed_records_or_writes_are_a_write() {
        let e = entry(7, 3, 0xabc, 0, 0, [0; 4], &[], &[]);
        assert_eq!(classify(Some(&e), 7, 0xabd, 0, [0; 4], Some(false), Some(false)), Reason::Written);
        assert_eq!(classify(Some(&e), 7, 0xabc, 1, [0; 4], Some(false), Some(false)), Reason::Written);
    }

    #[test]
    fn an_overflowed_log_is_doubt() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[], &[]);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], None, Some(false)), Reason::Overflow);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(false), None), Reason::Overflow);
    }

    #[test]
    fn a_release_of_a_named_entry_is_named_a_release() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[4, 8], &[]);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(false), Some(true)), Reason::Released);
        // An entry the table does not name is not its release.
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(false), Some(false)), Reason::Reuse);
    }

    #[test]
    fn a_change_meeting_a_watch_is_a_memory_change() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[], &[(0x100, 0x200)]);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(true), Some(false)), Reason::Memory);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(false), Some(false)), Reason::Reuse);
    }

    #[test]
    fn a_moved_count_is_taken_again() {
        let e = entry(7, 3, 0, 0, 0, [1, 2, 3, 4], &[], &[]);
        assert_eq!(classify(Some(&e), 7, 0, 0, [1, 2, 3, 5], Some(false), Some(false)), Reason::CountMoved);
    }

    #[test]
    fn the_memo_keeps_the_newest_and_bounds_itself() {
        let mut memo = Memo::new(2);
        let now = Now { seq: 0, ended: 0, writes: 0, counts: [0; 4] };
        for table in 0..3u64 {
            memo.note(table, 1, table, now, 1, (1, 0), 0, true, true);
        }
        assert_eq!(memo.map.len(), 2);
        assert!(!memo.map.contains_key(&0));
        assert!(memo.map.contains_key(&1) && memo.map.contains_key(&2));
        // A key noted again takes no second place in the order.
        memo.note(2, 1, 9, now, 1, (1, 0), 0, true, true);
        assert_eq!(memo.order.len(), 2);
        assert_eq!(memo.map[&2].records, 9);
    }

    #[test]
    fn the_content_index_finds_a_filled_entry_and_drops_a_stale_key() {
        let mut memo = Memo::new(4);
        let now = Now { seq: 0, ended: 0, writes: 0, counts: [0; 4] };
        memo.note(10, 7, 0xabc, now, 1, (1, 0), 0, true, true);
        // Not filled: no content key yet.
        assert!(memo.content_at(7, 0xabc).is_none());
        memo.content.insert((7, 0xabc), 10);
        memo.map.get_mut(&10).unwrap().filled = true;
        assert!(memo.content_at(7, 0xabc).is_some());
        // Another layout is another key.
        assert!(memo.content_at(8, 0xabc).is_none());
        // A new records hash at the same address drops the old key.
        memo.note(10, 7, 0xdef, now, 1, (1, 0), 0, true, true);
        assert!(memo.content_at(7, 0xabc).is_none());
        assert!(memo.content_at(7, 0xdef).is_some());
    }

    #[test]
    fn verify_names_what_the_memo_and_the_walk_disagree_on() {
        let old = [pack_slot(1, TEXTURE, false, 10), pack_slot(2, BUFFER, false, 20), pack_slot(3, TEXTURE, false, 30)];
        let new = [pack_slot(1, TEXTURE, false, 10), pack_slot(2, BUFFER, true, 20), pack_slot(4, TEXTURE, false, 40)];
        let (v, same) = verify_slots(&old, &new);
        assert!(!same);
        assert_eq!(v.why, [0, 1, 0, 1, 1]);
        assert_eq!(v.word_kind, [0; KINDS]);
        // The same slots agree.
        let (v, same) = verify_slots(&old, &old);
        assert!(same);
        assert_eq!(v.why, [0; 5]);
        // A differing word is counted by the kind now there.
        let (v, _) = verify_slots(&[pack_slot(1, TEXTURE, false, 10)], &[pack_slot(1, TEXTURE, false, 11)]);
        assert_eq!(v.word_kind[TEXTURE as usize], 1);
        assert_eq!(v.samples.len(), 1);
    }

    #[test]
    fn a_clean_entry_needs_the_same_layout_counts_writes_and_logs() {
        let e = entry(7, 3, 0, 0, 0, [1, 2, 3, 4], &[5], &[(0x100, 0x200)]);
        assert!(clean_entry(&e, 7, [1, 2, 3, 4], 0, Some(false), Some(false)));
        assert!(!clean_entry(&e, 8, [1, 2, 3, 4], 0, Some(false), Some(false)));
        assert!(!clean_entry(&e, 7, [1, 2, 3, 5], 0, Some(false), Some(false)));
        assert!(!clean_entry(&e, 7, [1, 2, 3, 4], 1, Some(false), Some(false)));
        // A release of an entry it names, a change meeting a watch, or an
        // overflowed log: no.
        assert!(!clean_entry(&e, 7, [1, 2, 3, 4], 0, Some(false), Some(true)));
        assert!(!clean_entry(&e, 7, [1, 2, 3, 4], 0, Some(true), Some(false)));
        assert!(!clean_entry(&e, 7, [1, 2, 3, 4], 0, None, Some(false)));
    }

    #[test]
    fn a_record_hash_tells_records_apart() {
        let a = record_hash([1, 2, 3, 4]);
        assert_eq!(a, record_hash([1, 2, 3, 4]));
        assert_ne!(a, record_hash([1, 2, 3, 5]));
        assert_ne!(a, record_hash([4, 3, 2, 1]));
    }

    #[test]
    fn a_repeat_gap_is_bucketed_by_frames() {
        assert_eq!(gap_bucket(1), 0);
        assert_eq!(gap_bucket(8), 7);
        assert_eq!(gap_bucket(9), 8);
        assert_eq!(gap_bucket(16), 8);
        assert_eq!(gap_bucket(17), 9);
        assert_eq!(gap_bucket(64), 10);
        assert_eq!(gap_bucket(100), 11);
        assert_eq!(gap_bucket(1_000), 12);
    }

    #[test]
    fn watches_join_and_meet_ranges() {
        let j = joined(vec![(0x300, 0x400), (0x100, 0x200), (0x200, 0x280)]);
        assert_eq!(j, vec![(0x100, 0x280), (0x300, 0x400)]);
        assert!(meets(&j, (0x180, 0x190)));
        assert!(meets(&j, (0x270, 0x310)));
        assert!(!meets(&j, (0x280, 0x300)));
        assert!(!meets(&j, (0x400, 0x500)));
    }

    #[test]
    fn a_records_hash_tells_tables_apart_in_order() {
        let a = [Some([1u64, 2, 3, 4]), None];
        let b = [None, Some([1u64, 2, 3, 4])];
        assert_ne!(records_hash(&a), records_hash(&b));
        assert_eq!(records_hash(&a), records_hash(&a));
    }
}
