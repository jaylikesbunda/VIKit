//! `LARP_RECSET_CHECK=1|full|poison[,every=<n>]` (off by default; read at
//! start): a tripwire on the title's own record containers, the structure
//! an earlier crash found broken by the title's own compaction. Ported from
//! the earlier layer's `recset.rs`. REPORT ONLY: no title value is changed;
//! only `poison` writes (into buffers the title is freeing, see below).
//!
//! Port notes: frames are `larp_gpu::frame::current()`; the earlier layer's
//! job names, write ring and one-step unwind are not in this layer, so the
//! lines say "unknown" / "not kept" for them. Panics in our routines are
//! caught (`crate::hookguard`); the return pairing (the open-operation stack
//! and the return address taken) is done outside the catch, so a caught
//! panic never leaves a return unpaired.
//!
//! The container (0x30 bytes): +8 base, +0x18 type mask (u64, bit = record
//! type), +0x20 id mask (bit = id & 31), +0x24 count, +0x26 used, +0x28 cap,
//! +0x2a flags (u16 each). Records fill top-down from base + cap; a record
//! header is 0x10 bytes: +8 id, +0xe size (u8), +0xf type (u8; 0 = dead).
//! No operation takes a lock.
//!
//! **Hooks** (all bytes compared with the known build first; on any
//! difference nothing is placed): entries of reserve/grow 0x144da2e30,
//! compact 0x145296600, clear (the walker) 0x144dd1b90, destroy 0x144db66c0,
//! release 0x144dd1ca0, and with `full` push 0x144da2d90; the return of each
//! container operation through `callhook::after_stub`; the three buffer frees
//! (calls of 0x140018ce0) at 0x144da2ea4 (grow), 0x145296726 (compact),
//! 0x144db66d1 (destroy).
//!
//! **Two threads.** A table of 512 buckets x 8 words (one cache line a
//! bucket) keyed by the container's address holds an owner word (container,
//! thread, operation, depth): taken by one compare-and-swap at an
//! operation's entry, given back by one exchange at its return (the same
//! thread nesting, push > reserve > compact or destroy > clear, adds depth).
//! Another thread's word found there counts `recset_two_threads` and the
//! first 16 are logged with both threads, both operations, both return
//! addresses and the frame. An owner word older than 1 s is taken over and counted
//! `stale` (an operation left by an exception), not as two threads.
//!
//! **Consistency walk** (the brief's rule): from base + cap - used, `count`
//! records, each with size >= 0x10, type 0..0x24, inside [base, base + cap),
//! a type 0x1a record 0x30 bytes, and the sizes summing to `used` (count x
//! 0x10 <= used <= cap). Where: entry of compact and clear, the grow free
//! site (old buffer, header unchanged), return of compact, return of push
//! (`full`, every n-th push a thread makes, default every one; cap is a u16
//! so every container is under 64 KiB); at the return of clear and destroy
//! count and used must be 0; at release the record must lie in the clearing
//! container's records and a type 0x1e record's pointer at +0x10 must be a
//! user address (the crash's instruction 0x144dd1cd7 dereferences it). A
//! failure counts `recset_inconsistent`; the first 16 are logged (container,
//! owner vtable at -0x18 and count at -8, header, check, first bad record,
//! 64 bytes there, the operation and thread, the layer's ring writes over
//! the block) and the first 4 blocks [base - 0x40, base + cap + 0x40) are
//! saved to the run folder (`recset-<pid>-<n>-<addr>.bin`). A live record
//! whose type or id bit is missing from the masks is counted `mask odd`
//! (info: the dedup / copy paths are not read).
//!
//! **Poison** (`poison`, not in `1`/`full`): at the three free sites the old
//! buffer [base, base + cap) is filled with 0xFD before the game frees it,
//! so a stale reader reads recognisable bytes (type 0xfd fails the walk at
//! once). Risk: it writes game memory (only memory being freed) and costs a
//! fill of up to 64 KiB a free, which changes timing slightly. Not noted in
//! the layer's write ring (it would push real entries out); counted here.
//!
//! Lines: `recset check:` every 5 s and a summary at exit; the crash report
//! prints the last 64 events (operation, container, thread, frame) and the
//! counters (`crash_lines`). The hooks time themselves (TSC); the thunks'
//! own cost is an estimate (0.03 us an operation).

use std::cell::{Cell, RefCell};
use std::ptr::null_mut;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicUsize, Ordering::{AcqRel, Acquire, Relaxed}};
use std::time::{Duration, Instant};

use larp_loader::callhook::{self, Regs};

use crate::hookguard::guard;

/// Frames begun (`larp_gpu::frame`).
fn frames_begun() -> u64 {
    larp_gpu::frame::current()
}

const PREFERRED: u64 = 0x1_4000_0000;

// ---- the places (RVAs) and their bytes ----

const PUSH: usize = 0x04da_2d90;
const RESERVE: usize = 0x04da_2e30;
const COMPACT: usize = 0x0529_6600;
const CLEAR: usize = 0x04dd_1b90;
const DESTROY: usize = 0x04db_66c0;
const RELEASE: usize = 0x04dd_1ca0;
const FREE: usize = 0x0001_8ce0;
const GROW_FREE: usize = 0x04da_2ea4;
const COMPACT_FREE: usize = 0x0529_6726;
const DESTROY_FREE: usize = 0x04db_66d1;

/// (RVA, bytes, what): every byte relied on.
const CHECKS: &[(usize, &[u8], &str)] = &[
    (PUSH, &[0x41, 0x56, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x28, 0x41, 0x80, 0xc1, 0x10, 0x89, 0xd7, 0x44], "push"),
    (RESERVE, &[0x41, 0x56, 0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xec, 0x20, 0x0f, 0xb7, 0x69, 0x26, 0x0f, 0xb7], "reserve/grow"),
    (COMPACT, &[0x55, 0x41, 0x57, 0x41, 0x56, 0x41, 0x55, 0x41, 0x54, 0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x18], "compact"),
    (CLEAR, &[0x56, 0x57, 0x53, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce, 0x48, 0x8b, 0x09, 0xe8, 0x7e, 0x00], "clear (walker)"),
    (DESTROY, &[0x56, 0x48, 0x83, 0xec, 0x20, 0x48, 0x89, 0xce, 0xe8, 0xc3, 0xb4, 0x01, 0x00], "destroy"),
    (RELEASE, &[0x56, 0x48, 0x83, 0xec, 0x20, 0x0f, 0xb6, 0x41, 0x0f, 0x83, 0xc0, 0xef, 0x83, 0xf8, 0x13, 0x77], "release"),
    (0x04dd_1cd7, &[0xf0, 0xff, 0x49, 0x10], "release type 0x1e: lock dec [rcx+0x10]"),
    // mov rcx,[r14+8]; call free; mov rcx,r14; mov [r14+8],rbx; mov [r14+0x28],di
    (GROW_FREE - 4, &[0x49, 0x8b, 0x4e, 0x08, 0xe8, 0x37, 0x5e, 0x27, 0xfb, 0x4c, 0x89, 0xf1, 0x49, 0x89, 0x5e, 0x08, 0x66, 0x41, 0x89, 0x7e, 0x28], "grow free"),
    // mov rax,[rbp]; mov r14,[rax]; sub rsp,0x20; mov rcx,r14; call free; add rsp,0x20; mov rax,[rbp-8]; mov [rsi+8],rax; mov [rsi+0x28],di
    (
        COMPACT_FREE - 14,
        &[
            0x48, 0x8b, 0x45, 0x00, 0x4c, 0x8b, 0x30, 0x48, 0x83, 0xec, 0x20, 0x4c, 0x89, 0xf1, 0xe8, 0xb5, 0x25, 0xd8, 0xfa, 0x48, 0x83, 0xc4, 0x20, 0x48,
            0x8b, 0x45, 0xf8, 0x48, 0x89, 0x46, 0x08, 0x66, 0x89, 0x7e, 0x28,
        ],
        "compact free",
    ),
    // mov rcx,[rsi+8]; call free; mov word [rsi+0x28],0
    (DESTROY_FREE - 4, &[0x48, 0x8b, 0x4e, 0x08, 0xe8, 0x0a, 0x26, 0x26, 0xfb, 0x66, 0xc7, 0x46, 0x28, 0x00, 0x00], "destroy free"),
];

