//! `LARP_MEM=report|verify|1`: one RAM-side manager on a background worker
//! (build B2 of RESEARCH-EVICTION-DESIGN-6DEC.md, sections 5b-5f). Off when
//! unset: then nothing here runs and shader bytes are plain vectors.
//!
//! The worker ("larp mem", below normal priority; never a frame, submit or
//! audio thread) reads free RAM once a second, and at once when the system
//! signals low memory. Three lines, MB of free RAM (`LARP_MEM_LINES=
//! enter:leave:red`, default 3000:4500:1500): under `enter` it enters
//! pressure, over `leave` it leaves it, under `red` it is red (left over
//! `enter`). In pressure, at most one pass every 10 s releases, owner by
//! owner in the order below, until free RAM passes the middle of `enter` and
//! `leave` (3,750 MB by default), 128 MB were released (in red too) or
//! 250 ms passed (shader owners: 32 MB, 1,024 items, 100 ms a pass, spill
//! writes at background I/O priority, one pack file a kind):
//!
//! 1. driver shader-cache views out of the working set (`crate::drivercache`;
//!    clean file pages to the standby list: the driver's next read is a soft
//!    fault);
//! 2. heap give-back: `HeapOptimizeResources` on every process heap (their
//!    cached free pages decommitted; stops itself after two passes with a
//!    heap's call over 30 ms: the call holds that heap's lock);
//! 3. EXTRA empty heaps of placed buffers in the PC (upload, read-back,
//!    shared: 128 MiB each, `crate::heaps`): one spare a kind always kept,
//!    none while `LARP_HEAP_AHEAD` is on, none of a kind that made a heap
//!    in the last 120 s (F7: releasing the spare made the frame path make
//!    117 heaps, 35 s in all);
//! 4. the snapshot pool and reset command allocators down to 2 a kind
//!    (R4, `crate::shadow::ram_trim_pool`, `crate::allocators::ram_trim_free`);
//! 5. shader containers whose translation is made, unread 60 s, oldest
//!    first: written to a spill file named by their BLAKE3 and dropped; read
//!    back and checked on demand ([`spill`]);
//! 6. RED ONLY: translations' host code (DXIL), unread 60 s, the same way.
//!
//! The refault rule: 30 s after an owner released, what came back is read;
//! if a quarter or more came back, that owner waits before its next release
//! (20 s, doubling to 5 minutes).
//!
//! Modes: `report` prints at each line crossing what each owner WOULD
//! release, and does nothing; `verify` releases as `1` does, and also reads
//! each spill file back before dropping the bytes and prints every pass;
//! `1` is live. MUST BE ZERO (verify and live): a read after a release that
//! got no bytes (used without restore); bytes read back that differ (BLAKE3
//! against the key); bytes let go while another holder had them; view
//! pieces skipped as the range was no longer that view; restores on a frame
//! thread (counted; containers and translations are read by pipeline makes,
//! which should be off the frame threads).
//!
//! A line every 30 s and at exit: band, free RAM, crossings, passes; MB
//! released and MB that came back by owner; restores, their ms (total and
//! longest); the longest frame overlapping a pass (gap between two
//! presents). No picture change of any kind: no budget, texture, level or
//! streaming figure is touched; nothing the title holds is let go.
//!
//! `LARP_MEM_SPILL=<folder>`: where spill files go (default the system's
//! temporary folder), in `larp-mem-<process id>`, removed at exit.

mod spill;
pub(crate) use spill::{Code, Kind, Slot, Spillable};

use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::time::{Duration, Instant};

const MB: u64 = 1 << 20;
const MIN_GAP: Duration = Duration::from_secs(10);
const LINE_EVERY: Duration = Duration::from_secs(30);
const BACK_AFTER: Duration = Duration::from_secs(30);
/// Bytes a pass releases at most, in red too (driver views count, but a view
/// is taken whole once begun). Flight F7 (forced red, 256 MB a pass) let
/// everything go within minutes, which no session does.
const CAP: u64 = 128 * MB;
/// A pass starts no further owner after this.
const PASS_MS: Duration = Duration::from_millis(250);
/// Shader owners, each pass: bytes, items, wall time at most (F7: one pass
/// wrote 16,204 containers in 132 s).
const SHADER_CAP: u64 = 32 * MB;
const SHADER_ITEMS: u64 = 1024;
const SHADER_MS: Duration = Duration::from_millis(100);
/// Seconds unread before shader bytes may go.
const COLD_S: u32 = 60;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Off,
    Report,
    Verify,
    Live,
}

