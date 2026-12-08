//! A RAM line for the layer, the twin of the card's budget (R1 of
//! RESEARCH-RAM-28GB-6DEC.md, report only), and the layer's standing memory
//! trimmed (R4).
//!
//! `LARP_RAM_KEEP_FREE_MB=report` (or `report:<MB>`, default 3000): every
//! 10 s free RAM is read; while it is under the figure, a line at most every
//! 30 s says what each action of the RAM line WOULD return, in order of
//! cost, and how many MB in all; nothing is done. The actions and what is
//! read for each: R2 the driver's shader-cache views in the working set
//! (`crate::drivercache`'s last look, else the working set's shared part as
//! the most it can be); R4 the snapshot pool's bytes and the reset command
//! allocators (bytes not known: the trim's private before/after says); R7
//! shader containers and translations (`crate::pipeline::kept`); R6 the
//! layer's copies in the PC's memory (`Card::staging` twins are among
//! them: the most it can be); R5 the streaming arena's committed bytes less
//! the texture pages given up (the buffers' system copies and CPU chunks:
//! the most it can be). At exit: times under, the lowest free RAM seen,
//! the most it would have returned.
//!
//! `LARP_RAM_TRIM=report|1`: `report`, a line every 30 s of the standing
//! memory the layer holds (snapshot pool, reset command allocators, upload
//! and read-back memory in the PC); `1`, when free RAM is under the figure
//! of `LARP_RAM_KEEP_FREE_MB` (3000 MB unless a number is given there), at
//! most once in 30 s: the snapshot pool given back and the reset command
//! allocators released down to 2 of each kind, with free RAM and the
//! process's private bytes before and after, MB returned, and the
//! allocators made again in the 30 s after (a trim that is undone at once
//! shows there). Upload arenas, idle lists and spare scratch are not
//! trimmed (they need hooks in `crate::host`): counted only.
//!
//! Cost: none with both unset. On: a thread that wakes every 10 s and reads
//! free RAM; the figures above (atomics, and the snapshot pool's and the
//! free allocators' locks for a sum) only when a line is written. Nothing on
//! a frame or audio thread.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const MB: u64 = 1 << 20;
const DEFAULT_FREE_MB: u64 = 3000;
const LOOK: Duration = Duration::from_secs(10);
const LINE_EVERY: Duration = Duration::from_secs(30);

