//! The title's write-combined heap, committed as it is used.
//!
//! The title commits the whole heap at start (`xmem_init_memtype_heaps`,
//! the console's size for it) and its allocator hands out ranges of it;
//! an allocation that finds no room stops the title at a break. The
//! allocator keeps its books beside the heap, not in it, and takes and
//! frees through two entries of its class (`xmem_extheap_alloc_vfn`,
//! `xmem_extheap_free_vfn`).
//! Nothing of the title's needs a byte of the heap
//! outside a live allocation, and none relies on an allocation's memory
//! being cleared.
//!
//! So the heap is only reserved here ([`on_demand`], asked by
//! `XMemVirtualAlloc`), at a size no quality option reaches, and the two
//! entries are detoured: an allocation's pages are committed when the
//! allocator hands it out ([`allocated`]), and when it is freed the pages
//! no neighbour shares are given back ([`freeing`]). The process then
//! holds what the title has allocated, not the console's worst case.
//!
//! The pages are given back before the allocator hears of the free: until
//! then no other allocation can be handed their range, and one handed a
//! neighbouring range meanwhile commits its own pages again before its
//! caller has the address.
//!
//! On the console a freed range stays readable. A read or write of the
//! heap outside a live allocation (the title's after a free, or one of
//! ours of a buffer just released) faults here; the handler commits the
//! page and has the instruction run again, and the count is in the memory
//! line ([`figures`]).

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEM_DECOMMIT, VirtualAlloc, VirtualFree};

/// The host's page.
const PAGE: usize = 4096;

/// The title's allocator object for the heap, 0 until [`arm`].
static ALLOCATOR: AtomicUsize = AtomicUsize::new(0);
/// The heap's reservation and the protection its pages are committed with,
/// zeros until [`reserved`].
static RANGE: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static PROTECT: AtomicUsize = AtomicUsize::new(0);
/// Live allocations by address: their lengths.
static LIVE: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());
/// Bytes committed now and at most, pages committed by the handler, and
/// commits the host refused; then, since [`figures`] last took them, the
/// commits of [`allocated`], nanoseconds in them, the decommits of
/// [`freeing`] and nanoseconds in them (each under the live allocations'
/// lock, in every build).
static COUNTS: [AtomicU64; 8] = [const { AtomicU64::new(0) }; 8];
const COMMITS: usize = 4;
const COMMIT_NS: usize = 5;
const DECOMMITS: usize = 6;
const DECOMMIT_NS: usize = 7;
/// Frames presented when [`figures`] last took the per-frame counts.
static FIGURES_FRAME: AtomicU64 = AtomicU64::new(0);

/// The detours on the allocator's entries are in place for the allocator
/// object at `allocator`: from now on the heap's reservation is not
/// committed. Call before the title runs.
pub fn arm(allocator: usize) {
    ALLOCATOR.store(allocator, Relaxed);
}

/// Whether a reservation with these arguments of `XMemVirtualAlloc` is the
/// heap's and is to be made without its commit.
pub fn on_demand(kind: u32, flags: u64, protect: u32) -> bool {
    ALLOCATOR.load(Relaxed) != 0 && crate::regions::is_wc_heap(kind, flags, protect)
}

/// The heap was reserved at `[base, base + len)`, its pages to be
/// committed with the host protection `protect`.
pub fn reserved(base: usize, len: usize, protect: u32) {
    PROTECT.store(protect as usize, Relaxed);
    RANGE[1].store(base + len, Relaxed);
    RANGE[0].store(base, Relaxed);
    install();
    keep_lines();
}

fn in_range(at: usize) -> bool {
    let base = RANGE[0].load(Relaxed);
    base != 0 && base <= at && at < RANGE[1].load(Relaxed)
}

fn live() -> std::sync::MutexGuard<'static, BTreeMap<usize, usize>> {
    LIVE.lock().unwrap_or_else(|e| e.into_inner())
}

