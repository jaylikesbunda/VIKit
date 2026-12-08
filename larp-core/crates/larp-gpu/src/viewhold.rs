//! Two switches over the view table's record-key lock (`descriptor::host`
//! `HostHeap::made`, or its stripe with `LARP_VIEW_STRIPES`), off by
//! default. Unset, each hook is one cached load and today's code runs.
//! Nothing here enters the shader-cache key.
//!
//! - `LARP_VIEW_HOLD=report` (measurement only): every hold of the lock at
//!   its four sites (`make_from` for a draw / a title write / a drain,
//!   `unmake_shown`, `apart`) timed with two timestamps, from the moment the
//!   lock is had to the moment the holder lets it go. An INFO line every 5 s
//!   and at exit: holds, holds over 1 / 5 / 20 / 100 ms (by site), the time
//!   held over 1 ms, and the longest hold with its site, thread class,
//!   thread, and the part of it spent making a host texture of the registry
//!   (`crate::texevents::Hosted::texture`, under `make_event_found`) with
//!   that texture's size, levels, format and bytes. Holds under 1 ms get no
//!   detail (a count only, added per thread in steps of 256).
//! - `LARP_TEX_BEFORE_LOCK=report|1`: `report` counts the makings that made
//!   a registry texture under the lock (what `1` moves) and their ms, and
//!   those that waited under the lock for another thread's make of the same
//!   texture. `1`: before a making takes the lock, the record is read (a
//!   hint: read again under the lock as before), and if it names a registry
//!   texture not made yet, that texture is made then, with no lock of ours
//!   held (`HostHeap::make_ahead`). Under the lock the making finds the
//!   texture's `OnceLock` set. Same texture, same maker label (slot), same
//!   heap code; only earlier and outside the lock.
//!   Must be zero with `1`: a texture made ahead that the making then did
//!   not use for another reason than a hold that kept the slot on its old
//!   texture (the drain uses it then) or a freed slot held; a making that
//!   still made a texture under the lock (a race with a record written
//!   between the read and the lock can make one: said apart); a texture
//!   made ahead while this thread held a view lock or the registry; a view
//!   lock taken while this thread held the texture registry (a lock-order
//!   inversion: the order is view lock -> registry).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_DESC;

// ---------------------------------------------------------------- switches

/// `LARP_VIEW_HOLD`: 0 off, 1 `report`, 2 `cpu` (report plus the holding
/// thread's CPU cycles over each hold, `QueryThreadCycleTime` twice a hold)
/// (read once).
#[inline]
fn hold_mode() -> u8 {
    static M: OnceLock<u8> = OnceLock::new();
    *M.get_or_init(|| {
        let v = std::env::var("LARP_VIEW_HOLD").unwrap_or_default();
        let m = match v.trim() {
            "" | "0" | "off" => 0,
            "report" | "1" => 1,
            "cpu" => 2,
            other => {
                tracing::warn!(value = other, "LARP_VIEW_HOLD: report or cpu; anything else is off");
                0
            }
        };
        if m != 0 {
            tracing::info!(
                "LARP_VIEW_HOLD={}: every hold of the view table's record-key lock timed (two timestamps{}); an INFO \
                 line every 5 s and at exit with holds over 1/5/20/100 ms, parts, the view made, and the longest hold's \
                 site, thread and texture make",
                if m == 2 { "cpu" } else { "report" },
                if m == 2 { " and two thread cycle-time reads" } else { "" }
            );
            started();
        }
        m
    })
}

/// `LARP_VIEW_HOLD` set (`report` or `cpu`).
#[inline]
pub(crate) fn hold_on() -> bool {
    hold_mode() != 0
}

/// `LARP_VIEW_OUTSIDE_LOCK`: 0 off, 1 report, 2 verify, 3 on (`1`) (read once).
#[inline]
pub(crate) fn outside_mode() -> u8 {
    static M: OnceLock<u8> = OnceLock::new();
    *M.get_or_init(|| {
        let v = std::env::var("LARP_VIEW_OUTSIDE_LOCK").unwrap_or_default();
        let m = match v.trim() {
            "" | "0" | "off" => 0,
            "report" => 1,
            "verify" => 2,
            "1" | "on" => 3,
            other => {
                tracing::warn!(value = other, "LARP_VIEW_OUTSIDE_LOCK: report, verify or 1; anything else is off");
                0
            }
        };
        if m != 0 {
            tracing::info!(
                "LARP_VIEW_OUTSIDE_LOCK={}: {}; an INFO line every 5 s and at exit",
                ["", "report", "verify", "1"][m as usize],
                if m == 1 {
                    "the resource fetch (host copy, buffer copy, placed texture) of view makings timed under the view \
                     lock (no change)"
                } else {
                    "a view making's resource is fetched (made on first use) before the view lock is taken, with no \
                     lock held; the view is made under the lock as before"
                }
            );
            started();
        }
        m
    })
}

/// `LARP_VIEW_OUTSIDE_LOCK=verify|1`: fetch ahead of the lock.
#[inline]
pub(crate) fn outside_ahead() -> bool {
    outside_mode() >= 2
}

/// The parts of a hold are timed (either switch that reads them).
#[inline]
fn timing() -> bool {
    hold_on() || outside_mode() != 0
}

/// `LARP_TEX_BEFORE_LOCK`: 0 off, 1 report, 2 on (`1`) (read once).
#[inline]
pub(crate) fn before_mode() -> u8 {
    static M: OnceLock<u8> = OnceLock::new();
    *M.get_or_init(|| {
        let v = std::env::var("LARP_TEX_BEFORE_LOCK").unwrap_or_default();
        let m = match v.trim() {
            "" | "0" | "off" => 0,
            "report" => 1,
            "1" | "on" => 2,
            other => {
                tracing::warn!(value = other, "LARP_TEX_BEFORE_LOCK: report or 1; anything else is off");
                0
            }
        };
        if m != 0 {
            tracing::info!(
                "LARP_TEX_BEFORE_LOCK={}: {}; an INFO line every 5 s and at exit",
                if m == 2 { "1" } else { "report" },
                if m == 2 {
                    "a registry texture a making will show is made before the view lock is taken, with no lock held"
                } else {
                    "makes of registry textures under the view lock counted (no change)"
                }
            );
            started();
        }
        m
    })
}

/// `LARP_TEX_BEFORE_LOCK=1`: make ahead of the lock.
#[inline]
pub(crate) fn before_lock() -> bool {
    before_mode() == 2
}

/// Any switch of this module is on (the sites keep a hold guard).
#[inline]
pub(crate) fn any() -> bool {
    hold_on() || before_mode() != 0 || outside_mode() != 0
}

fn epoch() -> Instant {
    static AT: OnceLock<Instant> = OnceLock::new();
    *AT.get_or_init(Instant::now)
}

/// The first switch on: the reporting thread and the exit line.
fn started() {
    static ONCE: OnceLock<()> = OnceLock::new();
    ONCE.get_or_init(|| {
        let _ = epoch();
        crate::stall::on_exit(|| line(true));
        let spawned = std::thread::Builder::new().name("larp-viewhold-report".into()).spawn(|| {
            loop {
                std::thread::sleep(Duration::from_secs(5));
                line(false);
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "LARP_VIEW_HOLD / LARP_TEX_BEFORE_LOCK: no report thread (line at exit only)");
        }
    });
}

// ---------------------------------------------------------------- sites

/// Where the lock is held.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Site {
    /// `make_from` for a draw.
    MakeDraw = 0,
    /// `make_from` at the title's write of a record (or another write).
    MakeWrite = 1,
    /// `make_from` from a submission's drain.
    MakeDrain = 2,
    /// `unmake_shown`.
    Unmake = 3,
    /// `apart` (a write of a slot's record).
    Apart = 4,
}
const SITES: usize = 5;
const SITE_NAMES: [&str; SITES] = ["make for a draw", "make at a write", "make by a drain", "unmake", "record write"];

/// Hold lengths counted: over 1, 5, 20, 100 ms.
const BOUNDS_NS: [u64; 4] = [1_000_000, 5_000_000, 20_000_000, 100_000_000];

// ---------------------------------------------------------------- counters

/// Holds (added per thread every 256), holds over each bound by site, ns
/// held in holds over 1 ms.
static HOLDS: AtomicU64 = AtomicU64::new(0);
static OVER: [[AtomicU64; SITES]; 4] = [const { [const { AtomicU64::new(0) }; SITES] }; 4];
static OVER_NS: AtomicU64 = AtomicU64::new(0);
/// Holds over 1 ms with a texture made (or waited for) in them, and the ns of those makes.
static OVER_WITH_MAKE: AtomicU64 = AtomicU64::new(0);
static OVER_MAKE_NS: AtomicU64 = AtomicU64::new(0);
static LONGEST_NS: AtomicU64 = AtomicU64::new(0);
static LONGEST_RUN_NS: AtomicU64 = AtomicU64::new(0);

