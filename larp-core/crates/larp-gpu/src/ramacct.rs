//! `LARP_RAM_ACCOUNT=report|walk`: who holds the process's committed memory.
//!
//! Why (RESEARCH-RAM-28GB-6DEC.md, sections 5.3 and 7): in long play the
//! process's private memory climbs 23.6 -> 31.2 GB and free RAM runs out;
//! about 5 GB of it is a host side no line of a release build names. This
//! splits it once every 30 s and once at exit, at INFO so a release build
//! prints it, and leaves an "unnamed" remainder.
//!
//! Report only; off by default (then one cached load a second, in
//! `crate::hostmem::second`, and one in the title's default allocations).
//!
//! NO LOCK A FRAME THREAD CAN WANT. The first build read every process heap
//! with `HeapSummary`, which walks the heap's entries under its lock: 3.4 to
//! 5.9 s a heap in flight F0-clean-4laps (its lines' "slowest summary"), and
//! a 6-7 s frame every pass. Now neither mode calls `HeapSummary`,
//! `HeapWalk` or `HeapLock`, nor any lock of the layer's (no snapshot pool,
//! free allocators, mip handles or D3D12 Memory Allocator figures): only
//! atomics, the process's and the system's counters, DXGI's query, and
//! `VirtualQuery` (the kernel's address-space lock, shared, for one call at
//! a time). The title's reservation table is read (its read lock, a copy)
//! only when its count of reservations changed. The pass runs at the lowest
//! thread priority in slices of [`SLICE`] queries with a 0.5 ms sleep
//! between, and prints its wall time, its longest slice (the longest single
//! hold of anything) and the longest frame that overlapped it (the gap
//! between two presents seen from the pass: MUST BE SMALL, about a frame).
//!
//! The line, MB (2^20 bytes): the process (private, working set and its
//! private and shared parts, page faults since the last line); the system
//! (free RAM, commit charge and limit); the card's own memory in use (the
//! system charges it to the process's commit, no RAM behind it) and the PC
//! memory shared with the card (D3D12 memory in the PC); from one sliced
//! `VirtualQuery` pass over the whole address space: the title's memory
//! committed private (write-combined heap, streaming arena, the other
//! reservations), the counters of both pools, mapped bytes, images, and the
//! rest of the private memory (heaps, the layer's, the runtime's and the
//! driver's allocations) split into write-combined and others by region
//! size; texture pages given up; the title's default allocations alive
//! (count, bytes: they are in the process heap); shader containers and
//! translations (atomics); the driver's shader-cache views
//! (`crate::drivercache`, when that switch looked); and
//! `UNNAMED = private - card own use - PC shared use - title committed
//! private` (the host side: heaps, the layer, the runtime, the driver).
//!
//! `walk` adds, every 60 s, the same kind of sliced pass with allocations
//! grouped: heaps' first segments (`GetProcessHeaps`: the process's heap
//! list's lock, taken by heap creation only), others by allocation size,
//! mapped bytes with the driver's shader cache apart by file name, and the
//! eight allocations that grew most since the last walk.

use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::System::Memory::{
    MEM_COMMIT, MEM_IMAGE, MEM_MAPPED, MEM_PRIVATE, MEMORY_BASIC_INFORMATION, PAGE_WRITECOMBINE, VirtualQuery,
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    Report,
    Walk,
}

/// The switch, read once.
fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_RAM_ACCOUNT").as_deref().map(str::trim) {
        Ok("report" | "1") => Mode::Report,
        Ok("walk") => Mode::Walk,
        _ => Mode::Off,
    })
}

const EVERY: Duration = Duration::from_secs(30);
const WALK_EVERY: Duration = Duration::from_secs(60);
const MB: u64 = 1 << 20;
/// `VirtualQuery` calls between two pauses of a pass.
const SLICE: u32 = 64;
const PAUSE: Duration = Duration::from_micros(500);

/// The title's default allocations alive: count and bytes (`larp_hle` xmem
/// `XMemAllocDefault` / `XMemFreeDefault`, [`title_default`]).
static DEFAULT: [AtomicI64; 2] = [const { AtomicI64::new(0) }; 2];

