//! `LARP_HEAP_TRACK=report`: who allocates the process heap's bytes.
//!
//! Why: in flight F0-clean-4laps `LARP_RAM_ACCOUNT` showed the process's
//! default heap growing about 175 MB a minute (committed 6,442 -> 9,236 MB in
//! sixteen minutes) while every structure the account names stayed flat.
//! Rust code allocates from that heap (a release build has no global
//! allocator of its own: `std::alloc::System` is `HeapAlloc` on the default
//! heap), and so does the title's default allocation (`larp_hle` xmem
//! `XMemAllocDefault` calls `std::alloc::alloc`); the D3D12 runtime and the
//! driver call `HeapAlloc` themselves and are not seen here.
//!
//! A global allocator for release builds (diagnostics builds have
//! `crate::copystat`'s `Counting`): every call goes to `INNER` unchanged.
//! With the switch unset (read once, at the first allocation, by
//! `GetEnvironmentVariableW`, which does not allocate) the wrapper is one
//! relaxed load and a branch a call. On:
//! - Every allocation and free: live bytes and blocks by size class, in 16
//!   shards (a thread's own, so threads do not share a cache line).
//! - Byte sampling: a thread takes a sample each time its allocations pass
//!   another [`STEP`] bytes, and every allocation of [`STEP`] or more is a
//!   sample; a sample weighs [`STEP`] (or its size) and records its call
//!   chain ([`DEPTH`] return addresses, `RtlCaptureStackBackTrace`, no
//!   allocation) as a site in a fixed table. Its address goes into a fixed
//!   table of live samples so its free takes the weight off its site. A free
//!   first reads a 256 KiB counting filter of sampled addresses (one L2 read)
//!   and probes the table only on a hit.
//! - Nothing allocated inside the hook; nothing symbolised on the hot path.
//!
//! Lines (INFO): every 60 s and at exit: live bytes and blocks of the Rust
//! allocator by size class and in all; the fifteen sites with the most live
//! sampled bytes and the fifteen that grew most since the last line, each as
//! module+offset return addresses, innermost first (symbolise offline with
//! the build's PDB); samples taken, their mean capture time, samples dropped
//! (a table full). The remainder of the default heap (its allocated total
//! less the Rust live bytes) is the runtime's, the driver's and other
//! modules' own `HeapAlloc` calls.
//!
//! Cost: off, one load a call. On: two relaxed adds on the thread's own
//! shard per call, one filter read per free; one stack capture (a few us)
//! per [`STEP`] bytes a thread allocates: a thread that allocates 64 MB in a
//! frame takes 16 samples, well under 0.1 ms.

#![cfg_attr(feature = "diagnostics", allow(dead_code))]

use std::alloc::{GlobalAlloc, Layout};

/// The allocator under the counting one: mimalloc (feature `mimalloc`, on by
/// default: per-thread heaps, no global heap lock), else the system's.
#[cfg(feature = "mimalloc")]
pub(crate) static INNER: mimalloc::MiMalloc = mimalloc::MiMalloc;
#[cfg(not(feature = "mimalloc"))]
pub(crate) static INNER: std::alloc::System = std::alloc::System;
use std::cell::Cell;
use std::sync::atomic::{AtomicI64, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::Instant;

/// Bytes between two samples of a thread, and the size from which every
/// allocation is a sample.
const STEP: u64 = 4 << 20;
/// Return addresses kept per site.
const DEPTH: usize = 10;
const SITES: usize = 4096;
const SLOTS: usize = 1 << 17;
const FILTER: usize = 1 << 18;
const SHARDS: usize = 16;
const CLASSES: usize = 12;
const PROBE: usize = 64;

#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetEnvironmentVariableW(name: *const u16, buffer: *mut u16, size: u32) -> u32;
}

const UNKNOWN: u8 = 0;
const OFF: u8 = 1;
const ON: u8 = 2;
static MODE: AtomicU8 = AtomicU8::new(UNKNOWN);

#[inline(always)]
fn on() -> bool {
    match MODE.load(Relaxed) {
        ON => true,
        OFF => false,
        _ => init(),
    }
}

