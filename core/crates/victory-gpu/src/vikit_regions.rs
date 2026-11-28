//! VIKit patches 0002+0003: per-region GPU-use census + placement metadata & promise guards
//! (docs/memory-placement.md, phases P2 & P3).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, OnceLock, RwLock};

use crate::vikit_placement::{self, Tier};

pub(crate) const COPIES: usize = 0;
pub(crate) const SENT: usize = 1;
pub(crate) const GPU_WRITES: usize = 2;
pub(crate) const BACK: usize = 3;
pub(crate) const TEXTURES: usize = 4;
pub(crate) const GPUW_SMALL: usize = 5;
pub(crate) const GPUW_BIG: usize = 6;
const KINDS: usize = 7;

struct Region {
    start: usize,
    end: usize,
    protect: u32,
    flags: u64,
    caller_rva: u64,
    tier: Tier,
    min_bytes: u64,
    demoted: AtomicBool,
    counts: Arc<[AtomicU64; KINDS]>,
}

fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var_os("VIKIT_REGIONS").is_none_or(|v| v != "0"))
}

static REGIONS: RwLock<Vec<Region>> = RwLock::new(Vec::new());

/// Back-compat entry point (caller_rva = 0).
pub fn vikit_region(at: usize, len: usize, protect: u32, flags: u64) {
    let _ = vikit_region_with_caller(at, len, protect, flags, 0);
}

/// Registers an xmem allocation with its console protection, flags, and caller RVA,
/// resolving its placement tier.
pub fn vikit_region_with_caller(at: usize, len: usize, protect: u32, flags: u64, caller_rva: u64) -> Tier {
    let (tier, min_bytes) = vikit_placement::decide(protect, flags, caller_rva);
    if !on() || len == 0 {
        return tier;
    }
    let mut r = REGIONS.write().unwrap_or_else(|e| e.into_inner());
    let at_ix = r.partition_point(|x| x.start < at);
    if r.get(at_ix).is_some_and(|x| x.start == at && x.end == at + len) {
        r[at_ix].protect = protect;
        r[at_ix].flags = flags;
        if caller_rva != 0 {
            r[at_ix].caller_rva = caller_rva;
        }
        r[at_ix].tier = tier;
        r[at_ix].min_bytes = min_bytes;
        return tier;
    }
    r.insert(
        at_ix,
        Region {
            start: at,
            end: at + len,
            protect,
            flags,
            caller_rva,
            tier,
            min_bytes,
            demoted: AtomicBool::new(false),
            counts: Arc::new(Default::default()),
        },
    );
    static REPORTER: std::sync::Once = std::sync::Once::new();
    REPORTER.call_once(|| {
        let _ = std::thread::Builder::new().name("vikit-regions".into()).spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(10));
            report();
        });
    });
    tier
}

/// The innermost region holding `address` (a commit inside a reserve).
fn find(r: &[Region], address: usize) -> Option<&Region> {
    let mut i = r.partition_point(|x| x.start <= address);
    let mut steps = 0;
    while i > 0 && steps < 64 {
        i -= 1;
        steps += 1;
        if r[i].end > address {
            return Some(&r[i]);
        }
    }
    None
}

pub(crate) fn region_policy(address: u64) -> Option<(Tier, u64, bool)> {
    let r = REGIONS.read().unwrap_or_else(|e| e.into_inner());
    find(&r, address as usize).map(|x| (x.tier, x.min_bytes, x.demoted.load(Relaxed)))
}

pub(crate) fn region_meta(address: u64) -> Option<(u32, u64, u64)> {
    let r = REGIONS.read().unwrap_or_else(|e| e.into_inner());
    find(&r, address as usize).map(|x| (x.protect, x.flags, x.caller_rva))
}

pub(crate) fn region_bounds(address: u64) -> Option<(u64, u64)> {
    let r = REGIONS.read().unwrap_or_else(|e| e.into_inner());
    find(&r, address as usize).map(|x| (x.start as u64, x.end as u64))
}

pub(crate) fn mark_demoted(address: u64) -> bool {
    let r = REGIONS.read().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = find(&r, address as usize) {
        !x.demoted.swap(true, Relaxed)
    } else {
        false
    }
}

pub(crate) fn note(kind: usize, address: u64, len: u64) {
    if !on() || len == 0 {
        return;
    }
    let r = REGIONS.read().unwrap_or_else(|e| e.into_inner());
    if let Some(x) = find(&r, address as usize) {
        x.counts[kind].fetch_add(len, Relaxed);
        if x.tier == Tier::T0 && kind != BACK && !x.demoted.swap(true, Relaxed) {
            let (start, size, protect, flags, caller_rva) =
                (x.start, x.end - x.start, x.protect, x.flags, x.caller_rva);
            drop(r);
            vikit_placement::note_t0_violation(start, size, protect, flags, caller_rva, kind);
        }
    } else {
        UNKNOWN[kind].fetch_add(len, Relaxed);
    }
}

static UNKNOWN: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

fn report() {
    let r = REGIONS.read().unwrap_or_else(|e| e.into_inner());
    let mb = |v: u64| v as f64 / 1048576.0;
    for x in r.iter() {
        let c: Vec<u64> = x.counts.iter().map(|a| a.load(Relaxed)).collect();
        if c.iter().all(|&v| v == 0) && x.end - x.start < (64 << 20) {
            continue;
        }
        let tier = if x.demoted.load(Relaxed) { "M!" } else { x.tier.as_str() };
        tracing::info!(
            "vikit region {:#x}+{:#x} protect {:#x} flags {:#x}: copies {:.1} MB, sent {:.1} MB, gpuw {:.1} MB, back {:.1} MB, tex {:.1} MB (since the start) [tier={} caller={:#x} gpuw<1M={:.1} gpuw>=1M={:.1}]",
            x.start,
            x.end - x.start,
            x.protect,
            x.flags,
            mb(c[COPIES]),
            mb(c[SENT]),
            mb(c[GPU_WRITES]),
            mb(c[BACK]),
            mb(c[TEXTURES]),
            tier,
            x.caller_rva,
            mb(c[GPUW_SMALL]),
            mb(c[GPUW_BIG]),
        );
    }
    let u: Vec<u64> = UNKNOWN.iter().map(|a| a.load(Relaxed)).collect();
    tracing::info!(
        "vikit region (outside any xmem region): copies {:.1} MB, sent {:.1} MB, gpuw {:.1} MB, back {:.1} MB, tex {:.1} MB [gpuw<1M={:.1} gpuw>=1M={:.1}]",
        mb(u[COPIES]),
        mb(u[SENT]),
        mb(u[GPU_WRITES]),
        mb(u[BACK]),
        mb(u[TEXTURES]),
        mb(u[GPUW_SMALL]),
        mb(u[GPUW_BIG]),
    );
    drop(r);
    vikit_placement::report_summary();
    crate::pipeline::vikit_report_drops(); // VIKit patch 0004
}
