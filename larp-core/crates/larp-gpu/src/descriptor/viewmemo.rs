//! Placed fed-byte view memoization, adapted from the soggybiscot fork
//! (GPL-3.0-or-later).

use std::cell::{Cell, RefCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use super::bound::Carry;
use super::{KIND_SHIFT, PLACED, VIEW_TAG, View};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Mode {
    Off,
    Report,
    Verify,
    Memo,
}

fn parse(value: &str) -> Mode {
    match value.trim() {
        "report" => Mode::Report,
        "verify" => Mode::Verify,
        "memo" | "1" | "on" => Mode::Memo,
        _ => Mode::Off,
    }
}

pub(super) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse(&std::env::var("LARP_VIEW_WRITE_LAZY").unwrap_or_default());
        if mode != Mode::Off {
            tracing::info!(?mode, "lazy placed-view writes");
            crate::stall::on_exit(report);
            if let Err(error) = std::thread::Builder::new().name("larp-view-memo-report".into()).spawn(|| loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                report();
            }) {
                tracing::warn!(%error, "lazy view report thread unavailable");
            }
        }
        mode
    })
}

pub(super) fn single_hash() -> bool {
    matches!(mode(), Mode::Verify | Mode::Memo)
}

static MEMO_DIFFER: AtomicU64 = AtomicU64::new(0);
static SKIP_DIFFER: AtomicU64 = AtomicU64::new(0);
static RANGE_AFTER_HIT: AtomicU64 = AtomicU64::new(0);
static HASH_DIFFER: AtomicU64 = AtomicU64::new(0);
static HITS: AtomicU64 = AtomicU64::new(0);
static MISSES: AtomicU64 = AtomicU64::new(0);
static RANGE_MISSES: AtomicU64 = AtomicU64::new(0);
static REPORT_DIFFER: AtomicU64 = AtomicU64::new(0);

#[derive(Default)]
struct Counts {
    hits: Cell<u64>,
    misses: Cell<u64>,
    ranges: Cell<u64>,
}

impl Counts {
    fn add(&self, hit: bool, range_miss: bool) {
        let count = if hit { &self.hits } else { &self.misses };
        count.set(count.get() + 1);
        if range_miss {
            self.ranges.set(self.ranges.get() + 1);
        }
        if self.hits.get() + self.misses.get() >= 256 {
            self.flush();
        }
    }

    fn flush(&self) {
        HITS.fetch_add(self.hits.replace(0), Relaxed);
        MISSES.fetch_add(self.misses.replace(0), Relaxed);
        RANGE_MISSES.fetch_add(self.ranges.replace(0), Relaxed);
    }
}

impl Drop for Counts {
    fn drop(&mut self) {
        self.flush();
    }
}

fn report() {
    tracing::info!(
        hits = HITS.load(Relaxed),
        misses = MISSES.load(Relaxed),
        range_misses = RANGE_MISSES.load(Relaxed),
        report_differ = REPORT_DIFFER.load(Relaxed),
        memo_differ = MEMO_DIFFER.load(Relaxed),
        skip_differ = SKIP_DIFFER.load(Relaxed),
        range_after_hit = RANGE_AFTER_HIT.load(Relaxed),
        hash_differ = HASH_DIFFER.load(Relaxed),
        "lazy placed-view summary"
    );
}

pub(super) fn check_hash(single: Option<u32>, double: Option<u32>) {
    if mode() == Mode::Verify && single != double {
        HASH_DIFFER.fetch_add(1, Relaxed);
    }
}

const ENTRIES: usize = 256;

#[derive(Clone, Copy)]
struct Entry {
    hash: u64,
    unordered: bool,
    cleaned: bool,
    resource: [u32; 14],
    desc: [u32; 16],
    words: [u32; 7],
    read: u64,
    len: u32,
}

