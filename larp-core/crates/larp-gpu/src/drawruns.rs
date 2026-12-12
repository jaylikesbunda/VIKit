//! `LARP_TABLE_REUSE=report`: runs of consecutive draws one indirect
//! execution could carry.
//!
//! Within a host list, a run is a sequence of draws whose fixed state is the
//! same: pipeline, root signature, descriptor heaps, root descriptor tables,
//! render targets, viewport and scissor, topology, blend factor and stencil
//! reference. Inside a run only what a D3D12 command signature can carry may
//! differ: vertex buffer views, the index buffer view, draw arguments, root
//! 32-bit constants and root CBV/SRV/UAV addresses. The classifier is pure
//! and tested ([`Runs`]); the counters are thread-local and merged into
//! atomics at each closed run, with no lock on the draw path (the top
//! pipelines' map takes one when a run closes).

use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

use crate::tablereuse::on;

/// The fixed state a run keeps.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Key {
    pub(crate) list: u64,
    pub(crate) pipeline: u64,
    pub(crate) root: u64,
    pub(crate) heaps: u64,
    pub(crate) tables: u64,
    pub(crate) targets: u64,
    pub(crate) viewport: u64,
    pub(crate) scissor: u64,
    pub(crate) topology: u32,
    pub(crate) blend: u64,
    pub(crate) stencil: u64,
}

/// What may vary inside a run.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Vary {
    pub(crate) vb: u64,
    pub(crate) ib: u64,
    pub(crate) constants: u64,
    pub(crate) views: u64,
    pub(crate) args: u64,
}
const VARYS: usize = 5;
const VARY_NAMES: [&str; VARYS] = ["VB", "IB", "constants", "root CBV/SRV", "draw args"];

fn parts(v: Vary) -> [u64; VARYS] {
    [v.vb, v.ib, v.constants, v.views, v.args]
}

/// What broke a run, in [`BREAK_NAMES`].
const BREAKS: usize = 12;
const BREAK_NAMES: [&str; BREAKS] = [
    "first",
    "list",
    "pipeline",
    "root signature",
    "heaps",
    "tables",
    "render targets",
    "viewport",
    "scissor",
    "topology",
    "blend",
    "stencil",
];

fn break_cause(old: &Key, new: &Key) -> usize {
    if old.list != new.list {
        1
    } else if old.pipeline != new.pipeline {
        2
    } else if old.root != new.root {
        3
    } else if old.heaps != new.heaps {
        4
    } else if old.tables != new.tables {
        5
    } else if old.targets != new.targets {
        6
    } else if old.viewport != new.viewport {
        7
    } else if old.scissor != new.scissor {
        8
    } else if old.topology != new.topology {
        9
    } else if old.blend != new.blend {
        10
    } else if old.stencil != new.stencil {
        11
    } else {
        0
    }
}

/// A run that ended, for the counters.
pub(crate) struct Closed {
    len: u64,
    varies: u8,
    pipeline: usize,
    name: Option<&'static str>,
    cause: usize,
}

struct Run {
    key: Key,
    len: u64,
    first: Vary,
    varies: u8,
    pipeline: usize,
    name: Option<&'static str>,
}

/// The run classifier: no atomics, no thread state, driven by the tests.
#[derive(Default)]
pub(crate) struct Runs {
    run: Option<Run>,
}

impl Runs {
    /// Notes a draw; the run it ends, if it ends one.
    pub(crate) fn draw(&mut self, key: Key, vary: Vary, pipeline: usize, name: Option<&'static str>) -> Option<Closed> {
        match self.run.take() {
            None => {
                self.run = Some(Run { key, len: 1, first: vary, varies: 0, pipeline, name });
                None
            }
            Some(mut run) => {
                if run.key == key {
                    run.len += 1;
                    let (a, b) = (parts(run.first), parts(vary));
                    for (k, (a, b)) in a.iter().zip(&b).enumerate() {
                        if a != b {
                            run.varies |= 1 << k;
                        }
                    }
                    self.run = Some(run);
                    None
                } else {
                    let cause = break_cause(&run.key, &key);
                    let closed = Closed { len: run.len, varies: run.varies, pipeline: run.pipeline, name: run.name, cause };
                    self.run = Some(Run { key, len: 1, first: vary, varies: 0, pipeline, name });
                    Some(closed)
                }
            }
        }
    }
}

