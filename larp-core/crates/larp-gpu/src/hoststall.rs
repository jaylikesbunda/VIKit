//! `LARP_HOST_STALL=report`: the host calls of the layer that make or
//! destroy kernel objects, timed one by one (report only; no behaviour
//! change; off by default, then one cached load per hook).
//!
//! Why (RESEARCH-SUBMIT-STALL-6DEC.md, sections 3.2 and 4): the 100-420 ms
//! frames are a recording thread off the processor inside the first-use
//! making of a small title buffer's host copy, and the reaper stalls 50-279
//! ms in plain releases beside about half of them. What the blocked call
//! waits on is not named. This names it: for every timed call of 20 ms or
//! more, at once (rate-limited), its kind, size, thread class, wall time
//! against the thread's processor time, how many other creations and
//! releases were in flight when it began and how many finished during it,
//! and a memory snapshot at its end (both video-memory segments' use and
//! budget, free RAM, commit charge, the process's page faults across the
//! call).
//!
//! Hooks (by function, as lines move): `Host::shared_buffer` (creation and
//! map timed apart), `Host::card_mapped_buffer_as`, `Host::uav_buffer`,
//! `Host::uav_buffer_in_heap` (the heap), `Host::uav_buffer_from` (placed),
//! `Host::upload_buffer`, `crate::heaps` `take` (a heap) and `buffer`
//! (placed), `crate::renderopt` `reaper` (each release of a slice, in place
//! of the slice), `crate::host` `retire` / `retire_reaped` / `bury` (drops
//! where they are, timed as one batch), `crate::shadow` `lost` (a copy made
//! and dropped), `crate::copyslab` heaps (the standing heaps' makes, off the
//! frame).
//!
//! Lines: one at once per call of 20 ms+ (at most [`SAID_MOST`] a window,
//! the rest counted); every 5 s with the frame-rate line, counts and ms by
//! kind, how many over 5 / 20 / 100 ms by kind, makes by thread class, the
//! three longest, copies lost; at exit, the run's. frames.csv: five columns
//! at the end of every row, in this order: `host_make_n, host_make_ms,
//! host_make_long_ms, host_release_long_ms, copy_lost_n` ([`HEADER`]).
//!
//! Cost: two clock reads and two thread-cycle reads a call (a cycle read
//! is a system call, under a microsecond); a page-fault read a call for
//! makes and lost copies (the reaper's releases take the count once a slice
//! of 256; drops where retired are not read); the
//! snapshot only on calls of 20 ms+. The reaper releases about 3,000
//! objects a frame: about 1 ms a frame of the reaper's own thread time.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

/// Whether the report is on (`LARP_HOST_STALL=report`, or `1`).
#[inline(always)]
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = std::env::var("LARP_HOST_STALL").is_ok_and(|v| matches!(v.trim(), "report" | "1"));
        if on {
            tracing::info!(
                "LARP_HOST_STALL=report: host create and release calls timed (report only); a line at once for each of \
                 20 ms+, one every 5 s, one at exit, and columns {} at the end of frames.csv",
                HEADER.trim_start_matches(',')
            );
        }
        on
    })
}

/// What a timed call does.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub(crate) enum Kind {
    /// `Host::shared_buffer`: a committed buffer in the PC's memory.
    SharedCreate = 0,
    /// Its map.
    SharedMap = 1,
    /// `Host::card_mapped_buffer_as`: committed in the card's memory, mapped.
    CardMapped = 2,
    /// `Host::uav_buffer`: committed in the card's memory.
    CardBuffer = 3,
    /// `Host::uav_buffer_in_heap`: a heap of its own in the card's memory.
    CardHeap = 4,
    /// `Host::uav_buffer_from`: a buffer placed in such a heap.
    CardPlaced = 5,
    /// `Host::upload_buffer`: upload memory (a first upload's, a list's).
    Upload = 6,
    /// `crate::heaps`: a heap of placed buffers (128 MiB).
    PiecesHeap = 7,
    /// `crate::heaps`: a buffer placed in one.
    PiecesPlaced = 8,
    /// The reaper: one release of a slice.
    ReaperRelease = 9,
    /// `retire` / `retire_reaped` / `bury`: what is dropped where it is, as
    /// one batch.
    InlineDrop = 10,
    /// `crate::shadow` `lost`: a copy made and not stored, dropped.
    CopyLost = 11,
    /// `crate::copyslab`: a standing heap and its pieces (off the frame).
    SlabHeap = 12,
}