/// The title made (`bytes` > 0) or freed (`bytes` < 0) a default allocation
/// of that many bytes (header and alignment included). One cached load
/// when the switch is off.
#[inline]
pub fn title_default(bytes: isize) {
    if mode() == Mode::Off {
        return;
    }
    DEFAULT[0].fetch_add(bytes.signum() as i64, Relaxed);
    DEFAULT[1].fetch_add(bytes as i64, Relaxed);
}

/// Once a second (`crate::hostmem::second`): starts the RAM threads that
/// their switches ask for, once.
pub(crate) fn second() {
    static STARTED: Once = Once::new();
    STARTED.call_once(|| {
        if mode() != Mode::Off {
            tracing::info!(
                "LARP_RAM_ACCOUNT={}: who holds the process's committed memory, a line every 30 s and at exit{} \
                 (report only; no heap or layer lock taken)",
                if mode() == Mode::Walk { "walk" } else { "report" },
                if mode() == Mode::Walk { ", an allocation walk every 60 s" } else { "" }
            );
            crate::stall::on_exit(at_exit);
            let _ = std::thread::Builder::new().name("larp ram account".into()).spawn(run);
        }
        crate::drivercache::start();
        crate::ramkeep::start();
        crate::memman::start();
        crate::heaptrack::start();
    });
}

/// The process's own counters: private, working set, its private part,
/// page faults, peak working set.
pub(crate) fn process() -> [u64; 5] {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS, PROCESS_MEMORY_COUNTERS_EX2,
    };
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    // SAFETY: plain data the call fills in.
    let mut c: PROCESS_MEMORY_COUNTERS_EX2 = unsafe { std::mem::zeroed() };
    c.cb = size_of::<PROCESS_MEMORY_COUNTERS_EX2>() as u32;
    // SAFETY: our own process and a sized structure (the EX2 form begins with
    // the plain one).
    unsafe {
        K32GetProcessMemoryInfo(GetCurrentProcess(), (&raw mut c).cast::<PROCESS_MEMORY_COUNTERS>(), c.cb)
    };
    [
        c.PrivateUsage as u64,
        c.WorkingSetSize as u64,
        c.PrivateWorkingSetSize as u64,
        u64::from(c.PageFaultCount),
        c.PeakWorkingSetSize as u64,
    ]
}

/// The system: free RAM, commit charge, commit limit.
pub(crate) fn system() -> [u64; 3] {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    // SAFETY: plain data the call fills in.
    let mut m: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    m.dwLength = size_of::<MEMORYSTATUSEX>() as u32;
    // SAFETY: a sized structure.
    if unsafe { GlobalMemoryStatusEx(&mut m) } == 0 {
        return [0; 3];
    }
    [m.ullAvailPhys, m.ullTotalPageFile.saturating_sub(m.ullAvailPageFile), m.ullTotalPageFile]
}

/// One `VirtualQuery`; `None` past the end of the address space.
fn query(at: usize) -> Option<MEMORY_BASIC_INFORMATION> {
    // SAFETY: plain data filled in by the query.
    let mut m: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out pointer of the right size.
    (unsafe { VirtualQuery(at as *const _, &mut m, size_of_val(&m)) } != 0).then_some(m)
}

/// A pass's pacing: slices of [`SLICE`] queries with a pause between, its
/// longest slice, and the longest gap between two presents seen from it.
struct Pacer {
    start: Instant,
    slice: Instant,
    n: u32,
    longest_slice_us: u64,
    presents: u64,
    present_seen: Instant,
    longest_frame_ms: f64,
}

impl Pacer {
    fn new() -> Self {
        let now = Instant::now();
        Pacer {
            start: now,
            slice: now,
            n: 0,
            longest_slice_us: 0,
            presents: crate::queue::presented(),
            present_seen: now,
            longest_frame_ms: 0.0,
        }
    }

    fn poll(&mut self) {
        let p = crate::queue::presented();
        if p != self.presents {
            self.longest_frame_ms = self.longest_frame_ms.max(self.present_seen.elapsed().as_secs_f64() * 1e3);
            self.presents = p;
            self.present_seen = Instant::now();
        }
    }

    /// After each query: a pause every [`SLICE`].
    fn step(&mut self) {
        self.n += 1;
        if self.n.is_multiple_of(SLICE) {
            self.longest_slice_us = self.longest_slice_us.max(self.slice.elapsed().as_micros() as u64);
            self.poll();
            std::thread::sleep(PAUSE);
            self.slice = Instant::now();
        }
    }