/// `LARP_MEM`, read once.
pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_MEM").as_deref().map(str::trim) {
        Ok("report") => Mode::Report,
        Ok("verify") => Mode::Verify,
        Ok("1") => Mode::Live,
        _ => Mode::Off,
    })
}

/// Whether shader bytes are kept in slots (any mode on).
pub(crate) fn tracks() -> bool {
    mode() != Mode::Off
}

/// Seconds since the start, from 1.
pub(crate) fn now_s() -> u32 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_secs() as u32 + 1
}

/// `LARP_MEM_LINES=enter:leave:red` in MB; the defaults if unset or not in
/// order (red < enter < leave).
fn lines() -> ([u64; 3], bool) {
    const DEFAULT: [u64; 3] = [3000, 4500, 1500];
    let Ok(v) = std::env::var("LARP_MEM_LINES") else { return (DEFAULT, false) };
    let n: Vec<u64> = v.trim().split(':').filter_map(|s| s.trim().parse().ok()).collect();
    match n[..] {
        [enter, leave, red] if red < enter && enter < leave => ([enter, leave, red], true),
        _ => {
            tracing::warn!(value = %v, "LARP_MEM_LINES: not enter:leave:red with red < enter < leave (MB); the defaults are used");
            (DEFAULT, false)
        }
    }
}

// ------------------------------------------------------------------ owners

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(usize)]
enum Own {
    Views = 0,
    GiveBack,
    Spares,
    Standing,
    Containers,
    Translations,
}

const OWNERS: [Own; 6] = [Own::Views, Own::GiveBack, Own::Spares, Own::Standing, Own::Containers, Own::Translations];

impl Own {
    fn name(self) -> &'static str {
        match self {
            Own::Views => "driver shader-cache views",
            Own::GiveBack => "heap give-back",
            Own::Spares => "empty PC heaps of placed buffers",
            Own::Standing => "snapshot pool and spare command allocators",
            Own::Containers => "shader containers",
            Own::Translations => "translations' host code",
        }
    }

    fn restore(self) -> &'static str {
        match self {
            Own::Views => "the driver's next read, a soft fault",
            Own::GiveBack => "none (free pages)",
            Own::Spares => "a heap made on demand",
            Own::Standing => "made again on demand",
            Own::Containers | Own::Translations => "read back from the spill file on demand",
        }
    }

    fn red_only(self) -> bool {
        self == Own::Translations
    }

    fn kind(self) -> Option<Kind> {
        match self {
            Own::Containers => Some(Kind::Container),
            Own::Translations => Some(Kind::Dxil),
            _ => None,
        }
    }
}

/// By owner: bytes released, items released, bytes that came back (read
/// 30 s after a release), passes it acted in.
static REL: [[AtomicU64; 4]; 6] = [const { [const { AtomicU64::new(0) }; 4] }; 6];
/// Crossings: enter, leave, red; passes; longest pass us; longest frame
/// overlapping a pass us; view pieces skipped (must be 0); wakes by the
/// system's low-memory signal; lowest free RAM MB.
static FIG: [AtomicU64; 9] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(u64::MAX),
];

#[derive(Default, Clone, Copy)]
struct OwnState {
    not_before: Option<Instant>,
    delay: Duration,
    /// When, bytes, items, and the baseline for what came back.
    check: Option<(Instant, u64, u64, u64)>,
}

struct Worker {
    mode: Mode,
    st: [OwnState; 6],
    /// Driver views taken out (base, length).
    taken: Vec<(usize, usize)>,
    /// Heap give-back: passes in a row with a heap's call over 30 ms; off.
    slow: u32,
    give_back_off: bool,
    /// The driver's views as last found (the address-space walk runs at
    /// most every [`VIEW_LOOK`]), when, and when each view was last measured
    /// (taken out or found under 16 MB in the working set): a view is not
    /// measured again within [`VIEW_LOOK`]. Flight F12: with every view out,
    /// the walk and the per-64 MiB working-set queries (1 ms pause each) took
    /// ~580 ms a pass for nothing, and used the pass's whole time.
    views: Vec<(usize, usize)>,
    views_found: Option<Instant>,
    view_measured: Vec<(usize, Instant)>,
}

/// How often the views are looked for and each measured again.
const VIEW_LOOK: Duration = Duration::from_secs(60);

impl Worker {
    fn new(mode: Mode) -> Self {
        Worker {
            mode,
            st: [OwnState::default(); 6],
            taken: Vec::new(),
            slow: 0,
            give_back_off: false,
            views: Vec::new(),
            views_found: None,
            view_measured: Vec::new(),
        }
    }