/// The allocator object `allocator` handed out `[at, at + len)`: its pages
/// are committed before the caller has the address.
pub fn allocated(allocator: usize, at: usize, len: usize) {
    if at == 0 || allocator != ALLOCATOR.load(Relaxed) || !in_range(at) {
        return;
    }
    let _vm = crate::reflex::split::vm(); // `LARP_SUBMIT_SPLIT`: timed to the return, the table's wait included
    let len = len.max(1);
    let (from, to) = (at & !(PAGE - 1), (at + len).next_multiple_of(PAGE));
    let mut live = live();
    live.insert(at, len);
    // (`LARP_WC_KEEP=1`: pages a free kept committed serve it with no call
    // of the host: [`kept_take`].)
    let keep = keep_mode();
    if keep == Keep::Live && kept_take(from, to) {
        let now = COUNTS[0].fetch_add((to - from) as u64, Relaxed) + (to - from) as u64;
        COUNTS[1].fetch_max(now, Relaxed);
        return;
    }
    let started = std::time::Instant::now();
    // SAFETY: pages of the heap's reservation; committing a committed page
    // leaves it as it is.
    let done = unsafe { VirtualAlloc(from as *const _, to - from, MEM_COMMIT, PROTECT.load(Relaxed) as u32) };
    let ns = started.elapsed().as_nanos() as u64;
    COUNTS[COMMIT_NS].fetch_add(ns, Relaxed);
    COUNTS[COMMITS].fetch_add(1, Relaxed);
    if keep != Keep::Off {
        keep_note(K_COMMITS, (to - from) as u64, ns);
    }
    if done.is_null() {
        let error = std::io::Error::last_os_error();
        COUNTS[3].fetch_add(1, Relaxed);
        tracing::error!(at = format_args!("{at:#x}"), len, %error, "write-combined heap: an allocation's pages could not be committed");
        return;
    }
    if keep == Keep::Live {
        kept().mark(from, to, true);
    }
    let now = COUNTS[0].fetch_add((to - from) as u64, Relaxed) + (to - from) as u64;
    COUNTS[1].fetch_max(now, Relaxed);
}

/// The allocator object `allocator` is about to free the allocation at
/// `at`: the pages no live neighbour shares are given back.
pub fn freeing(allocator: usize, at: usize) {
    if at == 0 || allocator != ALLOCATOR.load(Relaxed) || !in_range(at) {
        return;
    }
    let _vm = crate::reflex::split::vm(); // `LARP_SUBMIT_SPLIT`: timed to the return, the table's wait included
    let mut live = live();
    let Some(len) = live.remove(&at) else {
        return;
    };
    let below = live.range(..at).next_back().map_or(0, |(&a, &n)| a + n);
    let above = live.range(at..).next().map_or(usize::MAX, |(&a, _)| a);
    let from = (at & !(PAGE - 1)).max(below.next_multiple_of(PAGE));
    let to = (at + len).next_multiple_of(PAGE).min(above & !(PAGE - 1));
    // What the commit counted and this does not give back stays counted
    // with the neighbours that share it: the figure is pages, not bytes
    // asked for, and a page two allocations share was counted by each.
    // A commit the host refused was never counted (it is tracked in `live`
    // to protect the range from a neighbour's free), so the subtraction is
    // saturating: a plain one wrapped the figure to near u64::MAX.
    COUNTS[0]
        .fetch_update(Relaxed, Relaxed, |current| {
            Some(current.saturating_sub(((at + len).next_multiple_of(PAGE) - (at & !(PAGE - 1))) as u64))
        })
        .ok();
    if from < to {
        let keep = keep_mode();
        // `LARP_WC_KEEP=1`: the pages stay committed, up to the budget
        // ([`keep_range`]: the oldest kept go past it).
        if keep == Keep::Live {
            keep_range(&live, from, to);
            return;
        }
        let started = std::time::Instant::now();
        // SAFETY: whole pages of the heap's reservation that no live
        // allocation reaches; the allocator has not freed the range yet,
        // so none is handed it meanwhile.
        unsafe { VirtualFree(from as *mut _, to - from, MEM_DECOMMIT) };
        let ns = started.elapsed().as_nanos() as u64;
        COUNTS[DECOMMIT_NS].fetch_add(ns, Relaxed);
        COUNTS[DECOMMITS].fetch_add(1, Relaxed);
        if keep != Keep::Off {
            keep_note(K_DECOMMITS, (to - from) as u64, ns);
        }
    }
}