    /// The pass is over: the frame under way at its end is waited for (2 s at
    /// most), so a frame the pass held is counted whole. Returns wall ms,
    /// longest slice us, longest frame ms, queries.
    fn finish(mut self) -> (f64, u64, f64, u32) {
        let wall = self.start.elapsed().as_secs_f64() * 1e3;
        self.longest_slice_us = self.longest_slice_us.max(self.slice.elapsed().as_micros() as u64);
        let waited = Instant::now();
        let before = self.presents;
        while self.presents == before && waited.elapsed() < Duration::from_secs(2) {
            std::thread::sleep(Duration::from_millis(1));
            self.poll();
        }
        if self.presents == before {
            self.longest_frame_ms = self.longest_frame_ms.max(self.present_seen.elapsed().as_secs_f64() * 1e3);
        }
        (wall, self.longest_slice_us, self.longest_frame_ms, self.n)
    }
}

/// The title's ranges (its reservations, the streaming arena, the
/// write-combined heap), merged; the reservation table read again only when
/// its count changed.
fn title_ranges(wc: Option<(usize, usize)>, arena: Option<(usize, usize)>) -> Vec<(usize, usize)> {
    static TOLD: AtomicU64 = AtomicU64::new(u64::MAX);
    static RANGES: Mutex<Vec<(usize, usize)>> = Mutex::new(Vec::new());
    let told = crate::regions::told();
    let mut kept = RANGES.lock().unwrap_or_else(|e| e.into_inner());
    if TOLD.swap(told, Relaxed) != told {
        *kept = crate::regions::reservation_ranges().into_iter().map(|(b, l)| (b, b.saturating_add(l))).collect();
    }
    let mut ranges = kept.clone();
    ranges.extend(wc);
    ranges.extend(arena);
    ranges.sort_unstable();
    let mut merged: Vec<(usize, usize)> = Vec::with_capacity(ranges.len());
    for (b, e) in ranges {
        match merged.last_mut() {
            Some(last) if b <= last.1 => last.1 = last.1.max(e),
            _ => merged.push((b, e)),
        }
    }
    merged
}

fn inside(ranges: &[(usize, usize)], at: usize) -> bool {
    let i = ranges.partition_point(|r| r.1 <= at);
    ranges.get(i).is_some_and(|r| r.0 <= at)
}

/// What one pass found, bytes.
#[derive(Clone, Copy, Default)]
struct Space {
    title_wc: u64,
    title_arena: u64,
    title_rest: u64,
    title_mapped: u64,
    /// Private outside the title: write-combined; others in regions under
    /// 1 MiB, 1-64 MiB, 64 MiB and up.
    host_wc: u64,
    host: [u64; 3],
    mapped: u64,
    image: u64,
    regions: u64,
    wall_ms: f64,
    slice_us: u64,
    frame_ms: f64,
}

/// One sliced pass over the whole address space.
fn space() -> Space {
    let wc = crate::wcdemand::ram_figures().map(|w| (w[0] as usize, w[1] as usize));
    let arena = crate::pager::ram_figures().map(|a| (a[0] as usize, (a[0] + a[1]) as usize));
    let title = title_ranges(wc, arena);
    let in_one = |r: Option<(usize, usize)>, at: usize| r.is_some_and(|(b, e)| b <= at && at < e);
    let mut pacer = Pacer::new();
    let mut s = Space::default();
    let mut at = 0usize;
    while let Some(m) = query(at) {
        pacer.step();
        s.regions += 1;
        let base = m.BaseAddress as usize;
        let Some(end) = base.checked_add(m.RegionSize).filter(|&e| e > at) else { break };
        if m.State == MEM_COMMIT {
            let bytes = m.RegionSize as u64;
            let in_title = inside(&title, base);
            match m.Type {
                MEM_PRIVATE if in_title => {
                    if in_one(wc, base) {
                        s.title_wc += bytes;
                    } else if in_one(arena, base) {
                        s.title_arena += bytes;
                    } else {
                        s.title_rest += bytes;
                    }
                }
                MEM_PRIVATE if m.Protect & PAGE_WRITECOMBINE != 0 => s.host_wc += bytes,
                MEM_PRIVATE => s.host[if bytes < MB { 0 } else if bytes < 64 * MB { 1 } else { 2 }] += bytes,
                MEM_MAPPED if in_title => s.title_mapped += bytes,
                MEM_MAPPED => s.mapped += bytes,
                MEM_IMAGE => s.image += bytes,
                _ => {}
            }
        }
        at = end;
    }
    (s.wall_ms, s.slice_us, s.frame_ms, _) = pacer.finish();
    s
}