const KINDS: usize = 13;
const KIND_NAMES: [&str; KINDS] = [
    "PC-memory committed buffer",
    "its map",
    "card-memory mapped buffer",
    "card-memory committed buffer",
    "card heap of its own",
    "card buffer placed in it",
    "upload memory",
    "heap of placed buffers",
    "buffer placed in one",
    "reaper release",
    "drop where retired (batch)",
    "copy made and lost (drop)",
    "copy slabs' standing heap",
];

impl Kind {
    fn release(self) -> bool {
        matches!(self, Kind::ReaperRelease | Kind::InlineDrop | Kind::CopyLost)
    }
}

/// Thread classes.
const CLASS_NAMES: [&str; 8] =
    ["recording", "render", "submit", "reaper", "copy-slab worker", "other title", "other", "buffer-ahead worker"];
const C_RECORDING: u8 = 0;
const C_RENDER: u8 = 1;
const C_SUBMIT: u8 = 2;
pub(crate) const C_REAPER: u8 = 3;
pub(crate) const C_SLAB_WORKER: u8 = 4;
const C_OTHER_TITLE: u8 = 5;
const C_OTHER: u8 = 6;
pub(crate) const C_AHEAD_WORKER: u8 = 7;
const CLASSES: usize = 8;

thread_local! {
    /// A role this thread said it has ([`set_role`]); `u8::MAX` none.
    static ROLE: Cell<u8> = const { Cell::new(u8::MAX) };
    /// The reaper: the page-fault count at the start of its slice.
    static SLICE_FAULTS: Cell<Option<u64>> = const { Cell::new(None) };
    /// The class a frame-path hook saw this thread in ([`seen`]); `u8::MAX`
    /// none. Kept without `LARP_SUBMIT_SPLIT`.
    static SEEN: Cell<u8> = const { Cell::new(u8::MAX) };
}

/// Frame-path hooks (`crate::reflex::split` `rec`, `execute`,
/// `frame_posted`, `layer_thread`): the calling thread records (`0`),
/// renders (`1`), submits (`2`) or is the layer's (`6`). One thread-local
/// write while on; first word wins, so a recording thread that also
/// submits stays recording.
#[inline]
pub(crate) fn seen(class: u8) {
    if SEEN.get() == u8::MAX && (on() || crate::copyslab::card_counting()) {
        SEEN.set(class);
    }
}

/// Whether the calling thread is `crate::bufahead`'s worker.
pub(crate) fn ahead_worker() -> bool {
    ROLE.get() == C_AHEAD_WORKER
}

/// Whether the calling thread records, renders or submits the title's
/// frames (by [`seen`], `LARP_SUBMIT_SPLIT` or the trampoline's sort).
pub(crate) fn frame_thread() -> bool {
    matches!(class_now(), C_RECORDING | C_RENDER | C_SUBMIT)
}

/// The calling thread is the reaper or the slab worker (`C_*`).
pub(crate) fn set_role(class: u8) {
    ROLE.set(class);
}

fn class_now() -> u8 {
    let r = ROLE.get();
    if r != u8::MAX {
        return r;
    }
    let s = SEEN.get();
    if s != u8::MAX {
        return s;
    }
    match crate::reflex::split::this_class() {
        3 => return C_RECORDING,
        4 => return C_RENDER,
        5 => return C_SUBMIT,
        1 => return C_OTHER_TITLE,
        2 => return C_OTHER,
        _ => {}
    }
    match crate::wcdemand::thread_class() {
        1 => C_RENDER,
        2 => C_RECORDING,
        3 => C_SUBMIT,
        0 | 4 | 5 => C_OTHER_TITLE,
        _ => C_OTHER,
    }
}