    /// The views, found again if the last look is old; whether a view is new.
    fn views(&mut self) -> bool {
        if self.views_found.is_some_and(|t| t.elapsed() < VIEW_LOOK) {
            return false;
        }
        let found = crate::drivercache::find();
        let new = found.iter().any(|v| !self.views.contains(v));
        self.views = found;
        self.views_found = Some(Instant::now());
        self.view_measured.retain(|m| self.views.iter().any(|v| v.0 == m.0));
        new
    }

    /// Views not measured within [`VIEW_LOOK`].
    fn views_due(&self) -> Vec<(usize, usize)> {
        self.views
            .iter()
            .filter(|v| !self.view_measured.iter().any(|m| m.0 == v.0 && m.1.elapsed() < VIEW_LOOK))
            .copied()
            .collect()
    }

    fn measured(&mut self, base: usize) {
        self.view_measured.retain(|m| m.0 != base);
        self.view_measured.push((base, Instant::now()));
    }
}

// ---------------------------------------------------------- frame watch
//
// The first build measured "the longest frame overlapping a pass" by
// polling the present count only between owners: the gap it printed was
// the poll spacing, not a frame. Now a watcher thread polls the present
// count every 2 ms while a pass runs and gives each gap that ends then to
// the owner acting ([`ACTING`]: 0 no pass, owner + 1).

static ACTING: AtomicU64 = AtomicU64::new(0);
/// Longest gap between two presents ending in the current pass, by owner,
/// us (reset at each pass), and the run's by owner.
static GAP_PASS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
static GAP_RUN: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];

fn watcher() {
    let mut last = crate::queue::presented();
    let mut seen = Instant::now();
    loop {
        let acting = ACTING.load(Relaxed);
        if acting == 0 {
            std::thread::sleep(Duration::from_millis(10));
            last = crate::queue::presented();
            seen = Instant::now();
            continue;
        }
        let p = crate::queue::presented();
        if p != last {
            let us = seen.elapsed().as_micros() as u64;
            let o = (acting - 1) as usize;
            GAP_PASS[o].fetch_max(us, Relaxed);
            GAP_RUN[o].fetch_max(us, Relaxed);
            last = p;
            seen = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// The pass is over: the frame under way waited for (2 s at most) while the
/// last owner stays acting, so a frame the pass held is counted whole.
fn pass_end() {
    let before = crate::queue::presented();
    let t0 = Instant::now();
    while crate::queue::presented() == before && t0.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(1));
    }
    std::thread::sleep(Duration::from_millis(4));
    ACTING.store(0, Relaxed);
}

/// The worker's I/O and memory priority lowered around spill writes
/// (`THREAD_MODE_BACKGROUND_BEGIN`/`END`), so the title's streaming reads
/// go first.
fn background(on: bool) {
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_MODE_BACKGROUND_BEGIN, THREAD_MODE_BACKGROUND_END,
    };
    // SAFETY: this thread's own mode.
    unsafe { SetThreadPriority(GetCurrentThread(), if on { THREAD_MODE_BACKGROUND_BEGIN } else { THREAD_MODE_BACKGROUND_END }) };
}

/// Shader slots of `kind` in memory and unread [`COLD_S`], oldest first.
fn cold(kind: Kind) -> Option<Vec<(u32, std::sync::Arc<crate::pipeline::Shader>, usize)>> {
    let shaders = crate::pipeline::mem_shaders()?;
    let now = now_s();
    let mut out = Vec::new();
    for s in shaders {
        let parts = s.mem_parts();
        for (i, part) in parts.iter().enumerate() {
            let Some((k, slot)) = part else { continue };
            if *k == kind && slot.resident() && now.saturating_sub(slot.last_s()) >= COLD_S {
                out.push((slot.last_s(), s.clone(), i));
            }
        }
    }
    out.sort_by_key(|c| c.0);
    Some(out)
}

/// What an owner could release now, bytes; `None` not known (or busy).
fn size(own: Own) -> Option<u64> {
    match own {
        Own::Views => {
            let views = crate::drivercache::find();
            Some(views.iter().map(|&(b, l)| crate::drivercache::resident(b, l)).sum())
        }
        Own::GiveBack => None,
        Own::Spares => crate::heaps::ram_spare_pc(),
        Own::Standing => Some(crate::shadow::ram_figures()[9]),
        Own::Containers | Own::Translations => {
            let kind = own.kind()?;
            cold(kind).map(|c| {
                c.iter()
                    .map(|(_, s, i)| s.mem_parts()[*i].map_or(0, |(_, slot)| slot.len()))
                    .sum()
            })
        }
    }
}