/// Reads the switch with no allocation.
#[cold]
fn init() -> bool {
    let key = "LARP_HEAP_TRACK\0".encode_utf16();
    let mut k = [0u16; 16];
    for (d, s) in k.iter_mut().zip(key) {
        *d = s;
    }
    let mut v = [0u16; 16];
    // SAFETY: a NUL-terminated name and a buffer of that many characters.
    let n = unsafe { GetEnvironmentVariableW(k.as_ptr(), v.as_mut_ptr(), v.len() as u32) } as usize;
    let report: [u16; 6] = [b'r' as u16, b'e' as u16, b'p' as u16, b'o' as u16, b'r' as u16, b't' as u16];
    let on = (n == 6 && v[..6] == report) || (n == 1 && v[0] == b'1' as u16);
    MODE.store(if on { ON } else { OFF }, Relaxed);
    on
}

/// Whether the switch is on (for the report thread's start).
pub(crate) fn enabled() -> bool {
    on()
}

#[repr(align(64))]
struct Shard {
    bytes: [AtomicI64; CLASSES],
    blocks: [AtomicI64; CLASSES],
}

static SHARD: [Shard; SHARDS] =
    [const { Shard { bytes: [const { AtomicI64::new(0) }; CLASSES], blocks: [const { AtomicI64::new(0) }; CLASSES] } }; SHARDS];
static NEXT_SHARD: AtomicUsize = AtomicUsize::new(0);

fn class(size: usize) -> usize {
    // <64, <256, <1K, ... by fours: 64 << 2k.
    let mut c = 0;
    let mut bound = 64usize;
    while c < CLASSES - 1 && size >= bound {
        bound <<= 2;
        c += 1;
    }
    c
}

const CLASS_NAMES: [&str; CLASSES] =
    ["<64", "<256", "<1K", "<4K", "<16K", "<64K", "<256K", "<1M", "<4M", "<16M", "<64M", "64M+"];

struct Site {
    hash: AtomicU32,
    frames: [AtomicUsize; DEPTH],
    live: AtomicI64,
    samples: AtomicI64,
}

static SITE: [Site; SITES] = [const {
    Site {
        hash: AtomicU32::new(0),
        frames: [const { AtomicUsize::new(0) }; DEPTH],
        live: AtomicI64::new(0),
        samples: AtomicI64::new(0),
    }
}; SITES];

/// A live sample: its address (0 free, 1 a free slot that was used), its
/// site and its weight.
struct Slot {
    at: AtomicUsize,
    site: AtomicU32,
    weight: AtomicU64,
}

static SLOT: [Slot; SLOTS] =
    [const { Slot { at: AtomicUsize::new(0), site: AtomicU32::new(0), weight: AtomicU64::new(0) } }; SLOTS];
static FILTERED: [AtomicU8; FILTER] = [const { AtomicU8::new(0) }; FILTER];

/// Samples taken, nanoseconds in their captures, samples dropped (slot or
/// site table full).
static COUNTS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

thread_local! {
    static MY_SHARD: Cell<usize> = const { Cell::new(usize::MAX) };
    static SINCE: Cell<u64> = const { Cell::new(0) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
}

fn hash(at: usize) -> usize {
    (at >> 4).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 20
}

fn shard() -> &'static Shard {
    let i = MY_SHARD.with(|s| {
        let mut i = s.get();
        if i == usize::MAX {
            i = NEXT_SHARD.fetch_add(1, Relaxed) % SHARDS;
            s.set(i);
        }
        i
    });
    &SHARD[i]
}

fn made(at: *mut u8, size: usize) {
    let c = class(size);
    let s = shard();
    s.bytes[c].fetch_add(size as i64, Relaxed);
    s.blocks[c].fetch_add(1, Relaxed);
    let weight = if size as u64 >= STEP {
        size as u64
    } else {
        let take = SINCE.with(|t| {
            let n = t.get() + size as u64;
            if n >= STEP {
                t.set(n - STEP);
                true
            } else {
                t.set(n);
                false
            }
        });
        if !take {
            return;
        }
        STEP
    };
    if BUSY.with(|b| b.replace(true)) {
        return;
    }
    sample(at as usize, weight);
    BUSY.with(|b| b.set(false));
}

