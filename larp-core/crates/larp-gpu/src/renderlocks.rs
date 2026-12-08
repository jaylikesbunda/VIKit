//! `LARP_RENDER_LOCKS=report` (off by default): the three figures that decide
//! the larger render-side ports (copy batching, view-table lock stripes, the
//! non-blocking release of held parts). Measurement only: nothing changes
//! what is done or in which order.
//!
//! - The copy queue ([`copies`], from `Host::copy_send`): sends, lists (one
//!   per run of `copy_runs`, each its own `ExecuteCommandLists`) and
//!   submissions with copies, so runs a submission; copies whose destination
//!   and source both abut the copy before them in the run (as sent, and after
//!   a sort by destination, source and offset inside the run, which is what
//!   an exact-join batcher could merge).
//! - The view table's global lock (`HostHeap::made`, [`view_lock`]): takes,
//!   contended takes, waited time and the longest wait, by thread (the
//!   thread that sends copies on the copy queue, i.e. the submitting one, and
//!   all others, the recording threads mostly), contended takes by site.
//! - The release lock (`queue::RELEASING`, [`release_lock`],
//!   [`release_pass`]): takes, contended takes, waited time and the longest
//!   wait by caller; passes, time held and the longest pass; retired objects
//!   dropped (`host::bury`, `host::retire`), how many of them under a pass and
//!   the time those drops took there.
//!
//! Contended means a try-lock failed; only then is the wait timed, so an
//! uncontended take costs one try-lock and a thread-local count. Unset, each
//! hook is one cached load. A line every 5 s (said by the copy, pass and
//! drop hooks) and one at exit.

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, MutexGuard, OnceLock, TryLockError};
use std::time::Instant;

/// Whether the switch is on (read once).
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let v = std::env::var("LARP_RENDER_LOCKS").unwrap_or_default();
        let on = match v.trim() {
            "" | "0" => false,
            "report" | "1" => true,
            other => {
                tracing::warn!(value = other, "LARP_RENDER_LOCKS: report; anything else is off");
                false
            }
        };
        if on {
            tracing::info!(
                "render locks (LARP_RENDER_LOCKS=report): copy-queue lists and runs, the view table's lock, the release \
                 lock and drops under it are counted; a line every 5 s and at exit"
            );
            crate::stall::on_exit(at_exit);
        }
        on
    })
}

// ---- thread class ----------------------------------------------------------

/// Thread classes: 0 the others (recording threads mostly), 1 a thread that
/// has sent copies on the copy queue (the submitting thread).
const CLASSES: usize = 2;
const SUBMITTING: u8 = 1;

thread_local! {
    static CLASS: Cell<u8> = const { Cell::new(0) };
    /// Inside a pass of `queue::release_held` (holding the release lock).
    static IN_PASS: Cell<bool> = const { Cell::new(false) };
    /// View-lock takes not yet added to [`VIEW_TAKES`].
    static TAKES: Cell<u32> = const { Cell::new(0) };
}

fn class() -> usize {
    CLASS.with(Cell::get) as usize
}

// ---- the copy queue ----------------------------------------------------------

static COPY_SENDS: AtomicU64 = AtomicU64::new(0);
static COPY_LISTS: AtomicU64 = AtomicU64::new(0);
static COPY_COPIES: AtomicU64 = AtomicU64::new(0);
static COPY_SUBMISSIONS: AtomicU64 = AtomicU64::new(0);
/// Copies whose destination and source both abut the copy before them in
/// their run: as sent; after a sort by destination, source and offset.
static COPY_ABUT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static COPY_LAST_NUMBER: AtomicU64 = AtomicU64::new(u64::MAX);
static COPY_RUNS_THIS: AtomicU64 = AtomicU64::new(0);
static COPY_MOST_RUNS: AtomicU64 = AtomicU64::new(0);