/// Bytes of the heap committed for live allocations now and at most (a
/// page two allocations share counted for each), pages the handler
/// committed for an access outside a live allocation, and commits the host
/// refused; then per frame since the last call, commits, milliseconds in
/// them, decommits and milliseconds in them. `None` while the heap is the
/// title's own commit.
pub(crate) fn figures() -> Option<([u64; 4], [f64; 4])> {
    if RANGE[0].load(Relaxed) == 0 {
        return None;
    }
    let now = crate::queue::presented();
    let frames = now.saturating_sub(FIGURES_FRAME.swap(now, Relaxed)).max(1) as f64;
    let per_frame = [COMMITS, COMMIT_NS, DECOMMITS, DECOMMIT_NS].map(|i| {
        let n = COUNTS[i].swap(0, Relaxed) as f64 / frames;
        if i == COMMIT_NS || i == DECOMMIT_NS { n / 1e6 } else { n }
    });
    Some((std::array::from_fn(|i| COUNTS[i].load(Relaxed)), per_frame))
}

/// For `crate::ramacct` (`LARP_RAM_ACCOUNT`): the reservation's start and
/// end, bytes committed now and at most, pages committed by the handler and
/// commits refused; the per-frame counts [`figures`] takes are left alone.
/// `None` before the heap is reserved. Atomics only.
pub(crate) fn ram_figures() -> Option<[u64; 6]> {
    let base = RANGE[0].load(Relaxed);
    if base == 0 {
        return None;
    }
    Some([
        base as u64,
        RANGE[1].load(Relaxed) as u64,
        COUNTS[0].load(Relaxed),
        COUNTS[1].load(Relaxed),
        COUNTS[2].load(Relaxed),
        COUNTS[3].load(Relaxed),
    ])
}