// ---- operations ----

const OP_PUSH: u8 = 0;
const OP_RESERVE: u8 = 1;
const OP_COMPACT: u8 = 2;
const OP_CLEAR: u8 = 3;
const OP_DESTROY: u8 = 4;
const OP_RELEASE: u8 = 5;
const OP_FREE_GROW: u8 = 6;
const OP_FREE_COMPACT: u8 = 7;
const OP_FREE_DESTROY: u8 = 8;
const NOPS: usize = 9;
const OP_NAMES: [&str; NOPS] = ["push", "reserve", "compact", "clear", "destroy", "release", "free(grow)", "free(compact)", "free(destroy)"];

fn op_name(op: u8) -> &'static str {
    OP_NAMES.get(op as usize).copied().unwrap_or("?")
}

// ---- mode ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Mode {
    full: bool,
    poison: bool,
    every: u32,
}

pub(crate) fn parse(v: Option<&str>) -> Option<Mode> {
    let v = v.map(str::trim).unwrap_or("");
    if matches!(v, "" | "0" | "off") {
        return None;
    }
    let mut m = Mode { full: false, poison: false, every: 1 };
    let mut any = false;
    for part in v.split([',', '+', ' ']).map(str::trim).filter(|p| !p.is_empty()) {
        if let Some(n) = part.strip_prefix("every=") {
            m.every = n.parse::<u32>().unwrap_or(1).max(1);
            continue;
        }
        match part {
            "1" | "on" => any = true,
            "full" => (m.full, any) = (true, true),
            "poison" => (m.poison, any) = (true, true),
            _ => {}
        }
    }
    any.then_some(m)
}

static PLACED: AtomicBool = AtomicBool::new(false);
static FULL: AtomicBool = AtomicBool::new(false);
static POISON: AtomicBool = AtomicBool::new(false);
static EVERY: AtomicU32 = AtomicU32::new(1);
static BASE: AtomicU64 = AtomicU64::new(0);
static SIZE: AtomicU64 = AtomicU64::new(0);
static STUB: AtomicU64 = AtomicU64::new(0);
/// TSC ticks a microsecond (calibrated at install).
static TSC_PER_US: AtomicU64 = AtomicU64::new(3000);

#[inline]
fn tsc() -> u64 {
    // SAFETY: no requirements.
    unsafe { core::arch::x86_64::_rdtsc() }
}

// ---- rare counters ----

static TWO_THREADS: AtomicU64 = AtomicU64::new(0);
static INCONSISTENT: AtomicU64 = AtomicU64::new(0);
static MASK_ODD: AtomicU64 = AtomicU64::new(0);
static STALE: AtomicU64 = AtomicU64::new(0);
static UNTRACKED: AtomicU64 = AtomicU64::new(0);
static UNALIGNED: AtomicU64 = AtomicU64::new(0);
static UNPAIRED: AtomicU64 = AtomicU64::new(0);
static FREE_UNMATCHED: AtomicU64 = AtomicU64::new(0);
static POISONED: AtomicU64 = AtomicU64::new(0);
static POISON_BYTES: AtomicU64 = AtomicU64::new(0);
static RELEASE_OTHER: AtomicU64 = AtomicU64::new(0);
static THREAD_OVERFLOW: AtomicU64 = AtomicU64::new(0);
static DISTINCT: AtomicU64 = AtomicU64::new(0);
/// Two-thread pairs: [this thread's op][the owner's op].
static PAIRS: [[AtomicU32; NOPS]; NOPS] = [const { [const { AtomicU32::new(0) }; NOPS] }; NOPS];
const TOLD_MOST: u64 = 16;
const SAVES_MOST: usize = 4;
static SAVES: Mutex<Vec<(String, Vec<u8>)>> = Mutex::new(Vec::new());
static SAVED: AtomicUsize = AtomicUsize::new(0);

/// Containers seen: a 2^20-bit map of hashed addresses (approximate).
static SEEN: [AtomicU64; 1 << 14] = [const { AtomicU64::new(0) }; 1 << 14];

#[inline]
fn hash(c: u64) -> u64 {
    (c >> 3).wrapping_mul(0x9E37_79B9_7F4A_7C15)
}

#[inline]
fn seen(c: u64) {
    let bit = hash(c) >> 44; // 20 bits
    let (w, b) = ((bit >> 6) as usize, 1u64 << (bit & 63));
    if SEEN[w].load(Relaxed) & b == 0 && SEEN[w].fetch_or(b, Relaxed) & b == 0 {
        DISTINCT.fetch_add(1, Relaxed);
    }
}

// ---- per-thread records (written by their thread only) ----

const EVENTS: usize = 64;
const MAX_THREADS: usize = 4096;

struct ThreadRec {
    tid: u32,
    idx: u16,
    pos: AtomicU64,
    /// (tsc, container, op | exit << 5 | frame << 8)
    ev: [[AtomicU64; 3]; EVENTS],
    calls: [AtomicU64; NOPS],
    ticks: AtomicU64,
    walks: AtomicU64,
    pushes: AtomicU64,
}

static THREADS: [AtomicPtr<ThreadRec>; MAX_THREADS] = [const { AtomicPtr::new(null_mut()) }; MAX_THREADS];
static NEXT_IDX: AtomicUsize = AtomicUsize::new(0);

#[inline]
fn bump(a: &AtomicU64, n: u64) {
    a.store(a.load(Relaxed).wrapping_add(n), Relaxed);
}

fn tid_now() -> u32 {
    // SAFETY: no arguments.
    unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }
}

thread_local! {
    static ME: Cell<*const ThreadRec> = const { Cell::new(std::ptr::null()) };
    static OPEN: RefCell<Vec<Frame>> = const { RefCell::new(Vec::new()) };
}

/// This thread's thread-locals are there (not during the thread's end).
fn tls_ok() -> bool {
    ME.try_with(|_| ()).is_ok() && OPEN.try_with(|_| ()).is_ok()
}