// ------------------------------------------------------------ system reads

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: *mut std::ffi::c_void, cycles: *mut u64) -> i32;
    fn GetCurrentThread() -> *mut std::ffi::c_void;
}

fn thread_cycles() -> u64 {
    let mut c = 0u64;
    // SAFETY: the calling thread's pseudo handle and a local out value.
    if unsafe { QueryThreadCycleTime(GetCurrentThread(), &mut c) } == 0 { 0 } else { c }
}

/// The TSC's rate (`QueryThreadCycleTime` counts at it); `None` for the
/// first half second after the first ask.
fn tsc_hz() -> Option<f64> {
    #[allow(unused_unsafe)]
    // SAFETY: reads the time stamp counter.
    let tsc = || unsafe { core::arch::x86_64::_rdtsc() };
    static START: OnceLock<(u64, Instant)> = OnceLock::new();
    let (first, at) = *START.get_or_init(|| (tsc(), Instant::now()));
    let seconds = at.elapsed().as_secs_f64();
    (seconds >= 0.5).then(|| tsc().saturating_sub(first) as f64 / seconds)
}

fn page_faults() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let mut c = PROCESS_MEMORY_COUNTERS { cb: size_of::<PROCESS_MEMORY_COUNTERS>() as u32, ..Default::default() };
    // SAFETY: our own process and a sized structure.
    unsafe { K32GetProcessMemoryInfo(GetCurrentProcess(), &mut c, c.cb) };
    u64::from(c.PageFaultCount)
}

/// Free physical RAM, commit charge and commit limit, in bytes.
fn system_memory() -> (u64, u64, u64) {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return (0, 0, 0);
    }
    (m.ullAvailPhys, m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile), m.ullTotalPageFile)
}

// ------------------------------------------------------------ counters

/// Creations and releases under way now (all threads).
static IN_MAKE: AtomicU32 = AtomicU32::new(0);
static IN_RELEASE: AtomicU32 = AtomicU32::new(0);
/// Timed calls finished since the start.
static DONE: AtomicU64 = AtomicU64::new(0);

/// Per kind: calls, ns, over 5 / 20 / 100 ms; in the window and the run.
const K_N: usize = 0;
const K_NS: usize = 1;
const K_5: usize = 2;
const K_20: usize = 3;
const K_100: usize = 4;
const KS: usize = 5;
static WINDOW: [[AtomicU64; KS]; KINDS] = [const { [const { AtomicU64::new(0) }; KS] }; KINDS];
static RUN: [[AtomicU64; KS]; KINDS] = [const { [const { AtomicU64::new(0) }; KS] }; KINDS];
/// Makes (not releases) by thread class: calls, ns; window and run.
static CLASS_WINDOW: [[AtomicU64; 2]; CLASSES] = [const { [const { AtomicU64::new(0) }; 2] }; CLASSES];
static CLASS_RUN: [[AtomicU64; 2]; CLASSES] = [const { [const { AtomicU64::new(0) }; 2] }; CLASSES];
/// Copies lost (`crate::shadow` `lost`): this frame, the window, the run.
static LOST: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// This frame: makes, make ns, longest make ns, longest release ns.
static FRAME: [AtomicU64; 4] = [const { AtomicU64::new(0) }; 4];
/// Calls of 20 ms+ said and not said, in the window; the run's 20 ms+.
static SAID: AtomicU32 = AtomicU32::new(0);
static UNSAID: AtomicU64 = AtomicU64::new(0);
static LONG_RUN: AtomicU64 = AtomicU64::new(0);
/// At most this many calls of 20 ms+ are said at once in a window.
const SAID_MOST: u32 = 40;