/// What one line read, kept for the exit line.
#[derive(Clone, Copy, Default)]
struct Sample {
    groups: Option<[[u64; 4]; 2]>,
    space: Space,
}

static LAST: Mutex<Option<Sample>> = Mutex::new(None);
static START: OnceLock<Instant> = OnceLock::new();
static FAULTS: AtomicU64 = AtomicU64::new(0);
static LAST_AT: AtomicU64 = AtomicU64::new(0);
/// The longest frame that overlapped a pass, in microseconds (the run's).
static WORST_FRAME_US: AtomicU64 = AtomicU64::new(0);

fn run() {
    START.get_or_init(Instant::now);
    lowest();
    let mut walked: Option<Instant> = None;
    let mut before: HashMap<usize, (u64, &'static str)> = HashMap::new();
    loop {
        let groups = crate::host::host().and_then(|h| h.video_memory_groups());
        let space = space();
        WORST_FRAME_US.fetch_max((space.frame_ms * 1e3) as u64, Relaxed);
        let s = Sample { groups, space };
        line(&s, "");
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(s);
        if mode() == Mode::Walk && walked.is_none_or(|w| w.elapsed() >= WALK_EVERY) {
            walked = Some(Instant::now());
            walk(&mut before);
        }
        std::thread::sleep(EVERY);
    }
}

/// This thread at the lowest priority.
fn lowest() {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_LOWEST};
    // SAFETY: this thread's own priority.
    unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_LOWEST) };
}

/// At exit: the process's and the system's counters read again, the rest as
/// the last line read it.
fn at_exit() {
    let last = match LAST.try_lock() {
        Ok(g) => *g,
        Err(std::sync::TryLockError::Poisoned(e)) => *e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => None,
    };
    if let Some(s) = last {
        line(&s, " (at exit; address-space and card figures as of the last line)");
    }
}

