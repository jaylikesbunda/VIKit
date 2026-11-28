//! Native structures by the title address of the console structure each
//! stands for. A title address reused for another structure (the builder
//! writes a new one over it) drops what was there.

use std::collections::BTreeMap;

/// One native structure.
#[derive(Debug)]
pub(crate) struct Entry<T> {
    /// Title bytes the console structure takes (`memory::EXTENTS`' length, or
    /// at least 1).
    pub extent: u64,
    /// The host's GPU address of the native structure.
    pub gpu: u64,
    /// Card bytes the native structure takes.
    pub bytes: u64,
    /// Bottom level (true) or top level.
    pub bottom: bool,
    pub frame: u64,
    /// What keeps it alive (the result buffer).
    pub keep: T,
}

pub(crate) struct Scene<T> {
    entries: BTreeMap<u64, Entry<T>>,
    bytes: u64,
    budget: u64,
    /// The longest extent held: no structure starting further below an
    /// address than this reaches it.
    longest: u64,
}

impl<T> Scene<T> {
    pub(crate) const fn new(budget: u64) -> Self {
        Scene { entries: BTreeMap::new(), bytes: 0, budget, longest: 1 }
    }

    pub(crate) fn bytes(&self) -> u64 {
        self.bytes
    }

    pub(crate) fn counts(&self) -> (usize, usize) {
        let bottom = self.entries.values().filter(|e| e.bottom).count();
        (bottom, self.entries.len() - bottom)
    }

    /// Whether `bytes` more fit the budget.
    pub(crate) fn room(&self, bytes: u64) -> bool {
        self.bytes.saturating_add(bytes) <= self.budget
    }

    /// Adds a structure at `at`, dropping every one whose title bytes
    /// overlap it. Returns what was dropped (for retirement after the GPU).
    pub(crate) fn insert(&mut self, at: u64, entry: Entry<T>) -> Vec<Entry<T>> {
        let gone = self.forget(at, entry.extent);
        self.longest = self.longest.max(entry.extent.max(1));
        self.bytes += entry.bytes;
        self.entries.insert(at, entry);
        gone
    }

    /// The native structure standing for the console one that starts at `at`.
    pub(crate) fn get(&self, at: u64) -> Option<&Entry<T>> {
        self.entries.get(&at)
    }

    /// Drops the structures whose title bytes overlap `[at, at + len)`.
    pub(crate) fn forget(&mut self, at: u64, len: u64) -> Vec<Entry<T>> {
        let end = at.saturating_add(len.max(1));
        let starts: Vec<u64> = self
            .entries
            .range(at.saturating_sub(self.longest)..end)
            .filter(|(start, e)| start.saturating_add(e.extent.max(1)) > at)
            .map(|(start, _)| *start)
            .collect();
        starts
            .into_iter()
            .filter_map(|s| self.entries.remove(&s))
            .inspect(|e| self.bytes -= e.bytes)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(extent: u64, bytes: u64, bottom: bool) -> Entry<u32> {
        Entry { extent, gpu: 0x1000, bytes, bottom, frame: 0, keep: 0 }
    }

    #[test]
    fn overlapping_structures_replace_each_other() {
        let mut s: Scene<u32> = Scene::new(1000);
        assert!(s.insert(0x1000, entry(0x100, 100, true)).is_empty());
        assert!(s.insert(0x1100, entry(0x100, 100, true)).is_empty());
        assert!(s.insert(0x2000, entry(0x40, 50, false)).is_empty());
        assert_eq!((s.counts(), s.bytes()), ((2, 1), 250));
        // A new structure over the end of the first and the start of the second.
        let gone = s.insert(0x10f0, entry(0x20, 10, true));
        assert_eq!(gone.len(), 2);
        assert_eq!((s.counts(), s.bytes()), ((1, 1), 60));
        assert!(s.get(0x1000).is_none() && s.get(0x10f0).is_some());
        assert!(s.room(940) && !s.room(941));
        assert_eq!(s.forget(0x2000, 1).len(), 1);
        assert_eq!(s.forget(0x3000, 0x100).len(), 0);
        assert_eq!(s.bytes(), 10);
    }
}