/// A long call, for the three longest.
#[derive(Clone)]
struct Long {
    ns: u64,
    cpu_ns: Option<u64>,
    kind: Kind,
    size: u64,
    class: u8,
}
static LONGEST: Mutex<Vec<Long>> = Mutex::new(Vec::new());
static LONGEST_RUN: Mutex<Vec<Long>> = Mutex::new(Vec::new());
/// The third-longest ns of the window (a call shorter skips the lock).
static THIRD: AtomicU64 = AtomicU64::new(0);

fn keep_longest(list: &Mutex<Vec<Long>>, l: &Long) -> u64 {
    let mut v = list.lock().unwrap_or_else(|e| e.into_inner());
    v.push(l.clone());
    v.sort_unstable_by(|a, b| b.ns.cmp(&a.ns));
    v.truncate(3);
    if v.len() == 3 { v[2].ns } else { 0 }
}

/// A timed call; ends when dropped.
pub(crate) struct Timed {
    kind: Kind,
    size: u64,
    began: Instant,
    cycles: u64,
    faults: Option<u64>,
    others_make: u32,
    others_release: u32,
    done_at: u64,
}

/// Begins timing a call of `kind` on `size` bytes; `None` with the switch
/// off (one cached load).
#[inline]
pub(crate) fn begin(kind: Kind, size: u64) -> Option<Timed> {
    if !on() {
        return None;
    }
    let release = kind.release();
    let (others_make, others_release) = if release {
        (IN_MAKE.load(Relaxed), IN_RELEASE.fetch_add(1, Relaxed))
    } else {
        (IN_MAKE.fetch_add(1, Relaxed), IN_RELEASE.load(Relaxed))
    };
    // Page faults: read a call for makes and lost copies; the reaper's
    // releases take their slice's count; drops where retired are not read
    // (many and short; their line says "not read").
    let faults = match kind {
        Kind::ReaperRelease => SLICE_FAULTS.get(),
        Kind::InlineDrop => None,
        _ => Some(page_faults()),
    };
    Some(Timed {
        kind,
        size,
        began: Instant::now(),
        cycles: thread_cycles(),
        faults,
        others_make,
        others_release,
        done_at: DONE.load(Relaxed),
    })
}

/// The reaper: a slice of releases begins (the page-fault count its
/// releases are read against).
pub(crate) fn reaper_slice() {
    if on() {
        SLICE_FAULTS.set(Some(page_faults()));
    }
}

/// A copy made and dropped by `crate::shadow` `lost` (counted whether or
/// not the drop is timed).
#[inline]
pub(crate) fn copy_lost() {
    if on() {
        for c in &LOST {
            c.fetch_add(1, Relaxed);
        }
    }
}

