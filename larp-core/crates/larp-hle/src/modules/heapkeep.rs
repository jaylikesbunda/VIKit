//! `LARP_HEAPL_KEEP`: the title's small-block CPU heap ("heap L") kept
//! mapped. A port of the old layer's bounded keep (`victory-hle`
//! titlefixes.rs, `VICTORY_HEAPL_KEEP`, built there and never flown), with
//! report and verify modes added.
//!
//! What the title does [ATLAS memory-and-frame 11, 49, 95-96; part 10 §4-6
//! L3; the decompiles of 0x142216940 and 0x140b18dc0]: heap L is one
//! reservation of 64 KiB pages (`XMemVirtualAlloc(0, size, 0x20402000, 0x21,
//! 4)` at 0x1422163ad) over a pool of physical pages allocated once. An
//! allocation that touches a page with no mapping (`Mem_HeapLCommitRange`
//! 0x14004c030, 4,239 callers, any thread) maps it with
//! `Mem_HeapLMapPage` 0x142216940: under the heap lock 0x1471b63b8 a
//! physical page is taken from the title's free list and mapped with
//! `XMemMapPhysicalPages(va, 1, &page)` (an INT3 if that fails); other users
//! of the page busy-wait without a pause. Once a frame the main thread's
//! `Frame_KickRenderAndWait` calls `Mem_HeapLReleaseEmptyPages` 0x140b18ce0
//! (the call at 0x1423cf786): under the same lock every page of the listed
//! regions whose counter word is back to 0x100 (empty) is set to 0, its
//! physical page goes back to the free list and its address into a 512-entry
//! list, flushed by one `XMemMapPhysicalPagesScatter(list, n, NULL)`
//! (0x140b18dc0; also at 512 entries, 0x142216b20). Measured on the old layer:
//! about 1,765 unmaps and 1,781 maps a second, 1.0-1.7 ms of job-worker CPU
//! a frame. Here each map is a view swap under xmem's one table lock.
//!
//! Contents: the free list hands out whichever physical page is on top, so
//! a page mapped again usually shows another page's old bytes (ATLAS: "the
//! title cannot depend on its old contents"); nothing reads a mapping
//! result. A page kept mapped shows what its last user left, which the title
//! already lives with. The title never touches a page it released (it would
//! fault here and crash, unhandled).
//!
//! Values (unset or `0`: nothing here runs, no behaviour change):
//! - `report`: the call at 0x1423cf786 goes through a routine of ours that
//!   calls the release as before (and the release's entry counts its other
//!   callers). Counted: pages released at that site and elsewhere, heap-L
//!   maps, how many released pages are mapped again within 1 / 4 / 20 frames
//!   (and with the same physical page), the time in every
//!   `XMemMapPhysicalPages` call by thread class (heap-L map, heap-L unmap,
//!   other), with the most in one frame; 1 in 16 fresh heap-L maps checked
//!   for old bytes. Nothing changed.
//! - `verify`: as report, plus the keep's books run as if live: pages
//!   released at the site and not mapped again are what `1` would keep; past
//!   the budget `1` would run the release (counted, the as-if set emptied).
//! - `1`: the routine runs the release only when the listed regions reach
//!   `LARP_HEAPL_KEEP_REGIONS` (256, at most 480: the title's list holds
//!   512 and its adder 0x1401890a0 has no bound check) or the empty pages
//!   reach `LARP_HEAPL_KEEP_MB` (64 MB = 1,024 pages); else empty pages stay
//!   mapped and the allocator takes them again with no map at all. Past the
//!   budget the title's own release runs whole (all empty pages, not the
//!   oldest first: the release has no partial form, and one would mean
//!   rewriting the title's heap books). The title's own fallback stays: a
//!   map that finds the free list empty runs the release (counted).
//!
//! Memory held under `1`: no host memory beyond what the run holds now.
//! Heap L's physical pages are pagefile-backed sections committed when they
//! are allocated (or committed page by page when first mapped, and never
//! decommitted: xmem's `commit`), so an unmap gives nothing back to the host
//! here; keeping a page mapped keeps one view of it. What is bounded is the
//! title's free list: empty pages kept are not on it, at most the budget
//! (plus one frame's new empties).
//!
//! Must be zero (every mode): the release entered from anywhere but the
//! site (the title's map-failure fallback), a heap-L map over an address a
//! view still shows, site calls finding the title's free list empty,
//! listed regions at 480 or more, kept empty pages over the budget after the
//! site (`1`).
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering::Relaxed};

use larp_gpu::wcdemand::{CLASSES, ClassFrames, thread_class};

/// What `LARP_HEAPL_KEEP` asks for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Off,
    Report,
    Verify,
    Live,
}

