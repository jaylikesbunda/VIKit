//! `LARP_BARRIERS_LAZY` (default off; `=1`: deferral): title buffer
//! barriers held past compute dispatches that touch none of their buffers
//! (ported in idea from Velox `bb1b3fa`, GPL-3.0-or-later; larp's design is
//! simpler and stricter).
//!
//! A title call of buffer barriers alone, every buffer a host copy with a
//! known title range and none the fed heap, is not recorded where it
//! stands: the list keeps it ([`Held`], one set a list, buffers of distinct
//! resources) and records the whole set as one `Barrier` call at the first
//! of:
//! - a compute dispatch whose reach touches a held range, or whose reach is
//!   not known ([`Reach`]; `crate::draw::State::dispatch_reach`);
//! - the set having been passed over [`MOST_PASSES`] dispatches;
//! - any other command of the title's on the list (`crate::list`: every
//!   accessor of the host list but the dispatch's flushes), a draw, an
//!   indirect execution, a copy, clear, resolve, query, build, a wait or
//!   signal, a cut, a global or texture barrier of the title's, a call whose
//!   buffer is already held;
//! - the list closing (`HostList::close`), before anything is recorded
//!   into it at close.
//!
//! The set is never recorded in part, so a list takes at most the barrier
//! calls it took without deferral (a call that merges into a held set takes
//! none of its own). A held barrier only waits for work that comes after its
//! place in the title's order and touches none of its buffers, so what it
//! orders is unchanged; work in between that touches nothing it names is
//! ordered by it needlessly at most.

use crate::barriers::Buffer;

/// Dispatches a held set is passed over at most.
pub(crate) const MOST_PASSES: u32 = 16;
/// Barriers a held set holds at most.
pub(crate) const MOST_HELD: usize = 32;

/// Why a held set was recorded (counted).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Flush {
    /// A dispatch touches a held buffer, or may.
    Overlap,
    /// Anything else.
    Other,
}

/// The barriers a list holds.
#[derive(Default)]
pub(crate) struct Held {
    buffers: Vec<Buffer>,
    /// The title range `[start, end)` of each buffer's host copy.
    ranges: Vec<(u64, u64)>,
    /// Dispatches passed over.
    passed: u32,
}

impl Held {
    pub(crate) fn is_empty(&self) -> bool {
        self.buffers.is_empty()
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn len(&self) -> usize {
        self.buffers.len()
    }

    pub(crate) fn ranges(&self) -> &[(u64, u64)] {
        &self.ranges
    }

    /// Adds a call's barriers (`ranges[i]` the title range of `buffers[i]`'s
    /// copy). False, with nothing added, if a range is unknown, a buffer is
    /// already held (two barriers on one buffer keep their order only as two
    /// calls), or the set would pass [`MOST_HELD`].
    pub(crate) fn add(&mut self, buffers: &[Buffer], ranges: &[Option<(u64, u64)>]) -> bool {
        if buffers.len() != ranges.len()
            || ranges.iter().any(Option::is_none)
            || self.buffers.len() + buffers.len() > MOST_HELD
        {
            return false;
        }
        let dup = |b: &Buffer, rest: &[Buffer]| rest.iter().any(|h| h.resource() == b.resource());
        for (i, b) in buffers.iter().enumerate() {
            if dup(b, &self.buffers) || dup(b, &buffers[..i]) {
                return false;
            }
        }
        self.buffers.extend_from_slice(buffers);
        self.ranges.extend(ranges.iter().flatten());
        true
    }

    /// Whether another dispatch may be passed over.
    pub(crate) fn can_pass(&self) -> bool {
        self.passed < MOST_PASSES
    }

    pub(crate) fn pass(&mut self) {
        self.passed += 1;
    }

    /// Everything held, for one call.
    pub(crate) fn take(&mut self) -> Vec<Buffer> {
        self.ranges.clear();
        self.passed = 0;
        std::mem::take(&mut self.buffers)
    }
}

/// What a dispatch can touch of the held buffers, found by its reach.
#[derive(Default, Debug)]
pub(crate) struct Reach {
    overlap: bool,
    unknown: bool,
}

impl Reach {
    /// The dispatch reads or writes title bytes `[lo, hi)`.
    pub(crate) fn range(&mut self, held: &[(u64, u64)], lo: u64, hi: u64) {
        if held.iter().any(|&(start, end)| lo < end && hi > start) {
            self.overlap = true;
        }
    }