impl Drop for Timed {
    fn drop(&mut self) {
        let ns = self.began.elapsed().as_nanos() as u64;
        let cycles = thread_cycles().saturating_sub(self.cycles);
        let release = self.kind.release();
        if release {
            IN_RELEASE.fetch_sub(1, Relaxed);
        } else {
            IN_MAKE.fetch_sub(1, Relaxed);
        }
        let done_now = DONE.fetch_add(1, Relaxed);
        let k = self.kind as usize;
        let add = |i: usize, n: u64| {
            WINDOW[k][i].fetch_add(n, Relaxed);
            RUN[k][i].fetch_add(n, Relaxed);
        };
        add(K_N, 1);
        add(K_NS, ns);
        if ns >= 5_000_000 {
            add(K_5, 1);
        }
        if ns >= 20_000_000 {
            add(K_20, 1);
        }
        if ns >= 100_000_000 {
            add(K_100, 1);
        }
        let class = class_now();
        if release {
            FRAME[3].fetch_max(ns, Relaxed);
        } else {
            FRAME[0].fetch_add(1, Relaxed);
            FRAME[1].fetch_add(ns, Relaxed);
            FRAME[2].fetch_max(ns, Relaxed);
            for c in [&CLASS_WINDOW, &CLASS_RUN] {
                c[class as usize][0].fetch_add(1, Relaxed);
                c[class as usize][1].fetch_add(ns, Relaxed);
            }
        }
        if ns < 1_000_000 {
            return;
        }
        let cpu_ns = tsc_hz().map(|hz| (cycles as f64 * 1e9 / hz) as u64);
        let long = Long { ns, cpu_ns, kind: self.kind, size: self.size, class };
        if ns > THIRD.load(Relaxed) {
            THIRD.store(keep_longest(&LONGEST, &long), Relaxed);
        }
        if ns < 20_000_000 {
            return;
        }
        LONG_RUN.fetch_max(ns, Relaxed);
        keep_longest(&LONGEST_RUN, &long);
        if SAID.fetch_add(1, Relaxed) >= SAID_MOST {
            UNSAID.fetch_add(1, Relaxed);
            return;
        }
        // The snapshot at its end.
        let faults = self.faults.map(|f| page_faults().saturating_sub(f));
        let (free, commit, limit) = system_memory();
        let video = crate::host::host().and_then(|h| h.video_memory_groups());
        let mb = |b: u64| b >> 20;
        let video_text = match video {
            Some([own, shared]) => format!(
                "card memory in use {} MB of a budget of {} MB ({}), PC memory shared with the card in use {} MB of {} MB",
                mb(own[1]),
                mb(own[0]),
                if own[1] > own[0] { "OVER the budget" } else { "under the budget" },
                mb(shared[1]),
                mb(shared[0])
            ),
            None => "video memory not read".to_string(),
        };
        let cpu_text = match cpu_ns {
            Some(c) => format!("{:.3} ms on the processor ({:.0} %)", c as f64 / 1e6, c as f64 * 100.0 / ns as f64),
            None => "processor time not read yet (first half second)".to_string(),
        };
        let thread = std::thread::current();
        tracing::info!(
            "host stall (LARP_HOST_STALL): {} of {:.1} KiB took {:.3} ms on a {} thread ({}, id {:?}); {}; when it began \
             {} other creations and {} other releases were under way, {} timed calls finished during it; at its end: {}; \
             free RAM {} MB, commit charge {} MB of a limit of {} MB; page faults of the process across it {}",
            KIND_NAMES[k],
            self.size as f64 / 1024.0,
            ns as f64 / 1e6,
            CLASS_NAMES[class as usize],
            thread.name().unwrap_or("unnamed"),
            thread.id(),
            cpu_text,
            self.others_make,
            self.others_release,
            done_now.saturating_sub(self.done_at),
            video_text,
            mb(free),
            mb(commit),
            mb(limit),
            match faults {
                Some(f) if self.kind == Kind::ReaperRelease => format!("{f} (since its reaper slice began)"),
                Some(f) => f.to_string(),
                None => "not read".to_string(),
            },
        );
    }
}

// ------------------------------------------------------------ frames.csv

/// The columns at the end of each frames.csv row, in this order.
pub(crate) const HEADER: &str = ",host_make_n,host_make_ms,host_make_long_ms,host_release_long_ms,copy_lost_n";
pub(crate) const COLUMNS: usize = 5;
static LAST: [AtomicU32; COLUMNS] = [const { AtomicU32::new(0) }; COLUMNS];

/// At each present, before frames.csv takes its row.
pub(crate) fn frame() {
    if !on() {
        return;
    }
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    AT_EXIT.call_once(|| crate::stall::on_exit(at_exit));
    let f: [u64; 4] = std::array::from_fn(|i| FRAME[i].swap(0, Relaxed));
    let lost = LOST[0].swap(0, Relaxed);
    let v = [f[0] as f32, f[1] as f32 / 1e6, f[2] as f32 / 1e6, f[3] as f32 / 1e6, lost as f32];
    for (slot, value) in LAST.iter().zip(v) {
        slot.store(value.to_bits(), Relaxed);
    }
}