static MODE: AtomicU8 = AtomicU8::new(0);

pub(crate) fn mode() -> Mode {
    let m = match MODE.load(Relaxed) {
        0 => {
            let m = match std::env::var("LARP_HEAPL_KEEP").as_deref().map(str::trim) {
                Err(_) | Ok("") | Ok("0") => 1,
                Ok("report") => 2,
                Ok("verify") => 3,
                Ok("1") => 4,
                Ok(other) => {
                    tracing::warn!("heap L keep: LARP_HEAPL_KEEP={other} is none of report, verify and 1; off");
                    1
                }
            };
            MODE.store(m, Relaxed);
            m
        }
        m => m,
    };
    match m {
        2 => Mode::Report,
        3 => Mode::Verify,
        4 => Mode::Live,
        _ => Mode::Off,
    }
}

pub(crate) fn on() -> bool {
    mode() != Mode::Off
}

fn mode_text() -> &'static str {
    match mode() {
        Mode::Report => "report",
        Mode::Verify => "verify",
        Mode::Live => "1",
        Mode::Off => "0",
    }
}

const PAGE: usize = 64 << 10;

// The title's places, as offsets in its image (Ghidra address less
// 0x140000000), and the bytes relied on (as the old layer compared them).
const KICK_SITE: usize = 0x23c_f777;
const KICK_BYTES: [u8; 20] = [
    0x74, 0x12, 0x48, 0x8b, 0x0d, 0x40, 0x15, 0xe4, 0x07, 0x48, 0x8b, 0x01, 0xff, 0x50, 0x38, 0xe8, 0x55, 0x95, 0x74, 0xfe,
];
/// `call Mem_HeapLReleaseEmptyPages` in `Frame_KickRenderAndWait`.
const KICK_CALL: usize = 0x23c_f786;
const KICK_CALL_BYTES: [u8; 5] = [0xe8, 0x55, 0x95, 0x74, 0xfe];
/// `Mem_HeapLReleaseEmptyPages`.
const RELEASE: usize = 0x0b1_8ce0;
/// The release as read (its lock, its list, its region layout, the 0x100 test).
const RELEASE_BYTES: [u8; 189] = [
    0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x8d, 0x0d, 0xc2, 0xd6, 0x69,
    0x06, 0xe8, 0x45, 0xbe, 0x4e, 0xff, 0x8b, 0x05, 0x1f, 0xe7, 0x69, 0x06, 0x85, 0xc0, 0x75, 0x2a, 0xe8, 0xb6, 0x00, 0x00, 0x00,
    0xc7, 0x05, 0x0c, 0xe7, 0x69, 0x06, 0x00, 0x00, 0x00, 0x00, 0x48, 0x8d, 0x0d, 0x9d, 0xd6, 0x69, 0x06, 0x48, 0x83, 0xc4, 0x20,
    0x5b, 0x5f, 0x5e, 0x41, 0x5c, 0x41, 0x5d, 0x41, 0x5e, 0x41, 0x5f, 0xe9, 0x81, 0x4d, 0x28, 0x04, 0x31, 0xf6, 0x48, 0x8d, 0x3d,
    0xe8, 0xd6, 0x69, 0x06, 0x31, 0xdb, 0x4c, 0x8b, 0x34, 0xdf, 0x49, 0x8b, 0x4e, 0x18, 0x66, 0xf0, 0x81, 0x21, 0xff, 0x7f, 0x41,
    0x8b, 0x4e, 0x08, 0x41, 0x0f, 0xaf, 0x4e, 0x0c, 0x85, 0xc9, 0x74, 0x4e, 0x41, 0x89, 0xcf, 0x45, 0x31, 0xe4, 0x45, 0x31, 0xed,
    0x49, 0x81, 0xc7, 0xff, 0xff, 0x00, 0x00, 0x49, 0xc1, 0xef, 0x10, 0x49, 0x8b, 0x4e, 0x18, 0x66, 0xb8, 0x00, 0x01, 0x66, 0xf0,
    0x42, 0x0f, 0xb1, 0x74, 0x69, 0x02, 0x75, 0x13, 0x49, 0x8b, 0x0e, 0x4c, 0x01, 0xe1, 0xe8, 0xda, 0xdc, 0x6f, 0x01, 0x49, 0x8b,
    0x46, 0x18, 0x66, 0xf0, 0xff, 0x08, 0x49, 0xff, 0xc5, 0x49, 0x81, 0xc4, 0x00, 0x00, 0x01, 0x00, 0x4d, 0x39, 0xef, 0x75, 0xcc,
];
/// Its prologue: push r15, r14, r13, r12, rsi, rdi, rbx; sub rsp, 0x20.
const RELEASE_PROLOGUE: usize = 15;
const LOCK: usize = 0x71b_63b8;
const LOCK_ENTER: usize = 0x000_4b40;
const LOCK_LEAVE: usize = 0x4d9_dab0;
const LISTED: usize = 0x71b_6420;
const LISTED_N: usize = 0x71b_7420;
const MAPPED_BEGIN: usize = 0x71b_63f0;
const MAPPED_END: usize = 0x71b_63f8;
/// Physical pages left on the title's free list (0x142216940 takes one).
const FREE_PAGES: usize = 0x71b_63d8;
/// The arguments of heap L's reservation (0x1422163ad).
const HEAP_KIND: u32 = 0x2040_2000;
const HEAP_FLAGS: u64 = 0x21;
const HEAP_PROTECT: u32 = 4;
/// The title's region list holds 512; at this many listed, a must-be-zero.
const LISTED_DANGER: usize = 480;