/// `Host::copy_send` of submission `number`: its runs (indices into
/// `copies`), before they are sent.
pub(crate) fn copies(number: u64, runs: &[Vec<usize>], copies: &[crate::host::CopyUp]) {
    if !on() {
        return;
    }
    use windows::core::Interface;
    CLASS.with(|c| c.set(SUBMITTING));
    COPY_SENDS.fetch_add(1, Relaxed);
    COPY_LISTS.fetch_add(runs.len() as u64, Relaxed);
    if COPY_LAST_NUMBER.swap(number, Relaxed) != number {
        COPY_SUBMISSIONS.fetch_add(1, Relaxed);
        COPY_RUNS_THIS.store(0, Relaxed);
    }
    let this = COPY_RUNS_THIS.fetch_add(runs.len() as u64, Relaxed) + runs.len() as u64;
    COPY_MOST_RUNS.fetch_max(this, Relaxed);
    // (destination, source, at, offset, len)
    let key = |i: usize| {
        let c = &copies[i];
        (c.to.as_raw() as usize, c.from.as_raw() as usize, c.at, c.offset, c.len)
    };
    let abuts = |a: (usize, usize, u64, u64, u64), b: (usize, usize, u64, u64, u64)| {
        a.0 == b.0 && a.1 == b.1 && a.2 + a.4 == b.2 && a.3 + a.4 == b.3
    };
    let mut total = 0u64;
    let mut in_order = 0u64;
    let mut sorted_n = 0u64;
    let mut keys: Vec<(usize, usize, u64, u64, u64)> = Vec::new();
    for run in runs {
        total += run.len() as u64;
        keys.clear();
        keys.extend(run.iter().map(|&i| key(i)));
        in_order += keys.windows(2).filter(|w| abuts(w[0], w[1])).count() as u64;
        keys.sort_unstable_by_key(|k| (k.0, k.1, k.3));
        sorted_n += keys.windows(2).filter(|w| abuts(w[0], w[1])).count() as u64;
    }
    COPY_COPIES.fetch_add(total, Relaxed);
    COPY_ABUT[0].fetch_add(in_order, Relaxed);
    COPY_ABUT[1].fetch_add(sorted_n, Relaxed);
    maybe_line();
}

// ---- the view table's lock ---------------------------------------------------

/// Where the view table's lock is taken.
#[derive(Clone, Copy)]
pub(crate) enum Site {
    /// `HostHeap::make_from` for a draw.
    MakeDraw = 0,
    /// `HostHeap::make_from` otherwise.
    MakeOther = 1,
    /// `HostHeap::unmake_shown`.
    Unmake = 2,
    /// `HostHeap::apart` (a write of a slot's record).
    Apart = 3,
}
const SITES: usize = 4;

static VIEW_TAKES: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static VIEW_BUSY: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static VIEW_NS: [AtomicU64; CLASSES] = [const { AtomicU64::new(0) }; CLASSES];
static VIEW_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
static VIEW_SITE_BUSY: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];
static VIEW_LONGEST_RUN_NS: AtomicU64 = AtomicU64::new(0);

/// `m` (the view table's lock), taken at `site`; with the switch on, the
/// take counted and a contended one timed.
pub(crate) fn view_lock<T>(m: &Mutex<T>, site: Site) -> MutexGuard<'_, T> {
    if !on() {
        return m.lock().unwrap_or_else(|e| e.into_inner());
    }
    let class = class();
    // Counted per thread, added every 256 takes (eight threads would
    // otherwise share one counter's line tens of thousands of times a frame).
    TAKES.with(|t| {
        let n = t.get() + 1;
        if n >= 256 {
            VIEW_TAKES[class].fetch_add(u64::from(n), Relaxed);
            t.set(0);
        } else {
            t.set(n);
        }
    });
    match m.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            let began = Instant::now();
            let g = m.lock().unwrap_or_else(|e| e.into_inner());
            let ns = began.elapsed().as_nanos() as u64;
            VIEW_BUSY[class].fetch_add(1, Relaxed);
            VIEW_NS[class].fetch_add(ns, Relaxed);
            VIEW_LONGEST_NS.fetch_max(ns, Relaxed);
            VIEW_LONGEST_RUN_NS.fetch_max(ns, Relaxed);
            VIEW_SITE_BUSY[site as usize].fetch_add(1, Relaxed);
            g
        }
    }
}

// ---- the release lock ----------------------------------------------------------

/// By `queue::Releaser`: queue, present, fence, helper, watcher.
const RELEASERS: usize = 5;
const RELEASER_NAMES: [&str; RELEASERS] = ["queue", "present", "fence", "helper", "watcher"];

static REL_TAKES: [AtomicU64; RELEASERS] = [const { AtomicU64::new(0) }; RELEASERS];
static REL_BUSY: [AtomicU64; RELEASERS] = [const { AtomicU64::new(0) }; RELEASERS];
static REL_NS: [AtomicU64; RELEASERS] = [const { AtomicU64::new(0) }; RELEASERS];
static REL_LONGEST_NS: [AtomicU64; RELEASERS] = [const { AtomicU64::new(0) }; RELEASERS];
static REL_LONGEST_RUN_NS: AtomicU64 = AtomicU64::new(0);
static PASSES: AtomicU64 = AtomicU64::new(0);
static PASS_NS: AtomicU64 = AtomicU64::new(0);
static PASS_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
/// Retired objects dropped; of them under a pass; the time of those under a pass.
static DROPS: AtomicU64 = AtomicU64::new(0);
static DROPS_UNDER: AtomicU64 = AtomicU64::new(0);
static DROPS_UNDER_NS: AtomicU64 = AtomicU64::new(0);