thread_local! {
    static MEMO: RefCell<Vec<Option<Entry>>> = const { RefCell::new(Vec::new()) };
    static COUNTS: Counts = const { Counts { hits: Cell::new(0), misses: Cell::new(0), ranges: Cell::new(0) } };
}

fn hash(unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) -> u64 {
    let mut hash = 0x9e37_79b9_7f4a_7c15u64 ^ u64::from(unordered);
    for words in resource.chunks_exact(2).chain(desc.chunks_exact(2)) {
        hash = (hash ^ (u64::from(words[0]) | u64::from(words[1]) << 32)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        hash ^= hash >> 31;
    }
    hash
}

fn probe(hash: u64, unordered: bool, resource: &[u32; 14], desc: &[u32; 16]) -> Option<Entry> {
    MEMO.try_with(|memo| {
        let memo = memo.borrow();
        let entry = memo.get((hash >> 8) as usize % ENTRIES).copied().flatten()?;
        (entry.hash == hash && entry.unordered == unordered && entry.resource == *resource && entry.desc == *desc)
            .then_some(entry)
    }).ok().flatten()
}

fn fill(entry: Entry) {
    let _ = MEMO.try_with(|memo| {
        let mut memo = memo.borrow_mut();
        if memo.is_empty() {
            memo.resize(ENTRIES, None);
        }
        memo[(entry.hash >> 8) as usize % ENTRIES] = Some(entry);
    });
}

fn ranges_valid(piece: bool, base_in_fed: bool, bytes_in_fed: bool) -> bool {
    !piece && base_in_fed && bytes_in_fed
}

fn still(entry: &Entry) -> bool {
    let base = u64::from(entry.desc[10]) | u64::from(entry.desc[11]) << 32;
    let width = u64::from(entry.resource[4]) | u64::from(entry.resource[5]) << 32;
    ranges_valid(
        crate::pieces::holds(base, 1),
        crate::heapfeed::copy_holding(base, width.max(1)).is_some(),
        crate::heapfeed::holds(entry.read, u64::from(entry.len)),
    )
}

fn admit(unordered: bool, resource: &[u32; 14], i: u32, generation: u32, carry: Carry) -> bool {
    super::setnames::mode() != super::setnames::Mode::Verify
        && generation >> KIND_SHIFT == PLACED
        && !super::is_ring_named(i, generation)
        && resource[0] == 1
        && !unordered
        && matches!(carry, Carry::Bytes)
}

fn record(words: [u32; 7]) -> [u32; 8] {
    [VIEW_TAG, words[0], words[1], words[2], words[3], words[4], words[5], words[6]]
}

fn full(handle: u64, view: View) -> ([u32; 7], Carry) {
    let host = view.clone();
    let [i, generation] = super::words_for(view);
    let (carried, carry) = super::stage::carry_how(&host, i, generation);
    super::write_words(handle, i, generation, Some(carried));
    super::mirror(handle, super::host::By::Write);
    let [a, b, c, d, e] = carried;
    ([i, generation, a, b, c, d, e], carry)
}

pub(super) fn placed_record(handle: u64, view: View, mode: Mode) {
    let View::Placed(unordered, resource, desc) = &view else {
        full(handle, view);
        return;
    };
    let (unordered, resource, desc) = (*unordered, *resource, *desc);
    let hash = hash(unordered, &resource, &desc);
    let prior = probe(hash, unordered, &resource, &desc);
    let hit = prior.filter(still);
    let _ = COUNTS.try_with(|counts| counts.add(hit.is_some(), prior.is_some() && hit.is_none()));
    if mode == Mode::Memo && let Some(entry) = hit {
        if entry.cleaned {
            super::viewpad::cleaned_one();
        }
        super::stage::ways::add(super::stage::Way::Bytes);
        super::bound::carried(Carry::Bytes);
        if super::read_record::<8>(handle) != record(entry.words) {
            let [i, generation, a, b, c, d, e] = entry.words;
            super::write_words(handle, i, generation, Some([a, b, c, d, e]));
        }
        super::mirror(handle, super::host::By::Write);
        return;
    }
    let before = (mode == Mode::Verify && hit.is_some()).then(|| super::read_record::<8>(handle));
    let (words, carry) = full(handle, view);
    let admitted = admit(unordered, &resource, words[0], words[1], carry);
    if mode == Mode::Report && hit.is_some_and(|entry| entry.words != words) {
        REPORT_DIFFER.fetch_add(1, Relaxed);
    }
    if mode == Mode::Verify && let Some(entry) = hit {
        if !admitted {
            RANGE_AFTER_HIT.fetch_add(1, Relaxed);
        } else if entry.words != words {
            MEMO_DIFFER.fetch_add(1, Relaxed);
        }
        if before == Some(record(entry.words)) && super::read_record::<8>(handle) != record(entry.words) {
            SKIP_DIFFER.fetch_add(1, Relaxed);
        }
    }
    if admitted {
        let cleaned = super::viewpad::mode() == super::viewpad::Mode::On && {
            let (r, d) = super::viewpad::clean(unordered, &resource, &desc);
            r != resource || d != desc
        };
        fill(Entry {
            hash, unordered, cleaned, resource, desc, words,
            read: u64::from(words[3]) | u64::from(words[4]) << 32,
            len: words[2],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mode_is_opt_in() {
        assert_eq!(parse(""), Mode::Off);
        assert_eq!(parse("report"), Mode::Report);
        assert_eq!(parse("verify"), Mode::Verify);
        assert_eq!(parse("memo"), Mode::Memo);
        assert_eq!(parse("1"), Mode::Memo);
    }

    #[test]
    fn memo_keys_and_range_invalidation() {
        let resource = [0; 14];
        let desc = [0; 16];
        let tag = hash(false, &resource, &desc);
        let entry = Entry { hash: tag, unordered: false, cleaned: false, resource, desc, words: [0; 7], read: 0, len: 1 };
        fill(entry);
        assert!(probe(tag, false, &resource, &desc).is_some());
        assert!(probe(tag, false, &resource, &desc).filter(|_| ranges_valid(false, true, true)).is_some());
        assert!(probe(tag, false, &resource, &desc).filter(|_| ranges_valid(false, false, true)).is_none());
        assert!(probe(tag, true, &resource, &desc).is_none());
        let mut other = desc;
        other[1] = 1;
        assert!(probe(tag, false, &resource, &other).is_none());
        assert!(!still(&entry));
        assert!(ranges_valid(false, true, true));
        assert!(!ranges_valid(true, true, true));
        assert!(!ranges_valid(false, false, true));
        assert!(!ranges_valid(false, true, false));
    }

    #[test]
    fn only_non_ring_placed_fed_byte_srvs_are_admitted() {
        if super::super::setnames::mode() == super::super::setnames::Mode::Verify {
            return;
        }
        let mut resource = [0; 14];
        resource[0] = 1;
        let generation = PLACED << KIND_SHIFT;
        assert!(admit(false, &resource, 0, generation, Carry::Bytes));
        assert!(!admit(true, &resource, 0, generation, Carry::Bytes));
        assert!(!admit(false, &resource, 0, generation, Carry::Framed));
        assert!(!admit(false, &resource, 0, 0, Carry::Bytes));
        resource[0] = 2;
        assert!(!admit(false, &resource, 0, generation, Carry::Bytes));
    }

    #[test]
    fn hit_miss_and_range_counts_are_buffered() {
        let counts = Counts::default();
        counts.add(true, false);
        counts.add(false, true);
        assert_eq!(counts.hits.get(), 1);
        assert_eq!(counts.misses.get(), 1);
        assert_eq!(counts.ranges.get(), 1);
        for _ in 0..254 {
            counts.add(true, false);
        }
        assert_eq!(counts.hits.get(), 0);
        assert_eq!(counts.misses.get(), 0);
        assert_eq!(counts.ranges.get(), 0);
    }
}
