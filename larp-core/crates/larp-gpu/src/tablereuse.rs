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
/// Entries the thread memos hold now, and the most they have held.
static MEMO: AtomicU64 = AtomicU64::new(0);
static PEAK: AtomicU64 = AtomicU64::new(0);
static TICKS: AtomicU64 = AtomicU64::new(0);
static CALLS: AtomicU64 = AtomicU64::new(0);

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
    /// The view table entries its records name, sorted.
    entries: Vec<u32>,
    /// The title memory ranges its entries read, sorted and joined.
    watches: Vec<(u64, u64)>,
}

/// The per-thread memo and its eviction order.
#[derive(Default)]
pub(crate) struct Memo {
    map: crate::host::FastMap<u64, Entry>,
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
        Memo { map: crate::host::FastMap::default(), order: VecDeque::new(), cap }
    }

    /// Keeps `entry` for `table`, evicting the oldest past the cap.
    fn record(&mut self, table: u64, entry: Entry) {
        if self.map.insert(table, entry).is_none() {
            self.order.push_back(table);
            let n = MEMO.fetch_add(1, Relaxed) + 1;
            PEAK.fetch_max(n, Relaxed);
        }
        while self.map.len() > self.cap {
            let Some(old) = self.order.pop_front() else { break };
            // (A key reinserted after its eviction is not in `order` twice:
            // the eviction removed its one place.)
            if self.map.remove(&old).is_some() {
                MEMO.fetch_sub(1, Relaxed);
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
/// reused now: the layout, host list and records it was built with against
/// what stands now, and the change and release logs since its positions
/// (`None`: overflowed), against the entries and memory ranges it covers.
/// The pure part, driven by the tests.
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

/// A hash of the records read, in entry order (FNV-1a; the inside of the memo
/// only, a difference is a changed table).
fn records_hash(records: &[Option<[u64; 4]>]) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut word = |x: u64| {
        for b in x.to_le_bytes() {
            h ^= u64::from(b);
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
    };
    word(records.len() as u64);
    for r in records {
        match r {
            None => word(0),
            Some(raw) => {
                word(1);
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
/// compared against and, if it is timed, when it began.
pub(crate) struct Probe {
    table: u64,
    layout: u64,
    list: u64,
    now: Now,
    at: Option<u64>,
    active: bool,
}

/// Starts a probe of the table at `table`, `layout` describing it, bound in
/// the host list `list`, under the counts `now` (the walk's `Counts`, as its
/// four numbers) and the persistent table's device `writes`.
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
pub(crate) fn finish(probe: Option<Probe>, records: &[Option<[u64; 4]>], host: (usize, u64), ok: bool) {
    let Some(probe) = probe else { return };
    if !probe.active {
        return;
    }
    let mut watches: Vec<(u64, u64)> = WATCHES.with(|w| std::mem::take(&mut *w.borrow_mut()));
    if !ok {
        return;
    }
    if WATCHES_FULL.with(|f| f.replace(false)) {
        // More ranges read than kept: any change may meet one of them.
        watches.push((0, u64::MAX));
    }
    let records_h = records_hash(records);
    let entries = entries_of(records);
    let watches = watches_of(records, watches);
    let positions = MEMOS.with(|m| m.borrow().map.get(&probe.table).map(|e| (e.seq, e.ended, e.list)));
    let changes = positions.and_then(|(seq, _, _)| stage::changes_in(seq, probe.now.seq));
    let ended = positions.and_then(|(_, ended, _)| crate::descriptor::ended_in(ended, probe.now.ended));
    let reason = MEMOS.with(|m| {
        classify(
            m.borrow().map.get(&probe.table),
            probe.layout,
            records_h,
            probe.now.writes,
            probe.now.counts,
            changes.as_deref(),
            ended.as_deref(),
        )
    });
    SEEN.fetch_add(1, Relaxed);
    REASON[reason as usize].fetch_add(1, Relaxed);
    if probe.layout >> 63 != 0 {
        PERSISTENT.fetch_add(1, Relaxed);
    } else if reason == Reason::Reuse && positions.is_some_and(|(_, _, list)| list != probe.list) {
        OTHER_LIST.fetch_add(1, Relaxed);
    }
    if let Some(at) = probe.at {
        TICKS.fetch_add(tsc().wrapping_sub(at), Relaxed);
        CALLS.fetch_add(1, Relaxed);
    }
    MEMOS.with(|m| {
        m.borrow_mut().record(
            probe.table,
            Entry {
                layout: probe.layout,
                list: probe.list,
                host,
                seq: probe.now.seq,
                ended: probe.now.ended,
                writes: probe.now.writes,
                records: records_h,
                counts: probe.now.counts,
                entries,
                watches,
            },
        )
    });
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
    let reuse = why(Reason::Reuse);
    let share = if seen > 0.0 { reuse / seen * 100.0 } else { 0.0 };
    let us = TICKS.swap(0, Relaxed) as f64 * 1e6 / hz / frames;
    let calls = CALLS.swap(0, Relaxed) as f64 / frames;
    tracing::info!(
        "table reuse (LARP_TABLE_REUSE) per frame, the last 5 s ({frames:.0} frames): {seen:.0} table builds and \
         binds; {reuse:.0} would reuse ({share:.1}%), {other:.0} of them in another host list (per-list slots: not \
         reusable there without long-lived ones); changed: {written:.0} the table was written, {released:.0} a \
         resource was released, {memory:.0} a host copy changed, {overflow:.0} a change log overflowed, {layout:.0} \
         another layout, {first:.0} first sight, {count:.0} a count moved (the list is taken again); {persistent:.0} of \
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
        for table in 0..3u64 {
            memo.record(table, entry(1, 1, table, 0, 0, [0; 4], &[], &[]));
        }
        assert_eq!(memo.map.len(), 2);
        assert!(!memo.map.contains_key(&0));
        assert!(memo.map.contains_key(&1) && memo.map.contains_key(&2));
        // A key recorded again takes no second place in the order.
        memo.record(2, entry(1, 1, 9, 0, 0, [0; 4], &[], &[]));
        assert_eq!(memo.order.len(), 2);
        assert_eq!(memo.map[&2].records, 9);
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