/// The longest hold's detail since the last line.
#[derive(Clone)]
struct Detail {
    ns: u64,
    site: Site,
    class: &'static str,
    thread: String,
    make: Option<Make>,
    /// Its parts ([`Part`]), ns; the last is the rest.
    parts: [u64; NP + 1],
    /// It began with a wait for the lock of this many ns.
    waited: u64,
    /// The view made in it (the last, if several).
    view: Option<ViewMade>,
    /// `cpu`: the holding thread's CPU ns over the hold.
    cpu: Option<u64>,
    /// The fetch's own parts ([`Sub`]).
    subs: [u64; NS_SUB],
}
static LONGEST: Mutex<Option<Detail>> = Mutex::new(None);

/// The parts of a hold inside `make_from` ([`mark`]): each is the time from
/// the mark before (or the take) to its own mark. What no mark covers
/// (unmake, a record write's own work, the null path, early returns) is the
/// rest.
#[derive(Clone, Copy)]
pub(crate) enum Part {
    /// `read_record` and `view_at` (the VIEWS lock for a view of the table).
    Record = 0,
    /// `texevents::freed_held` (the registry / slot-free state).
    Freed = 1,
    /// The registry's judgement: `texevents::hold` (registry lock, HELD
    /// lock), `takes`, `not_held` / `not_shown`.
    Registry = 2,
    /// `note_buffer` (the buffer set's lock, the stride table write).
    Buffers = 3,
    /// A texture object's wait (`wait_for`, `stated_late`).
    Waiting = 4,
    /// The registry texture's ask in `make_event_found` (its make, or a wait
    /// on another thread's make in the `OnceLock`).
    Texture = 5,
    /// View creation, what [`Part::Fetch`] and [`Part::Device`] leave: the
    /// checks (`fits`, `in_texture`, `raw_window`), `rt::show`, `null_for`,
    /// `crate::shows::wrote`.
    View = 6,
    /// `set_shift` and `keep` (the slot's kept-resource lock; a release of
    /// the resource it held before).
    Keep = 7,
    /// The null path for a record of no view (`make_null`, `note_buffer`,
    /// `not_shown`).
    Null = 8,
    /// Inside `make`: the resource fetch, which makes it on first use: a
    /// buffer's host copy (`shadow::found`/`find`, its table's locks), a
    /// texture object's host copy (`resource::host_copy`), the host resource
    /// and twin of an unordered view, the texture made for placed memory or
    /// a cast (`placed_texture_with`), a grid buffer (`on_element`).
    Fetch = 9,
    /// Inside `make`: the device call (`Create*View`, `CreateSampler`,
    /// `byteviews::srv`) into the slot (write-combined descriptor memory).
    Device = 10,
}
const NP: usize = 11;
const PART_NAMES: [&str; NP + 1] = [
    "record read",
    "freed check",
    "registry judgement",
    "buffer set",
    "texture-object wait",
    "registry texture ask",
    "view checks and other view work",
    "keep",
    "null path",
    "resource fetch",
    "device call",
    "rest",
];

/// The view a making made (`descriptor::host` `make`), for the detail of a
/// long hold: kind, where its resource came from, format, size.
#[derive(Clone, Copy, Default)]
pub(crate) struct ViewMade {
    pub(crate) kind: u8,
    pub(crate) source: u8,
    pub(crate) format: i32,
    /// Buffer bytes, or a texture's width.
    pub(crate) width: u64,
    pub(crate) height: u32,
    pub(crate) depth: u16,
    /// The resource's dimension (D3D12_RESOURCE_DIMENSION; 1 a buffer).
    pub(crate) dimension: i32,
}
pub(crate) const VK_CBV: u8 = 1;
pub(crate) const VK_SRV_BUFFER: u8 = 2;
pub(crate) const VK_SRV_TEXTURE: u8 = 3;
pub(crate) const VK_UAV_BUFFER: u8 = 4;
pub(crate) const VK_UAV_TEXTURE: u8 = 5;
pub(crate) const VK_SAMPLER: u8 = 6;
const VK_NAMES: [&str; 7] = ["none", "constant view", "buffer shader view", "texture shader view",
    "buffer unordered view", "texture unordered view", "sampler"];
pub(crate) const SRC_BUFFER_COPY: u8 = 1;
pub(crate) const SRC_TEXTURE_COPY: u8 = 2;
pub(crate) const SRC_HOST_RESOURCE: u8 = 3;
pub(crate) const SRC_TWIN: u8 = 4;
pub(crate) const SRC_GRID: u8 = 5;
pub(crate) const SRC_PLACED: u8 = 6;
const SRC_NAMES: [&str; 7] = ["none", "a buffer's host copy", "a texture object's host copy", "a host resource",
    "a depth texture's colour twin", "a grid buffer of the fed heap", "a texture made for placed memory"];
/// Holds over 5 ms by the view kind made in them (index = kind).
static OVER5_KIND: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];
/// `cpu`: holds over 5 ms, their wall ns and the holding thread's CPU ns;
/// those with under half their wall time on the CPU (a wait or preemption).
static OVER5_CPU_NS: AtomicU64 = AtomicU64::new(0);
static OVER5_WALL_NS: AtomicU64 = AtomicU64::new(0);
static OVER5_OFF_CPU: AtomicU64 = AtomicU64::new(0);
/// Holds over 5 ms: their count and their parts summed, ns.
static OVER5_N: AtomicU64 = AtomicU64::new(0);
static OVER5_PARTS: [AtomicU64; NP + 1] = [const { AtomicU64::new(0) }; NP + 1];

/// Thread classes ([`class_code`]).
const CLASS_NAMES: [&str; 14] = [
    "other title (split)",
    "layer (split)",
    "recording (split)",
    "render (split)",
    "submit (split)",
    "main (title sort)",
    "render (title sort)",
    "recording (title sort)",
    "submit (title sort)",
    "job (title sort)",
    "other title (title sort)",
    "submit (inferred from the site)",
    "recording (inferred from the site)",
    "title writer (inferred from the site)",
];

/// The last hold of 1 ms+ let go per lock (64 stripes, then the whole
/// lock): hold in µs << 8 | site << 5 | class; 0 none. A waiter of 5 ms+
/// reads it after its take: the hold it most likely waited behind.
static LAST_RELEASE: [AtomicU64; 65] = [const { AtomicU64::new(0) }; 65];
/// Waits of 5 ms+ for the lock (timed from just before the take), by
/// waiter site; the longest with its waiter and the last hold let go there.
static WAITS5: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];
static WAITS100: [AtomicU64; SITES] = [const { AtomicU64::new(0) }; SITES];
static WAIT_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
#[derive(Clone)]
struct Wait {
    ns: u64,
    site: Site,
    class: u8,
    thread: String,
    lock: usize,
    /// [`LAST_RELEASE`] read after the take.
    behind: u64,
}
static WAIT_LONGEST: Mutex<Option<Wait>> = Mutex::new(None);

/// A registry texture made (or waited for) under a hold, on this thread.
#[derive(Clone, Copy)]
struct Make {
    ns: u64,
    /// This thread made it (else it waited for another's make).
    here: bool,
    width: u64,
    height: u32,
    depth: u16,
    levels: u16,
    format: i32,
    bytes: u64,
}

// `LARP_TEX_BEFORE_LOCK` counters.
#[derive(Clone, Copy)]
enum B {
    /// Under the lock: makes made here (what `1` moves), their ns; waits for another's make, their ns.
    UnderMade,
    UnderMadeNs,
    UnderWaited,
    UnderWaitedNs,
    /// `1`: records read ahead; registry textures found not made.
    Peeks,
    Found,
    /// Made ahead here, their ns; found made by another meanwhile (waited), their ns.
    AheadMade,
    AheadNs,
    AheadWaited,
    AheadWaitedNs,
    /// Made ahead and used by the making; unused: the hold kept the old
    /// texture, a freed slot held, other (must be zero).
    Used,
    UnusedKept,
    UnusedFreed,
    UnusedOther,
    /// Must be zero: made ahead under a view lock or the registry; a view
    /// lock taken while holding the registry.
    AheadUnderLock,
    Inversion,
}
const BN: usize = B::Inversion as usize + 1;
static BC: [AtomicU64; BN] = [const { AtomicU64::new(0) }; BN];
static BC_TOTAL: [AtomicU64; BN] = [const { AtomicU64::new(0) }; BN];
static UNDER_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
static AHEAD_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
/// Run maxima of the two above (for the exit line, which says "the whole run").
static UNDER_RUN_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
static AHEAD_RUN_LONGEST_NS: AtomicU64 = AtomicU64::new(0);

#[inline]
fn badd(b: B, n: u64) {
    BC[b as usize].fetch_add(n, Relaxed);
    BC_TOTAL[b as usize].fetch_add(n, Relaxed);
}