/// Released by one owner: bytes, items, a note.
struct Released {
    bytes: u64,
    items: u64,
    note: String,
}

fn release(w: &mut Worker, own: Own, want: u64) -> Released {
    let verify = w.mode == Mode::Verify;
    match own {
        Own::Views => {
            w.views();
            let due = w.views_due();
            let (mut bytes, mut items, mut skipped) = (0u64, 0u64, 0u64);
            for (base, len) in due {
                if bytes >= want {
                    break;
                }
                let before = crate::drivercache::resident(base, len);
                w.measured(base);
                if before < 16 * MB {
                    continue;
                }
                skipped += crate::drivercache::take_out(base, len);
                let after = crate::drivercache::resident(base, len);
                bytes += before.saturating_sub(after);
                items += 1;
                if !w.taken.contains(&(base, len)) {
                    w.taken.push((base, len));
                }
            }
            FIG[6].fetch_add(skipped, Relaxed);
            Released {
                bytes,
                items,
                note: format!("{items} views of {} known, pieces skipped {skipped} (must be 0)", w.views.len()),
            }
        }
        Own::GiveBack => {
            if w.give_back_off {
                return Released { bytes: 0, items: 0, note: "off (two passes with a heap's call over 30 ms)".into() };
            }
            let before = crate::ramacct::process()[0];
            let (heaps, longest_us) = give_back();
            let after = crate::ramacct::process()[0];
            w.slow = if longest_us > 30_000 { w.slow + 1 } else { 0 };
            if w.slow >= 2 {
                w.give_back_off = true;
                tracing::warn!("LARP_MEM: heap give-back: two passes with a heap's call over 30 ms; no more give-back");
            }
            Released {
                bytes: before.saturating_sub(after),
                items: heaps as u64,
                note: format!("{heaps} heaps, longest call {:.1} ms (private before/after)", longest_us as f64 / 1e3),
            }
        }
        Own::Spares => match crate::heaps::ram_release_spare_pc() {
            Some((bytes, n)) => Released { bytes, items: n, note: format!("{n} heaps") },
            None => Released { bytes: 0, items: 0, note: "busy".into() },
        },
        Own::Standing => {
            let pool = crate::shadow::ram_trim_pool();
            let allocators = crate::allocators::ram_trim_free(2);
            Released { bytes: pool, items: allocators, note: format!("pool {} MB, {allocators} allocators (bytes not known)", pool / MB) }
        }
        Own::Containers | Own::Translations => {
            let kind = own.kind().expect("shader owner");
            let Some(cands) = cold(kind) else {
                return Released { bytes: 0, items: 0, note: "shader table busy".into() };
            };
            let (mut bytes, mut items, mut skips) = (0u64, 0u64, 0u64);
            let t0 = Instant::now();
            let want = want.min(SHADER_CAP);
            let mut why = "nothing more cold";
            background(true);
            for (_, s, i) in cands {
                if bytes >= want {
                    why = "MB cap";
                    break;
                }
                if items >= SHADER_ITEMS {
                    why = "item cap";
                    break;
                }
                if t0.elapsed() >= SHADER_MS {
                    why = "time cap";
                    break;
                }
                let parts = s.mem_parts();
                let Some((_, slot)) = parts[i] else { continue };
                match slot.release(kind, verify) {
                    Ok(n) => {
                        bytes += n;
                        items += 1;
                    }
                    Err(_) => skips += 1,
                }
                if (items + skips).is_multiple_of(32) {
                    std::thread::sleep(Duration::from_millis(1));
                }
            }
            background(false);
            Released {
                bytes,
                items,
                note: format!(
                    "{items} let go, {skips} skipped (held, busy or file), stopped by {why} after {:.1} ms",
                    t0.elapsed().as_secs_f64() * 1e3
                ),
            }
        }
    }
}