fn bucket(len: u64) -> usize {
    match len {
        0 | 1 => 0,
        2 => 1,
        3..=4 => 2,
        5..=8 => 3,
        9..=16 => 4,
        17..=32 => 5,
        _ => 6,
    }
}
const BUCKETS: [&str; 7] = ["1", "2", "3-4", "5-8", "9-16", "17-32", ">32"];

static DRAWS: AtomicU64 = AtomicU64::new(0);
static RUNS: AtomicU64 = AtomicU64::new(0);
static RUNS2: AtomicU64 = AtomicU64::new(0);
static DRAWS2: AtomicU64 = AtomicU64::new(0);
static LEN: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
static VARY: [AtomicU64; VARYS] = [const { AtomicU64::new(0) }; VARYS];
static BREAK: [AtomicU64; BREAKS] = [const { AtomicU64::new(0) }; BREAKS];
/// Host calls a run of two or more would save if it became one indirect
/// execution: the draw call and each varying argument kind of every draw
/// after the first (a rough count: the signature still writes the varying
/// values, but from one place).
static SAVED: AtomicU64 = AtomicU64::new(0);
static TOP: Mutex<Vec<(usize, u64, &'static str)>> = Mutex::new(Vec::new());

thread_local! {
    static RUN: std::cell::RefCell<Runs> = std::cell::RefCell::new(Runs::default());
}

fn count(closed: Closed) {
    DRAWS.fetch_add(closed.len, Relaxed);
    RUNS.fetch_add(1, Relaxed);
    LEN[bucket(closed.len)].fetch_add(1, Relaxed);
    BREAK[closed.cause].fetch_add(1, Relaxed);
    if closed.len < 2 {
        return;
    }
    RUNS2.fetch_add(1, Relaxed);
    DRAWS2.fetch_add(closed.len, Relaxed);
    for k in 0..VARYS {
        if closed.varies & (1 << k) != 0 {
            VARY[k].fetch_add(1, Relaxed);
        }
    }
    SAVED.fetch_add((closed.len - 1) * (1 + u64::from(closed.varies.count_ones())), Relaxed);
    if let Some(name) = closed.name {
        let mut top = TOP.lock().unwrap_or_else(|e| e.into_inner());
        match top.iter_mut().find(|t| t.0 == closed.pipeline) {
            Some(t) => t.1 += closed.len,
            None => top.push((closed.pipeline, closed.len, name)),
        }
    }
}

/// Notes one recorded draw. `name` is asked only when a run starts.
pub(crate) fn draw(key: Key, vary: Vary, name: impl FnOnce() -> Option<&'static str>) {
    if !on() {
        return;
    }
    RUN.with(|r| {
        let starting = r.borrow().run.as_ref().is_none_or(|run| run.key != key);
        let name = if starting { name() } else { None };
        let closed = r.borrow_mut().draw(key, vary, key.pipeline as usize, name);
        if let Some(closed) = closed {
            count(closed);
        }
    });
}

/// The `draw runs:` line of the 5 s report. Nothing is printed with the
/// switch off.
pub(crate) fn report(seconds: f64) {
    if !on() || seconds <= 0.0 {
        return;
    }
    let per_frame = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / seconds;
    let draws = per_frame(&DRAWS);
    let runs = per_frame(&RUNS);
    let runs2 = per_frame(&RUNS2);
    let draws2 = per_frame(&DRAWS2);
    let saved = per_frame(&SAVED);
    let lengths = LEN
        .iter()
        .zip(BUCKETS)
        .map(|(n, name)| format!("{name}: {:.0}", per_frame(n)))
        .collect::<Vec<_>>()
        .join(", ");
    let varies = VARY
        .iter()
        .zip(VARY_NAMES)
        .filter_map(|(n, name)| {
            let n = per_frame(n);
            (n > 0.0).then(|| format!("{name} {n:.0}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let breaks = BREAK
        .iter()
        .zip(BREAK_NAMES)
        .filter_map(|(n, name)| {
            let n = per_frame(n);
            (n > 0.0).then(|| format!("{name} {n:.0}"))
        })
        .collect::<Vec<_>>()
        .join(", ");
    let mut top = TOP.lock().unwrap_or_else(|e| e.into_inner()).clone();
    top.sort_unstable_by(|a, b| b.1.cmp(&a.1));
    let top = top
        .iter()
        .take(10)
        .map(|(_, n, name)| format!("{} {:.0}", name, *n as f64 / seconds))
        .collect::<Vec<_>>()
        .join(", ");
    tracing::info!(
        "draw runs (LARP_TABLE_REUSE) per second (wall clock), the last {seconds:.1} s: {draws:.0} draws in \
         {runs:.0} runs; {draws2:.0} draws ({share:.1}%) in {runs2:.0} runs of 2 or more; run lengths: \
         {lengths}; mean run {mean:.2}; varying inside runs: {varies}; what breaks runs: {breaks}; host calls \
         saved if each run of 2+ were one ExecuteIndirect: {saved:.0}; top pipelines by draws in runs: {top}",
        share = if draws > 0.0 { draws2 / draws * 100.0 } else { 0.0 },
        mean = if runs > 0.0 { draws / runs } else { 0.0 },
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(pipeline: u64) -> Key {
        Key {
            list: 1,
            pipeline,
            root: 1,
            heaps: 1,
            tables: 1,
            targets: 1,
            viewport: 1,
            scissor: 1,
            topology: 4,
            blend: 0,
            stencil: 0,
        }
    }

    #[test]
    fn one_run_of_a_repeated_key() {
        let mut runs = Runs::default();
        for _ in 0..5 {
            assert!(runs.draw(key(7), Vary::default(), 7, None).is_none());
        }
        let closed = runs.draw(key(8), Vary::default(), 8, None).unwrap();
        assert_eq!(closed.len, 5);
        assert_eq!(closed.cause, 2); // pipeline
    }

    #[test]
    fn a_varying_argument_is_flagged_once() {
        let mut runs = Runs::default();
        let mut v = Vary::default();
        runs.draw(key(7), v, 7, None);
        v.vb = 1;
        runs.draw(key(7), v, 7, None);
        v.vb = 2;
        v.args = 9;
        runs.draw(key(7), v, 7, None);
        // Three draws in the run before the pipeline change closes it; VB and
        // the draw args varied inside it.
        let closed = runs.draw(key(8), v, 8, None).unwrap();
        assert_eq!(closed.len, 3);
        assert_eq!(closed.varies, 1 << 0 | 1 << 4);
    }

    #[test]
    fn a_changed_target_breaks_the_run_there() {
        let mut runs = Runs::default();
        runs.draw(key(7), Vary::default(), 7, None);
        let mut k = key(7);
        k.targets = 2;
        let closed = runs.draw(k, Vary::default(), 7, None).unwrap();
        assert_eq!(closed.len, 1);
        assert_eq!(closed.cause, 6);
    }

    #[test]
    fn run_lengths_bucket() {
        assert_eq!(bucket(1), 0);
        assert_eq!(bucket(2), 1);
        assert_eq!(bucket(4), 2);
        assert_eq!(bucket(8), 3);
        assert_eq!(bucket(16), 4);
        assert_eq!(bucket(32), 5);
        assert_eq!(bucket(33), 6);
    }
}