fn line(s: &Sample, when: &str) {
    let mb = |b: u64| b / MB;
    let start = *START.get_or_init(Instant::now);
    let now_ms = start.elapsed().as_millis() as u64;
    let [private, ws, ws_private, faults, ws_peak] = process();
    let [free, commit, limit] = system();
    let faults_since = faults.saturating_sub(FAULTS.swap(faults, Relaxed));
    let secs = (now_ms.saturating_sub(LAST_AT.swap(now_ms, Relaxed)) as f64 / 1000.0).max(0.001);
    let (own, shared) = s.groups.map_or((0, 0), |[o, sh]| (o[1], sh[1]));
    let card = s.groups.map_or_else(
        || "the system gives no card figures".to_owned(),
        |[o, sh]| {
            format!(
                "card own use {} of budget {}, PC shared with the card (D3D12 memory in the PC) {} of {}",
                mb(o[1]),
                mb(o[0]),
                mb(sh[1]),
                mb(sh[0])
            )
        },
    );
    let wc = crate::wcdemand::ram_figures();
    let arena = crate::pager::ram_figures();
    let sp = s.space;
    let title_private = sp.title_wc + sp.title_arena + sp.title_rest;
    let [containers, container_bytes, translations, translation_bytes] = crate::pipeline::kept();
    let driver = crate::drivercache::figures().map_or_else(
        || "not looked at (LARP_DRIVER_CACHE_TRIM)".to_owned(),
        |[views, mapped, resident, released, _]| {
            format!(
                "{views} views of {} MB, {} resident at the last look, {} taken out since the start",
                mb(mapped),
                mb(resident),
                mb(released)
            )
        },
    );
    let unnamed = private as i64 - own as i64 - shared as i64 - title_private as i64;
    tracing::info!(
        "RAM account (LARP_RAM_ACCOUNT){when}, minute {:.1}, MB: process private {}, working set {} (private part {}, \
         shared part {}, peak {}), page faults {} since the last line ({:.0} a second); system free RAM {}, commit {} \
         of {}; {card}; title memory committed private {} (write-combined heap {}{}; streaming arena {}{}; pools and \
         other reservations {}), mapped there {}; texture pages given up since the start {}; the title's default \
         allocations alive {} of {} MB (in the process heap); private outside the title: write-combined {}, others in \
         regions under 1 MiB {}, 1-64 MiB {}, 64 MiB and up {}; mapped elsewhere {}, images {}; shader containers \
         {containers} of {} MB, translations {translations} of {} MB; driver shader cache: {driver}; UNNAMED {} \
         (private less card own use, PC shared use and title committed private: the heaps, the layer, the runtime and \
         the driver); pass: {} regions in {:.1} ms, longest slice {} us, longest frame overlapping it {:.1} ms (must \
         be small; run's worst {:.1} ms)",
        now_ms as f64 / 60_000.0,
        mb(private),
        mb(ws),
        mb(ws_private),
        mb(ws.saturating_sub(ws_private)),
        mb(ws_peak),
        faults_since,
        faults_since as f64 / secs,
        mb(free),
        mb(commit),
        mb(limit),
        mb(title_private),
        mb(sp.title_wc),
        wc.map_or_else(String::new, |w| format!(
            " [by the layer's count {} now, {} at most; {} pages committed outside an allocation, {} commits refused]",
            mb(w[2]),
            mb(w[3]),
            w[4],
            w[5]
        )),
        mb(sp.title_arena),
        arena.map_or_else(String::new, |r| format!(
            " [by the layer's count {}; the title's used {} of budget {}]",
            mb(r[2]),
            mb(r[3]),
            mb(r[4])
        )),
        mb(sp.title_rest),
        mb(sp.title_mapped),
        mb(crate::mips::given_up_bytes()),
        DEFAULT[0].load(Relaxed),
        DEFAULT[1].load(Relaxed).max(0) as u64 / MB,
        mb(sp.host_wc),
        mb(sp.host[0]),
        mb(sp.host[1]),
        mb(sp.host[2]),
        mb(sp.mapped),
        mb(sp.image),
        mb(container_bytes),
        mb(translation_bytes),
        unnamed / MB as i64,
        sp.regions,
        sp.wall_ms,
        sp.slice_us,
        sp.frame_ms,
        WORST_FRAME_US.load(Relaxed) as f64 / 1e3,
    );
}

/// The kind of a committed private allocation for the walk.
fn private_kind(base: usize, protect: u32, alloc_bytes: u64, title: &[(usize, usize)], heaps: &[usize]) -> &'static str {
    if inside(title, base) {
        "title reservations"
    } else if heaps.contains(&base) {
        "heaps' first segments"
    } else if protect & PAGE_WRITECOMBINE != 0 {
        "write-combined"
    } else if alloc_bytes < MB {
        "others under 1 MiB"
    } else if alloc_bytes < 4 * MB {
        "others 1-4 MiB"
    } else if alloc_bytes <= 4 * MB + 64 * 1024 {
        "others of 4 MiB"
    } else if alloc_bytes < 64 * MB {
        "others 4-64 MiB"
    } else {
        "others 64 MiB and up"
    }
}