fn me() -> &'static ThreadRec {
    let p = ME.with(Cell::get);
    if !p.is_null() {
        // SAFETY: leaked below, never freed.
        return unsafe { &*p };
    }
    let i = NEXT_IDX.fetch_add(1, Relaxed);
    let idx = if i < MAX_THREADS - 1 {
        i
    } else {
        THREAD_OVERFLOW.fetch_add(1, Relaxed);
        MAX_THREADS - 1
    };
    let rec: &'static ThreadRec = Box::leak(Box::new(ThreadRec {
        tid: tid_now(),
        idx: idx as u16,
        pos: AtomicU64::new(0),
        ev: [const { [const { AtomicU64::new(0) }; 3] }; EVENTS],
        calls: [const { AtomicU64::new(0) }; NOPS],
        ticks: AtomicU64::new(0),
        walks: AtomicU64::new(0),
        pushes: AtomicU64::new(0),
    }));
    if i < MAX_THREADS - 1 {
        THREADS[idx].store((rec as *const ThreadRec).cast_mut(), Relaxed);
    }
    ME.with(|m| m.set(rec));
    rec
}

#[inline]
fn event(rec: &ThreadRec, op: u8, exit: bool, c: u64) {
    let p = rec.pos.load(Relaxed);
    let e = &rec.ev[(p as usize) % EVENTS];
    e[0].store(tsc(), Relaxed);
    e[1].store(c, Relaxed);
    e[2].store(u64::from(op) | u64::from(exit) << 5 | (frames_begun() & 0xff_ffff_ffff) << 8, Relaxed);
    rec.pos.store(p + 1, Relaxed);
}

// ---- owner words ----

const KEY_BITS: u64 = (1 << 44) - 1;
const DEPTH_ONE: u64 = 1 << 60;
const BUCKETS: usize = 512;

#[repr(align(64))]
struct Bucket([AtomicU64; 8]);

#[repr(align(64))]
struct Side {
    ret: AtomicU64,
    ret_slot: AtomicU64,
    job: AtomicU64,
    tsc: AtomicU64,
    frame: AtomicU64,
}

static TABLE: [Bucket; BUCKETS] = [const { Bucket([const { AtomicU64::new(0) }; 8]) }; BUCKETS];
static SIDE: [Side; BUCKETS * 8] = [const {
    Side { ret: AtomicU64::new(0), ret_slot: AtomicU64::new(0), job: AtomicU64::new(0), tsc: AtomicU64::new(0), frame: AtomicU64::new(0) }
}; BUCKETS * 8];

pub(crate) fn pack(c: u64, idx: u16, op: u8) -> u64 {
    (c >> 3) & KEY_BITS | (u64::from(idx) & 0xfff) << 44 | (u64::from(op) & 0xf) << 56 | DEPTH_ONE
}
fn key_of(v: u64) -> u64 {
    v & KEY_BITS
}
fn thread_of(v: u64) -> u16 {
    ((v >> 44) & 0xfff) as u16
}
fn op_of(v: u64) -> u8 {
    ((v >> 56) & 0xf) as u8
}
fn depth_of(v: u64) -> u64 {
    v >> 60
}

#[derive(Clone, Copy, Default)]
enum Track {
    #[default]
    None,
    Owned(usize),
    Nested(usize),
}

struct Frame {
    ret: u64,
    op: u8,
    c: u64,
    track: Track,
}

/// The job this thread runs: not known in this layer (0).
fn job_fn() -> u64 {
    0
}

fn write_side(i: usize, ret: u64, ret_slot: u64) {
    let s = &SIDE[i];
    s.ret.store(ret, Relaxed);
    s.ret_slot.store(ret_slot, Relaxed);
    s.job.store(job_fn(), Relaxed);
    s.tsc.store(tsc(), Relaxed);
    s.frame.store(frames_begun(), Relaxed);
}

/// An operation `op` on container `c` begins on this thread.
fn enter(rec: &ThreadRec, c: u64, op: u8, ret: u64, ret_slot: u64) -> Track {
    if c == 0 || c & 7 != 0 || c >= 1 << 47 {
        UNALIGNED.fetch_add(1, Relaxed);
        return Track::None;
    }
    let b = (hash(c) >> 55) as usize;
    let k = (c >> 3) & KEY_BITS;
    let bucket = &TABLE[b].0;
    for (i, w) in bucket.iter().enumerate() {
        let v = w.load(Acquire);
        if v != 0 && key_of(v) == k {
            if thread_of(v) == rec.idx {
                if depth_of(v) < 15 {
                    w.fetch_add(DEPTH_ONE, Relaxed);
                    return Track::Nested(b * 8 + i);
                }
                return Track::None;
            }
            let side = &SIDE[b * 8 + i];
            let age = tsc().wrapping_sub(side.tsc.load(Relaxed));
            if age > TSC_PER_US.load(Relaxed) * 1_000_000 {
                if w.compare_exchange(v, pack(c, rec.idx, op), AcqRel, Relaxed).is_ok() {
                    STALE.fetch_add(1, Relaxed);
                    write_side(b * 8 + i, ret, ret_slot);
                    return Track::Owned(b * 8 + i);
                }
                return Track::None;
            }
            two_threads(rec, c, op, ret, ret_slot, v, b * 8 + i);
            return Track::None;
        }
    }
    let mine = pack(c, rec.idx, op);
    for (i, w) in bucket.iter().enumerate() {
        if w.compare_exchange(0, mine, AcqRel, Relaxed).is_ok() {
            write_side(b * 8 + i, ret, ret_slot);
            // Another thread that claimed another word of the bucket for the
            // same container at the same moment.
            for (j, o) in bucket.iter().enumerate() {
                let v = o.load(Acquire);
                if j != i && v != 0 && key_of(v) == k && thread_of(v) != rec.idx {
                    two_threads(rec, c, op, ret, ret_slot, v, b * 8 + j);
                    break;
                }
            }
            return Track::Owned(b * 8 + i);
        }
    }
    UNTRACKED.fetch_add(1, Relaxed);
    Track::None
}

fn leave(track: Track) {
    match track {
        Track::None => {}
        Track::Nested(i) => {
            TABLE[i / 8].0[i % 8].fetch_sub(DEPTH_ONE, Relaxed);
        }
        Track::Owned(i) => {
            TABLE[i / 8].0[i % 8].swap(0, AcqRel);
        }
    }
}

// ---- the container ----

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Head {
    base: u64,
    tmask: u64,
    imask: u32,
    count: u16,
    used: u16,
    cap: u16,
    flags: u16,
}

pub(crate) fn head_from(b: &[u8; 0x30]) -> Head {
    let q = |o: usize| u64::from_le_bytes(b[o..o + 8].try_into().unwrap_or([0; 8]));
    let w = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    Head {
        base: q(8),
        tmask: q(0x18),
        imask: u32::from_le_bytes([b[0x20], b[0x21], b[0x22], b[0x23]]),
        count: w(0x24),
        used: w(0x26),
        cap: w(0x28),
        flags: w(0x2a),
    }
}

/// # Safety
/// `c` is a container the game is operating on (mapped).
unsafe fn head(c: u64) -> Head {
    // SAFETY: the caller's promise.
    head_from(&unsafe { std::ptr::read_volatile(c as *const [u8; 0x30]) })
}