/// Installs the handler for an access of the heap outside a live
/// allocation, once.
fn install() {
    use windows_sys::Win32::Foundation::{EXCEPTION_ACCESS_VIOLATION, NTSTATUS};
    use windows_sys::Win32::System::Diagnostics::Debug::{
        AddVectoredExceptionHandler, EXCEPTION_CONTINUE_EXECUTION, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
    };
    unsafe extern "system" fn outside(info: *mut EXCEPTION_POINTERS) -> i32 {
        // SAFETY: the system passes the exception being dispatched.
        let r = unsafe { &*(*info).ExceptionRecord };
        if r.ExceptionCode != EXCEPTION_ACCESS_VIOLATION as NTSTATUS || r.NumberParameters < 2 {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let (what, at) = (r.ExceptionInformation[0], r.ExceptionInformation[1]);
        if what > 1 || !in_range(at) {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        let page = at & !(PAGE - 1);
        // SAFETY: a page of the heap's reservation. No lock is taken: a
        // free giving the same page back at this moment leaves it to fault
        // once more.
        if unsafe { VirtualAlloc(page as *const _, PAGE, MEM_COMMIT, PROTECT.load(Relaxed) as u32) }.is_null() {
            return EXCEPTION_CONTINUE_SEARCH;
        }
        if COUNTS[2].fetch_add(1, Relaxed) < 8 {
            tracing::warn!(
                at = format_args!("{at:#x}"),
                code = format_args!("{:#x}", r.ExceptionAddress as usize),
                write = what == 1,
                "write-combined heap: an access outside a live allocation, its page committed"
            );
        }
        EXCEPTION_CONTINUE_EXECUTION
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    // SAFETY: a handler that reads the record it is given and commits
    // memory of ours.
    ONCE.call_once(|| unsafe {
        AddVectoredExceptionHandler(1, Some(outside));
    });
}

// ---- thread classes (these lines, and `larp-hle` heapkeep's) ------------------
//
// Must not fault, by construction: no stack is walked and no memory is read
// here. A thread's class is a thread-local byte set by `larp-hle` heapkeep
// at the title's thread trampoline (title+0x2215ea0, from the entry the
// trampoline is about to call, the same table recordside.rs sorts by) or at
// the main thread's heap set-up and once-a-frame site; anything else reads
// "unsorted". (6 Dec, after Z3: the first version unwound the stack with the
// OS unwinder and faulted on the render thread.)

/// The classes the keep lines count by ([`thread_class`]).
pub const CLASSES: [&str; 7] = ["main", "render", "recording", "submit", "job", "other title", "unsorted"];
/// "unsorted": a thread no one sorted (layer threads, title threads begun
/// before the trampoline hook went in).
const C_UNSORTED: usize = 6;
/// The title image's base, 0 until [`title_image`] (kept for callers).
static TITLE: AtomicUsize = AtomicUsize::new(0);

/// The title image is at `base`.
pub fn title_image(base: usize) {
    if base != 0 {
        TITLE.store(base, Relaxed);
    }
}

thread_local! {
    /// The calling thread's class (`u8::MAX`: not sorted).
    static CLASS: std::cell::Cell<u8> = const { std::cell::Cell::new(u8::MAX) };
}

/// Sorts the calling thread into `class` (an index in [`CLASSES`]).
pub fn set_thread_class(class: usize) {
    CLASS.set(class.min(C_UNSORTED) as u8);
}

/// The calling thread's class, an index in [`CLASSES`]: what
/// [`set_thread_class`] said, else "unsorted". A thread-local read only.
pub fn thread_class() -> usize {
    match CLASS.get() {
        u8::MAX => C_UNSORTED,
        c => (c as usize).min(C_UNSORTED),
    }
}

/// Per thread class: nanoseconds in the calls counted within the frame now
/// (`crate::frame::current`), that frame, and the most in one frame and
/// the frames at 4 ms or more, since [`ClassFrames::take`] and since start.
/// Approximate where threads of one class add at the frame's change.
pub struct ClassFrames {
    now: [AtomicU64; 7],
    frame: [AtomicU64; 7],
    most: [AtomicU64; 7],
    over: [AtomicU64; 7],
    most_all: [AtomicU64; 7],
    over_all: [AtomicU64; 7],
}

impl Default for ClassFrames {
    fn default() -> Self {
        Self::new()
    }
}

impl ClassFrames {
    pub const fn new() -> Self {
        Self {
            now: [const { AtomicU64::new(0) }; 7],
            frame: [const { AtomicU64::new(0) }; 7],
            most: [const { AtomicU64::new(0) }; 7],
            over: [const { AtomicU64::new(0) }; 7],
            most_all: [const { AtomicU64::new(0) }; 7],
            over_all: [const { AtomicU64::new(0) }; 7],
        }
    }

    /// `ns` more in a call of a thread of `class` (an index in [`CLASSES`]).
    pub fn add(&self, class: usize, ns: u64) {
        let class = class.min(6);
        let frame = crate::frame::current();
        if self.frame[class].swap(frame, Relaxed) != frame {
            let done = self.now[class].swap(ns, Relaxed);
            self.most[class].fetch_max(done, Relaxed);
            self.most_all[class].fetch_max(done, Relaxed);
            if done >= 4_000_000 {
                self.over[class].fetch_add(1, Relaxed);
                self.over_all[class].fetch_add(1, Relaxed);
            }
        } else {
            self.now[class].fetch_add(ns, Relaxed);
        }
    }

    /// The most milliseconds in one frame and the frames at 4 ms or more
    /// since the last take (`all`: since start, nothing reset).
    pub fn take(&self, class: usize, all: bool) -> (f64, u64) {
        if all {
            (self.most_all[class].load(Relaxed) as f64 / 1e6, self.over_all[class].load(Relaxed))
        } else {
            (self.most[class].swap(0, Relaxed) as f64 / 1e6, self.over[class].swap(0, Relaxed))
        }
    }
}

// ---- LARP_WC_KEEP ----------------------------------------------------------
//
// `report`: commits and decommits of the heap, a frame, in bytes and ms, by
// thread class (a 5 s line and one at exit); nothing changed.
// `1`: a free's pages stay committed (kept) up to `LARP_WC_KEEP_MB` (64);
// an allocation whose pages are all committed (kept, or a live neighbour's)
// takes them with no call of the host; past the budget the oldest kept
// ranges are decommitted. Must be zero: a kept range under a live
// allocation when trimmed, kept bytes over the budget after a trim, pages
// served without a commit found not committed (VirtualQuery, 1 in 64),
// commits refused. Contents: a kept page shows what its last allocation left
// (the module's premise: none of the title's relies on cleared memory; on the
// console a freed range stays readable); a decommitted one reads zero when
// committed again, as now.

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Keep {
    Off,
    Report,
    Live,
}

fn keep_mode() -> Keep {
    static MODE: std::sync::OnceLock<Keep> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_WC_KEEP").as_deref().map(str::trim) {
        Err(_) | Ok("") | Ok("0") => Keep::Off,
        Ok("report") => Keep::Report,
        Ok("1") => Keep::Live,
        Ok(other) => {
            tracing::warn!("write-combined keep: LARP_WC_KEEP={other} is neither report nor 1; off");
            Keep::Off
        }
    })
}

fn keep_budget() -> usize {
    static BUDGET: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *BUDGET.get_or_init(|| {
        std::env::var("LARP_WC_KEEP_MB").ok().and_then(|v| v.trim().parse::<usize>().ok()).unwrap_or(64).min(1 << 16) << 20
    })
}

/// Per class: commits, their bytes and ns; decommits, bytes, ns; allocations
/// served from kept pages and their bytes; frees kept and their bytes.
static STAT: [[AtomicU64; 10]; 7] = [const { [const { AtomicU64::new(0) }; 10] }; 7];
const K_COMMITS: usize = 0;
const K_DECOMMITS: usize = 3;
const K_HITS: usize = 6;
const K_KEEPS: usize = 8;
/// Per class, ms in commits and decommits by frame.
static WC_FRAMES: ClassFrames = ClassFrames::new();
/// Must be zero: kept range under a live allocation at a trim, kept bytes
/// over the budget after a trim, served pages found not committed.
static MBZ: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
/// Bytes kept now and at most; allocations served from kept so far.
static KEPT_NOW: AtomicU64 = AtomicU64::new(0);
static KEPT_MAX: AtomicU64 = AtomicU64::new(0);
static SERVED: AtomicU64 = AtomicU64::new(0);

/// A host call of `bytes` taking `ns`, at `field` (commits or decommits).
fn keep_note(field: usize, bytes: u64, ns: u64) {
    let class = thread_class();
    STAT[class][field].fetch_add(1, Relaxed);
    STAT[class][field + 1].fetch_add(bytes, Relaxed);
    STAT[class][field + 2].fetch_add(ns, Relaxed);
    WC_FRAMES.add(class, ns);
}

fn keep_count(field: usize, bytes: u64) {
    let class = thread_class();
    STAT[class][field].fetch_add(1, Relaxed);
    STAT[class][field + 1].fetch_add(bytes, Relaxed);
}

/// The kept ranges (`1`), under the live allocations' lock always (that
/// lock first, then this).
struct Kept {
    /// Pages of the reservation known committed, a bit each from its start.
    bits: Vec<u64>,
    /// Kept ranges by start: end and age.
    ranges: BTreeMap<usize, (usize, u64)>,
    /// The same by age: (age, start).
    ages: std::collections::BTreeSet<(u64, usize)>,
    bytes: usize,
    next: u64,
}

static KEPT: Mutex<Kept> = Mutex::new(Kept {
    bits: Vec::new(),
    ranges: BTreeMap::new(),
    ages: std::collections::BTreeSet::new(),
    bytes: 0,
    next: 0,
});

fn kept() -> std::sync::MutexGuard<'static, Kept> {
    KEPT.lock().unwrap_or_else(|e| e.into_inner())
}