/// `HeapOptimizeResources` on every heap of the process: heaps, the longest
/// call in us.
fn give_back() -> (usize, u64) {
    use windows_sys::Win32::System::Memory::{GetProcessHeaps, HeapOptimizeResources, HeapSetInformation};
    /// `HEAP_OPTIMIZE_RESOURCES_INFORMATION`, version 1.
    #[repr(C)]
    struct Optimize {
        version: u32,
        flags: u32,
    }
    let info = Optimize { version: 1, flags: 0 };
    let mut heaps = vec![std::ptr::null_mut(); 256];
    // SAFETY: a buffer of that many handles.
    let n = (unsafe { GetProcessHeaps(heaps.len() as u32, heaps.as_mut_ptr()) } as usize).min(heaps.len());
    let mut longest = 0u64;
    for &heap in &heaps[..n] {
        let t0 = Instant::now();
        // SAFETY: a heap of this process and a sized structure; the call takes
        // that heap's own lock.
        unsafe { HeapSetInformation(heap, HeapOptimizeResources, (&raw const info).cast(), size_of::<Optimize>()) };
        longest = longest.max(t0.elapsed().as_micros() as u64);
    }
    (n, longest)
}

/// What came back of an owner's release, read 30 s after it (bytes; `None`
/// not known), and whether the refault rule applies: a quarter or more of
/// the bytes, or of the items for allocators and heaps, made again.
fn back_now(w: &Worker, own: Own, released: u64, items: u64, baseline: u64) -> Option<(u64, bool)> {
    let by_bytes = |back: u64| Some((back, released > 0 && back * 4 >= released));
    match own {
        Own::Views => {
            let views = crate::drivercache::find();
            by_bytes(w.taken.iter().filter(|t| views.contains(t)).map(|&(b, l)| crate::drivercache::resident(b, l)).sum())
        }
        Own::GiveBack => None,
        Own::Spares => {
            let back = crate::heaps::ram_pc_made().0.saturating_sub(baseline).min(released);
            Some((back, back > 0))
        }
        Own::Standing => {
            let again = crate::allocators::ram_figures()[2].saturating_sub(baseline);
            let pool = crate::shadow::ram_figures()[9].min(released);
            Some((pool, (items > 0 && again * 4 >= items) || (released > 0 && pool * 4 >= released)))
        }
        Own::Containers | Own::Translations => {
            by_bytes(spill::stats(own.kind()?)[spill::S_WITHIN_30S_BYTES].saturating_sub(baseline))
        }
    }
}

fn baseline(own: Own) -> u64 {
    match own {
        Own::Spares => crate::heaps::ram_pc_made().0,
        Own::Standing => crate::allocators::ram_figures()[2],
        Own::Containers | Own::Translations => {
            own.kind().map_or(0, |k| spill::stats(k)[spill::S_WITHIN_30S_BYTES])
        }
        _ => 0,
    }
}

// ------------------------------------------------------------------ worker

/// Starts the worker once, if `LARP_MEM` asks (`crate::ramacct::second`).
pub(crate) fn start() {
    let m = mode();
    if m == Mode::Off {
        return;
    }
    let ([enter, leave, red], set) = lines();
    let spill_dir = if m == Mode::Report { None } else { spill::prepare() };
    tracing::info!(
        "LARP_MEM={}: RAM manager on its own worker; lines enter {enter} / leave {leave} / red {red} MB of free RAM{}; \
         owners in order: {}; spill folder {}",
        match m {
            Mode::Report => "report (what it WOULD release at each line crossing; nothing done)",
            Mode::Verify => "verify (releases, reads each spill back, checks every restore)",
            _ => "1 (live)",
        },
        if set { " (LARP_MEM_LINES)" } else { "" },
        OWNERS
            .iter()
            .map(|o| format!("{}{}", o.name(), if o.red_only() { " (red only)" } else { "" }))
            .collect::<Vec<_>>()
            .join(", "),
        spill_dir.as_deref().unwrap_or("none (report)"),
    );
    if m != Mode::Report && std::env::var("LARP_RAM_TRIM").is_ok_and(|v| v.trim() == "1") {
        tracing::warn!("LARP_MEM with LARP_RAM_TRIM=1: both trim the snapshot pool and allocators; fly one of them");
    }
    crate::stall::on_exit(at_exit);
    if m != Mode::Report {
        let _ = std::thread::Builder::new().name("larp mem watch".into()).spawn(watcher);
    }
    let _ = std::thread::Builder::new()
        .name("larp mem".into())
        .spawn(move || run(m, [enter * MB, leave * MB, red * MB]));
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u64)]
enum Band {
    Normal,
    Pressure,
    Red,
}