/// The last present's columns ([`HEADER`]); `None` with the switch off.
pub(crate) fn columns() -> Option<[f32; COLUMNS]> {
    on().then(|| std::array::from_fn(|i| f32::from_bits(LAST[i].load(Relaxed))))
}

// ------------------------------------------------------------ lines

fn longest_text(v: &[Long]) -> String {
    if v.is_empty() {
        return "none of 1 ms+".into();
    }
    v.iter()
        .map(|l| {
            format!(
                "{:.3} ms {} {:.1} KiB on {}{}",
                l.ns as f64 / 1e6,
                KIND_NAMES[l.kind as usize],
                l.size as f64 / 1024.0,
                CLASS_NAMES[l.class as usize],
                match l.cpu_ns {
                    Some(c) => format!(" (processor {:.0} %)", c as f64 * 100.0 / l.ns.max(1) as f64),
                    None => String::new(),
                }
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

fn line(what: &str, k: &[[u64; KS]; KINDS], c: &[[u64; 2]; CLASSES], lost: u64, longest: &[Long], extra: &str) {
    let kinds: Vec<String> = (0..KINDS)
        .filter(|&i| k[i][K_N] > 0)
        .map(|i| {
            format!(
                "{} {} ({:.1} ms; over 5 / 20 / 100 ms: {} / {} / {})",
                KIND_NAMES[i],
                k[i][K_N],
                k[i][K_NS] as f64 / 1e6,
                k[i][K_5],
                k[i][K_20],
                k[i][K_100]
            )
        })
        .collect();
    let classes: Vec<String> = (0..CLASSES)
        .filter(|&i| c[i][0] > 0)
        .map(|i| format!("{} {} ({:.1} ms)", CLASS_NAMES[i], c[i][0], c[i][1] as f64 / 1e6))
        .collect();
    tracing::info!(
        "host stall (LARP_HOST_STALL) {what}: by kind: {}; makes by thread class: {}; copies made and lost {lost}; \
         longest: {}{extra}",
        if kinds.is_empty() { "none".to_string() } else { kinds.join(", ") },
        if classes.is_empty() { "none".to_string() } else { classes.join(", ") },
        longest_text(longest),
    );
}

/// Every 5 s with the frame-rate line.
pub(crate) fn report() {
    if !on() {
        return;
    }
    let k: [[u64; KS]; KINDS] = std::array::from_fn(|i| std::array::from_fn(|j| WINDOW[i][j].swap(0, Relaxed)));
    let c: [[u64; 2]; CLASSES] = std::array::from_fn(|i| std::array::from_fn(|j| CLASS_WINDOW[i][j].swap(0, Relaxed)));
    let lost = LOST[1].swap(0, Relaxed);
    let longest = std::mem::take(&mut *LONGEST.lock().unwrap_or_else(|e| e.into_inner()));
    THIRD.store(0, Relaxed);
    SAID.store(0, Relaxed);
    let unsaid = UNSAID.swap(0, Relaxed);
    let extra = if unsaid > 0 { format!("; {unsaid} calls of 20 ms+ not said one by one (over {SAID_MOST})") } else { String::new() };
    line("the last 5 s", &k, &c, lost, &longest, &extra);
}

fn at_exit() {
    static DONE_ONCE: AtomicBool = AtomicBool::new(false);
    if DONE_ONCE.swap(true, Relaxed) {
        return;
    }
    let k: [[u64; KS]; KINDS] = std::array::from_fn(|i| std::array::from_fn(|j| RUN[i][j].load(Relaxed)));
    let c: [[u64; 2]; CLASSES] = std::array::from_fn(|i| std::array::from_fn(|j| CLASS_RUN[i][j].load(Relaxed)));
    let longest = LONGEST_RUN.lock().unwrap_or_else(|e| e.into_inner()).clone();
    line(
        "summary at exit, the whole run",
        &k,
        &c,
        LOST[2].load(Relaxed),
        &longest,
        &format!("; the run's longest call of 20 ms+ {:.3} ms", LONG_RUN.load(Relaxed) as f64 / 1e6),
    );
}