#[cold]
fn sample(at: usize, weight: u64) {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    let t = Instant::now();
    let mut frames = [std::ptr::null_mut(); DEPTH];
    let mut h = 0u32;
    // SAFETY: a buffer of DEPTH pointers; skips this function and the hook.
    let n = unsafe { RtlCaptureStackBackTrace(2, DEPTH as u32, frames.as_mut_ptr(), &mut h) } as usize;
    COUNTS[0].fetch_add(1, Relaxed);
    COUNTS[1].fetch_add(t.elapsed().as_nanos() as u64, Relaxed);
    let key = h | 1;
    // The site: found by hash, or claimed.
    let mut site = None;
    let start = key as usize % SITES;
    for k in 0..PROBE {
        let i = (start + k) % SITES;
        let s = &SITE[i];
        match s.hash.load(Relaxed) {
            0 => {
                if s.hash.compare_exchange(0, key, Relaxed, Relaxed).is_ok() {
                    for (d, &f) in s.frames.iter().zip(&frames[..n]) {
                        d.store(f as usize, Relaxed);
                    }
                    site = Some(i);
                    break;
                } else if s.hash.load(Relaxed) == key {
                    site = Some(i);
                    break;
                }
            }
            v if v == key => {
                site = Some(i);
                break;
            }
            _ => {}
        }
    }
    let Some(i) = site else {
        COUNTS[2].fetch_add(1, Relaxed);
        return;
    };
    // The slot for the free.
    let start = hash(at) % SLOTS;
    for k in 0..PROBE {
        let slot = &SLOT[(start + k) % SLOTS];
        let was = slot.at.load(Relaxed);
        if (was == 0 || was == 1) && slot.at.compare_exchange(was, at, Relaxed, Relaxed).is_ok() {
            slot.site.store(i as u32, Relaxed);
            slot.weight.store(weight, Relaxed);
            SITE[i].live.fetch_add(weight as i64, Relaxed);
            SITE[i].samples.fetch_add(1, Relaxed);
            FILTERED[hash(at) % FILTER].fetch_add(1, Relaxed);
            return;
        }
    }
    COUNTS[2].fetch_add(1, Relaxed);
}

fn freed(at: *mut u8, size: usize) {
    let c = class(size);
    let s = shard();
    s.bytes[c].fetch_sub(size as i64, Relaxed);
    s.blocks[c].fetch_sub(1, Relaxed);
    let at = at as usize;
    let f = &FILTERED[hash(at) % FILTER];
    if f.load(Relaxed) == 0 {
        return;
    }
    let start = hash(at) % SLOTS;
    for k in 0..PROBE {
        let slot = &SLOT[(start + k) % SLOTS];
        match slot.at.load(Relaxed) {
            0 => return,
            v if v == at => {
                if slot.at.compare_exchange(at, 1, Relaxed, Relaxed).is_ok() {
                    let site = slot.site.load(Relaxed) as usize;
                    SITE[site].live.fetch_sub(slot.weight.load(Relaxed) as i64, Relaxed);
                    let _ = f.fetch_update(Relaxed, Relaxed, |n| n.checked_sub(1));
                }
                return;
            }
            _ => {}
        }
    }
}

/// The release build's allocator: [`INNER`], counted when the switch is on.
pub(crate) struct Tracked;

/// Diagnostics builds keep `crate::copystat`'s allocator.
#[cfg(not(feature = "diagnostics"))]
#[global_allocator]
static TRACKED: Tracked = Tracked;

// SAFETY: every call goes to `INNER` unchanged; counters are kept beside.
unsafe impl GlobalAlloc for Tracked {
    #[inline]
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract, passed on.
        let at = unsafe { INNER.alloc(layout) };
        if !at.is_null() && on() {
            made(at, layout.size());
        }
        at
    }

    #[inline]
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: as above.
        let at = unsafe { INNER.alloc_zeroed(layout) };
        if !at.is_null() && on() {
            made(at, layout.size());
        }
        at
    }

    #[inline]
    unsafe fn dealloc(&self, at: *mut u8, layout: Layout) {
        if on() {
            freed(at, layout.size());
        }
        // SAFETY: as above.
        unsafe { INNER.dealloc(at, layout) }
    }

    #[inline]
    unsafe fn realloc(&self, at: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: as above.
        let new = unsafe { INNER.realloc(at, layout, new_size) };
        if !new.is_null() && on() {
            freed(at, layout.size());
            made(new, new_size);
        }
        new
    }
}