/// `walk`: a sliced pass with allocations grouped, committed bytes by kind,
/// and the eight allocations that grew most since the last walk.
fn walk(before: &mut HashMap<usize, (u64, &'static str)>) {
    use windows_sys::Win32::System::Memory::GetProcessHeaps;
    use windows_sys::Win32::System::ProcessStatus::K32GetMappedFileNameW;
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    let wc = crate::wcdemand::ram_figures().map(|w| (w[0] as usize, w[1] as usize));
    let arena = crate::pager::ram_figures().map(|a| (a[0] as usize, (a[0] + a[1]) as usize));
    let title = title_ranges(wc, arena);
    // The heaps' handles only (the heap list's lock, which heap creation and
    // destruction take; no heap's own lock).
    let heap_bases: Vec<usize> = {
        // SAFETY: a count query, then the handles into a buffer of that size.
        let n = unsafe { GetProcessHeaps(0, std::ptr::null_mut()) } as usize;
        let mut h = vec![std::ptr::null_mut(); n + 16];
        // SAFETY: as above.
        let got = unsafe { GetProcessHeaps(h.len() as u32, h.as_mut_ptr()) } as usize;
        h.truncate(got.min(h.len()));
        h.into_iter().map(|p| p as usize).collect()
    };
    let mut pacer = Pacer::new();
    let mut allocs: HashMap<usize, (u64, u32)> = HashMap::new();
    let mut mapped: HashMap<usize, u64> = HashMap::new();
    let (mut image, mut regions) = (0u64, 0u64);
    let mut at = 0usize;
    while let Some(m) = query(at) {
        pacer.step();
        regions += 1;
        let base = m.BaseAddress as usize;
        let Some(end) = base.checked_add(m.RegionSize).filter(|&e| e > at) else { break };
        if m.State == MEM_COMMIT {
            let ab = m.AllocationBase as usize;
            let bytes = m.RegionSize as u64;
            match m.Type {
                MEM_PRIVATE => {
                    let e = allocs.entry(ab).or_insert((0, m.Protect));
                    e.0 += bytes;
                    e.1 |= m.Protect & PAGE_WRITECOMBINE;
                }
                MEM_MAPPED => *mapped.entry(ab).or_default() += bytes,
                MEM_IMAGE => image += bytes,
                _ => {}
            }
        }
        at = end;
    }
    let mut kinds: Vec<(&'static str, u64, u64)> = Vec::new();
    let mut now: HashMap<usize, (u64, &'static str)> = HashMap::with_capacity(allocs.len());
    for (&base, &(bytes, protect)) in &allocs {
        let kind = private_kind(base, protect, bytes, &title, &heap_bases);
        now.insert(base, (bytes, kind));
        match kinds.iter_mut().find(|k| k.0 == kind) {
            Some(k) => {
                k.1 += bytes;
                k.2 += 1;
            }
            None => kinds.push((kind, bytes, 1)),
        }
    }
    kinds.sort_by_key(|k| std::cmp::Reverse(k.1));
    let (mut driver, mut driver_views, mut other_mapped) = (0u64, 0u64, 0u64);
    let mut name = [0u16; 1024];
    for (&base, &bytes) in &mapped {
        pacer.step();
        // SAFETY: our own process; `name` holds that many characters.
        let n = unsafe { K32GetMappedFileNameW(GetCurrentProcess(), base as *const _, name.as_mut_ptr(), name.len() as u32) };
        if n > 0 && crate::drivercache::is_driver_cache(&String::from_utf16_lossy(&name[..n as usize])) {
            driver += bytes;
            driver_views += 1;
        } else {
            other_mapped += bytes;
        }
    }
    let (wall, slice_us, frame_ms, _) = pacer.finish();
    WORST_FRAME_US.fetch_max((frame_ms * 1e3) as u64, Relaxed);
    let mut grew: Vec<(usize, u64, i64, &'static str)> = now
        .iter()
        .map(|(&b, &(bytes, kind))| (b, bytes, bytes as i64 - before.get(&b).map_or(0, |p| p.0 as i64), kind))
        .filter(|g| g.2 > 0)
        .collect();
    let first = before.is_empty();
    grew.sort_by_key(|g| std::cmp::Reverse(g.2));
    let mb = |b: u64| b / MB;
    tracing::info!(
        "RAM walk (LARP_RAM_ACCOUNT=walk), MB: committed private by kind {}; mapped: driver shader cache {} in {} views, \
         other {}; images {}; {} regions, {} allocations, walked in {:.1} ms, longest slice {} us, longest frame \
         overlapping it {:.1} ms (must be small); the eight allocations that grew most {}: {}",
        kinds.iter().map(|k| format!("{} {} ({})", k.0, mb(k.1), k.2)).collect::<Vec<_>>().join(", "),
        mb(driver),
        driver_views,
        mb(other_mapped),
        mb(image),
        regions,
        allocs.len(),
        wall,
        slice_us,
        frame_ms,
        if first { "(first walk: their size)" } else { "since the last walk" },
        grew.iter()
            .take(8)
            .map(|g| format!("{:#x} {} now {} (+{})", g.0, g.3, mb(g.1), g.2 / MB as i64))
            .collect::<Vec<_>>()
            .join(", "),
    );
    *before = now;
}