    /// The dispatch reaches something that cannot be listed (bindless
    /// access, title memory by address, a table not resolved, a layer
    /// slot): it counts as touching every buffer.
    pub(crate) fn unknown(&mut self) {
        self.unknown = true;
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn overlaps(&self) -> bool {
        self.overlap
    }

    /// Whether the held set may stay held past the dispatch.
    pub(crate) fn disjoint(&self) -> bool {
        !self.overlap && !self.unknown
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::barriers::{ACCESS_SHADER_RESOURCE, ACCESS_UNORDERED_ACCESS, SYNC_ALL_SHADING};

    fn buffer(id: usize) -> Buffer {
        Buffer::test(id, [SYNC_ALL_SHADING; 2], [ACCESS_UNORDERED_ACCESS, ACCESS_SHADER_RESOURCE])
    }

    #[test]
    fn a_held_set_takes_distinct_buffers_with_known_ranges_and_gives_them_all_back() {
        let mut held = Held::default();
        assert!(held.add(&[buffer(1), buffer(2)], &[Some((0x1000, 0x2000)), Some((0x3000, 0x4000))]));
        assert!(held.add(&[buffer(3)], &[Some((0x5000, 0x6000))]));
        // A buffer held already, a range unknown, a repeat inside the call: refused, nothing added.
        assert!(!held.add(&[buffer(2)], &[Some((0x3000, 0x4000))]));
        assert!(!held.add(&[buffer(9)], &[None]));
        assert!(!held.add(&[buffer(7), buffer(7)], &[Some((0, 1)), Some((0, 1))]));
        assert_eq!(held.len(), 3);
        assert_eq!(held.ranges(), &[(0x1000, 0x2000), (0x3000, 0x4000), (0x5000, 0x6000)]);
        let all = held.take();
        assert_eq!(all.len(), 3);
        assert!(held.is_empty() && held.ranges().is_empty());
    }

    #[test]
    fn a_call_that_joins_a_set_is_told_so_and_counts_as_a_call_saved() {
        let mut held = Held::default();
        // The first call of a set takes the flush's call; each later one takes none.
        let joins = |h: &Held| !h.is_empty();
        assert!(!joins(&held));
        assert!(held.add(&[buffer(1)], &[Some((0, 8))]));
        assert!(joins(&held));
        assert!(held.add(&[buffer(2)], &[Some((16, 24))]));
        assert_eq!(held.take().len(), 2, "one flush for two calls");
        assert!(!joins(&held));
    }

    #[test]
    fn a_held_set_is_bounded_in_size_and_in_dispatches_passed() {
        let mut held = Held::default();
        for i in 0..MOST_HELD {
            assert!(held.add(&[buffer(i + 1)], &[Some((i as u64 * 16, i as u64 * 16 + 8))]));
        }
        assert!(!held.add(&[buffer(1000)], &[Some((1 << 40, (1 << 40) + 8))]));
        for _ in 0..MOST_PASSES {
            assert!(held.can_pass());
            held.pass();
        }
        assert!(!held.can_pass());
        held.take();
        assert!(held.can_pass());
    }

    #[test]
    fn reach_overlap_is_by_title_range_and_unknown_never_passes() {
        let held = [(0x1000u64, 0x2000u64), (0x8000, 0x9000)];
        let mut r = Reach::default();
        r.range(&held, 0x2000, 0x8000);
        assert!(r.disjoint());
        r.range(&held, 0x0, 0x1000);
        assert!(r.disjoint());
        r.range(&held, 0x1fff, 0x2001);
        assert!(r.overlaps() && !r.disjoint());
        let mut r = Reach::default();
        r.range(&held, 0x0, u64::MAX);
        assert!(r.overlaps());
        let mut r = Reach::default();
        r.unknown();
        assert!(!r.overlaps() && !r.disjoint());
    }
}