thread_local! {
    /// View locks this thread holds (with a guard: either switch on).
    static DEPTH: Cell<u32> = const { Cell::new(0) };
    /// Inside `crate::texevents` `with_registry` (either switch on).
    static IN_REGISTRY: Cell<u32> = const { Cell::new(0) };
    /// Holds not yet added to [`HOLDS`].
    static TAKES: Cell<u32> = const { Cell::new(0) };
    /// The make under the hold now ([`under_make`]).
    static MADE: Cell<Option<Make>> = const { Cell::new(None) };
    /// `1`: the texture made ahead for the making now (its `Hosted`'s
    /// address; 0 none) and whether a hold kept / a freed slot held.
    static AHEAD: Cell<usize> = const { Cell::new(0) };
    static AHEAD_WHY: Cell<u8> = const { Cell::new(0) };
    /// The last part mark of the hold now (`LARP_VIEW_HOLD`), and its parts.
    static LAST: Cell<Option<Instant>> = const { Cell::new(None) };
    static PARTS: Cell<[u64; NP]> = const { Cell::new([0; NP]) };
    /// The view made in the hold now ([`view_made`]).
    static VIEW: Cell<Option<ViewMade>> = const { Cell::new(None) };
    /// `cpu`: the thread's cycle count at the hold's take.
    static CYCLES: Cell<u64> = const { Cell::new(0) };
    /// `LARP_VIEW_OUTSIDE_LOCK=verify|1`: the record key and resource
    /// identity the fetch ahead found (0: none), and the identity the
    /// making's own fetch found under the lock.
    static PREP_KEY: Cell<u64> = const { Cell::new(0) };
    static PREP_ID: Cell<usize> = const { Cell::new(0) };
    static UNDER_ID: Cell<usize> = const { Cell::new(0) };
    static PREP_CHANGED: Cell<bool> = const { Cell::new(false) };
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: *mut std::ffi::c_void, cycles: *mut u64) -> i32;
    fn GetCurrentThread() -> *mut std::ffi::c_void;
}

/// The calling thread's CPU cycles (0 if not read).
fn thread_cycles() -> u64 {
    let mut c = 0u64;
    // SAFETY: the pseudo handle of the calling thread and a local out value.
    if unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) } == 0 { 0 } else { c }
}

/// The TSC's rate (cycle-time units per second), from the time since the
/// first ask (`None` for the first half second).
fn tsc_hz() -> Option<f64> {
    #[allow(unused_unsafe)]
    // SAFETY: reads the time stamp counter.
    let tsc = || unsafe { core::arch::x86_64::_rdtsc() };
    static START: OnceLock<(u64, Instant)> = OnceLock::new();
    let (first, at) = *START.get_or_init(|| (tsc(), Instant::now()));
    let seconds = at.elapsed().as_secs_f64();
    (seconds >= 0.5).then(|| tsc().saturating_sub(first) as f64 / seconds)
}

// ---------------------------------------------------------------- the view made

/// Whether `make` should note the view it makes: `LARP_VIEW_HOLD` on and
/// a hold on this thread.
#[inline]
pub(crate) fn wants_view() -> bool {
    hold_on() && DEPTH.get() > 0
}

/// The view a making made ([`wants_view`]).
#[inline]
pub(crate) fn view_made(v: ViewMade) {
    VIEW.set(Some(v));
}

// ---------------------------------------------------------------- the fetch's own parts

/// Parts of a buffer copy's fetch (`crate::shadow` `lookup` / `loose` /
/// `fed_for`), timed on a thread whose sub-timers are on: in each fetch of a
/// view making with `LARP_VIEW_HOLD` ([`fetch_timer`]; under the view lock
/// or ahead of it), and on the `LARP_BUFFER_AHEAD` worker. The first four
/// are WAITS for a lock; the others WORK, whose thread CPU time is read too
/// (they run only when a copy is made), so a wait inside them (a card or
/// fence wait, the copy queue, a driver lock, preemption) shows as wall
/// time off the CPU.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Sub {
    /// The copy table's read lock taken (a wait behind a writer).
    TableRead = 0,
    /// The copy table's write lock taken (a wait behind readers or a writer).
    TableWrite = 1,
    /// The copy made: committed buffer (and card buffer), or a loose window,
    /// or the fed heap's copy (with its own lock's wait, [`Sub::FedLock`]).
    Create = 2,
    /// Of [`Sub::Create`]: the buffer in the card's memory (`card_for`).
    Card = 3,
    /// Upload memory made for the first upload.
    UploadAlloc = 4,
    /// The first upload: title bytes read into upload memory, queued.
    Copy = 5,
    /// The loose windows' lock taken.
    WindowsLock = 6,
    /// Of [`Sub::Create`]: the fed heap's making lock taken.
    FedLock = 7,
}
pub(crate) const NS_SUB: usize = 8;
const SUB_NAMES: [&str; NS_SUB] = [
    "table read lock (wait)",
    "table write lock (wait)",
    "copy creation",
    "of it the card buffer",
    "upload memory made",
    "first upload (bytes read and queued)",
    "windows lock (wait)",
    "of creation the fed heap's lock (wait)",
];
/// Parts whose thread CPU time is read (work; rare).
const fn is_work(s: Sub) -> bool {
    matches!(s, Sub::Create | Sub::Card | Sub::UploadAlloc | Sub::Copy)
}

thread_local! {
    static SUB_ON: Cell<bool> = const { Cell::new(false) };
    static SUBS: Cell<[u64; NS_SUB]> = const { Cell::new([0; NS_SUB]) };
    /// Thread cycles of the work parts of the fetch now.
    static SUBS_CPU: Cell<[u64; NS_SUB]> = const { Cell::new([0; NS_SUB]) };
    /// The fetch now made a copy ([`Sub::Create`] reached).
    static CREATED: Cell<bool> = const { Cell::new(false) };
    /// The longest table-lock wait of the fetch now of 100 us+, and what it
    /// waited behind: the last hold of 100 us+ let go during it (its site,
    /// write or read, ns held), or none such (many short holds).
    static BEHIND: Cell<Option<Behind>> = const { Cell::new(None) };
}

#[derive(Clone, Copy)]
struct Behind {
    wait: u64,
    holder: Option<(&'static std::panic::Location<'static>, bool, u64)>,
}

/// A fetch part under way, until dropped.
pub(crate) struct SubT(Sub, Instant, u64);

/// Times part `s` of a fetch if this thread's sub-timers are on (off: a
/// cached load or two).
#[inline]
pub(crate) fn sub(s: Sub) -> Option<SubT> {
    if !(hold_on() || outside_ahead() || crate::bufahead::on()) || !SUB_ON.get() {
        return None;
    }
    if s == Sub::Create {
        CREATED.set(true);
    }
    if !(hold_on() || crate::bufahead::on()) {
        return None;
    }
    let cycles = if is_work(s) { thread_cycles() } else { 0 };
    Some(SubT(s, Instant::now(), cycles))
}

impl Drop for SubT {
    fn drop(&mut self) {
        let ns = self.1.elapsed().as_nanos() as u64;
        let mut v = SUBS.get();
        v[self.0 as usize] += ns;
        SUBS.set(v);
        if self.2 != 0 {
            let mut c = SUBS_CPU.get();
            c[self.0 as usize] += thread_cycles().saturating_sub(self.2);
            SUBS_CPU.set(c);
        }
        if matches!(self.0, Sub::TableRead | Sub::TableWrite) && ns >= 100_000 {
            behind_note(self.1, ns);
        }
    }
}

/// This thread's sub-timers on or off (the `LARP_BUFFER_AHEAD` worker).
pub(crate) fn subs_on(on: bool) {
    SUB_ON.set(on);
    if on {
        SUBS.set([0; NS_SUB]);
    }
}

/// This thread's sub-times since they were last taken, zeroed.
pub(crate) fn subs_take() -> [u64; NS_SUB] {
    SUBS.replace([0; NS_SUB])
}

/// Whether this thread holds a view lock (with a guard: a switch of this
/// module on).
pub(crate) fn holding() -> bool {
    DEPTH.get() > 0
}

fn subs_text(s: &[u64; NS_SUB]) -> String {
    let parts: Vec<String> = (0..NS_SUB)
        .filter(|&i| s[i] >= 1_000)
        .map(|i| format!("{} {:.3} ms", SUB_NAMES[i], s[i] as f64 / 1e6))
        .collect();
    if parts.is_empty() { "none over 1 us".into() } else { parts.join(", ") }
}

// ---- the copy table's holders (`crate::shadow` `buffers` / `buffers_mut`)

/// The last hold of the copy table of 100 us+ let go: site, write, ns, when.
type TableHold = (&'static std::panic::Location<'static>, bool, u64, Instant);
static TABLE_LAST: Mutex<Option<TableHold>> = Mutex::new(None);

/// Holders of the copy table by site: holds of 1 ms+ (n, ns, longest), and
/// fetches of 1 ms+ that waited behind one of theirs (n, ns waited).
struct Holder {
    site: &'static std::panic::Location<'static>,
    write: bool,
    long_n: u64,
    long_ns: u64,
    longest: u64,
    behind_n: u64,
    behind_ns: u64,
}
static HOLDERS: Mutex<Vec<Holder>> = Mutex::new(Vec::new());
/// Fetches of 1 ms+ whose table wait was behind no hold of 100 us+ (many
/// short ones), and their wait.
static BEHIND_SHORT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn holder_add(site: &'static std::panic::Location<'static>, write: bool, f: impl FnOnce(&mut Holder)) {
    let mut g = HOLDERS.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(h) = g.iter_mut().find(|h| std::ptr::eq(h.site, site) && h.write == write) {
        f(h);
        return;
    }
    if g.len() >= 32 {
        return;
    }
    let mut h = Holder { site, write, long_n: 0, long_ns: 0, longest: 0, behind_n: 0, behind_ns: 0 };
    f(&mut h);
    g.push(h);
}