/// `m` (the release lock), taken for releaser `by` (only called with the
/// switch on); its wait in microseconds also added to `waited` (the
/// frame-rate line's count, as without the switch).
pub(crate) fn release_lock(m: &'static Mutex<()>, by: usize, waited: &AtomicU64) -> MutexGuard<'static, ()> {
    let by = by.min(RELEASERS - 1);
    REL_TAKES[by].fetch_add(1, Relaxed);
    match m.try_lock() {
        Ok(g) => g,
        Err(TryLockError::Poisoned(e)) => e.into_inner(),
        Err(TryLockError::WouldBlock) => {
            let began = Instant::now();
            let g = m.lock().unwrap_or_else(|e| e.into_inner());
            let ns = began.elapsed().as_nanos() as u64;
            waited.fetch_add(ns / 1000, Relaxed);
            REL_BUSY[by].fetch_add(1, Relaxed);
            REL_NS[by].fetch_add(ns, Relaxed);
            REL_LONGEST_NS[by].fetch_max(ns, Relaxed);
            REL_LONGEST_RUN_NS.fetch_max(ns, Relaxed);
            g
        }
    }
}

/// Speculative passes that found the release lock held and left it to its
/// holder (`LARP_OPT_RELEASE_HELD`), by releaser: no wait.
static REL_LEFT: [AtomicU64; RELEASERS] = [const { AtomicU64::new(0) }; RELEASERS];

/// `LARP_OPT_RELEASE_HELD`: releaser `by` found the lock held and left.
pub(crate) fn release_left(by: usize) {
    if on() {
        REL_LEFT[by.min(RELEASERS - 1)].fetch_add(1, Relaxed);
    }
}

/// A pass of `queue::release_held` under the release lock, until dropped.
pub(crate) struct Pass(Instant);

/// The pass begins (none with the switch off).
pub(crate) fn release_pass() -> Option<Pass> {
    if !on() {
        return None;
    }
    IN_PASS.with(|p| p.set(true));
    Some(Pass(Instant::now()))
}

impl Drop for Pass {
    fn drop(&mut self) {
        IN_PASS.with(|p| p.set(false));
        let ns = self.0.elapsed().as_nanos() as u64;
        PASSES.fetch_add(1, Relaxed);
        PASS_NS.fetch_add(ns, Relaxed);
        PASS_LONGEST_NS.fetch_max(ns, Relaxed);
        maybe_line();
    }
}

/// `n` retired objects are being dropped, until dropped.
pub(crate) struct Dropping(Instant, u64);

/// `n` retired objects about to be dropped (`host::bury`, `host::retire`):
/// counted, and timed when under a pass.
pub(crate) fn dropping(n: usize) -> Option<Dropping> {
    if !on() || n == 0 {
        return None;
    }
    DROPS.fetch_add(n as u64, Relaxed);
    if !IN_PASS.with(Cell::get) {
        return None;
    }
    Some(Dropping(Instant::now(), n as u64))
}

impl Drop for Dropping {
    fn drop(&mut self) {
        DROPS_UNDER.fetch_add(self.1, Relaxed);
        DROPS_UNDER_NS.fetch_add(self.0.elapsed().as_nanos() as u64, Relaxed);
    }
}

// ---- the line ----------------------------------------------------------------

static LINE_MS: AtomicU64 = AtomicU64::new(0);
static LINE_FRAME: AtomicU64 = AtomicU64::new(0);

fn epoch() -> Instant {
    static AT: OnceLock<Instant> = OnceLock::new();
    *AT.get_or_init(Instant::now)
}

fn maybe_line() {
    let now = epoch().elapsed().as_millis() as u64;
    let last = LINE_MS.load(Relaxed);
    if now.saturating_sub(last) >= 5_000 && LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        line(now.saturating_sub(last), "the last 5 s");
    }
}