impl Kept {
    /// Bit numbers of the pages of `[from, to)`, made room for.
    fn pages(&mut self, from: usize, to: usize) -> std::ops::Range<usize> {
        let base = RANGE[0].load(Relaxed);
        if self.bits.is_empty() {
            let n = (RANGE[1].load(Relaxed) - base) / PAGE;
            self.bits = vec![0; n.div_ceil(64)];
        }
        let most = self.bits.len() * 64;
        ((from - base) / PAGE).min(most)..((to - base) / PAGE).min(most)
    }

    fn mark(&mut self, from: usize, to: usize, on: bool) {
        for i in self.pages(from, to) {
            if on {
                self.bits[i / 64] |= 1 << (i % 64);
            } else {
                self.bits[i / 64] &= !(1 << (i % 64));
            }
        }
    }

    fn all(&mut self, from: usize, to: usize) -> bool {
        let pages = self.pages(from, to);
        pages.len() == (to - from) / PAGE && pages.into_iter().all(|i| self.bits[i / 64] >> (i % 64) & 1 != 0)
    }

    fn insert(&mut self, start: usize, end: usize, age: u64) {
        self.ranges.insert(start, (end, age));
        self.ages.insert((age, start));
        self.bytes += end - start;
    }

    /// Takes `[from, to)` out of the kept ranges (what is kept either side
    /// stays, with its age).
    fn take(&mut self, from: usize, to: usize) {
        let mut hit: Vec<(usize, usize, u64)> = Vec::new();
        if let Some((&s, &(e, age))) = self.ranges.range(..from).next_back()
            && e > from
        {
            hit.push((s, e, age));
        }
        hit.extend(self.ranges.range(from..to).map(|(&s, &(e, age))| (s, e, age)));
        for (s, e, age) in hit {
            self.ranges.remove(&s);
            self.ages.remove(&(age, s));
            self.bytes -= e - s;
            if s < from {
                self.insert(s, from, age);
            }
            if e > to {
                self.insert(to, e, age);
            }
        }
    }