/// `LARP_RAM_KEEP_FREE_MB`: whether the report is on, and the figure in MB
/// (a plain number is taken as the figure, report only: no live mode yet).
fn keep() -> (bool, u64) {
    let Ok(v) = std::env::var("LARP_RAM_KEEP_FREE_MB") else { return (false, DEFAULT_FREE_MB) };
    let v = v.trim();
    let figure = |s: &str| s.parse::<u64>().ok().filter(|&n| n > 0);
    match v.split_once(':') {
        Some(("report", n)) => (true, figure(n).unwrap_or(DEFAULT_FREE_MB)),
        _ if v == "report" => (true, DEFAULT_FREE_MB),
        _ => figure(v).map_or((false, DEFAULT_FREE_MB), |n| (true, n)),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Trim {
    Off,
    Report,
    Live,
}

fn trim_mode() -> Trim {
    match std::env::var("LARP_RAM_TRIM").as_deref().map(str::trim) {
        Ok("report") => Trim::Report,
        Ok("1") => Trim::Live,
        _ => Trim::Off,
    }
}

/// Times under the figure, lowest free RAM seen (MB, `u64::MAX` none), the
/// most MB the line would have returned; trims, MB returned by them,
/// allocators released, allocators made again within 30 s of a trim.
static FIG: [AtomicU64; 7] =
    [AtomicU64::new(0), AtomicU64::new(u64::MAX), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0), AtomicU64::new(0)];

/// Starts the thread once, if a switch asks (`crate::ramacct::second`).
pub(crate) fn start() {
    let (report, figure) = keep();
    let trim = trim_mode();
    if !report && trim == Trim::Off {
        return;
    }
    tracing::info!(
        "RAM line: LARP_RAM_KEEP_FREE_MB {} (figure {figure} MB), LARP_RAM_TRIM {}",
        if report { "report (what it would return; nothing done)" } else { "off" },
        match trim {
            Trim::Off => "off",
            Trim::Report => "report",
            Trim::Live => "1 (snapshot pool and reset command allocators trimmed under the figure)",
        }
    );
    crate::stall::on_exit(at_exit);
    let _ = std::thread::Builder::new().name("larp ram keep".into()).spawn(move || run(report, figure, trim));
}

fn run(report: bool, figure: u64, trim: Trim) {
    let mut said: Option<Instant> = None;
    let mut standing: Option<Instant> = None;
    let mut trimmed: Option<(Instant, u64)> = None;
    loop {
        std::thread::sleep(LOOK);
        let free = crate::ramacct::system()[0];
        let under = free < figure * MB;
        if report && under {
            FIG[0].fetch_add(1, Relaxed);
            FIG[1].fetch_min(free / MB, Relaxed);
            if said.is_none_or(|s| s.elapsed() >= LINE_EVERY) {
                said = Some(Instant::now());
                would(free, figure);
            }
        }
        if trim == Trim::Report && standing.is_none_or(|s| s.elapsed() >= LINE_EVERY) {
            standing = Some(Instant::now());
            standing_line();
        }
        // Allocators made again since the last trim, counted 30 s after it.
        if let Some((_, made)) = trimmed.filter(|t| t.0.elapsed() >= LINE_EVERY) {
            let again = crate::allocators::ram_figures()[2].saturating_sub(made);
            FIG[6].fetch_add(again, Relaxed);
            tracing::info!("RAM trim (LARP_RAM_TRIM=1): command allocators made again in the 30 s after the trim {again}");
            trimmed = None;
        }
        if trim == Trim::Live && under && trimmed.is_none() {
            trimmed = Some((Instant::now(), trim_now(free)));
        }
    }
}

/// What the RAM line would return now, by action, in MB.
fn would(free: u64, figure: u64) {
    let mb = |b: u64| b / MB;
    let p = crate::ramacct::process();
    let (r2, r2_how) = match crate::drivercache::figures() {
        Some([_, _, resident, _, _]) => (resident, "at the driver cache's last look"),
        None => (p[1].saturating_sub(p[2]), "the working set's shared part, the most it can be"),
    };
    let sh = crate::shadow::ram_figures();
    let [_, alloc_free, _] = crate::allocators::ram_figures();
    let [_, container_bytes, _, translation_bytes] = crate::pipeline::kept();
    let r7 = container_bytes + translation_bytes;
    let a = crate::hostmem::now();
    let r6 = a.pools[crate::hostmem::Pool::Copies as usize][crate::hostmem::Place::Pc as usize];
    let r5 = crate::pager::ram_figures().map_or(0, |f| f[2]).saturating_sub(crate::mips::given_up_bytes());
    let sure = r2 + sh[9] + r7;
    FIG[2].fetch_max(mb(sure), Relaxed);
    tracing::info!(
        "RAM line (LARP_RAM_KEEP_FREE_MB=report): free RAM {} MB, under {figure} MB; it WOULD return, in order of cost: \
         R2 driver shader-cache views {} MB ({r2_how}); R4 snapshot pool {} MB in {} buffers, {alloc_free} reset command \
         allocators (bytes not known); R7 shader containers and translations {} MB; then by what the account shows: R6 \
         the layer's copies in the PC {} MB (staging twins among them: the most), R5 streaming arena committed less \
         texture pages given up {} MB (the most); sure part (R2 + R4 pool + R7) {} MB; process private {} MB, working \
         set {} MB; nothing done (report)",
        mb(free),
        mb(r2),
        mb(sh[9]),
        sh[8],
        mb(r7),
        mb(r6),
        mb(r5),
        mb(sure),
        mb(p[0]),
        mb(p[1]),
    );
}

/// `LARP_RAM_TRIM=report`: the standing memory the layer holds.
fn standing_line() {
    let mb = |b: u64| b / MB;
    let sh = crate::shadow::ram_figures();
    let [alive, free, made] = crate::allocators::ram_figures();
    let a = crate::hostmem::now();
    let pc = |p: crate::hostmem::Pool| mb(a.pools[p as usize][crate::hostmem::Place::Pc as usize]);
    tracing::info!(
        "RAM trim (LARP_RAM_TRIM=report): standing memory held: snapshot pool {} MB in {} buffers; command allocators \
         {alive} alive, {free} reset and free, {made} made since the start; upload and staging in the PC {} MB, \
         read-backs {} MB (not trimmed: counted only); free in the layer's heaps in the PC {} MB",
        mb(sh[9]),
        sh[8],
        pc(crate::hostmem::Pool::Upload),
        pc(crate::hostmem::Pool::ReadBack),
        mb(a.free[1]),
    );
}

/// `LARP_RAM_TRIM=1`: one trim; returns the allocators made since the
/// start at the trim.
fn trim_now(free_before: u64) -> u64 {
    let mb = |b: u64| b / MB;
    let t0 = Instant::now();
    let private_before = crate::ramacct::process()[0];
    let pool = crate::shadow::ram_trim_pool();
    let released = crate::allocators::ram_trim_free(2);
    let made = crate::allocators::ram_figures()[2];
    let private_after = crate::ramacct::process()[0];
    let free_after = crate::ramacct::system()[0];
    FIG[3].fetch_add(1, Relaxed);
    FIG[4].fetch_add(mb(pool), Relaxed);
    FIG[5].fetch_add(released, Relaxed);
    tracing::info!(
        "RAM trim (LARP_RAM_TRIM=1): free RAM {} MB under the figure: snapshot pool {} MB given back, {released} reset \
         command allocators released (2 of each kind kept); process private {} -> {} MB ({} MB returned), free RAM {} -> \
         {} MB; {} us",
        mb(free_before),
        mb(pool),
        mb(private_before),
        mb(private_after),
        (private_before as i64 - private_after as i64) / MB as i64,
        mb(free_before),
        mb(free_after),
        t0.elapsed().as_micros(),
    );
    made
}

fn at_exit() {
    let f: [u64; 7] = std::array::from_fn(|i| FIG[i].load(Relaxed));
    tracing::info!(
        "RAM line at exit: looks under the figure {} (lowest free RAM {} MB), the most it would have returned (sure part) \
         {} MB; trims {}, MB returned by the snapshot pool {}, command allocators released {}, made again within 30 s \
         of a trim {}",
        f[0],
        if f[1] == u64::MAX { "-".to_owned() } else { f[1].to_string() },
        f[2],
        f[3],
        f[4],
        f[5],
        f[6],
    );
}