fn run(mode: Mode, [enter, leave, red]: [u64; 3]) {
    use windows_sys::Win32::System::Memory::{CreateMemoryResourceNotification, LowMemoryResourceNotification};
    use windows_sys::Win32::System::Threading::{
        GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL, WaitForSingleObject,
    };
    spill::worker_thread();
    // SAFETY: this thread's own priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL) };
    // SAFETY: plain creation; the handle lives for the run.
    let low = unsafe { CreateMemoryResourceNotification(LowMemoryResourceNotification) };
    let target = (enter + leave) / 2;
    let mut w = Worker::new(mode);
    let mut band = Band::Normal;
    let mut last_pass: Option<Instant> = None;
    // Back-off: the wait before the next pass (10 s; doubled after a pass
    // releasing under [`LITTLE`], to 300 s), free RAM at the last pass, the
    // last 10 s slot looked at while backing off.
    let mut wait = MIN_GAP;
    let mut free_at_pass = 0u64;
    let mut slot = Instant::now();
    let mut said = Instant::now();
    let mut private: Vec<u64> = Vec::new();
    let mut sampled = Instant::now();
    let mut alarmed: Option<Instant> = None;
    loop {
        if band == Band::Normal && !low.is_null() {
            // SAFETY: a handle of ours.
            if unsafe { WaitForSingleObject(low, 1000) } == 0 {
                FIG[7].fetch_add(1, Relaxed);
                // The signal stays up while memory is low: never spin on it.
                std::thread::sleep(Duration::from_millis(1000));
            }
        } else {
            std::thread::sleep(Duration::from_millis(1000));
        }
        let free = crate::ramacct::system()[0];
        FIG[8].fetch_min(free / MB, Relaxed);
        let was = band;
        band = match band {
            Band::Normal if free < red => Band::Red,
            Band::Normal if free < enter => Band::Pressure,
            Band::Pressure if free > leave => Band::Normal,
            Band::Pressure if free < red => Band::Red,
            Band::Red if free > leave => Band::Normal,
            Band::Red if free > enter => Band::Pressure,
            b => b,
        };
        if band != was {
            crossing(&w, was, band, free);
        }
        // What came back, 30 s after each release; the refault rule.
        for own in OWNERS {
            let s = w.st[own as usize];
            if let Some((at, released, items, base)) = s.check
                && at.elapsed() >= BACK_AFTER
            {
                let back = back_now(&w, own, released, items, base);
                let st = &mut w.st[own as usize];
                st.check = None;
                if let Some((back, refault)) = back {
                    REL[own as usize][2].fetch_add(back, Relaxed);
                    if refault {
                        st.delay = (st.delay * 2).clamp(Duration::from_secs(20), Duration::from_secs(300));
                        st.not_before = Some(Instant::now() + st.delay);
                        tracing::info!(
                            "LARP_MEM: {}: {} of {} MB ({items} items) came back within 30 s; next release in {} s at the earliest \
                             (refault rule)",
                            own.name(),
                            back / MB,
                            released / MB,
                            st.delay.as_secs()
                        );
                    } else {
                        st.delay = Duration::ZERO;
                    }
                }
            }
        }
        if band != Band::Normal
            && matches!(mode, Mode::Verify | Mode::Live)
            && last_pass.is_none_or(|p| p.elapsed() >= MIN_GAP)
        {
            // Backing off: once a 10 s slot, either a reset (free RAM fell
            // 512 MB since the last pass, a new driver view, an extra empty
            // PC heap, or 16 MB+ in the snapshot pool) or a skip, counted.
            if wait > MIN_GAP
                && last_pass.is_some_and(|p| p.elapsed() < wait)
                && slot.elapsed() >= MIN_GAP
            {
                slot = Instant::now();
                let step = free_at_pass.saturating_sub(free) >= 512 * MB;
                let fresh = w.views()
                    || crate::heaps::ram_spare_pc().unwrap_or(0) > 0
                    || crate::shadow::ram_figures()[9] >= LITTLE;
                if step || fresh {
                    wait = MIN_GAP;
                    BACKOFF[1].fetch_add(1, Relaxed);
                    tracing::info!(
                        "LARP_MEM: back-off reset ({})",
                        if step { "free RAM fell 512 MB or more" } else { "an owner has new bytes to release" }
                    );
                } else {
                    BACKOFF[0].fetch_add(1, Relaxed);
                }
            }
        }
        if band != Band::Normal
            && matches!(mode, Mode::Verify | Mode::Live)
            && last_pass.is_none_or(|p| p.elapsed() >= wait)
        {
            last_pass = Some(Instant::now());
            free_at_pass = free;
            let next = (wait * 2).clamp(Duration::from_secs(20), Duration::from_secs(300));
            let released = pass(&mut w, band == Band::Red, target, next);
            wait = if released < LITTLE { next } else { MIN_GAP };
            slot = Instant::now();
        }
        // The rate alarm: private rising over 100 MB a minute three minutes running.
        if sampled.elapsed() >= Duration::from_secs(60) {
            sampled = Instant::now();
            private.push(crate::ramacct::process()[0]);
            if private.len() > 4 {
                private.remove(0);
            }
            if private.len() == 4
                && private.windows(2).all(|p| p[1] > p[0] + 100 * MB)
                && alarmed.is_none_or(|a| a.elapsed() >= Duration::from_secs(300))
            {
                alarmed = Some(Instant::now());
                tracing::info!(
                    "LARP_MEM rate alarm: process private {} -> {} MB in three minutes (over 100 MB a minute): a grower no \
                     release can hold; see the RAM account and heap track lines",
                    private[0] / MB,
                    private[3] / MB
                );
            }
        }
        BAND.store(band as u64, Relaxed);
        if said.elapsed() >= LINE_EVERY {
            said = Instant::now();
            line(free, "");
        }
    }
}