fn head_text(h: &Head) -> String {
    format!(
        "base {:#x} type mask {:#x} id mask {:#x} count {} used {:#x} ({}) cap {:#x} flags {:#x}",
        h.base, h.tmask, h.imask, h.count, h.used, h.used, h.cap, h.flags
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bad {
    UsedOverCap,
    CountOverUsed,
    BadBase,
    PastTop,
    Small(u8),
    TypeRange(u8),
    Size1a(u8),
    Sum(u64),
    Newest(u64),
    Left,
    ReleaseOutside,
    ReleasePtr(u64),
}

fn bad_text(b: Bad, h: &Head) -> String {
    match b {
        Bad::UsedOverCap => "used > cap".into(),
        Bad::CountOverUsed => "count x 0x10 > used".into(),
        Bad::BadBase => "base not a user address with cap != 0".into(),
        Bad::PastTop => "a record runs past base + cap".into(),
        Bad::Small(s) => format!("record size {s:#x} < 0x10"),
        Bad::TypeRange(t) => format!("record type {t:#x} > 0x24"),
        Bad::Size1a(s) => format!("type 0x1a record of size {s:#x}, not 0x30"),
        Bad::Sum(s) => format!("record sizes sum to {s:#x} ({s}), used {:#x} ({})", h.used, h.used),
        Bad::Newest(r) => format!("push returned record {r:#x}, newest is base + cap - used = {:#x}", h.base + u64::from(h.cap) - u64::from(h.used)),
        Bad::Left => "count / used not 0 after the operation".into(),
        Bad::ReleaseOutside => "release of a record outside the clearing container's records".into(),
        Bad::ReleasePtr(p) => format!("type 0x1e record's pointer at +0x10 is {p:#x}, not a user address (the crash's dereference)"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Fail {
    bad: Bad,
    index: u32,
    at: u64,
}

/// The brief's walk over `h`'s records, each read by `rd` (16 bytes at an
/// address inside [base, base + cap)). The first failure, and the first
/// live record whose type or id bit is missing from the masks.
pub(crate) fn walk(h: &Head, rd: impl Fn(u64) -> [u8; 16]) -> (Option<Fail>, Option<(u32, u64)>) {
    let fail = |bad, index, at| (Some(Fail { bad, index, at }), None);
    if h.cap == 0 {
        return if h.count == 0 && h.used == 0 { (None, None) } else { fail(Bad::UsedOverCap, 0, h.base) };
    }
    if h.base < 1 << 16 || h.base >= 1 << 47 {
        return fail(Bad::BadBase, 0, h.base);
    }
    if h.used > h.cap {
        return fail(Bad::UsedOverCap, 0, h.base);
    }
    if u32::from(h.count) * 0x10 > u32::from(h.used) {
        return fail(Bad::CountOverUsed, 0, h.base);
    }
    let end = h.base + u64::from(h.cap);
    let start = end - u64::from(h.used);
    let mut pos = start;
    let mut odd = None;
    for i in 0..u32::from(h.count) {
        if pos + 0x10 > end {
            return fail(Bad::PastTop, i, pos);
        }
        let r = rd(pos);
        let (size, ty) = (r[0xe], r[0xf]);
        if size < 0x10 {
            return fail(Bad::Small(size), i, pos);
        }
        if ty > 0x24 {
            return fail(Bad::TypeRange(ty), i, pos);
        }
        if ty == 0x1a && size != 0x30 {
            return fail(Bad::Size1a(size), i, pos);
        }
        if pos + u64::from(size) > end {
            return fail(Bad::PastTop, i, pos);
        }
        let id = u32::from_le_bytes([r[8], r[9], r[10], r[11]]);
        if odd.is_none() && ty != 0 && (h.tmask & 1 << ty == 0 || h.imask & 1 << (id & 31) == 0) {
            odd = Some((i, pos));
        }
        pos += u64::from(size);
    }
    if pos != end {
        return (Some(Fail { bad: Bad::Sum(pos - start), index: u32::from(h.count), at: pos }), odd);
    }
    (None, odd)
}

/// Reads `buf.len()` bytes at `at` without faulting; false if not all there.
fn safe_read(at: u64, buf: &mut [u8]) -> bool {
    let mut n = 0usize;
    // SAFETY: the kernel reads; an unmapped page fails the call, not us.
    let ok = unsafe {
        windows_sys::Win32::System::Diagnostics::Debug::ReadProcessMemory(
            windows_sys::Win32::System::Threading::GetCurrentProcess(),
            at as *const _,
            buf.as_mut_ptr().cast(),
            buf.len(),
            &mut n,
        )
    } != 0;
    ok && n == buf.len()
}

fn ex(a: u64) -> String {
    let (base, size) = (BASE.load(Relaxed), SIZE.load(Relaxed));
    if a >= base && a < base + size { format!("{:#x}", a - base + PREFERRED) } else { format!("{a:#x}") }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect::<Vec<_>>().join(" ")
}

/// The walk at a check point; a failure counted and (the first 16) told.
fn check(rec: &ThreadRec, c: u64, op: u8, exit: bool, newest: Option<u64>) {
    bump(&rec.walks, 1);
    // SAFETY: the container of the operation running on this thread.
    let h = unsafe { head(c) };
    let fail = if let Some(r) = newest.filter(|&r| h.cap != 0 && r != h.base + u64::from(h.cap) - u64::from(h.used)) {
        (Some(Fail { bad: Bad::Newest(r), index: 0, at: r }), None)
    } else {
        // SAFETY: `walk` reads only inside [base, base + cap) of a buffer the
        // game holds for this container (base / cap checked first).
        walk(&h, |at| unsafe { std::ptr::read_volatile(at as *const [u8; 16]) })
    };
    if let Some((i, at)) = fail.1
        && MASK_ODD.fetch_add(1, Relaxed) < 4
    {
        let mut b = [0u8; 16];
        safe_read(at, &mut b);
        tracing::info!(
            "recset check: (info) container {c:#x} at {} {}: live record {i} at {at:#x} has a type or id bit missing from the masks ({}): {}",
            if exit { "return of" } else { "entry of" },
            op_name(op),
            head_text(&h),
            hex(&b)
        );
    }
    if let Some(f) = fail.0 {
        inconsistent(rec, c, op, exit, &h, f);
    }
}

fn inconsistent(rec: &ThreadRec, c: u64, op: u8, exit: bool, h: &Head, f: Fail) {
    let n = INCONSISTENT.fetch_add(1, Relaxed) + 1;
    if n > TOLD_MOST {
        return;
    }
    let mut owner = [0u8; 0x18];
    let owner_text = if safe_read(c.wrapping_sub(0x18), &mut owner) {
        format!(
            "owner (if a member at +0x18) vtable {} count {}",
            ex(u64::from_le_bytes(owner[0..8].try_into().unwrap_or([0; 8]))),
            u32::from_le_bytes(owner[0x10..0x14].try_into().unwrap_or([0; 4]))
        )
    } else {
        "owner unreadable".into()
    };
    let around = f.at.saturating_sub(32) & !15;
    let mut bytes = [0u8; 64];
    let bytes_text = if safe_read(around, &mut bytes) { format!("{around:#x}: {}", hex(&bytes)) } else { format!("{around:#x}: unreadable") };
    let (lo, hi) = (h.base.saturating_sub(0x40), h.base + u64::from(h.cap) + 0x40);
    let mut saved = String::new();
    if h.cap != 0 && SAVED.fetch_add(1, Relaxed) < SAVES_MOST {
        let mut block = vec![0u8; (hi - lo) as usize];
        if safe_read(lo, &mut block) {
            let name = format!("recset-{}-{n}-{lo:x}.bin", std::process::id());
            saved = format!("; block {lo:#x}..{hi:#x} saved as {name} (by the line thread)");
            if let Ok(mut s) = SAVES.lock() {
                s.push((name, block));
            }
        }
    }
    let text = format!(
        "recset check: INCONSISTENT {n} at the {} {}: container {c:#x} thread {} frame {} tsc {}: {} at record {} {:#x}; {}; {}; bytes {}; job fn {}{saved}",
        if exit { "return of" } else { "entry of" },
        op_name(op),
        rec.tid,
        frames_begun(),
        tsc(),
        bad_text(f.bad, h),
        f.index,
        f.at,
        head_text(h),
        owner_text,
        bytes_text,
        match job_fn() {
            0 => "unknown".into(),
            j => ex(j),
        },
    );
    eprintln!("{text}");
    tracing::warn!("{text}");
}

fn two_threads(rec: &ThreadRec, c: u64, op: u8, ret: u64, _ret_slot: u64, other: u64, side_at: usize) {
    let n = TWO_THREADS.fetch_add(1, Relaxed) + 1;
    let oop = op_of(other);
    if let (Some(row), true) = (PAIRS.get(op as usize), (oop as usize) < NOPS) {
        row[oop as usize].fetch_add(1, Relaxed);
    }
    if n > TOLD_MOST {
        return;
    }
    let side = &SIDE[side_at];
    let word = &TABLE[side_at / 8].0[side_at % 8];
    let (oret, ojob, otsc, oframe) = (side.ret.load(Relaxed), side.job.load(Relaxed), side.tsc.load(Relaxed), side.frame.load(Relaxed));
    // One unwind step up is not in this layer: "unknown" for both.
    let ret2 = "unknown";
    let oret2 = if word.load(Acquire) == other { "unknown" } else { "(left meanwhile)" };
    let otid = THREADS.get(thread_of(other) as usize).map(|p| p.load(Relaxed)).filter(|p| !p.is_null()).map_or(0, |p| {
        // SAFETY: leaked, never freed.
        unsafe { (*p).tid }
    });
    // SAFETY: the container of this thread's operation.
    let h = unsafe { head(c) };
    let text = format!(
        "recset check: TWO THREADS {n} in container {c:#x} at frame {}: thread {} entering {} (returns to {}, then {}; job fn {}) while thread {} is inside {} since {:.1} us, frame {} (returns to {}, then {}; job fn {}); header {}",
        frames_begun(),
        rec.tid,
        op_name(op),
        ex(ret),
        ret2,
        match job_fn() {
            0 => "unknown".into(),
            j => ex(j),
        },
        otid,
        op_name(oop),
        tsc().wrapping_sub(otsc) as f64 / TSC_PER_US.load(Relaxed).max(1) as f64,
        oframe,
        ex(oret),
        oret2,
        if ojob == 0 { "unknown".into() } else { ex(ojob) },
        head_text(&h),
    );
    eprintln!("{text}");
    tracing::warn!("{text}");
}

// ---- the routines ----

/// # Safety
/// `regs` is the thunk's saved registers at the entry of operation `op`.
unsafe fn entered(regs: *mut Regs, op: u8) {
    if !tls_ok() {
        // A thread ending (its thread-locals gone): the return is not taken.
        return;
    }
    let t0 = tsc();
    // SAFETY: the caller's promise.
    let r = unsafe { &mut *regs };
    let (c, ret) = (r.rcx, r.ret);
    let ret_slot = (&raw const r.ret) as u64;
    // Our checks (a panic in them: no owner word, no check; the return is
    // still taken below, so the pairing holds).
    let track = guard("recset check: entry of an operation", || {
        let rec = me();
        bump(&rec.calls[op as usize], 1);
        seen(c);
        let track = enter(rec, c, op, ret, ret_slot);
        event(rec, op, false, c);
        if matches!(op, OP_COMPACT | OP_CLEAR) {
            check(rec, c, op, false, None);
        }
        bump(&rec.ticks, tsc().wrapping_sub(t0));
        track
    });
    // The pairing, outside the catch: the return is taken only once its
    // frame is on this thread's stack of open operations.
    let pushed = OPEN.try_with(|o| o.try_borrow_mut().map(|mut v| v.push(Frame { ret, op, c, track })).is_ok()).unwrap_or(false);
    if pushed {
        r.ret = STUB.load(Relaxed);
    } else {
        leave(track);
    }
}

unsafe extern "C" fn e_push(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    unsafe { entered(regs, OP_PUSH) }
}
unsafe extern "C" fn e_reserve(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    unsafe { entered(regs, OP_RESERVE) }
}
unsafe extern "C" fn e_compact(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    unsafe { entered(regs, OP_COMPACT) }
}
unsafe extern "C" fn e_clear(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    unsafe { entered(regs, OP_CLEAR) }
}
unsafe extern "C" fn e_destroy(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    unsafe { entered(regs, OP_DESTROY) }
}

/// A container operation returned (to the stub): the return address back,
/// the return's check, the owner word given back.
unsafe extern "C" fn left(rax: u64, slot: *mut u64) {
    let t0 = tsc();
    let Some(f) = OPEN.try_with(|o| o.try_borrow_mut().ok().and_then(|mut v| v.pop())).ok().flatten() else {
        // Never expected (every entry pushed one): nowhere to go back to.
        UNPAIRED.fetch_add(1, Relaxed);
        let text = "recset check: a return reached the stub with no open operation on this thread (unpaired returns 1); ending the process";
        eprintln!("{text}");
        tracing::error!("{text}");
        std::process::abort();
    };
    // SAFETY: the stub's slot for the return address.
    unsafe { *slot = f.ret };
    // The owner word is given back whatever the checks do.
    let track = f.track;
    guard("recset check: return of an operation", || {
        let rec = me();
        event(rec, f.op, true, f.c);
        match f.op {
            OP_COMPACT => check(rec, f.c, f.op, true, None),
            OP_PUSH => {
                let n = rec.pushes.load(Relaxed) + 1;
                rec.pushes.store(n, Relaxed);
                if n.is_multiple_of(u64::from(EVERY.load(Relaxed).max(1))) {
                    check(rec, f.c, f.op, true, Some(rax));
                }
            }
            OP_CLEAR | OP_DESTROY => {
                // SAFETY: the container this thread just cleared (destroy keeps the object).
                let h = unsafe { head(f.c) };
                if h.count != 0 || h.used != 0 {
                    inconsistent(rec, f.c, f.op, true, &h, Fail { bad: Bad::Left, index: 0, at: h.base });
                }
            }
            _ => {}
        }
        bump(&rec.ticks, tsc().wrapping_sub(t0));
    });
    leave(track);
}

/// Entry of release 0x144dd1ca0 (rcx = record).
unsafe extern "C" fn e_release(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    let rcd = unsafe { (*regs).rcx };
    guard("recset check: release entry", || released(rcd));
}

fn released(rcd: u64) {
    if !tls_ok() {
        return;
    }
    let t0 = tsc();
    let rec = me();
    bump(&rec.calls[OP_RELEASE as usize], 1);
    let top = OPEN.with(|o| o.borrow().last().map(|f| (f.op, f.c)));
    match top {
        Some((OP_CLEAR, c)) => {
            // SAFETY: the container this thread is clearing.
            let h = unsafe { head(c) };
            let (end, start) = (h.base + u64::from(h.cap), (h.base + u64::from(h.cap)).wrapping_sub(u64::from(h.used)));
            if h.cap == 0 || rcd < start || rcd + 0x10 > end {
                inconsistent(rec, c, OP_RELEASE, false, &h, Fail { bad: Bad::ReleaseOutside, index: 0, at: rcd });
            } else {
                // SAFETY: inside the clearing container's records.
                let r = unsafe { std::ptr::read_volatile(rcd as *const [u8; 16]) };
                if r[0xf] == 0x1e && rcd + 0x18 <= end {
                    // SAFETY: as above (checked inside).
                    let p = unsafe { ((rcd + 0x10) as *const u64).read_unaligned() };
                    if p < 1 << 16 || p >= 1 << 47 {
                        inconsistent(rec, c, OP_RELEASE, false, &h, Fail { bad: Bad::ReleasePtr(p), index: 0, at: rcd });
                    }
                }
            }
        }
        _ => {
            RELEASE_OTHER.fetch_add(1, Relaxed);
        }
    }
    bump(&rec.ticks, tsc().wrapping_sub(t0));
}

/// Before a buffer free (rcx = old base): the operation it belongs to must
/// be this thread's innermost one, its header still naming that buffer.
///
/// # Safety
/// `regs` is the thunk's saved registers at the call.
unsafe fn free_site(regs: *mut Regs, kind: u8, want: u8) {
    if !tls_ok() {
        return;
    }
    let t0 = tsc();
    // SAFETY: the caller's promise.
    let old = unsafe { (*regs).rcx };
    let rec = me();
    bump(&rec.calls[kind as usize], 1);
    let top = OPEN.with(|o| o.borrow().last().map(|f| (f.op, f.c)));
    let Some((_, c)) = top.filter(|t| t.0 == want) else {
        FREE_UNMATCHED.fetch_add(1, Relaxed);
        bump(&rec.ticks, tsc().wrapping_sub(t0));
        return;
    };
    // SAFETY: the container of this thread's operation.
    let h = unsafe { head(c) };
    if h.base != old || h.cap == 0 {
        FREE_UNMATCHED.fetch_add(1, Relaxed);
        bump(&rec.ticks, tsc().wrapping_sub(t0));
        return;
    }
    event(rec, kind, false, c);
    if kind == OP_FREE_GROW {
        check(rec, c, kind, false, None);
    }
    if POISON.load(Relaxed) {
        // SAFETY: the buffer the game frees right after this, [base, base +
        // cap) as its header says; nothing reads it after the free.
        unsafe { std::ptr::write_bytes(old as *mut u8, 0xFD, usize::from(h.cap)) };
        POISONED.fetch_add(1, Relaxed);
        POISON_BYTES.fetch_add(u64::from(h.cap), Relaxed);
    }
    bump(&rec.ticks, tsc().wrapping_sub(t0));
}

unsafe extern "C" fn f_grow(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    guard("recset check: grow free", || unsafe { free_site(regs, OP_FREE_GROW, OP_RESERVE) })
}
unsafe extern "C" fn f_compact(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    guard("recset check: compact free", || unsafe { free_site(regs, OP_FREE_COMPACT, OP_COMPACT) })
}
unsafe extern "C" fn f_destroy(regs: *mut Regs) {
    // SAFETY: the thunk's registers.
    guard("recset check: destroy free", || unsafe { free_site(regs, OP_FREE_DESTROY, OP_DESTROY) })
}

// ---- install ----

/// Places the hooks if `LARP_RECSET_CHECK` is set; nothing otherwise. Only
/// for the build the base's hook tables know (`known_build`), and only if
/// every byte relied on is as expected. Install it after every other hook
/// of the title's code and after `crate::recguard::install`.
///
/// # Safety
/// `base` is the mapped title image of `size` bytes and no title thread runs yet.
pub unsafe fn install(base: usize, size: usize, known_build: bool) {
    let Some(mode) = parse(std::env::var("LARP_RECSET_CHECK").ok().as_deref()) else {
        return;
    };
    if !known_build {
        tracing::warn!("recset check (LARP_RECSET_CHECK): not a build the hook tables know; nothing placed");
        return;
    }
    if size < COMPACT + 0x200 {
        tracing::warn!("recset check (LARP_RECSET_CHECK): the image is too small for the places it knows; nothing placed");
        return;
    }
    let bad = crate::recguard::differences(base, size, CHECKS);
    if !bad.is_empty() {
        let text = format!("recset check (LARP_RECSET_CHECK): the image's bytes differ from the known build's; nothing placed: {}", bad.join("; "));
        eprintln!("{text}");
        tracing::error!("{text}");
        return;
    }
    // TSC rate, for ages and costs.
    let (t0, i0) = (tsc(), Instant::now());
    std::thread::sleep(Duration::from_millis(20));
    let per_us = tsc().wrapping_sub(t0) / (i0.elapsed().as_micros() as u64).max(1);
    TSC_PER_US.store(per_us.max(1), Relaxed);
    BASE.store(base as u64, Relaxed);
    SIZE.store(size as u64, Relaxed);
    FULL.store(mode.full, Relaxed);
    POISON.store(mode.poison, Relaxed);
    EVERY.store(mode.every, Relaxed);
    match callhook::after_stub(left) {
        Ok(stub) => STUB.store(stub as u64, Relaxed),
        Err(e) => {
            tracing::warn!(error = %e, "recset check (LARP_RECSET_CHECK): no return stub; nothing placed");
            return;
        }
    }
    let mut placed = Vec::new();
    let mut failed = Vec::new();
    let entries: [(usize, usize, callhook::Before, &str, bool); 6] = [
        (RESERVE, 5, e_reserve, "reserve 0x144da2e30", true),
        (COMPACT, 5, e_compact, "compact 0x145296600", true),
        (CLEAR, 7, e_clear, "clear 0x144dd1b90", true),
        (DESTROY, 5, e_destroy, "destroy 0x144db66c0", true),
        (RELEASE, 5, e_release, "release 0x144dd1ca0", true),
        (PUSH, 5, e_push, "push 0x144da2d90", mode.full),
    ];
    for (rva, n, routine, what, want) in entries {
        if !want {
            continue;
        }
        // SAFETY: inside the image; whole instructions (checked above); no title thread runs.
        let prologue = unsafe { std::slice::from_raw_parts((base + rva) as *const u8, n) }.to_vec();
        // SAFETY: the caller's promise; the bytes are checked again there.
        match unsafe { callhook::hook_entry(base + rva, &prologue, routine) } {
            Ok(()) => placed.push(what),
            Err(e) => failed.push(format!("{what}: {e:#}")),
        }
    }
    let frees: [(usize, callhook::Before, &str); 3] =
        [(GROW_FREE, f_grow, "grow free 0x144da2ea4"), (COMPACT_FREE, f_compact, "compact free 0x145296726"), (DESTROY_FREE, f_destroy, "destroy free 0x144db66d1")];
    for (rva, routine, what) in frees {
        // SAFETY: as above; the call is checked again there.
        match unsafe { callhook::redirect_call(base + rva, base + FREE, routine) } {
            Ok(()) => placed.push(what),
            Err(e) => failed.push(format!("{what}: {e:#}")),
        }
    }
    PLACED.store(true, Relaxed);
    let value = format!(
        "{}{}{}",
        if mode.full { "full" } else { "1" },
        if mode.poison { "+poison" } else { "" },
        if mode.every > 1 { format!(",every={}", mode.every) } else { String::new() }
    );
    tracing::info!(
        "recset check (LARP_RECSET_CHECK={value}): image bytes as expected ({} places); hooks placed: {}; {}TSC {per_us} a us; report only{}; a `recset check:` line every 5 s",
        CHECKS.len(),
        placed.join(", "),
        if failed.is_empty() { String::new() } else { format!("NOT placed: {}; ", failed.join("; ")) },
        if mode.poison { ", buffers freed by grow / compact / destroy filled with 0xFD first" } else { "" }
    );
    let _ = std::thread::Builder::new().name("larp-recset".into()).spawn(line_loop);
}

// ---- lines ----

#[derive(Default, Clone, Copy)]
struct Sums {
    calls: [u64; NOPS],
    ticks: u64,
    walks: u64,
}

fn sums() -> Sums {
    let mut s = Sums::default();
    for p in THREADS.iter().take(NEXT_IDX.load(Relaxed).min(MAX_THREADS)) {
        let p = p.load(Relaxed);
        if p.is_null() {
            continue;
        }
        // SAFETY: leaked, never freed.
        let r = unsafe { &*p };
        for k in 0..NOPS {
            s.calls[k] += r.calls[k].load(Relaxed);
        }
        s.ticks += r.ticks.load(Relaxed);
        s.walks += r.walks.load(Relaxed);
    }
    s
}

fn pairs_text() -> String {
    let mut v = Vec::new();
    for (a, row) in PAIRS.iter().enumerate() {
        for (b, n) in row.iter().enumerate() {
            let n = n.load(Relaxed);
            if n != 0 {
                v.push(format!("{}/{} {n}", OP_NAMES[a], OP_NAMES[b]));
            }
        }
    }
    if v.is_empty() { "-".into() } else { v.join(", ") }
}

fn text(d: &Sums, secs: f64, frames: u64) -> String {
    let per_s = |n: u64| n as f64 / secs.max(1e-3);
    let ops: u64 = (0..5).map(|k| d.calls[k]).sum();
    let tpu = TSC_PER_US.load(Relaxed).max(1) as f64;
    let hook_ms = d.ticks as f64 / tpu / 1e3;
    let thunk_ms = (ops + d.calls[OP_RELEASE as usize] + d.calls[6] + d.calls[7] + d.calls[8]) as f64 * 0.03 / 1e3;
    let f = frames.max(1) as f64;
    let per_frame = (hook_ms + thunk_ms) / f;
    format!(
        "MUST BE 0: recset_two_threads {} (this/owner: {}), recset_inconsistent {} | containers seen {} | ops/s push {:.0}{} reserve {:.0} compact {:.0} clear {:.0} destroy {:.0} release {:.0}, frees/s grow {:.0} compact {:.0} destroy {:.0}, walks/s {:.0} | poisoned {} ({:.1} MB) | info: mask odd {}, stale owners {}, untracked {}, odd addresses {}, frees not matched {}, releases outside a clear {}, threads over table {}, unpaired returns {} | cost: hooks {:.3} ms/s measured + thunks {:.3} ms/s (estimate 0.03 us a call) = {:.4} ms a frame over {} frames (bound 0.1: {})",
        TWO_THREADS.load(Relaxed),
        pairs_text(),
        INCONSISTENT.load(Relaxed),
        DISTINCT.load(Relaxed),
        per_s(d.calls[OP_PUSH as usize]),
        if FULL.load(Relaxed) { "" } else { " (not hooked: full)" },
        per_s(d.calls[OP_RESERVE as usize]),
        per_s(d.calls[OP_COMPACT as usize]),
        per_s(d.calls[OP_CLEAR as usize]),
        per_s(d.calls[OP_DESTROY as usize]),
        per_s(d.calls[OP_RELEASE as usize]),
        per_s(d.calls[OP_FREE_GROW as usize]),
        per_s(d.calls[OP_FREE_COMPACT as usize]),
        per_s(d.calls[OP_FREE_DESTROY as usize]),
        per_s(d.walks),
        POISONED.load(Relaxed),
        POISON_BYTES.load(Relaxed) as f64 / 1e6,
        MASK_ODD.load(Relaxed),
        STALE.load(Relaxed),
        UNTRACKED.load(Relaxed),
        UNALIGNED.load(Relaxed),
        FREE_UNMATCHED.load(Relaxed),
        RELEASE_OTHER.load(Relaxed),
        THREAD_OVERFLOW.load(Relaxed),
        UNPAIRED.load(Relaxed),
        hook_ms / secs.max(1e-3),
        thunk_ms / secs.max(1e-3),
        per_frame,
        frames,
        if per_frame < 0.1 { "under" } else { "OVER" },
    )
}

fn crash_dir() -> std::path::PathBuf {
    let var = |v: &str| std::env::var_os(v).filter(|x| !x.is_empty()).map(std::path::PathBuf::from);
    var("LARP_CRASH_DIR")
        .or_else(|| var("LARP_EXIT_WHEN").and_then(|f| f.parent().map(Into::into)))
        .or_else(|| var("LARP_BENCH_CSV").and_then(|f| f.parent().map(Into::into)))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_default()
}

fn write_saves() {
    let taken: Vec<(String, Vec<u8>)> = SAVES.lock().map(|mut s| std::mem::take(&mut *s)).unwrap_or_default();
    for (name, bytes) in taken {
        let path = crash_dir().join(&name);
        match std::fs::write(&path, &bytes) {
            Ok(()) => tracing::warn!("recset check: saved {} ({} bytes)", path.display(), bytes.len()),
            Err(e) => tracing::warn!(error = %e, "recset check: {name} not saved"),
        }
    }
}

static START: Mutex<Option<(Instant, u64)>> = Mutex::new(None);

fn line_loop() {
    if let Ok(mut s) = START.lock() {
        *s = Some((Instant::now(), frames_begun()));
    }
    let mut last = sums();
    let (mut t, mut f0) = (Instant::now(), frames_begun());
    loop {
        std::thread::sleep(Duration::from_secs(5));
        write_saves();
        let now = sums();
        let mut d = Sums::default();
        for k in 0..NOPS {
            d.calls[k] = now.calls[k].wrapping_sub(last.calls[k]);
        }
        d.ticks = now.ticks.wrapping_sub(last.ticks);
        d.walks = now.walks.wrapping_sub(last.walks);
        last = now;
        let f1 = frames_begun();
        let secs = t.elapsed().as_secs_f64();
        t = Instant::now();
        let frames = f1.saturating_sub(f0);
        f0 = f1;
        if d.calls.iter().sum::<u64>() == 0 && frames == 0 {
            continue;
        }
        tracing::info!("recset check: {:.1} s: {}", secs, text(&d, secs, frames));
    }
}

/// The end-of-run summary (since the start).
pub fn at_exit() {
    if !PLACED.load(Relaxed) {
        return;
    }
    write_saves();
    let (secs, frames) = START
        .lock()
        .ok()
        .and_then(|s| *s)
        .map_or((1.0, 1), |(i, f)| (i.elapsed().as_secs_f64(), frames_begun().saturating_sub(f)));
    tracing::info!("recset check: summary since start ({secs:.0} s): {}", text(&sums(), secs, frames));
}

/// For the crash report (`larp_loader::crash_lines_from`): the counters,
/// this thread's open operations (their real return addresses: the stack
/// walk above shows the return stub for them), and the last 64 events.
pub fn crash_lines(line: &mut dyn FnMut(String)) {
    if !PLACED.load(Relaxed) {
        return;
    }
    line(format!(
        "  recset check: two_threads {} ({}), inconsistent {}, mask odd {}, stale {}, containers seen {}, poisoned {}",
        TWO_THREADS.load(Relaxed),
        pairs_text(),
        INCONSISTENT.load(Relaxed),
        MASK_ODD.load(Relaxed),
        STALE.load(Relaxed),
        DISTINCT.load(Relaxed),
        POISONED.load(Relaxed)
    ));
    let open: Vec<(u8, u64, u64)> =
        OPEN.try_with(|o| o.try_borrow().map(|v| v.iter().map(|f| (f.op, f.c, f.ret)).collect()).unwrap_or_default()).unwrap_or_default();
    for (op, c, ret) in open {
        let mut b = [0u8; 0x30];
        let h = if safe_read(c, &mut b) { head_text(&head_from(&b)) } else { "header unreadable".into() };
        line(format!("    this thread inside {} of container {c:#x} (returns to {}): {h}", op_name(op), ex(ret)));
    }
    let mut all: Vec<(u64, u64, u64, u32)> = Vec::new();
    for p in THREADS.iter().take(NEXT_IDX.load(Relaxed).min(MAX_THREADS)) {
        let p = p.load(Relaxed);
        if p.is_null() {
            continue;
        }
        // SAFETY: leaked, never freed.
        let r = unsafe { &*p };
        for e in &r.ev {
            let t = e[0].load(Relaxed);
            if t != 0 {
                all.push((t, e[1].load(Relaxed), e[2].load(Relaxed), r.tid));
            }
        }
    }
    all.sort_unstable_by_key(|e| std::cmp::Reverse(e.0));
    all.truncate(EVENTS);
    let now = tsc();
    let tpu = TSC_PER_US.load(Relaxed).max(1) as f64;
    line(format!("  recset check: the last {} events (oldest first: us before this report, thread, frame, operation, container):", all.len()));
    for (t, c, p, tid) in all.into_iter().rev() {
        line(format!(
            "    -{:.1} us thread {tid} frame {} {} {} {c:#x}",
            now.wrapping_sub(t) as f64 / tpu,
            p >> 8,
            if p >> 5 & 1 == 1 { "return of" } else { "entry of" },
            op_name((p & 31) as u8)
        ));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values() {
        assert_eq!(parse(None), None);
        assert_eq!(parse(Some("0")), None);
        assert_eq!(parse(Some("1")), Some(Mode { full: false, poison: false, every: 1 }));
        assert_eq!(parse(Some("full")), Some(Mode { full: true, poison: false, every: 1 }));
        assert_eq!(parse(Some("full+poison,every=8")), Some(Mode { full: true, poison: true, every: 8 }));
        assert_eq!(parse(Some("poison")), Some(Mode { full: false, poison: true, every: 1 }));
        assert_eq!(parse(Some("every=4")), None);
    }

    #[test]
    fn words_pack() {
        let v = pack(0x9_b14e_ee10, 77, OP_CLEAR);
        assert_eq!(key_of(v), 0x9_b14e_ee10 >> 3);
        assert_eq!(thread_of(v), 77);
        assert_eq!(op_of(v), OP_CLEAR);
        assert_eq!(depth_of(v), 1);
        assert_eq!(depth_of(v + DEPTH_ONE), 2);
    }

    /// A buffer of `cap` bytes at 0x9_0000_0000 holding `n` 48-byte type 0x1a records.
    fn healthy(n: u16, cap: u16) -> (Head, Vec<u8>) {
        let mut b = vec![0u8; cap as usize];
        let start = cap as usize - n as usize * 48;
        for i in 0..n as usize {
            let at = start + i * 48;
            b[at + 8..at + 12].copy_from_slice(&0x687a_d00du32.to_le_bytes());
            b[at + 0xe] = 0x30;
            b[at + 0xf] = 0x1a;
        }
        let h = Head { base: 0x9_0000_0000, tmask: 1 << 0x1a, imask: 1 << 13, count: n, used: n * 48, cap, flags: 0x1000 };
        (h, b)
    }

    fn run(h: &Head, b: &[u8]) -> (Option<Fail>, Option<(u32, u64)>) {
        walk(h, |at| {
            let o = (at - h.base) as usize;
            b[o..o + 16].try_into().unwrap()
        })
    }

    #[test]
    fn a_healthy_container_walks() {
        let (h, b) = healthy(138, 0x2000);
        assert_eq!(run(&h, &b), (None, None));
    }

    #[test]
    fn crash_two_header_fails() {
        // 138 records claimed, used 7,048 (not 138 x 48): the sizes do not
        // sum to `used` (or a size / type fails first).
        let (mut h, mut b) = healthy(138, 0x2000);
        h.used = 7048;
        let start = (0x2000 - 7048) as usize;
        b[start + 0xe] = 0x30;
        b[start + 0xf] = 0x1a;
        let (fail, _) = run(&h, &b);
        assert!(fail.is_some());
        // Count higher than the records held: the walk runs past the top.
        let (mut h, b) = healthy(132, 0x2000);
        h.count = 138;
        h.used = 132 * 48;
        assert!(matches!(run(&h, &b).0, Some(Fail { bad: Bad::PastTop, .. })));
    }

    #[test]
    fn foreign_bytes_and_poison_fail() {
        let (h, mut b) = healthy(10, 0x400);
        let at = (0x400 - 5 * 48) as usize;
        b[at + 0xf] = 0xfd;
        assert!(matches!(run(&h, &b).0, Some(Fail { bad: Bad::TypeRange(0xfd), index: 5, .. })));
        let (h, mut b) = healthy(10, 0x400);
        b[at + 0xe] = 0x20;
        assert!(matches!(run(&h, &b).0, Some(Fail { bad: Bad::Size1a(0x20), .. })));
    }

    #[test]
    fn masks_are_info_only() {
        let (mut h, b) = healthy(4, 0x100);
        h.imask = 1;
        let (fail, odd) = run(&h, &b);
        assert_eq!(fail, None);
        assert_eq!(odd.map(|o| o.0), Some(0));
    }

    #[test]
    fn empty_and_destroyed() {
        let h = Head::default();
        assert_eq!(run(&h, &[]).0, None);
        let h = Head { count: 1, ..Head::default() };
        assert!(run(&h, &[]).0.is_some());
    }
}