/// Whether the copy table's takes are timed (`LARP_VIEW_HOLD`).
#[inline]
pub(crate) fn table_timed() -> bool {
    hold_on()
}

/// A take of the copy table at `site` (`write`), had at `took`, is let go.
#[inline]
pub(crate) fn table_let_go(site: &'static std::panic::Location<'static>, write: bool, took: Instant) {
    let now = Instant::now();
    let ns = now.saturating_duration_since(took).as_nanos() as u64;
    if ns < 100_000 {
        return;
    }
    *TABLE_LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some((site, write, ns, now));
    if ns >= BOUNDS_NS[0] {
        holder_add(site, write, |h| {
            h.long_n += 1;
            h.long_ns += ns;
            h.longest = h.longest.max(ns);
        });
    }
}

/// A table wait of `ns` from `began`: what it waited behind, kept if the
/// fetch's longest.
#[cold]
fn behind_note(began: Instant, ns: u64) {
    if BEHIND.get().is_some_and(|b| b.wait >= ns) {
        return;
    }
    let last = *TABLE_LAST.lock().unwrap_or_else(|e| e.into_inner());
    let holder = last.filter(|l| l.3 >= began).map(|l| (l.0, l.1, l.2));
    BEHIND.set(Some(Behind { wait: ns, holder }));
}

// ---- one fetch

/// Fetches of 1 ms+ (`LARP_VIEW_HOLD`): count, of them ahead of the lock,
/// wall ns, parts summed, work parts' CPU cycles summed.
static FETCH1_N: AtomicU64 = AtomicU64::new(0);
static FETCH1_AHEAD: AtomicU64 = AtomicU64::new(0);
static FETCH1_NS: AtomicU64 = AtomicU64::new(0);
static FETCH1_SUBS: [AtomicU64; NS_SUB] = [const { AtomicU64::new(0) }; NS_SUB];
static FETCH1_CPU: [AtomicU64; NS_SUB] = [const { AtomicU64::new(0) }; NS_SUB];
static FETCH_LONGEST_NS: AtomicU64 = AtomicU64::new(0);
static FETCH_LONGEST: Mutex<Option<FetchDetail>> = Mutex::new(None);

struct FetchDetail {
    ns: u64,
    ahead: bool,
    thread: String,
    subs: [u64; NS_SUB],
    cpu: [u64; NS_SUB],
    behind: Option<Behind>,
}

/// One fetch of a view making's resource, timed by part until dropped
/// (`LARP_VIEW_HOLD`; with `LARP_VIEW_OUTSIDE_LOCK=verify|1` alone, only
/// whether a fetch ahead made a copy). `None` otherwise.
pub(crate) struct FetchT {
    start: Option<Instant>,
    outer_on: bool,
    outer: [u64; NS_SUB],
    outer_created: bool,
}

#[inline]
pub(crate) fn fetch_timer() -> Option<FetchT> {
    if !(hold_on() || outside_ahead()) {
        return None;
    }
    let t = FetchT {
        start: hold_on().then(Instant::now),
        outer_on: SUB_ON.replace(true),
        outer: SUBS.replace([0; NS_SUB]),
        outer_created: CREATED.replace(false),
    };
    SUBS_CPU.set([0; NS_SUB]);
    BEHIND.set(None);
    Some(t)
}

impl Drop for FetchT {
    fn drop(&mut self) {
        let subs = SUBS.get();
        let created = CREATED.get();
        // The hold's own account (its longest detail) keeps the fetch's parts.
        let mut outer = self.outer;
        for (o, s) in outer.iter_mut().zip(subs.iter()) {
            *o += s;
        }
        SUBS.set(outer);
        SUB_ON.set(self.outer_on);
        CREATED.set(self.outer_created || created);
        let ahead = DEPTH.get() == 0;
        if ahead && outside_ahead() {
            hot_add(if created { O::AheadMadeNew } else { O::AheadFoundMade }, 1);
            let waited = subs[Sub::TableRead as usize] + subs[Sub::TableWrite as usize] + subs[Sub::WindowsLock as usize];
            if waited != 0 {
                hot_add(O::AheadTableWaitNs, waited);
            }
        }
        let Some(start) = self.start else { return };
        let ns = start.elapsed().as_nanos() as u64;
        if ns < BOUNDS_NS[0] {
            return;
        }
        let cpu = SUBS_CPU.replace([0; NS_SUB]);
        let behind = BEHIND.take();
        FETCH1_N.fetch_add(1, Relaxed);
        if ahead {
            FETCH1_AHEAD.fetch_add(1, Relaxed);
        }
        FETCH1_NS.fetch_add(ns, Relaxed);
        for i in 0..NS_SUB {
            if subs[i] != 0 {
                FETCH1_SUBS[i].fetch_add(subs[i], Relaxed);
            }
            if cpu[i] != 0 {
                FETCH1_CPU[i].fetch_add(cpu[i], Relaxed);
            }
        }
        match behind {
            Some(Behind { wait, holder: Some((site, write, _)) }) => holder_add(site, write, |h| {
                h.behind_n += 1;
                h.behind_ns += wait;
            }),
            Some(Behind { wait, holder: None }) => {
                BEHIND_SHORT[0].fetch_add(1, Relaxed);
                BEHIND_SHORT[1].fetch_add(wait, Relaxed);
            }
            None => {}
        }
        if FETCH_LONGEST_NS.fetch_max(ns, Relaxed) < ns {
            let d = FetchDetail { ns, ahead, thread: thread_text(), subs, cpu, behind };
            let mut g = FETCH_LONGEST.lock().unwrap_or_else(|e| e.into_inner());
            if g.as_ref().is_none_or(|x| x.ns < ns) {
                *g = Some(d);
            }
        }
    }
}

/// Wall and CPU of the work parts, and the waits, as text.
fn split_text(subs: &[u64; NS_SUB], cpu: &[u64; NS_SUB], wall: u64) -> String {
    let ms = |ns: u64| ns as f64 / 1e6;
    let hz = tsc_hz();
    let on_cpu = |i: usize| match hz {
        Some(hz) => format!("{:.3} ms on the CPU", cpu[i] as f64 / hz * 1e3),
        None => "CPU not read yet".to_string(),
    };
    let waits = subs[Sub::TableRead as usize]
        + subs[Sub::TableWrite as usize]
        + subs[Sub::WindowsLock as usize]
        + subs[Sub::FedLock as usize];
    let top = subs[Sub::TableRead as usize]
        + subs[Sub::TableWrite as usize]
        + subs[Sub::WindowsLock as usize]
        + subs[Sub::Create as usize]
        + subs[Sub::UploadAlloc as usize]
        + subs[Sub::Copy as usize];
    format!(
        "WAITING {:.3} ms (table read lock {:.3}, table write lock {:.3}, windows lock {:.3}, fed heap lock {:.3}); \
         WORK: copy creation {:.3} ms ({}), of it card buffer {:.3} ms ({}), upload memory {:.3} ms ({}), first upload \
         {:.3} ms ({}); the rest (record, Arc, table search, other) {:.3} ms",
        ms(waits),
        ms(subs[Sub::TableRead as usize]),
        ms(subs[Sub::TableWrite as usize]),
        ms(subs[Sub::WindowsLock as usize]),
        ms(subs[Sub::FedLock as usize]),
        ms(subs[Sub::Create as usize]),
        on_cpu(Sub::Create as usize),
        ms(subs[Sub::Card as usize]),
        on_cpu(Sub::Card as usize),
        ms(subs[Sub::UploadAlloc as usize]),
        on_cpu(Sub::UploadAlloc as usize),
        ms(subs[Sub::Copy as usize]),
        on_cpu(Sub::Copy as usize),
        ms(wall.saturating_sub(top)),
    )
}

fn behind_text(b: Option<Behind>) -> String {
    match b {
        None => "no table wait of 100 us+".into(),
        Some(Behind { wait, holder: None }) => {
            format!("its table wait {:.3} ms was behind no hold of 100 us+ (many short ones)", wait as f64 / 1e6)
        }
        Some(Behind { wait, holder: Some((site, write, held)) }) => format!(
            "its table wait {:.3} ms was behind a {} hold of {:.3} ms at {}:{}",
            wait as f64 / 1e6,
            if write { "write" } else { "read" },
            held as f64 / 1e6,
            site.file().rsplit(['/', '\\']).next().unwrap_or("?"),
            site.line()
        ),
    }
}