    fn keep(&mut self, from: usize, to: usize) {
        self.take(from, to);
        let age = self.next;
        self.next += 1;
        self.insert(from, to, age);
    }

    fn oldest(&mut self) -> Option<(usize, usize)> {
        let &(age, start) = self.ages.iter().next()?;
        self.ages.remove(&(age, start));
        let (end, _) = self.ranges.remove(&start)?;
        self.bytes -= end - start;
        Some((start, end))
    }
}

/// `[from, to)` is handed out (`1`): out of the kept ranges; whether all its
/// pages are committed already (then no host call is made).
fn kept_take(from: usize, to: usize) -> bool {
    let mut k = kept();
    k.take(from, to);
    KEPT_NOW.store(k.bytes as u64, Relaxed);
    if !k.all(from, to) {
        return false;
    }
    drop(k);
    keep_count(K_HITS, (to - from) as u64);
    if SERVED.fetch_add(1, Relaxed).is_multiple_of(64) && !committed(from, to) {
        MBZ[2].fetch_add(1, Relaxed);
    }
    true
}

/// A free's pages `[from, to)` kept (`1`); past the budget the oldest kept
/// are decommitted. `live` is the live allocations (their lock held).
fn keep_range(live: &BTreeMap<usize, usize>, from: usize, to: usize) {
    keep_count(K_KEEPS, (to - from) as u64);
    let budget = keep_budget();
    let mut k = kept();
    k.keep(from, to);
    while k.bytes > budget {
        let Some((s, e)) = k.oldest() else { break };
        // A live allocation's pages are never kept (`kept_take` takes them
        // out when it is handed out); one found here is left committed.
        if live.range(..e).next_back().is_some_and(|(&a, &n)| (a + n).next_multiple_of(PAGE) > s) {
            MBZ[0].fetch_add(1, Relaxed);
            continue;
        }
        let started = std::time::Instant::now();
        // SAFETY: whole pages of the heap's reservation that no live
        // allocation reaches (checked above, under the live lock).
        unsafe { VirtualFree(s as *mut _, e - s, MEM_DECOMMIT) };
        let ns = started.elapsed().as_nanos() as u64;
        COUNTS[DECOMMIT_NS].fetch_add(ns, Relaxed);
        COUNTS[DECOMMITS].fetch_add(1, Relaxed);
        keep_note(K_DECOMMITS, (e - s) as u64, ns);
        k.mark(s, e, false);
    }
    if k.bytes > budget {
        MBZ[1].fetch_add(1, Relaxed);
    }
    KEPT_NOW.store(k.bytes as u64, Relaxed);
    KEPT_MAX.fetch_max(k.bytes as u64, Relaxed);
}