/// A line crossed: said, and in `report` what each owner would release.
fn crossing(w: &Worker, was: Band, now: Band, free: u64) {
    match now {
        Band::Pressure if was == Band::Normal => FIG[0].fetch_add(1, Relaxed),
        Band::Normal => FIG[1].fetch_add(1, Relaxed),
        Band::Red => FIG[2].fetch_add(1, Relaxed),
        _ => 0,
    };
    let would = if w.mode == Mode::Report && now != Band::Normal {
        let t0 = Instant::now();
        let parts: Vec<String> = OWNERS
            .iter()
            .filter(|o| now == Band::Red || !o.red_only())
            .map(|&o| {
                format!(
                    "{} {} (restore: {})",
                    o.name(),
                    size(o).map_or_else(|| "? MB (not known before it runs)".to_owned(), |b| format!("{} MB", b / MB)),
                    o.restore()
                )
            })
            .collect();
        format!("; it WOULD release, in order: {}; nothing done (report; sizes read in {} ms)", parts.join(", "), t0.elapsed().as_millis())
    } else {
        String::new()
    };
    tracing::info!("LARP_MEM: line crossed, {was:?} -> {now:?}, free RAM {} MB{would}", free / MB);
}

/// One pass (verify and live): owners in order until free RAM passes the
/// target or [`CAP`] bytes went.
fn pass(w: &mut Worker, red: bool, target: u64, wait: Duration) -> u64 {
    let t0 = Instant::now();
    for g in &GAP_PASS {
        g.store(0, Relaxed);
    }
    let free0 = crate::ramacct::system()[0];
    let mut total = 0u64;
    let mut parts: Vec<String> = Vec::new();
    for own in OWNERS {
        if own.red_only() && !red {
            continue;
        }
        if w.st[own as usize].not_before.is_some_and(|nb| Instant::now() < nb) {
            parts.push(format!("{}: waits (refault rule)", own.name()));
            continue;
        }
        let free = crate::ramacct::system()[0];
        if free >= target || total >= CAP || t0.elapsed() >= PASS_MS {
            break;
        }
        let want = (target - free).min(CAP - total);
        let base = baseline(own);
        ACTING.store(own as u64 + 1, Relaxed);
        let r = release(w, own, want);
        if r.bytes > 0 || r.items > 0 {
            let rel = &REL[own as usize];
            rel[0].fetch_add(r.bytes, Relaxed);
            rel[1].fetch_add(r.items, Relaxed);
            rel[3].fetch_add(1, Relaxed);
            w.st[own as usize].check = Some((Instant::now(), r.bytes, r.items, base));
        }
        total += r.bytes;
        parts.push(format!("{}: {} MB ({})", own.name(), r.bytes / MB, r.note));
    }
    let us = t0.elapsed().as_micros() as u64;
    pass_end();
    let gaps: [u64; 6] = std::array::from_fn(|i| GAP_PASS[i].load(Relaxed));
    let frame_ms = gaps.iter().copied().max().unwrap_or(0) as f64 / 1e3;
    let by_owner = OWNERS
        .iter()
        .filter(|&&o| gaps[o as usize] > 0)
        .map(|&o| format!("{} {:.1}", o.name(), gaps[o as usize] as f64 / 1e3))
        .collect::<Vec<_>>()
        .join(", ");
    FIG[3].fetch_add(1, Relaxed);
    FIG[4].fetch_max(us, Relaxed);
    let free1 = crate::ramacct::system()[0];
    if w.mode == Mode::Verify || FIG[3].load(Relaxed) <= 3 || total >= 64 * MB {
        tracing::info!(
            "LARP_MEM pass{}: free RAM {} -> {} MB (target {}), released {} MB in {:.1} ms; {}; longest frame overlapping it \
             {:.1} ms (by owner acting when it ended, ms: {})",
            if red { " (red)" } else { "" },
            free0 / MB,
            free1 / MB,
            target / MB,
            total / MB,
            us as f64 / 1e3,
            parts.join("; "),
            frame_ms,
            by_owner,
        );
    }
    if total < LITTLE && wait > MIN_GAP {
        tracing::info!("LARP_MEM: passes releasing under {} MB: next pass in {} s (back-off)", LITTLE / MB, wait.as_secs());
    }
    total
}