/// Module and offset of a return address ("larp.exe+0x1234").
fn place(at: usize) -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW,
        GetModuleHandleExW,
    };
    let mut module = std::ptr::null_mut();
    // SAFETY: an address in the process; the module's reference left alone.
    let ok = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            at as *const u16,
            &mut module,
        )
    } != 0;
    if !ok {
        return format!("{at:#x}");
    }
    let mut name = [0u16; 260];
    // SAFETY: a buffer of that many characters.
    let n = unsafe { GetModuleFileNameW(module, name.as_mut_ptr(), name.len() as u32) } as usize;
    let full = String::from_utf16_lossy(&name[..n]);
    let short = full.rsplit(['\\', '/']).next().unwrap_or("?").to_owned();
    format!("{short}+{:#x}", at - module as usize)
}

fn chain(i: usize) -> String {
    SITE[i]
        .frames
        .iter()
        .map(|f| f.load(Relaxed))
        .take_while(|&f| f != 0)
        .map(place)
        .collect::<Vec<_>>()
        .join(" < ")
}

/// Starts the line's thread once, when the switch is on
/// (`crate::ramacct::second`).
pub(crate) fn start() {
    if !enabled() {
        return;
    }
    tracing::info!(
        "LARP_HEAP_TRACK=report: the Rust allocator's live bytes by size class, and sampled call sites (one sample per \
         {} MB a thread allocates, every allocation of that size or more), a line every 60 s and at exit",
        STEP >> 20
    );
    crate::stall::on_exit(at_exit);
    let _ = std::thread::Builder::new().name("larp heap track".into()).spawn(|| {
        let mut before = vec![0i64; SITES];
        loop {
            std::thread::sleep(std::time::Duration::from_secs(60));
            line(&mut before, "");
        }
    });
}

fn at_exit() {
    let mut before = vec![0i64; SITES];
    line(&mut before, " (at exit; growth = since the start)");
}

fn line(before: &mut [i64], when: &str) {
    let mb = |b: i64| b as f64 / (1 << 20) as f64;
    let mut bytes = [0i64; CLASSES];
    let mut blocks = [0i64; CLASSES];
    for s in &SHARD {
        for c in 0..CLASSES {
            bytes[c] += s.bytes[c].load(Relaxed);
            blocks[c] += s.blocks[c].load(Relaxed);
        }
    }
    let classes = (0..CLASSES)
        .filter(|&c| blocks[c] != 0)
        .map(|c| format!("{} {:.0} MB in {}", CLASS_NAMES[c], mb(bytes[c]), blocks[c]))
        .collect::<Vec<_>>()
        .join(", ");
    let live: Vec<(usize, i64, i64)> = (0..SITES)
        .filter(|&i| SITE[i].hash.load(Relaxed) != 0)
        .map(|i| {
            let l = SITE[i].live.load(Relaxed);
            (i, l, l - before[i])
        })
        .collect();
    let mut by_live = live.clone();
    by_live.sort_by_key(|s| std::cmp::Reverse(s.1));
    let mut by_growth = live.clone();
    by_growth.sort_by_key(|s| std::cmp::Reverse(s.2));
    let show = |v: &[(usize, i64, i64)]| {
        v.iter()
            .take(15)
            .enumerate()
            .map(|(k, &(i, l, g))| format!("[{}] live {:.0} MB grew {:+.0} MB: {}", k + 1, mb(l), mb(g), chain(i)))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    let [samples, ns, dropped] = [0, 1, 2].map(|i| COUNTS[i].load(Relaxed));
    tracing::info!(
        "heap track (LARP_HEAP_TRACK){when}: the Rust allocator's live bytes {:.0} MB in {} blocks ({classes}); samples \
         {samples} (mean capture {:.1} us), dropped {dropped}; sites {}; top 15 by live sampled bytes: {}",
        mb(bytes.iter().sum()),
        blocks.iter().sum::<i64>(),
        ns as f64 / samples.max(1) as f64 / 1e3,
        live.len(),
        show(&by_live),
    );
    tracing::info!("heap track (LARP_HEAP_TRACK){when}: top 15 by growth since the last line: {}", show(&by_growth));
    for &(i, l, _) in &live {
        before[i] = l;
    }
}