static BASE: AtomicUsize = AtomicUsize::new(0);
/// Heap L's reservation, zeros until seen.
static HEAP: [AtomicUsize; 2] = [const { AtomicUsize::new(0) }; 2];
static INSTALLED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// The thread is in our routine's call of the release.
    static IN_SITE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn number(name: &str, default: usize) -> usize {
    std::env::var(name).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

fn budget_pages() -> usize {
    static AT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *AT.get_or_init(|| number("LARP_HEAPL_KEEP_MB", 64).clamp(1, 1 << 16) * (1 << 20) / PAGE)
}

fn regions_limit() -> usize {
    static AT: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *AT.get_or_init(|| number("LARP_HEAPL_KEEP_REGIONS", 256).clamp(1, LISTED_DANGER))
}

// Counters, monotonic (the lines take differences).
const SITE_CALLS: usize = 0;
const SITE_NS: usize = 1;
const SITE_PAGES: usize = 2;
const OTHER_PAGES: usize = 3;
const MAPS: usize = 4;
const FIRST_MAPS: usize = 5;
const AGAIN_1: usize = 6;
const AGAIN_4: usize = 7;
const AGAIN_20: usize = 8;
const AGAIN_LATER: usize = 9;
const AGAIN_SAME: usize = 10;
const FALLBACK: usize = 11;
const OVER_MAPPED: usize = 12;
const NO_FREE: usize = 13;
const LISTED_HIGH: usize = 14;
const OVER_BUDGET: usize = 15;
const RUNS: usize = 16;
const RUN_PAGES: usize = 17;
const STALE_SAMPLED: usize = 18;
const STALE_FOUND: usize = 19;
const N: usize = 20;
static C: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Levels: empty pages kept now and at most (live; as if, verify), listed
/// regions at most, pages mapped now, free pages now and least.
static KEPT_NOW: AtomicU64 = AtomicU64::new(0);
static KEPT_MAX: AtomicU64 = AtomicU64::new(0);
static LISTED_MAX: AtomicU64 = AtomicU64::new(0);
static HELD_NOW: AtomicU64 = AtomicU64::new(0);
static FREE_NOW: AtomicU64 = AtomicU64::new(0);
static FREE_MIN: AtomicU64 = AtomicU64::new(u64::MAX);

/// Per thread class: heap-L map calls, pages, ns; heap-L unmaps; other
/// calls (every `XMemMapPhysicalPages`, the scattered one's runs included).
static VM: [[AtomicU64; 9]; 7] = [const { [const { AtomicU64::new(0) }; 9] }; 7];
static VM_FRAMES: ClassFrames = ClassFrames::new();

/// A heap-L address's history.
struct Va {
    /// The page number last mapped there.
    page: usize,
    /// The frame it was released in, `u64::MAX` while mapped.
    released: u64,
    /// Released at the site.
    site: bool,
    /// The as-if set it counts in (verify).
    generation: u32,
}

struct Book {
    vas: HashMap<usize, Va>,
    /// Verify: the as-if keep's generation; released at the site and not
    /// mapped again since, in this generation.
    generation: u32,
    as_if: u64,
}

static BOOK: Mutex<Option<Book>> = Mutex::new(None);

fn with_book<R>(f: impl FnOnce(&mut Book) -> R) -> R {
    let mut guard = BOOK.lock().unwrap_or_else(|e| e.into_inner());
    let book = guard.get_or_insert_with(|| Book { vas: HashMap::new(), generation: 0, as_if: 0 });
    f(book)
}

fn in_heap(at: usize) -> bool {
    let lo = HEAP[0].load(Relaxed);
    lo != 0 && lo <= at && at < HEAP[1].load(Relaxed)
}

/// `XMemVirtualAlloc` reserved `[at, at + size)` with these arguments
/// (every successful call). Heap L's reservation, before the frame loop
/// exists, is where the routine goes in.
pub(crate) fn reserved(at: usize, size: usize, kind: u32, flags: u64, protect: u32) {
    static TOLD: AtomicBool = AtomicBool::new(false);
    if !TOLD.load(Relaxed)
        && let Some(base) = crate::runtime::main_image()
    {
        // The thread classes of the keep lines (`larp_gpu::wcdemand`).
        larp_gpu::wcdemand::title_image(base);
        TOLD.store(true, Relaxed);
        // Either keep switch: sort the title's threads at their trampoline.
        // SAFETY: the title's first reservation, at its start-up; see
        // `sort_threads`.
        if on() || std::env::var("LARP_WC_KEEP").is_ok_and(|v| !matches!(v.trim(), "" | "0")) {
            unsafe { sort_threads(base) };
        }
    }
    if !on() {
        return;
    }
    lines();
    if kind != HEAP_KIND || flags != HEAP_FLAGS || protect != HEAP_PROTECT || HEAP[0].load(Relaxed) != 0 {
        return;
    }
    HEAP[1].store(at + size, Relaxed);
    HEAP[0].store(at, Relaxed);
    tracing::info!(at = format_args!("{at:#x}"), size, "heap L keep: heap L's reservation seen");
    if let Some(base) = crate::runtime::main_image() {
        // SAFETY: the title's main thread is making its heaps: the frame
        // loop that runs the patched call, and the release, run later.
        unsafe { install(base) };
    }
}

/// `Thread_Trampoline`: the start every frame thread of the title gets
/// (`Thread_CreateWithPriorityAffinity`); its argument is a block whose
/// first word is the entry it calls (`call [rsi]`, rsi = rcx) and second the
/// entry's argument [decompile 0x142215ea0; recordside.rs sorts by the same].
const TRAMPOLINE: usize = 0x221_5ea0;
/// Its first two instructions: push rsi; sub rsp, 0x20 (the loader's TLS
/// rewrite starts after them, at byte 5).
const TRAMPOLINE_PROLOGUE: [u8; 5] = [0x56, 0x48, 0x83, 0xec, 0x20];
/// Entries (offsets in the title) and the class of their thread
/// (`larp_gpu::wcdemand::CLASSES`): render, recording, submit, job worker.
const THREAD_ENTRIES: [(usize, usize); 4] = [(0x23c_efb0, 1), (0x43c_4140, 2), (0x248_1e90, 3), (0x221_c1f0, 4)];
/// Threads the trampoline hook saw, per class (the lines say them).
static SORTED: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Hooks the trampoline's entry so that each title thread, as it starts,
/// sorts itself (`larp_gpu::wcdemand::set_thread_class`). Must not fault:
/// the routine reads one word, the block's entry, which the trampoline
/// itself reads next (`call [rsi]`); a null block is skipped; nothing else
/// is read and no stack is walked. Threads begun before this goes in read
/// "unsorted"; the main thread sorts itself at the once-a-frame site.
///
/// # Safety
/// `base` is the mapped title image, at the title's first reservation (its
/// start-up: the trampoline's first five bytes are written while, as
/// assumed, no thread is starting through them).
unsafe fn sort_threads(base: usize) {
    BASE_FOR_THREADS.store(base, Relaxed);
    // SAFETY: the caller's promise; the prologue is compared first.
    match unsafe { larp_loader::callhook::hook_entry(base + TRAMPOLINE, &TRAMPOLINE_PROLOGUE, trampoline_entered) } {
        Ok(()) => tracing::info!("keep lines: the title's threads sorted at their trampoline (title+0x2215ea0)"),
        Err(e) => tracing::warn!(error = %e, "keep lines: the trampoline not hooked; title threads read \"unsorted\""),
    }
}

static BASE_FOR_THREADS: AtomicUsize = AtomicUsize::new(0);

/// The trampoline's entry, on the new thread: its class from the block's
/// entry word.
unsafe extern "C" fn trampoline_entered(regs: *mut larp_loader::callhook::Regs) {
    // SAFETY: `callhook`'s saved registers.
    let block = unsafe { (*regs).rcx } as usize;
    if block == 0 {
        return;
    }
    // SAFETY: the trampoline's argument block, whose first word the
    // trampoline reads next itself.
    let entry = unsafe { (block as *const usize).read_volatile() };
    let rva = entry.wrapping_sub(BASE_FOR_THREADS.load(Relaxed));
    let class = THREAD_ENTRIES.iter().find(|(at, _)| *at == rva).map_or(5, |&(_, c)| c);
    larp_gpu::wcdemand::set_thread_class(class);
    SORTED[class].fetch_add(1, Relaxed);
}

/// Puts the routine in place of the call at 0x1423cf786 and counts the
/// release's other callers.
///
/// # Safety
/// `base` is the mapped title image, and no thread runs those bytes.
unsafe fn install(base: usize) {
    if INSTALLED.swap(true, Relaxed) {
        return;
    }
    let read = |at: usize, n: usize| {
        // SAFETY: inside the mapped image.
        unsafe { std::slice::from_raw_parts((base + at) as *const u8, n) }
    };
    if read(KICK_SITE, KICK_BYTES.len()) != KICK_BYTES || read(RELEASE, RELEASE_BYTES.len()) != RELEASE_BYTES {
        tracing::warn!(
            "heap L keep (LARP_HEAPL_KEEP={}): the bytes at 0x1423cf777 or of the release 0x140b18ce0 differ (another build?); \
             only the mapping calls are counted",
            mode_text()
        );
        return;
    }
    BASE.store(base, Relaxed);
    // SAFETY: the caller's promise; the five bytes are compared first.
    if let Err(e) = unsafe { larp_loader::call_site(base + KICK_CALL, &KICK_CALL_BYTES, site as unsafe extern "system" fn() as usize) } {
        BASE.store(0, Relaxed);
        tracing::warn!(error = %e, "heap L keep: the call at 0x1423cf786 not replaced; only the mapping calls are counted");
        return;
    }
    // SAFETY: as above; the prologue is whole, position-independent
    // instructions, compared first.
    if let Err(e) =
        unsafe { larp_loader::callhook::hook_entry(base + RELEASE, &RELEASE_BYTES[..RELEASE_PROLOGUE], release_entered) }
    {
        tracing::warn!(error = %e, "heap L keep: the release's entry not hooked; its other callers are not counted");
    }
    tracing::info!(
        "heap L keep (LARP_HEAPL_KEEP={}): {}",
        mode_text(),
        match mode() {
            Mode::Live => format!(
                "the per-frame release runs only at {} listed regions or {} empty pages ({} MB); else empty pages stay mapped",
                regions_limit(),
                budget_pages(),
                budget_pages() * PAGE >> 20
            ),
            Mode::Verify => format!(
                "the release runs as before; the keep's books run as if live (budget {} pages, {} MB)",
                budget_pages(),
                budget_pages() * PAGE >> 20
            ),
            _ => "the release runs as before through our routine; counted".to_string(),
        }
    );
}

/// The release's entry: counts a caller other than the site.
unsafe extern "C" fn release_entered(_: *mut larp_loader::callhook::Regs) {
    if !IN_SITE.get() {
        C[FALLBACK].fetch_add(1, Relaxed);
    }
}

/// The title's heap globals, read (the release's own lock taken where said).
fn at(offset: usize) -> usize {
    BASE.load(Relaxed) + offset
}

fn held() -> usize {
    // SAFETY: the title's vector bounds of mapped pages (8 bytes an entry).
    unsafe { ((at(MAPPED_END) as *const usize).read_volatile()).saturating_sub((at(MAPPED_BEGIN) as *const usize).read_volatile()) / 8 }
}

/// Under the title's heap lock (its own enter and leave, as the release
/// uses them): regions listed, their empty pages (counter word 0x100), pages
/// mapped. The old layer's walk.
fn count() -> (usize, u64, usize) {
    type Lock = unsafe extern "system" fn(usize);
    // SAFETY: the title's lock functions and data, as the release uses
    // them (its bytes compared at install).
    unsafe {
        let enter: Lock = std::mem::transmute::<usize, Lock>(at(LOCK_ENTER));
        let leave: Lock = std::mem::transmute::<usize, Lock>(at(LOCK_LEAVE));
        enter(at(LOCK));
        let listed = (at(LISTED_N) as *const u32).read_volatile() as usize;
        let held = held();
        let mut empty = 0u64;
        for i in 0..listed.min(512) {
            let region = (at(LISTED) as *const usize).add(i).read_volatile() as *const u8;
            if region.is_null() {
                continue;
            }
            let bytes = u64::from(region.add(8).cast::<u32>().read_unaligned()) * u64::from(region.add(0xc).cast::<u32>().read_unaligned());
            let pages = (bytes as usize).div_ceil(PAGE);
            let words = region.add(0x18).cast::<*const u16>().read_unaligned();
            if words.is_null() {
                continue;
            }
            empty += (0..pages).filter(|&p| words.add(1 + p).read_volatile() == 0x100).count() as u64;
        }
        leave(at(LOCK));
        (listed, empty, held)
    }
}

/// In place of `call Mem_HeapLReleaseEmptyPages` at 0x1423cf786 (the main
/// thread, once a frame; no arguments, no result).
unsafe extern "system" fn site() {
    type Release = unsafe extern "system" fn();
    let started = std::time::Instant::now();
    // The main thread (`Frame_KickRenderAndWait`): sorted here.
    larp_gpu::wcdemand::set_thread_class(0);
    let m = mode();
    // SAFETY: the title's count word (read without its lock: a figure).
    let free = unsafe { (at(FREE_PAGES) as *const usize).read_volatile() } as u64;
    FREE_NOW.store(free, Relaxed);
    FREE_MIN.fetch_min(free, Relaxed);
    if free == 0 {
        C[NO_FREE].fetch_add(1, Relaxed);
    }
    C[SITE_CALLS].fetch_add(1, Relaxed);
    let mut run = true;
    let mut empty = 0;
    match m {
        Mode::Live => {
            let (listed, e, held) = count();
            empty = e;
            HELD_NOW.store(held as u64, Relaxed);
            LISTED_MAX.fetch_max(listed as u64, Relaxed);
            KEPT_NOW.store(empty, Relaxed);
            KEPT_MAX.fetch_max(empty, Relaxed);
            if listed >= LISTED_DANGER {
                C[LISTED_HIGH].fetch_add(1, Relaxed);
            }
            run = listed >= regions_limit() || empty as usize >= budget_pages();
        }
        Mode::Verify => with_book(|book| {
            KEPT_NOW.store(book.as_if, Relaxed);
            KEPT_MAX.fetch_max(book.as_if, Relaxed);
            if book.as_if as usize >= budget_pages() {
                // `1` would run the release now: its kept pages go.
                C[RUNS].fetch_add(1, Relaxed);
                C[RUN_PAGES].fetch_add(book.as_if, Relaxed);
                book.generation = book.generation.wrapping_add(1);
                book.as_if = 0;
            }
        }),
        _ => {}
    }
    if run {
        let before = held();
        IN_SITE.set(true);
        // SAFETY: the function the call named, as it would have been
        // called (bytes compared at install).
        unsafe { std::mem::transmute::<usize, Release>(at(RELEASE))() };
        IN_SITE.set(false);
        let after = held();
        HELD_NOW.store(after as u64, Relaxed);
        if m == Mode::Live {
            C[RUNS].fetch_add(1, Relaxed);
            C[RUN_PAGES].fetch_add(before.saturating_sub(after) as u64, Relaxed);
            KEPT_NOW.store(0, Relaxed);
        }
    } else if empty as usize > budget_pages() {
        C[OVER_BUDGET].fetch_add(1, Relaxed);
    }
    C[SITE_NS].fetch_add(started.elapsed().as_nanos() as u64, Relaxed);
}

/// Times one `XMemMapPhysicalPages` call, to its drop ([`timed`]).
pub(crate) struct Timed {
    started: std::time::Instant,
    kind: usize,
    pages: u64,
}

/// Starts timing a call mapping `n` pages at `base` (`unmap`: clearing
/// them); `None` when the switch is off.
pub(crate) fn timed(base: usize, n: usize, unmap: bool) -> Option<Timed> {
    if !on() {
        return None;
    }
    let kind = match (in_heap(base), unmap) {
        (true, false) => 0,
        (true, true) => 1,
        _ => 2,
    };
    Some(Timed { started: std::time::Instant::now(), kind, pages: n as u64 })
}

impl Drop for Timed {
    fn drop(&mut self) {
        let ns = self.started.elapsed().as_nanos() as u64;
        let class = thread_class().min(6);
        VM[class][self.kind * 3].fetch_add(1, Relaxed);
        VM[class][self.kind * 3 + 1].fetch_add(self.pages, Relaxed);
        VM[class][self.kind * 3 + 2].fetch_add(ns, Relaxed);
        VM_FRAMES.add(class, ns);
    }
}

/// A change of heap L's mapping, before it is made (xmem's table held):
/// `n` pages at `base`, `pages` null to clear them; `shown` whether a view
/// shows `base` now.
pub(crate) fn change(base: usize, n: usize, pages: *const usize, shown: bool) {
    if !in_heap(base) || n == 0 {
        return;
    }
    let frame = larp_gpu::frame::current();
    let verify = mode() == Mode::Verify;
    let in_site = IN_SITE.get();
    with_book(|book| {
        for k in 0..n {
            let va = base + k * PAGE;
            if pages.is_null() {
                let generation = book.generation;
                let e = book.vas.entry(va).or_insert(Va { page: 0, released: u64::MAX, site: false, generation: 0 });
                if e.released != u64::MAX {
                    continue;
                }
                e.released = frame;
                e.site = in_site;
                e.generation = generation;
                if in_site {
                    C[SITE_PAGES].fetch_add(1, Relaxed);
                    if verify {
                        book.as_if += 1;
                    }
                } else {
                    C[OTHER_PAGES].fetch_add(1, Relaxed);
                }
                continue;
            }
            // SAFETY: the title passes `n` page numbers.
            let page = unsafe { *pages.add(k) };
            C[MAPS].fetch_add(1, Relaxed);
            if k == 0 && shown {
                C[OVER_MAPPED].fetch_add(1, Relaxed);
            }
            let generation = book.generation;
            match book.vas.get_mut(&va) {
                Some(e) if e.released != u64::MAX => {
                    let after = frame.saturating_sub(e.released);
                    let bucket = match after {
                        0..=1 => AGAIN_1,
                        2..=4 => AGAIN_4,
                        5..=20 => AGAIN_20,
                        _ => AGAIN_LATER,
                    };
                    C[bucket].fetch_add(1, Relaxed);
                    if e.page == page {
                        C[AGAIN_SAME].fetch_add(1, Relaxed);
                    }
                    let counted = verify && e.site && e.generation == generation;
                    e.released = u64::MAX;
                    e.page = page;
                    if counted {
                        book.as_if = book.as_if.saturating_sub(1);
                    }
                }
                Some(e) => e.page = page,
                None => {
                    C[FIRST_MAPS].fetch_add(1, Relaxed);
                    book.vas.insert(va, Va { page, released: u64::MAX, site: false, generation: 0 });
                }
            }
        }
    });
}

/// A heap-L map just made (`n` pages at `base`, not a clear): 1 in 16 have
/// their bytes looked at (old bytes of another use, or zeros).
pub(crate) fn mapped(base: usize, n: usize) {
    static SEEN: AtomicU64 = AtomicU64::new(0);
    if !in_heap(base) || n == 0 || !SEEN.fetch_add(1, Relaxed).is_multiple_of(16) {
        return;
    }
    // SAFETY: the page just mapped and committed (xmem's `map`); the
    // title's caller has not been given it back yet.
    let words = unsafe { std::slice::from_raw_parts(base as *const u64, PAGE / 8) };
    C[STALE_SAMPLED].fetch_add(1, Relaxed);
    if words.iter().any(|&w| w != 0) {
        C[STALE_FOUND].fetch_add(1, Relaxed);
    }
}

/// The figures a line is made of.
#[derive(Clone, Copy)]
struct Snap {
    c: [u64; N],
    vm: [[u64; 9]; 7],
    frame: u64,
}

impl Snap {
    fn zero() -> Self {
        Snap { c: [0; N], vm: [[0; 9]; 7], frame: 0 }
    }

    fn now() -> Self {
        Snap {
            c: std::array::from_fn(|i| C[i].load(Relaxed)),
            vm: std::array::from_fn(|c| std::array::from_fn(|f| VM[c][f].load(Relaxed))),
            frame: larp_gpu::frame::current(),
        }
    }
}

fn line(label: &str, since: &Snap, all: bool) -> String {
    let now = Snap::now();
    let frames = now.frame.saturating_sub(since.frame).max(1) as f64;
    let d = |i: usize| now.c[i].saturating_sub(since.c[i]);
    let calls = d(SITE_CALLS).max(1) as f64;
    // (Not waited for: at exit a thread ended holding it would hang the line.)
    let pending = match BOOK.try_lock() {
        Ok(guard) => guard.as_ref().map(|book| {
            let f = larp_gpu::frame::current();
            book.vas.values().filter(|v| v.released != u64::MAX).fold((0u64, 0u64), |(p, o), v| (p + 1, o + u64::from(f.saturating_sub(v.released) > 20)))
        }),
        Err(_) => None,
    };
    let (pending, pending_old) = match pending {
        Some((p, o)) => (p.to_string(), o.to_string()),
        None => ("?".to_string(), "?".to_string()),
    };
    let again = d(AGAIN_1) + d(AGAIN_4) + d(AGAIN_20) + d(AGAIN_LATER);
    let mut by = Vec::new();
    for (c, name) in CLASSES.iter().enumerate() {
        let v = |f: usize| now.vm[c][f].saturating_sub(since.vm[c][f]) as f64;
        let (most, over) = VM_FRAMES.take(c, all);
        if v(0) + v(3) + v(6) == 0.0 {
            continue;
        }
        by.push(format!(
            "{name} heap-L map {:.1}/{:.3} ms, heap-L unmap {:.1} ({:.1} pages)/{:.3} ms, other {:.1} ({:.1} pages)/{:.3} ms, most {most:.2} ms in a frame, {over} frames >= 4 ms",
            v(0) / frames,
            v(2) / frames / 1e6,
            v(3) / frames,
            v(4) / frames,
            v(5) / frames / 1e6,
            v(6) / frames,
            v(7) / frames,
            v(8) / frames / 1e6,
        ));
    }
    let free_min = FREE_MIN.load(Relaxed);
    let part = match mode() {
        Mode::Live => format!(
            "kept: empty pages {} (most {}, budget {} = {} MB), listed regions most {} (limit {}), releases run {} ({} pages unmapped)",
            KEPT_NOW.load(Relaxed),
            KEPT_MAX.load(Relaxed),
            budget_pages(),
            budget_pages() * PAGE >> 20,
            LISTED_MAX.load(Relaxed),
            regions_limit(),
            d(RUNS),
            d(RUN_PAGES)
        ),
        Mode::Verify => format!(
            "as if 1: kept {} pages (most {}, budget {}), releases it would run {} ({} pages)",
            KEPT_NOW.load(Relaxed),
            KEPT_MAX.load(Relaxed),
            budget_pages(),
            d(RUNS),
            d(RUN_PAGES)
        ),
        _ => "nothing changed".to_string(),
    };
    format!(
        "heap L keep (LARP_HEAPL_KEEP={}) {label}: {:.0} frames, site {} ({}; {:.3} ms a call, main thread); a frame: released at the site {:.1} pages, \
         elsewhere {:.1}, heap-L maps {:.1} (first maps {}); released then mapped again within 1 / 4 / 20 / later frames: {} / {} / {} / {} \
         (same physical page {:.0} %), not mapped again yet {} ({} of them over 20 frames); calls by thread (a frame: calls/ms): {}; \
         heap L: pages mapped {}, free pages {} (least {}); {}; old bytes at a fresh map: {} of {} looked at; must be zero: release \
         outside the site {}, heap-L map over a shown page {}, site calls with no free page {}, listed regions >= {} {}, kept over \
         the budget after the site {}; threads sorted at the trampoline: {}",
        mode_text(),
        frames,
        d(SITE_CALLS),
        if BASE.load(Relaxed) != 0 { "in place" } else if HEAP[0].load(Relaxed) == 0 { "heap L not seen yet" } else { "NOT in place" },
        d(SITE_NS) as f64 / calls / 1e6,
        d(SITE_PAGES) as f64 / frames,
        d(OTHER_PAGES) as f64 / frames,
        d(MAPS) as f64 / frames,
        d(FIRST_MAPS),
        d(AGAIN_1),
        d(AGAIN_4),
        d(AGAIN_20),
        d(AGAIN_LATER),
        if again > 0 { d(AGAIN_SAME) as f64 * 100.0 / again as f64 } else { 0.0 },
        pending,
        pending_old,
        if by.is_empty() { "none".to_string() } else { by.join("; ") },
        HELD_NOW.load(Relaxed),
        FREE_NOW.load(Relaxed),
        if free_min == u64::MAX { 0 } else { free_min },
        part,
        d(STALE_FOUND),
        d(STALE_SAMPLED),
        d(FALLBACK),
        d(OVER_MAPPED),
        d(NO_FREE),
        LISTED_DANGER,
        d(LISTED_HIGH),
        d(OVER_BUDGET),
        CLASSES
            .iter()
            .zip(SORTED.iter())
            .take(6)
            .map(|(name, n)| format!("{name} {}", n.load(Relaxed)))
            .collect::<Vec<_>>()
            .join(", "),
    )
}

/// The 5 s line and the line at exit, started once.
fn lines() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::info!(
            "heap L keep (LARP_HEAPL_KEEP={}): budget {} MB, regions {}; a line every 5 s and at exit",
            mode_text(),
            budget_pages() * PAGE >> 20,
            regions_limit()
        );
        let _ = std::thread::Builder::new().name("larp-heapl-keep".into()).spawn(|| {
            let mut since = Snap::now();
            loop {
                std::thread::sleep(std::time::Duration::from_secs(5));
                tracing::info!("{}", line("5 s", &since, false));
                since = Snap::now();
            }
        });
        unsafe extern "C" {
            fn atexit(f: extern "C" fn()) -> i32;
        }
        extern "C" fn at_crt_exit() {
            let _ = std::panic::catch_unwind(|| tracing::info!("{}", line("at exit (whole run)", &Snap::zero(), true)));
        }
        // SAFETY: registers a function of ours with the C runtime.
        unsafe { atexit(at_crt_exit) };
    });
}