fn at_exit() {
    let now = epoch().elapsed().as_millis() as u64;
    let last = LINE_MS.swap(now, Relaxed);
    line(now.saturating_sub(last), "at exit, since the last line");
    tracing::info!(
        "render locks (LARP_RENDER_LOCKS): summary at exit: the longest view-lock wait {:.3} ms, the longest release-lock \
         wait {:.3} ms",
        VIEW_LONGEST_RUN_NS.load(Relaxed) as f64 / 1e6,
        REL_LONGEST_RUN_NS.load(Relaxed) as f64 / 1e6,
    );
}

fn line(ms: u64, when: &str) {
    let frame = crate::frame::current();
    let frames = frame.saturating_sub(LINE_FRAME.swap(frame, Relaxed)).max(1) as f64;
    let take = |a: &AtomicU64| a.swap(0, Relaxed);
    let per = |v: u64| v as f64 / frames;
    let ms_per = |ns: u64| ns as f64 / 1e6 / frames;

    let sends = take(&COPY_SENDS);
    let lists = take(&COPY_LISTS);
    let copies = take(&COPY_COPIES);
    let subs = take(&COPY_SUBMISSIONS);
    let abut = COPY_ABUT.each_ref().map(take);
    let most_runs = take(&COPY_MOST_RUNS);

    let takes = VIEW_TAKES.each_ref().map(take);
    let busy = VIEW_BUSY.each_ref().map(take);
    let vns = VIEW_NS.each_ref().map(take);
    let vlong = take(&VIEW_LONGEST_NS);
    let sites = VIEW_SITE_BUSY.each_ref().map(take);

    let rtakes = REL_TAKES.each_ref().map(take);
    let rbusy = REL_BUSY.each_ref().map(take);
    let rns = REL_NS.each_ref().map(take);
    let rlong = REL_LONGEST_NS.each_ref().map(take);
    let rleft = REL_LEFT.each_ref().map(take);
    let passes = take(&PASSES);
    let pass_ns = take(&PASS_NS);
    let pass_long = take(&PASS_LONGEST_NS);
    let drops = take(&DROPS);
    let drops_under = take(&DROPS_UNDER);
    let drops_under_ns = take(&DROPS_UNDER_NS);

    let by_releaser: Vec<String> = (0..RELEASERS)
        .filter(|&i| rtakes[i] > 0 || rleft[i] > 0)
        .map(|i| {
            format!(
                "{} {:.1} takes, {:.2} contended, {:.3} ms waited, longest {:.3} ms, {:.2} left to the holder",
                RELEASER_NAMES[i],
                per(rtakes[i]),
                per(rbusy[i]),
                ms_per(rns[i]),
                rlong[i] as f64 / 1e6,
                per(rleft[i])
            )
        })
        .collect();
    tracing::info!(
        "render locks (LARP_RENDER_LOCKS) per frame, {when} ({:.1} s, {:.0} frames): COPY QUEUE {:.1} sends, {:.1} lists \
         (runs, an ExecuteCommandLists each) over {:.1} submissions with copies ({:.2} runs a submission, most {}), \
         {:.0} copies, abutting the one before in destination and source {:.1} as sent and {:.1} sorted within runs; \
         VIEW LOCK {:.0} takes (submitting thread {:.0}, others {:.0}; counted in steps of 256 a thread), {:.1} contended \
         (submitting {:.1}, others {:.1}; for draws {:.1}, other makes {:.1}, unmake {:.1}, record writes {:.1}), \
         {:.3} ms waited (submitting {:.3}, others {:.3}), longest {:.3} ms; RELEASE LOCK {}; {:.1} passes held \
         {:.3} ms, longest pass {:.3} ms; retired objects dropped {:.1}, of them under a pass {:.1} taking {:.3} ms",
        ms as f64 / 1e3,
        frames,
        per(sends),
        per(lists),
        per(subs),
        if subs > 0 { lists as f64 / subs as f64 } else { 0.0 },
        most_runs,
        per(copies),
        per(abut[0]),
        per(abut[1]),
        per(takes[0] + takes[1]),
        per(takes[1]),
        per(takes[0]),
        per(busy[0] + busy[1]),
        per(busy[1]),
        per(busy[0]),
        per(sites[0]),
        per(sites[1]),
        per(sites[2]),
        per(sites[3]),
        ms_per(vns[0] + vns[1]),
        ms_per(vns[1]),
        ms_per(vns[0]),
        vlong as f64 / 1e6,
        if by_releaser.is_empty() { "no takes".to_string() } else { by_releaser.join("; ") },
        per(passes),
        ms_per(pass_ns),
        pass_long as f64 / 1e6,
        per(drops),
        per(drops_under),
        ms_per(drops_under_ns),
    );
}