/// Whether every page of `[from, to)` is committed (the host's own record).
fn committed(from: usize, to: usize) -> bool {
    use windows_sys::Win32::System::Memory::{MEMORY_BASIC_INFORMATION, VirtualQuery};
    let mut at = from;
    while at < to {
        // SAFETY: plain data.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        // SAFETY: queries our own address space into `info`.
        if unsafe { VirtualQuery(at as *const _, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0 || info.State != MEM_COMMIT {
            return false;
        }
        at = info.BaseAddress as usize + info.RegionSize.max(PAGE);
    }
    true
}

/// The figures a line is made of.
#[derive(Clone, Copy, Default)]
struct Snap {
    stat: [[u64; 10]; 7],
    frame: u64,
}

fn snap() -> Snap {
    Snap { stat: std::array::from_fn(|c| std::array::from_fn(|f| STAT[c][f].load(Relaxed))), frame: crate::frame::current() }
}

/// One line: `label`, the figures since `since` (a frame's average).
fn keep_line(label: &str, since: &Snap, all: bool) -> String {
    let now = snap();
    let frames = now.frame.saturating_sub(since.frame).max(1) as f64;
    let d = |c: usize, f: usize| now.stat[c][f].saturating_sub(since.stat[c][f]) as f64;
    let sum = |f: usize| (0..7).map(|c| d(c, f)).sum::<f64>();
    let mb = |b: f64| b / frames / 1048576.0;
    let mut by = Vec::new();
    for (c, name) in CLASSES.iter().enumerate() {
        let calls = d(c, K_COMMITS) + d(c, K_DECOMMITS) + d(c, K_HITS) + d(c, K_KEEPS);
        let (most, over) = WC_FRAMES.take(c, all);
        if calls == 0.0 {
            continue;
        }
        by.push(format!(
            "{name} commits/decommits {:.1}/{:.1} {:.3} ms (most {most:.2} ms in a frame, {over} frames >= 4 ms), kept/served {:.1}/{:.1}",
            d(c, K_COMMITS) / frames,
            d(c, K_DECOMMITS) / frames,
            (d(c, K_COMMITS + 2) + d(c, K_DECOMMITS + 2)) / frames / 1e6,
            d(c, K_KEEPS) / frames,
            d(c, K_HITS) / frames,
        ));
    }
    format!(
        "write-combined keep (LARP_WC_KEEP={}) {label}: {:.0} frames; a frame: commits {:.1} ({:.2} MB, {:.3} ms), decommits {:.1} ({:.2} MB, {:.3} ms), \
         frees kept {:.1} ({:.2} MB), allocations served from kept {:.1} ({:.2} MB); by thread: {}; kept {:.1} MB (most {:.1}, budget {}); \
         must be zero: kept range under a live allocation at a trim {}, kept over the budget after a trim {}, served pages not committed {} \
         (1 in 64 checked), commits refused {}",
        if keep_mode() == Keep::Live { "1" } else { "report" },
        frames,
        sum(K_COMMITS) / frames,
        mb(sum(K_COMMITS + 1)),
        sum(K_COMMITS + 2) / frames / 1e6,
        sum(K_DECOMMITS) / frames,
        mb(sum(K_DECOMMITS + 1)),
        sum(K_DECOMMITS + 2) / frames / 1e6,
        sum(K_KEEPS) / frames,
        mb(sum(K_KEEPS + 1)),
        sum(K_HITS) / frames,
        mb(sum(K_HITS + 1)),
        if by.is_empty() { "none".to_string() } else { by.join("; ") },
        KEPT_NOW.load(Relaxed) as f64 / 1048576.0,
        KEPT_MAX.load(Relaxed) as f64 / 1048576.0,
        if keep_mode() == Keep::Live { format!("{} MB", keep_budget() >> 20) } else { "none: report".to_string() },
        MBZ[0].load(Relaxed),
        MBZ[1].load(Relaxed),
        MBZ[2].load(Relaxed),
        COUNTS[3].load(Relaxed),
    )
}

/// Says the mode and starts the 5 s line and the line at exit, once (at the
/// heap's reservation).
fn keep_lines() {
    if keep_mode() == Keep::Off {
        return;
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::info!(
            "write-combined keep (LARP_WC_KEEP={}): {}; a line every 5 s and at exit",
            if keep_mode() == Keep::Live { "1" } else { "report" },
            if keep_mode() == Keep::Live {
                format!(
                    "a free's pages stay committed up to {} MB (LARP_WC_KEEP_MB), the oldest decommitted past it; an allocation whose \
                     pages are all committed takes them with no host call",
                    keep_budget() >> 20
                )
            } else {
                "the heap's commits and decommits counted by thread class; nothing changed".to_string()
            }
        );
        let _ = std::thread::Builder::new().name("larp-wc-keep".into()).spawn(|| {
            let mut since = snap();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                tracing::info!("{}", keep_line("5 s", &since, false));
                since = snap();
            }
        });
        crate::stall::on_exit(|| tracing::info!("{}", keep_line("at exit (whole run)", &Snap::default(), true)));
    });
}
