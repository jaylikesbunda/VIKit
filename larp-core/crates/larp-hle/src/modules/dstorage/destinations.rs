use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Destinations {
    ranges: [BTreeMap<(usize, usize), usize>; 32],
    nonempty: u32,
}

impl Destinations {
    fn key((at, len): (usize, usize)) -> (usize, (usize, usize)) {
        let len = len.max(1);
        (len.ilog2() as usize, (at, at.saturating_add(len)))
    }

    pub(super) fn add(&mut self, dest: Option<(usize, usize)>) {
        let Some(dest) = dest else { return };
        let (class, key) = Self::key(dest);
        *self.ranges[class].entry(key).or_default() += 1;
        self.nonempty |= 1 << class;
    }

    pub(super) fn remove(&mut self, dest: Option<(usize, usize)>) {
        let Some(dest) = dest else { return };
        let (class, key) = Self::key(dest);
        let range = &mut self.ranges[class];
        if let std::collections::btree_map::Entry::Occupied(mut e) = range.entry(key) {
            *e.get_mut() -= 1;
            if *e.get() == 0 { e.remove(); }
        }
        if range.is_empty() { self.nonempty &= !(1 << class); }
    }

    pub(super) fn meets(&self, at: usize, len: usize) -> bool {
        let end = at.saturating_add(len.max(1));
        let mut active = self.nonempty;
        while active != 0 {
            let class = active.trailing_zeros() as usize;
            active &= active - 1;
            let max_len = (1usize << (class + 1)) - 1;
            let first = at.saturating_sub(max_len - 1);
            if self.ranges[class].range((first, 0)..(end, 0)).rev().any(|(&(_, to), _)| at < to) {
                return true;
            }
        }
        false
    }
}