/// The fetch line (`LARP_VIEW_HOLD`).
fn fetch_line(when: &str) {
    let ms = |ns: u64| ns as f64 / 1e6;
    let n = FETCH1_N.swap(0, Relaxed);
    let ahead = FETCH1_AHEAD.swap(0, Relaxed);
    let wall = FETCH1_NS.swap(0, Relaxed);
    let subs = FETCH1_SUBS.each_ref().map(|a| a.swap(0, Relaxed));
    let cpu = FETCH1_CPU.each_ref().map(|a| a.swap(0, Relaxed));
    FETCH_LONGEST_NS.store(0, Relaxed);
    let longest = FETCH_LONGEST.lock().unwrap_or_else(|e| e.into_inner()).take();
    let short = BEHIND_SHORT.each_ref().map(|a| a.swap(0, Relaxed));
    let holders = {
        let mut g = HOLDERS.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<Holder> = std::mem::take(&mut *g);
        v.sort_by(|a, b| (b.behind_ns + b.long_ns).cmp(&(a.behind_ns + a.long_ns)));
        v
    };
    let holders_text: Vec<String> = holders
        .iter()
        .take(6)
        .map(|h| {
            format!(
                "{}:{} {} holds of 1 ms+ {} ({:.3} ms, longest {:.3} ms), fetches of 1 ms+ waiting behind it {} ({:.3} ms)",
                h.site.file().rsplit(['/', '\\']).next().unwrap_or("?"),
                h.site.line(),
                if h.write { "write" } else { "read" },
                h.long_n,
                ms(h.long_ns),
                ms(h.longest),
                h.behind_n,
                ms(h.behind_ns)
            )
        })
        .collect();
    tracing::info!(
        "view hold fetch split (LARP_VIEW_HOLD) {when}: resource fetches of 1 ms+ {n} ({ahead} of them ahead of the \
         lock), {:.3} ms: {}; behind short table holds only {} ({:.3} ms); COPY TABLE HOLDERS: {}; LONGEST FETCH {}",
        ms(wall),
        split_text(&subs, &cpu, wall),
        short[0],
        ms(short[1]),
        if holders_text.is_empty() { "no hold of 1 ms+ and no wait behind one".to_string() } else { holders_text.join("; ") },
        match longest {
            None => "none of 1 ms+".to_string(),
            Some(d) => format!(
                "{:.3} ms {} (thread {}): {}; {}",
                ms(d.ns),
                if d.ahead { "ahead of the lock" } else { "under the view lock" },
                d.thread,
                split_text(&d.subs, &d.cpu, d.ns),
                behind_text(d.behind)
            ),
        },
    );
}

/// The view noted last came from `source` (a placed view's texture).
#[inline]
pub(crate) fn view_source(source: u8) {
    if let Some(mut v) = VIEW.get() {
        v.source = source;
        VIEW.set(Some(v));
    }
}

// ---------------------------------------------------------------- LARP_VIEW_OUTSIDE_LOCK

#[derive(Clone, Copy)]
enum O {
    /// Under the lock: makings whose resource fetch took 1 ms+ (report:
    /// what `1` moves; verify/1: must be near 0), their fetch ns; all fetch ns.
    UnderSlow,
    UnderSlowNs,
    UnderNs,
    /// Ahead: fetches, their ns, those of 1 ms+, their ns; records skipped (slot unchanged, by its key).
    Ahead,
    AheadNs,
    AheadSlow,
    AheadSlowNs,
    Skipped,
    /// verify|1: the record changed between the read ahead and the lock
    /// (the making made from the new one, as always).
    Changed,
    /// Must be zero: the making's own fetch found another resource than
    /// the fetch ahead, its record unchanged.
    Differs,
    /// verify|1: compares made (same record, both fetched).
    Compared,
    /// Must be zero: a fetch ahead with a view lock or the registry held.
    AheadUnderLock,
    /// Fetches ahead that made a copy / found it made; their table-lock
    /// waits (ns); records skipped because this thread fetched the same
    /// record ahead lately ([`ahead_seen`]).
    AheadMadeNew,
    AheadFoundMade,
    AheadTableWaitNs,
    SeenSkip,
}
const ON: usize = O::SeenSkip as usize + 1;

