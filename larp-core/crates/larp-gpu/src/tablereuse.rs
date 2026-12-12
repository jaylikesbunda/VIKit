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
/// Title tables the memo keeps per thread; the oldest is dropped past it.
const MOST: usize = 1 << 14;
/// Watched ranges kept per table; a table with more is compared to all
/// changes (conservative: counted as changed when any change is told).
const WATCHES_MOST: usize = 256;

/// Whether the memo is kept at all (cheap: one cached bool).
#[inline]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let Some(v) = std::env::var_os("LARP_TABLE_REUSE") else { return false };
        let text = v.to_string_lossy();
        match text.trim().to_ascii_lowercase().as_str() {
            "report" => {
                tracing::info!(
                    "LARP_TABLE_REUSE=report: table builds and binds are compared with a memo of their last build; \
                     the 5 s line counts what a reuse would have saved (nothing is reused)"
                );
                true
            }
            "0" | "off" | "" => false,
            other => {
                tracing::warn!(
                    value = other,
                    "LARP_TABLE_REUSE: not one of report, 0; table reuse is not counted"
                );
                false
            }
        }
    })
}

fn tsc() -> u64 {
    // SAFETY: reads the counter, no memory.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// Whether this call is one the memo's cost is timed at (a per-thread count:
/// no shared atomic on the recording path).
#[inline]
fn sampled() -> bool {
    use std::cell::Cell;
    thread_local! {
        static N: Cell<u64> = const { Cell::new(0) };
    }
    N.with(|n| {
        let next = n.get().wrapping_add(1);
        n.set(next);
        next % SAMPLE == 0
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
/// Repeats of one title address by the gap in frames, in [`GAP_NAMES`].
static GAP: [AtomicU64; GAP_NAMES.len()] = [const { AtomicU64::new(0) }; GAP_NAMES.len()];
const GAP_NAMES: [&str; 13] = ["1", "2", "3", "4", "5", "6", "7", "8", "9-16", "17-32", "33-64", "65-128", ">128"];
/// Entries the thread memos hold now, and the most they have held.
static MEMO: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
static CALLS: AtomicU64 = AtomicU64::new(0);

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
}

/// The per-thread memo, its eviction order and its content index.
#[derive(Default)]
pub(crate) struct Memo {
    map: crate::host::FastMap<u64, Entry>,
    /// (layout, records hash) of a filled entry to its address: a first sight
    /// at a new address finds the same table's earlier place.
    content: crate::host::FastMap<(u64, u64), u64>,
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
        Memo { map: crate::host::FastMap::default(), content: crate::host::FastMap::default(), order: VecDeque::new(), cap }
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
    fn note(&mut self, table: u64, layout: u64, records: u64, now: Now, list: u64, host: (usize, u64), frame: u64) {
        let old = self.map.get(&table).map(|e| (e.layout, e.records, e.filled, e.last));
        if let Some((was_layout, was_records, _, was_last)) = old {
            if was_last != 0 && frame > was_last {
                GAP[gap_bucket(frame - was_last)].fetch_add(1, Relaxed);
            }
            if (was_layout, was_records) != (layout, records)
                && self.content.get(&(was_layout, was_records)) == Some(&table)
            {
                self.content.remove(&(was_layout, was_records));
            }
            let filled = self.map[&table].filled;
            if filled {
                self.content.insert((layout, records), table);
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
            },
        );
        while self.map.len() > self.cap {
            let Some(old) = self.order.pop_front() else { break };
            if let Some(gone) = self.map.remove(&old) {
                MEMO.fetch_sub(1, Relaxed);
                if self.content.get(&(gone.layout, gone.records)) == Some(&old) {
                    self.content.remove(&(gone.layout, gone.records));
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
/// stands now, and the change and release logs since its positions (`None`:
/// overflowed), against the entries and memory ranges it covers. The pure
/// part, driven by the tests.
fn classify(
    entry: Option<&Entry>,
    layout: u64,
    records: u64,
    writes: u64,
    counts: [u64; 4],
    changes: Option<&[(u64, u64)]>,
    ended: Option<&[u32]>,
) -> Reason {
    let Some(e) = entry else { return Reason::First };
    if e.layout != layout {
        return Reason::Layout;
    }
    if e.records != records || e.writes != writes {
        return Reason::Written;
    }
    let (Some(changes), Some(ended)) = (changes, ended) else { return Reason::Overflow };
    if ended.iter().any(|x| e.entries.binary_search(x).is_ok()) {
        return Reason::Released;
    }
    if changes.iter().any(|&r| meets(&e.watches, r)) {
        return Reason::Memory;
    }
    if e.counts != counts {
        return Reason::CountMoved;
    }
    Reason::Reuse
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
    active: bool,
}

/// Starts a probe of the table at `table`, `layout` describing it, bound in
/// the host list `list`, under `now`.
pub(crate) fn start(table: u64, layout: u64, list: u64, now: Now) -> Probe {
    if !on() {
        return Probe { table, layout, list, now, at: None, active: false };
    }
    WATCHES.with(|w| w.borrow_mut().clear());
    WATCHES_FULL.with(|f| f.set(false));
    Probe { table, layout, list, now, at: sampled().then(tsc), active: true }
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
    let records_h = records_sig.unwrap_or_else(|| records_hash(records));
    let content = MEMOS.with(|cell| {
        let mut memo = cell.borrow_mut();
        // A first sight at a new address: the same content may stand at an
        // earlier one (the title's per-frame ring).
        let content = if memo.map.contains_key(&probe.table) {
            None
        } else {
            memo.content_at(probe.layout, records_h).map(|e| {
                let changes = stage::changes_in(e.seq, probe.now.seq);
                let ended = crate::descriptor::ended_in(e.ended, probe.now.ended);
                classify(Some(e), e.layout, records_h, probe.now.writes, probe.now.counts, changes.as_deref(), ended.as_deref())
            })
        };
        // The vectors are worked out on the second sight, or when the layout
        // or the records changed, and kept otherwise.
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
                e.filled = true;
            }
        }
        let reason = match memo.map.get(&probe.table) {
            None => Reason::First,
            Some(e) => {
                let changes = stage::changes_in(e.seq, probe.now.seq);
                let ended = crate::descriptor::ended_in(e.ended, probe.now.ended);
                classify(Some(e), probe.layout, records_h, probe.now.writes, probe.now.counts, changes.as_deref(), ended.as_deref())
            }
        };
        SEEN.fetch_add(1, Relaxed);
        REASON[reason as usize].fetch_add(1, Relaxed);
        if probe.layout >> 63 != 0 {
            PERSISTENT.fetch_add(1, Relaxed);
        } else if reason == Reason::Reuse && memo.map.get(&probe.table).is_some_and(|e| e.list != probe.list) {
            OTHER_LIST.fetch_add(1, Relaxed);
        }
        memo.note(probe.table, probe.layout, records_h, probe.now, probe.list, host, crate::frame::current());
        content
    });
    if let Some(outcome) = content {
        CONTENT.fetch_add(1, Relaxed);
        CONTENT_WHY[outcome as usize].fetch_add(1, Relaxed);
    }
    if let Some(t0) = t0 {
        TICKS.fetch_add(tsc().wrapping_sub(t0), Relaxed);
        CALLS.fetch_add(1, Relaxed);
    }
}

/// The `table reuse:` line of the 5 s report, and a new window. Nothing is
/// printed with the switch off.
pub(crate) fn report(frames: f64) {
    if !on() || frames <= 0.0 {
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
    let per_frame = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames;
    let seen = per_frame(&SEEN);
    let why = |r: Reason| REASON[r as usize].swap(0, Relaxed) as f64 / frames;
    let content = |r: Reason| CONTENT_WHY[r as usize].swap(0, Relaxed) as f64 / frames;
    let reuse = why(Reason::Reuse);
    let share = if seen > 0.0 { reuse / seen * 100.0 } else { 0.0 };
    let matches = per_frame(&CONTENT);
    let match_share = if matches > 0.0 { content(Reason::Reuse) / matches * 100.0 } else { 0.0 };
    let gaps = GAP
        .iter()
        .zip(GAP_NAMES)
        .filter_map(|(n, name)| {
            let n = n.swap(0, Relaxed) as f64 / frames;
            (n > 0.0).then(|| format!("{name}: {n:.0}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let us = TICKS.swap(0, Relaxed) as f64 * 1e6 / hz / frames;
    let calls = CALLS.swap(0, Relaxed) as f64 / frames;
    tracing::info!(
        "table reuse (LARP_TABLE_REUSE) per frame, the last 5 s ({frames:.0} frames): {seen:.0} table builds and \
         binds; {reuse:.0} would reuse ({share:.1}%), {other:.0} of them in another host list (per-list slots: not \
         reusable there without long-lived ones); changed: {written:.0} the table was written, {released:.0} a \
         resource was released, {memory:.0} a host copy changed, {overflow:.0} a change log overflowed, {layout:.0} \
         another layout, {first:.0} first sight, {count:.0} a count moved (the list is taken again); content matches \
         at a new address: {matches:.0}, {unchanged:.0} with their resources unchanged ({match_share:.1}%), \
         {only_count:.0} with only a count moved, {c_released:.0} released, {c_memory:.0} memory changed, \
         {c_overflow:.0} overflowed, {c_written:.0} written; repeats by frame gap: {gaps}; {persistent:.0} of \
         persistent tables; memo {memo} entries (peak {peak}), {us:.2} us a call ({calls:.0} calls timed, one in \
         {SAMPLE})",
        written = why(Reason::Written),
        released = why(Reason::Released),
        memory = why(Reason::Memory),
        overflow = why(Reason::Overflow),
        layout = why(Reason::Layout),
        first = why(Reason::First),
        other = per_frame(&OTHER_LIST),
        count = why(Reason::CountMoved),
        unchanged = content(Reason::Reuse),
        only_count = content(Reason::CountMoved),
        c_released = content(Reason::Released),
        c_memory = content(Reason::Memory),
        c_overflow = content(Reason::Overflow),
        c_written = content(Reason::Written),
        persistent = per_frame(&PERSISTENT),
        memo = MEMO.load(Relaxed),
        peak = PEAK.load(Relaxed),
    );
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
        }
    }

    #[test]
    fn a_table_never_seen_is_first_sight() {
        assert_eq!(classify(None, 1, 1, 0, [0; 4], Some(&[]), Some(&[])), Reason::First);
    }

    #[test]
    fn nothing_named_since_is_a_reuse() {
        let e = entry(7, 3, 0xabc, 10, 20, [1, 2, 3, 4], &[5, 9], &[(0x100, 0x200)]);
        assert_eq!(classify(Some(&e), 7, 0xabc, 0, [1, 2, 3, 4], Some(&[]), Some(&[])), Reason::Reuse);
    }

    #[test]
    fn another_layout_is_named() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[], &[]);
        assert_eq!(classify(Some(&e), 8, 0, 0, [0; 4], Some(&[]), Some(&[])), Reason::Layout);
    }

    #[test]
    fn changed_records_or_writes_are_a_write() {
        let e = entry(7, 3, 0xabc, 0, 0, [0; 4], &[], &[]);
        assert_eq!(classify(Some(&e), 7, 0xabd, 0, [0; 4], Some(&[]), Some(&[])), Reason::Written);
        assert_eq!(classify(Some(&e), 7, 0xabc, 1, [0; 4], Some(&[]), Some(&[])), Reason::Written);
    }

    #[test]
    fn an_overflowed_log_is_doubt() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[], &[]);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], None, Some(&[])), Reason::Overflow);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(&[]), None), Reason::Overflow);
    }

    #[test]
    fn a_release_of_a_named_entry_is_named_a_release() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[4, 8], &[]);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(&[]), Some(&[8])), Reason::Released);
        // An entry the table does not name is not its release.
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(&[]), Some(&[9])), Reason::Reuse);
    }

    #[test]
    fn a_change_meeting_a_watch_is_a_memory_change() {
        let e = entry(7, 3, 0, 0, 0, [0; 4], &[], &[(0x100, 0x200)]);
        let inside = [(0x180, 0x280)];
        let outside = [(0x200, 0x300)];
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(&inside), Some(&[])), Reason::Memory);
        assert_eq!(classify(Some(&e), 7, 0, 0, [0; 4], Some(&outside), Some(&[])), Reason::Reuse);
    }

    #[test]
    fn a_moved_count_is_taken_again() {
        let e = entry(7, 3, 0, 0, 0, [1, 2, 3, 4], &[], &[]);
        assert_eq!(classify(Some(&e), 7, 0, 0, [1, 2, 3, 5], Some(&[]), Some(&[])), Reason::CountMoved);
    }

    #[test]
    fn the_memo_keeps_the_newest_and_bounds_itself() {
        let mut memo = Memo::new(2);
        let now = Now { seq: 0, ended: 0, writes: 0, counts: [0; 4] };
        for table in 0..3u64 {
            memo.note(table, 1, table, now, 1, (1, 0), 0);
        }
        assert_eq!(memo.map.len(), 2);
        assert!(!memo.map.contains_key(&0));
        assert!(memo.map.contains_key(&1) && memo.map.contains_key(&2));
        // A key noted again takes no second place in the order.
        memo.note(2, 1, 9, now, 1, (1, 0), 0);
        assert_eq!(memo.order.len(), 2);
        assert_eq!(memo.map[&2].records, 9);
    }

    #[test]
    fn the_content_index_finds_a_filled_entry_and_drops_a_stale_key() {
        let mut memo = Memo::new(4);
        let now = Now { seq: 0, ended: 0, writes: 0, counts: [0; 4] };
        memo.note(10, 7, 0xabc, now, 1, (1, 0), 0);
        // Not filled: no content key yet.
        assert!(memo.content_at(7, 0xabc).is_none());
        memo.content.insert((7, 0xabc), 10);
        memo.map.get_mut(&10).unwrap().filled = true;
        assert!(memo.content_at(7, 0xabc).is_some());
        // Another layout is another key.
        assert!(memo.content_at(8, 0xabc).is_none());
        // A new records hash at the same address drops the old key.
        memo.note(10, 7, 0xdef, now, 1, (1, 0), 0);
        assert!(memo.content_at(7, 0xabc).is_none());
        assert!(memo.content_at(7, 0xdef).is_some());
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