/// A pass releasing less than this doubles the wait before the next (back-off).
const LITTLE: u64 = 16 * MB;
/// Passes skipped by the back-off (counted once a 10 s slot), back-offs reset.
static BACKOFF: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The band now, for the lines (`Band as u64`).
static BAND: AtomicU64 = AtomicU64::new(0);

fn line(free: u64, when: &str) {
    let band = match BAND.load(Relaxed) {
        0 => Band::Normal,
        1 => Band::Pressure,
        _ => Band::Red,
    };
    let f: [u64; 9] = std::array::from_fn(|i| FIG[i].load(Relaxed));
    let owners: Vec<String> = OWNERS
        .iter()
        .map(|&o| {
            let r = &REL[o as usize];
            format!(
                "{} {} MB released ({} items, {} passes), {} MB came back, longest frame ending while it acted {:.1} ms",
                o.name(),
                r[0].load(Relaxed) / MB,
                r[1].load(Relaxed),
                r[3].load(Relaxed),
                r[2].load(Relaxed) / MB,
                GAP_RUN[o as usize].load(Relaxed) as f64 / 1e3,
            )
        })
        .collect();
    let restores = |k: Kind| {
        let s = spill::stats(k);
        format!(
            "{} {} ({} MB, {:.1} ms in all, longest {:.1} ms; {} on a frame thread, {} off the worker; within 30 s of the \
             release {} MB)",
            match k {
                Kind::Container => "containers",
                Kind::Dxil => "translations",
            },
            s[spill::S_RESTORED],
            s[spill::S_RESTORED_BYTES] / MB,
            s[spill::S_RESTORE_US] as f64 / 1e3,
            s[spill::S_RESTORE_US_MAX] as f64 / 1e3,
            s[spill::S_ON_FRAME],
            s[spill::S_OFF_WORKER],
            s[spill::S_WITHIN_30S_BYTES] / MB,
        )
    };
    let [c, d] = [spill::stats(Kind::Container), spill::stats(Kind::Dxil)];
    let zero = |i: usize| c[i] + d[i];
    tracing::info!(
        "LARP_MEM ({:?}){when}: band {band:?}, free RAM {} MB (lowest {}); crossings enter {} leave {} red {}; passes {} \
         (longest {:.1} ms); by owner: {}; restores: {}; {}; spill files {} (bad {}), releases skipped as held {}; MUST BE \
         ZERO: used without restore {}, bytes differ after restore {}, let go while held {}, view pieces skipped {}; MUST BE SMALL: PC heaps made again within 60 s of a release {}; \
         longest frame overlapping a pass {:.1} ms; low-memory signals {}; passes skipped by back-off {}, back-offs reset {}",
        mode(),
        free / MB,
        if f[8] == u64::MAX { "-".to_owned() } else { f[8].to_string() },
        f[0],
        f[1],
        f[2],
        f[3],
        f[4] as f64 / 1e3,
        owners.join("; "),
        restores(Kind::Container),
        restores(Kind::Dxil),
        zero(spill::S_FILES),
        zero(spill::S_FILE_BAD),
        zero(spill::S_SKIP_HELD),
        zero(spill::S_NO_RESTORE),
        zero(spill::S_DIFFER),
        zero(spill::S_HELD_AT_RELEASE),
        f[6],
        crate::heaps::ram_pc_made().1,
        GAP_RUN.iter().map(|g| g.load(Relaxed)).max().unwrap_or(0) as f64 / 1e3,
        f[7],
        BACKOFF[0].load(Relaxed),
        BACKOFF[1].load(Relaxed),
    );
}

fn at_exit() {
    line(crate::ramacct::system()[0], " at exit");
    spill::clean();
}