thread_local! {
    /// Hot counters of this thread not yet added ([`hot_add`]), and adds.
    static HOT: Cell<([u64; ON], u32)> = const { Cell::new(([0; ON], 0)) };
    /// `LARP_VIEW_OUTSIDE_LOCK=verify|1`: records this thread fetched ahead
    /// lately (key, frame), by a hash of the key.
    static SEEN: std::cell::RefCell<Vec<(u64, u64)>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// Counts of every fetch ahead or skip: added to the shared counters per
/// thread in steps of 256 (no shared cache line per record; at exit up to
/// 255 a thread may be missing).
#[inline]
fn hot_add(o: O, n: u64) {
    HOT.with(|h| {
        let (mut v, mut k) = h.get();
        v[o as usize] += n;
        k += 1;
        if k >= 256 {
            for (i, &x) in v.iter().enumerate() {
                if x != 0 {
                    OC[i].fetch_add(x, Relaxed);
                    OC_TOTAL[i].fetch_add(x, Relaxed);
                }
            }
            (v, k) = ([0; ON], 0);
        }
        h.set((v, k));
    });
}

/// The per-thread seen cache on (`LARP_VIEW_OUTSIDE_LOCK_SEEN`, default on
/// with verify|1; `0` off).
fn seen_on() -> bool {
    static V: OnceLock<bool> = OnceLock::new();
    *V.get_or_init(|| std::env::var("LARP_VIEW_OUTSIDE_LOCK_SEEN").map_or(true, |v| v.trim() != "0"))
}

const SEEN_SLOTS: usize = 1024;
/// A record fetched ahead this many frames ago is fetched again (its copy
/// may have been let go; the making under the lock fetches it anyway).
const SEEN_FRAMES: u64 = 60;

#[inline]
fn seen_slot(key: u64) -> usize {
    ((key ^ key >> 29).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> (64 - 10)) as usize
}

/// verify|1: this thread fetched the record of `key` ahead within
/// [`SEEN_FRAMES`] and found its resource: skip the fetch (counted).
#[inline]
pub(crate) fn ahead_seen(key: u64) -> bool {
    if !seen_on() {
        return false;
    }
    let frame = crate::frame::current();
    let hit = SEEN.with(|s| {
        s.borrow().get(seen_slot(key)).is_some_and(|&(k, f)| k == key && frame.saturating_sub(f) < SEEN_FRAMES)
    });
    if hit {
        hot_add(O::SeenSkip, 1);
    }
    hit
}

/// verify|1: the fetch ahead of `key` found its resource.
#[inline]
fn seen_note(key: u64) {
    if !seen_on() {
        return;
    }
    let frame = crate::frame::current();
    SEEN.with(|s| {
        let mut s = s.borrow_mut();
        if s.is_empty() {
            s.resize(SEEN_SLOTS, (0, 0));
        }
        s[seen_slot(key)] = (key, frame);
    });
}
static OC: [AtomicU64; ON] = [const { AtomicU64::new(0) }; ON];
static OC_TOTAL: [AtomicU64; ON] = [const { AtomicU64::new(0) }; ON];
static OUT_LONGEST_UNDER: AtomicU64 = AtomicU64::new(0);
static OUT_LONGEST_AHEAD: AtomicU64 = AtomicU64::new(0);
/// The run's own maxima of the two above (the 5 s ones are swapped to 0 by
/// each line; the exit line said "the whole run" over the last window only).
static OUT_RUN_LONGEST_UNDER: AtomicU64 = AtomicU64::new(0);
static OUT_RUN_LONGEST_AHEAD: AtomicU64 = AtomicU64::new(0);

#[inline]
fn oadd(o: O, n: u64) {
    OC[o as usize].fetch_add(n, Relaxed);
    OC_TOTAL[o as usize].fetch_add(n, Relaxed);
}

/// verify|1: a record read ahead was skipped (its slot shows it already).
pub(crate) fn outside_skipped() {
    hot_add(O::Skipped, 1);
}

/// verify|1: a fetch ahead of the lock for the record of `key` found the
/// resource `id` (0: none) in `ns`. Call with no lock held.
pub(crate) fn outside_fetched(key: u64, id: usize, ns: u64) {
    if DEPTH.get() > 0 || IN_REGISTRY.get() > 0 {
        oadd(O::AheadUnderLock, 1);
    }
    hot_add(O::Ahead, 1);
    hot_add(O::AheadNs, ns);
    if ns >= BOUNDS_NS[0] {
        oadd(O::AheadSlow, 1);
        oadd(O::AheadSlowNs, ns);
    }
    if ns > OUT_LONGEST_AHEAD.load(Relaxed) {
        OUT_LONGEST_AHEAD.fetch_max(ns, Relaxed);
        OUT_RUN_LONGEST_AHEAD.fetch_max(ns, Relaxed);
    }
    if id != 0 {
        seen_note(key);
    }
    PREP_KEY.set(key);
    PREP_ID.set(id);
}

/// The making under the lock read the record of `key` (verify|1: compared
/// with the one read ahead).
#[inline]
pub(crate) fn record_read(key: u64) {
    if outside_ahead() && PREP_ID.get() != 0 && PREP_KEY.get() != key {
        PREP_CHANGED.set(true);
    }
}

/// `make`'s own fetch under the lock found resource `id` (verify|1: the
/// first in a hold is compared at its end).
#[inline]
pub(crate) fn fetched(id: usize) {
    if outside_ahead() && DEPTH.get() > 0 && UNDER_ID.get() == 0 {
        UNDER_ID.set(id);
    }
}

/// Clears the fetch-ahead state of this thread (before a making).
pub(crate) fn outside_clear() {
    PREP_KEY.set(0);
    PREP_ID.set(0);
    UNDER_ID.set(0);
    PREP_CHANGED.set(false);
}

// ---------------------------------------------------------------- the hold

/// A hold of the view lock, from the take to the drop (declared right
/// after the lock's guard, so it drops first).
pub(crate) struct Held {
    start: Option<Instant>,
    site: Site,
    /// The lock: a stripe 0-63, or 64 the whole vector.
    lock: usize,
    /// Ns waited for the take.
    waited: u64,
}

/// `LARP_VIEW_HOLD`: the time just before a take of the view lock (None off).
#[inline]
pub(crate) fn asking() -> Option<Instant> {
    hold_on().then(Instant::now)
}

/// The lock of a heap: its slot's stripe with stripes, else the whole one.
#[inline]
pub(crate) fn lock_of(striped: bool, index: u32) -> usize {
    if striped { index as usize & 63 } else { 64 }
}

/// `LARP_VIEW_HOLD`: the part of the hold now that ends here ([`Part`]).
/// Off, or no hold on this thread: nothing but a cached load.
#[inline]
pub(crate) fn mark(part: Part) {
    if !timing() {
        return;
    }
    let Some(last) = LAST.get() else { return };
    let now = Instant::now();
    let mut p = PARTS.get();
    p[part as usize] += now.saturating_duration_since(last).as_nanos() as u64;
    PARTS.set(p);
    LAST.set(Some(now));
}

/// The view lock (`lock`, [`lock_of`]) is had at `site` (call right after
/// the take; `asked` from [`asking`] before it). `None` with both switches
/// off.
#[inline]
pub(crate) fn held(site: Site, lock: usize, asked: Option<Instant>) -> Option<Held> {
    if !any() {
        return None;
    }
    let start = timing().then(Instant::now);
    let waited = match (asked, start) {
        (Some(a), Some(s)) => s.saturating_duration_since(a).as_nanos() as u64,
        _ => 0,
    };
    if waited >= BOUNDS_NS[1] {
        waited_long(site, lock, waited);
    }
    if start.is_some() {
        LAST.set(start);
        PARTS.set([0; NP]);
        VIEW.set(None);
        UNDER_ID.set(0);
        if hold_on() {
            SUB_ON.set(true);
            SUBS.set([0; NS_SUB]);
        }
        if hold_mode() == 2 {
            CYCLES.set(thread_cycles());
        }
    }
    if IN_REGISTRY.get() > 0 {
        badd(B::Inversion, 1);
        static SAID: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
        if !SAID.swap(true, Relaxed) {
            tracing::error!(
                site = SITE_NAMES[site as usize],
                "LARP_TEX_BEFORE_LOCK/LARP_VIEW_HOLD: a view lock was taken by a thread holding the texture registry \
                 (order is view lock -> registry; said once, counted)"
            );
        }
    }
    DEPTH.set(DEPTH.get() + 1);
    MADE.set(None);
    Some(Held { start, site, lock, waited })
}

/// A wait of 5 ms+ for lock `lock` at `site`: counted; the longest kept with
/// the last hold of 1 ms+ let go on that lock (most likely the one waited
/// behind; with several waiters, a chain).
#[cold]
fn waited_long(site: Site, lock: usize, ns: u64) {
    WAITS5[site as usize].fetch_add(1, Relaxed);
    if ns >= BOUNDS_NS[3] {
        WAITS100[site as usize].fetch_add(1, Relaxed);
    }
    if WAIT_LONGEST_NS.fetch_max(ns, Relaxed) < ns {
        let w = Wait {
            ns,
            site,
            class: class_code(site),
            thread: thread_text(),
            lock,
            behind: LAST_RELEASE[lock.min(64)].load(Relaxed),
        };
        let mut g = WAIT_LONGEST.lock().unwrap_or_else(|e| e.into_inner());
        if g.as_ref().is_none_or(|d| d.ns < ns) {
            *g = Some(w);
        }
    }
}

fn thread_text() -> String {
    let t = std::thread::current();
    format!("{} {:?}", t.name().unwrap_or("unnamed"), t.id())
}

/// A packed [`LAST_RELEASE`] as text.
fn release_text(v: u64) -> String {
    if v == 0 {
        return "no hold of 1 ms+ let go on that lock before".into();
    }
    let site = ((v >> 5) & 7) as usize;
    format!(
        "the last hold of 1 ms+ let go there: {:.3} ms at {} on {}",
        (v >> 8) as f64 / 1e3,
        SITE_NAMES.get(site).copied().unwrap_or("?"),
        CLASS_NAMES.get((v & 31) as usize).copied().unwrap_or("?")
    )
}

impl Drop for Held {
    fn drop(&mut self) {
        DEPTH.set(DEPTH.get().saturating_sub(1));
        let made = MADE.take();
        let Some(start) = self.start else { return };
        LAST.set(None);
        let ns = start.elapsed().as_nanos() as u64;
        let view = VIEW.take();
        let subs = if hold_on() {
            SUB_ON.set(false);
            SUBS.replace([0; NS_SUB])
        } else {
            [0; NS_SUB]
        };
        // `LARP_VIEW_OUTSIDE_LOCK`: the fetch under the lock; verify|1 the
        // compare with the fetch ahead.
        let om = outside_mode();
        if om != 0 {
            let fetch = PARTS.get()[Part::Fetch as usize];
            hot_add(O::UnderNs, fetch);
            if fetch >= BOUNDS_NS[0] {
                oadd(O::UnderSlow, 1);
                oadd(O::UnderSlowNs, fetch);
            }
            OUT_LONGEST_UNDER.fetch_max(fetch, Relaxed);
            OUT_RUN_LONGEST_UNDER.fetch_max(fetch, Relaxed);
            if om >= 2 {
                let (prep, under) = (PREP_ID.get(), UNDER_ID.replace(0));
                if PREP_CHANGED.replace(false) {
                    oadd(O::Changed, 1);
                } else if prep != 0 && under != 0 {
                    oadd(O::Compared, 1);
                    if prep != under {
                        oadd(O::Differs, 1);
                    }
                }
                PREP_ID.set(0);
            }
        }
        if !hold_on() {
            return;
        }
        let cpu = (hold_mode() == 2)
            .then(|| {
                let c = thread_cycles().saturating_sub(CYCLES.get());
                tsc_hz().map(|hz| (c as f64 / hz * 1e9) as u64)
            })
            .flatten();
        TAKES.with(|t| {
            let n = t.get() + 1;
            if n >= 256 {
                HOLDS.fetch_add(u64::from(n), Relaxed);
                t.set(0);
            } else {
                t.set(n);
            }
        });
        if ns < BOUNDS_NS[0] {
            return;
        }
        let class = class_code(self.site);
        LAST_RELEASE[self.lock.min(64)].store(
            (ns / 1000).min(1 << 55) << 8 | (self.site as u64) << 5 | u64::from(class),
            Relaxed,
        );
        let parts = {
            let p = PARTS.get();
            let mut all = [0u64; NP + 1];
            all[..NP].copy_from_slice(&p);
            all[NP] = ns.saturating_sub(p.iter().sum());
            all
        };
        if ns >= BOUNDS_NS[1] {
            OVER5_N.fetch_add(1, Relaxed);
            for (a, &v) in OVER5_PARTS.iter().zip(parts.iter()) {
                a.fetch_add(v, Relaxed);
            }
            OVER5_KIND[view.map_or(0, |v| v.kind as usize).min(6)].fetch_add(1, Relaxed);
            if let Some(c) = cpu {
                OVER5_CPU_NS.fetch_add(c, Relaxed);
                OVER5_WALL_NS.fetch_add(ns, Relaxed);
                if c < ns / 2 {
                    OVER5_OFF_CPU.fetch_add(1, Relaxed);
                }
            }
        }
        for (i, &b) in BOUNDS_NS.iter().enumerate() {
            if ns >= b {
                OVER[i][self.site as usize].fetch_add(1, Relaxed);
            }
        }
        OVER_NS.fetch_add(ns, Relaxed);
        if let Some(m) = made {
            OVER_WITH_MAKE.fetch_add(1, Relaxed);
            OVER_MAKE_NS.fetch_add(m.ns, Relaxed);
        }
        LONGEST_RUN_NS.fetch_max(ns, Relaxed);
        if LONGEST_NS.fetch_max(ns, Relaxed) < ns {
            let detail = Detail {
                ns,
                site: self.site,
                class: CLASS_NAMES[class as usize],
                thread: thread_text(),
                make: made,
                parts,
                waited: self.waited,
                view,
                cpu,
                subs,
            };
            let mut g = LONGEST.lock().unwrap_or_else(|e| e.into_inner());
            if g.as_ref().is_none_or(|d| d.ns < ns) {
                *g = Some(detail);
            }
        }
    }
}

/// The calling thread's class: the submit split's sort, else the title's
/// thread sort, else inferred from the site (an index in [`CLASS_NAMES`]).
fn class_code(site: Site) -> u8 {
    match crate::reflex::split::this_class() {
        c @ 1..=5 => return c - 1,
        _ => {}
    }
    // (wcdemand: main, render, recording, submit, job, other title, unsorted.)
    let c = crate::wcdemand::thread_class();
    if c < 6 {
        return 5 + c as u8;
    }
    match site {
        Site::MakeDrain | Site::Unmake => 11,
        Site::MakeDraw => 12,
        Site::MakeWrite | Site::Apart => 13,
    }
}

/// Inside `crate::texevents` `with_registry`, until dropped (either switch on).
pub(crate) struct InRegistry;

#[inline]
pub(crate) fn in_registry() -> Option<InRegistry> {
    if !any() {
        return None;
    }
    IN_REGISTRY.set(IN_REGISTRY.get() + 1);
    Some(InRegistry)
}

impl Drop for InRegistry {
    fn drop(&mut self) {
        IN_REGISTRY.set(IN_REGISTRY.get().saturating_sub(1));
    }
}

// ---------------------------------------------------------------- makes under the lock

/// Whether `make_event_found` should time its texture ask: a switch is on,
/// this thread holds a view lock, and the texture is not made yet.
#[inline]
pub(crate) fn time_make(unmade: bool) -> bool {
    unmade && any() && DEPTH.get() > 0
}

/// A registry texture's ask under the view lock took `ns`: `here` this
/// thread made it (else it waited for another's make); `desc` and `bytes`
/// the texture's.
pub(crate) fn under_make(ns: u64, here: bool, desc: &D3D12_RESOURCE_DESC, bytes: Option<u64>) {
    if here {
        badd(B::UnderMade, 1);
        badd(B::UnderMadeNs, ns);
        UNDER_LONGEST_NS.fetch_max(ns, Relaxed);
        UNDER_RUN_LONGEST_NS.fetch_max(ns, Relaxed);
    } else {
        badd(B::UnderWaited, 1);
        badd(B::UnderWaitedNs, ns);
    }
    let m = Make {
        ns,
        here,
        width: desc.Width,
        height: desc.Height,
        depth: desc.DepthOrArraySize,
        levels: desc.MipLevels,
        format: desc.Format.0,
        bytes: bytes.unwrap_or(0),
    };
    // (More than one in a hold: the ns added, the last texture's shape.)
    let ns = MADE.get().map_or(0, |p| p.ns) + ns;
    MADE.set(Some(Make { ns, ..m }));
}

// ---------------------------------------------------------------- `1`: made ahead

/// `1`: a record was read ahead of the lock (`found`: it names a registry
/// texture not made yet).
#[inline]
pub(crate) fn peeked(found: bool) {
    badd(B::Peeks, 1);
    if found {
        badd(B::Found, 1);
    }
}

/// `1`: the texture of `hosted` (its address) was asked for ahead of the
/// lock, taking `ns`; `here`: this thread made it. Call with no lock held.
pub(crate) fn ahead(hosted: usize, ns: u64, here: bool) {
    if DEPTH.get() > 0 || IN_REGISTRY.get() > 0 {
        badd(B::AheadUnderLock, 1);
    }
    if here {
        badd(B::AheadMade, 1);
        badd(B::AheadNs, ns);
        AHEAD_LONGEST_NS.fetch_max(ns, Relaxed);
        AHEAD_RUN_LONGEST_NS.fetch_max(ns, Relaxed);
        AHEAD.set(hosted);
        AHEAD_WHY.set(0);
    } else {
        badd(B::AheadWaited, 1);
        badd(B::AheadWaitedNs, ns);
    }
}

/// The making used the texture of `hosted` (its address) for the slot.
#[inline]
pub(crate) fn used(hosted: usize) {
    let a = AHEAD.get();
    if a != 0 && a == hosted {
        AHEAD.set(0);
        badd(B::Used, 1);
    }
}

/// The making kept the slot on what it showed (1: a hold, 2: a freed slot held).
#[inline]
pub(crate) fn kept(why: u8) {
    if AHEAD.get() != 0 {
        AHEAD_WHY.set(why);
    }
}

/// Checks, at the end of a making, that a texture made ahead for it was
/// used (declared before the lock's guard, so it drops after it).
pub(crate) struct AheadCheck;

#[inline]
pub(crate) fn ahead_check() -> Option<AheadCheck> {
    before_lock().then(|| {
        AHEAD.set(0);
        AHEAD_WHY.set(0);
        AheadCheck
    })
}

impl Drop for AheadCheck {
    fn drop(&mut self) {
        if AHEAD.replace(0) == 0 {
            return;
        }
        match AHEAD_WHY.replace(0) {
            1 => badd(B::UnusedKept, 1),
            2 => badd(B::UnusedFreed, 1),
            _ => badd(B::UnusedOther, 1),
        }
    }
}

// ---------------------------------------------------------------- the line

/// A view made, as text.
fn view_text(v: Option<ViewMade>) -> String {
    let Some(v) = v else { return "none made by `make` (a registry texture, structure, null or none)".into() };
    let what = format!(
        "{} of {} format {}",
        VK_NAMES.get(v.kind as usize).copied().unwrap_or("?"),
        SRC_NAMES.get(v.source as usize).copied().unwrap_or("?"),
        v.format
    );
    if v.dimension == 1 || v.height == 0 {
        format!("{what}, {:.2} MB buffer", v.width as f64 / 1048576.0)
    } else {
        format!("{what}, dimension {} {}x{}x{}", v.dimension, v.width, v.height, v.depth)
    }
}

/// Hold parts as text (ms each, those not 0).
fn parts_text(p: &[u64; NP + 1]) -> String {
    let parts: Vec<String> = (0..=NP)
        .filter(|&i| p[i] >= 1_000)
        .map(|i| format!("{} {:.3} ms", PART_NAMES[i], p[i] as f64 / 1e6))
        .collect();
    if parts.is_empty() { "none over 1 us".into() } else { parts.join(", ") }
}

static LINE_FRAME: AtomicU64 = AtomicU64::new(0);
static LINE_AT: Mutex<Option<Instant>> = Mutex::new(None);

fn line(exit: bool) {
    let now = Instant::now();
    let secs = {
        let mut g = LINE_AT.lock().unwrap_or_else(|e| e.into_inner());
        let s = now.duration_since(g.unwrap_or_else(epoch)).as_secs_f64();
        *g = Some(now);
        s
    };
    let frame = crate::frame::current();
    let frames = frame.saturating_sub(LINE_FRAME.swap(frame, Relaxed)).max(1);
    let when = if exit { "at exit, since the last line" } else { "the last 5 s" };
    let ms = |ns: u64| ns as f64 / 1e6;
    if hold_on() {
        let holds = HOLDS.swap(0, Relaxed);
        let over: [[u64; SITES]; 4] = OVER.each_ref().map(|r| r.each_ref().map(|a| a.swap(0, Relaxed)));
        let over_ns = OVER_NS.swap(0, Relaxed);
        let with_make = OVER_WITH_MAKE.swap(0, Relaxed);
        let make_ns = OVER_MAKE_NS.swap(0, Relaxed);
        LONGEST_NS.store(0, Relaxed);
        let longest = LONGEST.lock().unwrap_or_else(|e| e.into_inner()).take();
        let by_site = |row: &[u64; SITES]| -> String {
            let parts: Vec<String> =
                (0..SITES).filter(|&s| row[s] > 0).map(|s| format!("{} {}", SITE_NAMES[s], row[s])).collect();
            if parts.is_empty() { "none".into() } else { parts.join(", ") }
        };
        let total = |row: &[u64; SITES]| row.iter().sum::<u64>();
        let longest_text = match &longest {
            None => "no hold over 1 ms".to_string(),
            Some(d) => format!(
                "{:.3} ms at {} on {} (thread {}; its own take waited {:.3} ms); {}; parts: {}; fetch parts: {}; view: {}; {}",
                ms(d.ns),
                SITE_NAMES[d.site as usize],
                d.class,
                d.thread,
                ms(d.waited),
                match d.cpu {
                    Some(c) => format!("CPU time of the thread in it {:.3} ms ({:.0} %)", ms(c), c as f64 * 100.0 / d.ns.max(1) as f64),
                    None => "CPU time not read (LARP_VIEW_HOLD=cpu)".to_string(),
                },
                parts_text(&d.parts),
                subs_text(&d.subs),
                view_text(d.view),
                match d.make {
                    None => "no registry texture made in it (0.000 ms)".to_string(),
                    Some(m) => format!(
                        "{:.3} ms of it {} a registry texture {}x{}x{} {} levels format {} {:.2} MB",
                        ms(m.ns),
                        if m.here { "making" } else { "waiting for another thread's make of" },
                        m.width,
                        m.height,
                        m.depth,
                        m.levels,
                        m.format,
                        m.bytes as f64 / 1048576.0
                    ),
                }
            ),
        };
        tracing::info!(
            "view hold (LARP_VIEW_HOLD) {when} ({secs:.1} s, {frames} frames): {holds} holds (counted per thread in steps \
             of 256); over 1 ms {} ({}), over 5 ms {} ({}), over 20 ms {} ({}), over 100 ms {} ({}); held in holds over \
             1 ms {:.3} ms, of them {} with a registry texture made or waited for, {:.3} ms of that; LONGEST {}",
            total(&over[0]),
            by_site(&over[0]),
            total(&over[1]),
            by_site(&over[1]),
            total(&over[2]),
            by_site(&over[2]),
            total(&over[3]),
            by_site(&over[3]),
            ms(over_ns),
            with_make,
            ms(make_ns),
            longest_text,
        );
        // Holds over 5 ms by part; waits over 5 ms and the longest wait.
        let n5 = OVER5_N.swap(0, Relaxed);
        let parts5: [u64; NP + 1] = OVER5_PARTS.each_ref().map(|a| a.swap(0, Relaxed));
        let w5: [u64; SITES] = WAITS5.each_ref().map(|a| a.swap(0, Relaxed));
        let w100: [u64; SITES] = WAITS100.each_ref().map(|a| a.swap(0, Relaxed));
        WAIT_LONGEST_NS.store(0, Relaxed);
        let wait = WAIT_LONGEST.lock().unwrap_or_else(|e| e.into_inner()).take();
        let wait_text = match &wait {
            None => "no wait over 5 ms".to_string(),
            Some(w) => format!(
                "{:.3} ms by {} on {} (thread {}) for {}; {}",
                ms(w.ns),
                SITE_NAMES[w.site as usize],
                CLASS_NAMES.get(w.class as usize).copied().unwrap_or("?"),
                w.thread,
                if w.lock >= 64 { "the whole lock".to_string() } else { format!("stripe {}", w.lock) },
                release_text(w.behind),
            ),
        };
        let kinds5: [u64; 7] = OVER5_KIND.each_ref().map(|a| a.swap(0, Relaxed));
        let kinds_text: Vec<String> =
            (0..7).filter(|&k| kinds5[k] > 0).map(|k| format!("{} {}", VK_NAMES[k], kinds5[k])).collect();
        let (cpu5, wall5, off5) =
            (OVER5_CPU_NS.swap(0, Relaxed), OVER5_WALL_NS.swap(0, Relaxed), OVER5_OFF_CPU.swap(0, Relaxed));
        let cpu_text = if hold_mode() == 2 {
            format!(
                "on the CPU {:.3} of {:.3} ms ({:.0} %), {off5} of them under half on the CPU (a wait or preemption)",
                ms(cpu5),
                ms(wall5),
                cpu5 as f64 * 100.0 / wall5.max(1) as f64
            )
        } else {
            "CPU time not read (LARP_VIEW_HOLD=cpu)".to_string()
        };
        tracing::info!(
            "view hold (LARP_VIEW_HOLD) {when}: holds over 5 ms {n5}, by the view made: {}; {cpu_text}; their time by \
             part: {}; WAITS for the take over 5 ms {} ({}), over 100 ms {} ({}); LONGEST WAIT {}",
            if kinds_text.is_empty() { "none".to_string() } else { kinds_text.join(", ") },
            parts_text(&parts5),
            total(&w5),
            by_site(&w5),
            total(&w100),
            by_site(&w100),
            wait_text,
        );
        fetch_line(when);
        if exit {
            tracing::info!(
                "view hold (LARP_VIEW_HOLD): summary at exit: the longest hold of the run {:.3} ms",
                ms(LONGEST_RUN_NS.load(Relaxed))
            );
        }
    }
    let m = before_mode();
    if m != 0 {
        let c: [u64; BN] = if exit {
            BC_TOTAL.each_ref().map(|a| a.load(Relaxed))
        } else {
            BC.each_ref().map(|a| a.swap(0, Relaxed))
        };
        let under_long = UNDER_LONGEST_NS.swap(0, Relaxed);
        let ahead_long = AHEAD_LONGEST_NS.swap(0, Relaxed);
        let (under_long, ahead_long) = if exit {
            (UNDER_RUN_LONGEST_NS.load(Relaxed).max(under_long), AHEAD_RUN_LONGEST_NS.load(Relaxed).max(ahead_long))
        } else {
            (under_long, ahead_long)
        };
        let g = |b: B| c[b as usize];
        let what = if exit { "at exit, the whole run" } else { when };
        if m == 1 {
            tracing::info!(
                "tex before lock (LARP_TEX_BEFORE_LOCK=report) {what}: makings that made a registry texture under the \
                 view lock (would be moved by =1) {} taking {:.3} ms, longest {:.3} ms; makings that waited under the \
                 lock for another thread's make of it {} taking {:.3} ms; view lock taken while holding the registry \
                 {} (must be zero)",
                g(B::UnderMade),
                ms(g(B::UnderMadeNs)),
                ms(under_long),
                g(B::UnderWaited),
                ms(g(B::UnderWaitedNs)),
                g(B::Inversion),
            );
        } else {
            tracing::info!(
                "tex before lock (LARP_TEX_BEFORE_LOCK=1) {what}: records read ahead {}, registry textures found unmade \
                 {}; made ahead (no lock held) {} taking {:.3} ms, longest {:.3} ms; found being made by another {} \
                 waiting {:.3} ms; made ahead and used by the making {}; unused: a hold kept the old texture (the \
                 drain uses it) {}, a freed slot held {}, other {} (must be zero); still made under the lock {} taking \
                 {:.3} ms (must be zero; a record written between the read ahead and the lock can make one), waited \
                 under the lock for another's make {} taking {:.3} ms; made ahead under a view lock or the registry {} \
                 (must be zero); view lock taken while holding the registry {} (must be zero)",
                g(B::Peeks),
                g(B::Found),
                g(B::AheadMade),
                ms(g(B::AheadNs)),
                ms(ahead_long),
                g(B::AheadWaited),
                ms(g(B::AheadWaitedNs)),
                g(B::Used),
                g(B::UnusedKept),
                g(B::UnusedFreed),
                g(B::UnusedOther),
                g(B::UnderMade),
                ms(g(B::UnderMadeNs)),
                g(B::UnderWaited),
                ms(g(B::UnderWaitedNs)),
                g(B::AheadUnderLock),
                g(B::Inversion),
            );
        }
    }
    let om = outside_mode();
    if om != 0 {
        let c: [u64; ON] = if exit {
            OC_TOTAL.each_ref().map(|a| a.load(Relaxed))
        } else {
            OC.each_ref().map(|a| a.swap(0, Relaxed))
        };
        let g = |o: O| c[o as usize];
        let under_long = OUT_LONGEST_UNDER.swap(0, Relaxed);
        let ahead_long = OUT_LONGEST_AHEAD.swap(0, Relaxed);
        // At exit: the run's own maxima (counts are run totals already).
        let (under_long, ahead_long) = if exit {
            (
                OUT_RUN_LONGEST_UNDER.load(Relaxed).max(under_long),
                OUT_RUN_LONGEST_AHEAD.load(Relaxed).max(ahead_long),
            )
        } else {
            (under_long, ahead_long)
        };
        let what = if exit { "at exit, the whole run (longest = run maximum)" } else { when };
        let inversions = BC_TOTAL[B::Inversion as usize].load(Relaxed);
        if om == 1 {
            tracing::info!(
                "view outside lock (LARP_VIEW_OUTSIDE_LOCK=report) {what}: resource fetch under the view lock {:.3} ms \
                 in all; makings whose fetch took 1 ms+ (would be moved by =1) {} taking {:.3} ms, longest {:.3} ms",
                ms(g(O::UnderNs)),
                g(O::UnderSlow),
                ms(g(O::UnderSlowNs)),
                ms(under_long),
            );
        } else {
            tracing::info!(
                "view outside lock (LARP_VIEW_OUTSIDE_LOCK={}) {what}: fetched ahead (no lock held) {} taking {:.3} ms, \
                 of 1 ms+ {} taking {:.3} ms, longest {:.3} ms; records skipped (slot shows them) {}; under the lock: \
                 fetch {:.3} ms in all, of 1 ms+ {} taking {:.3} ms, longest {:.3} ms (should be near 0); record changed \
                 between the read ahead and the lock {} (made from the new one); compared {}, the making's resource \
                 differs from the one fetched ahead {} (must be zero); fetched ahead under a view lock or the registry {} \
                 (must be zero); view lock taken while holding the registry {} in the run (must be zero); fetches \
                 ahead that made a copy {} / found it made {}, their table-lock waits {:.3} ms; records skipped as \
                 fetched ahead by this thread lately (LARP_VIEW_OUTSIDE_LOCK_SEEN, {}) {} (hot counts added per \
                 thread in steps of 256)",
                if om == 2 { "verify" } else { "1" },
                g(O::Ahead),
                ms(g(O::AheadNs)),
                g(O::AheadSlow),
                ms(g(O::AheadSlowNs)),
                ms(ahead_long),
                g(O::Skipped),
                ms(g(O::UnderNs)),
                g(O::UnderSlow),
                ms(g(O::UnderSlowNs)),
                ms(under_long),
                g(O::Changed),
                g(O::Compared),
                g(O::Differs),
                g(O::AheadUnderLock),
                inversions,
                g(O::AheadMadeNew),
                g(O::AheadFoundMade),
                ms(g(O::AheadTableWaitNs)),
                if seen_on() { "on" } else { "off" },
                g(O::SeenSkip),
            );
        }
    }
}
