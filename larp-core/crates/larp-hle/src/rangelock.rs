//! `LARP_RANGE_LOCK=report|1` (off by default; read at start): the title's
//! range allocator's slot resize (`slot_ensure(owner, size, slot) -> u64`,
//! title+0xBC0380, its one caller title+0x82CD41) run whole under the
//! allocator's own lock.
//!
//! Credit: found and fixed in VIctory-xmem (issues 57 and 142, pull request
//! 466) and carried in the public fork "larp-dilih" 1.2 (DropItLikeItsHot,
//! commit 48e671e, GPL-3.0-or-later, `range_allocator` in its
//! larp-game hooks.rs). Our own implementation; the addresses were checked
//! against our exe (7 Dec 2026): the entry bytes below, the caller's `call`
//! at +0x82CD41 aims at +0xBC0380, and the allocator's own code takes the
//! lock as `lea rcx, [+0x76B8E70]; call +0x4B40` (12 such `lea`s, all
//! inside +0xBC04D8..+0xBC072C).
//!
//! **The race [their notes].** `slot_ensure` reads a slot's two range sizes
//! with no lock held, then frees and allocates each range through functions
//! that each take the allocator's lock for themselves. Two workers that
//! ensure the same slot at once both allocate its node: a live node linked
//! twice, a cycle in the free lists, a worker walking it for ever, the frame
//! never begins and the title's watchdog ends the game.
//!
//! **The fix.** A detour on `slot_ensure` that takes the allocator's lock
//! (`sys_cs_enter(&lock)`, title+0x4B40; the lock is the title's recursive
//! one, so the inner takes by the functions it calls nest) before the
//! title's function and gives it back after (`sys_cs_leave`,
//! title+0x4D9DAB0). Per their notes nothing `slot_ensure` reaches takes
//! another lock or waits. Not ported: their `je`->`jbe` hardening in
//! `is_free_node` (+0xAD52DB), which turns an already broken list into a
//! fault; it repairs nothing.
//!
//! - `report`: no lock; calls counted, calls that overlapped another
//!   thread's `slot_ensure`, and overlaps on the SAME slot (the race itself).
//! - `1`: the lock held across the call; the same counts (an overlap is then
//!   a contended call: it waited), the wait (total, longest), the hold
//!   (longest). Same-slot overlaps under `1` are threads queued on the lock,
//!   no longer the race.
//!
//! MUST BE ZERO: re-entry of `slot_ensure` on one thread (the title has no
//! such path; the lock would allow it, being recursive, so it is counted
//! and allowed). A line every 5 s and at exit.
//!
//! Only for the one build whose hash is known; refused with a line for any
//! other, and if the entry bytes differ (the detour compares them).

use std::cell::Cell;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::AcqRel, Ordering::Acquire, Ordering::Relaxed, Ordering::Release};
use std::time::{Duration, Instant};

const KNOWN_BLAKE3: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// `slot_ensure` and its entry: push rsi; push rdi; push rbp; push rbx;
/// sub rsp, 28h (nothing RIP-relative).
const SLOT_ENSURE: usize = 0xBC_0380;
const SLOT_ENSURE_ENTRY: [u8; 8] = [0x56, 0x57, 0x55, 0x53, 0x48, 0x83, 0xEC, 0x28];
/// The allocator's lock, and the title's functions that take and give it
/// (the same two the stream pager's lock uses, `larp_game` hooks).
const LOCK: usize = 0x76B_8E70;
const LOCK_FN: usize = 0x4B40;
const UNLOCK_FN: usize = 0x4D9_DAB0;
/// Their first bytes (push r15; push r14; push rsi; push rdi / mov rax,
/// [rcx]; dec dword [rcx+10h]), checked before either is called.
const LOCK_FN_ENTRY: [u8; 6] = [0x41, 0x57, 0x41, 0x56, 0x56, 0x57];
const UNLOCK_FN_ENTRY: [u8; 6] = [0x48, 0x8B, 0x01, 0xFF, 0x49, 0x10];

const OFF: usize = 0;
const REPORT: usize = 1;
const LIVE: usize = 2;
static MODE: AtomicUsize = AtomicUsize::new(OFF);
static BASE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL: AtomicUsize = AtomicUsize::new(0);
static TSC_PER_US: AtomicU64 = AtomicU64::new(1);

/// Threads inside `slot_ensure` now (waiting for the lock or in it).
static INSIDE: AtomicUsize = AtomicUsize::new(0);
/// The slots being ensured now, one cell a thread inside (0: free).
const CELLS: usize = 64;
static SLOTS: [AtomicUsize; CELLS] = [const { AtomicUsize::new(0) }; CELLS];

thread_local! {
    static DEPTH: Cell<u32> = const { Cell::new(0) };
}

#[derive(Clone, Copy)]
#[repr(usize)]
enum C {
    Calls,
    Overlap,
    SameSlot,
    Reentry,
    WaitTicks,
    HoldTicks,
    NoCell,
}
const N: usize = 7;
static CN: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static CT: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
/// Longest wait and hold (ticks): the window's, the run's.
static LONG_N: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static LONG_T: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

fn add(c: C, n: u64) {
    CN[c as usize].fetch_add(n, Relaxed);
    CT[c as usize].fetch_add(n, Relaxed);
}

fn longest(i: usize, ticks: u64) {
    LONG_N[i].fetch_max(ticks, Relaxed);
    LONG_T[i].fetch_max(ticks, Relaxed);
}

fn tsc() -> u64 {
    // SAFETY: RDTSC has no preconditions on x86_64.
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// In place of `slot_ensure` (`rcx` owner, `rdx` size, `r8` slot; `r9`
/// passed on as it came).
extern "system" fn ensure(owner: usize, size: usize, slot: usize, r9: usize) -> u64 {
    let at = ORIGINAL.load(Acquire);
    // SAFETY: the function as it was, stored by the detour before the hook
    // could be reached.
    let original: extern "system" fn(usize, usize, usize, usize) -> u64 = unsafe { std::mem::transmute_copy(&at) };
    let base = BASE.load(Relaxed);
    let live = MODE.load(Relaxed) == LIVE;
    add(C::Calls, 1);
    let depth = DEPTH.with(|d| {
        let v = d.get();
        d.set(v + 1);
        v
    });
    if depth > 0 {
        add(C::Reentry, 1);
    }
    if INSIDE.fetch_add(1, AcqRel) > 0 {
        add(C::Overlap, 1);
    }
    // The same slot in another thread's hands now: the race (report), or a
    // wait on the lock for it (1).
    let mut cell = None;
    if slot != 0 {
        if SLOTS.iter().any(|s| s.load(Acquire) == slot) {
            add(C::SameSlot, 1);
        }
        cell = SLOTS.iter().position(|s| s.compare_exchange(0, slot, AcqRel, Relaxed).is_ok());
        if cell.is_none() {
            add(C::NoCell, 1);
        }
    }
    let lock = base + LOCK;
    // SAFETY: the title's lock functions on its allocator's lock, as its own
    // allocator code calls them (entry bytes checked at install).
    let (enter, leave): (extern "system" fn(usize), extern "system" fn(usize)) =
        unsafe { (std::mem::transmute(base + LOCK_FN), std::mem::transmute(base + UNLOCK_FN)) };
    let t0 = tsc();
    if live {
        enter(lock);
    }
    let t1 = tsc();
    let r = original(owner, size, slot, r9);
    let t2 = tsc();
    if live {
        leave(lock);
        let wait = t1.wrapping_sub(t0);
        add(C::WaitTicks, wait);
        longest(0, wait);
    }
    let hold = t2.wrapping_sub(t1);
    add(C::HoldTicks, hold);
    longest(1, hold);
    if let Some(i) = cell {
        SLOTS[i].store(0, Release);
    }
    INSIDE.fetch_sub(1, AcqRel);
    DEPTH.with(|d| d.set(d.get().saturating_sub(1)));
    r
}

fn line(exit: bool) {
    let c: [u64; N] = if exit { CT.each_ref().map(|a| a.load(Relaxed)) } else { CN.each_ref().map(|a| a.swap(0, Relaxed)) };
    let long: [u64; 2] =
        if exit { LONG_T.each_ref().map(|a| a.load(Relaxed)) } else { LONG_N.each_ref().map(|a| a.swap(0, Relaxed)) };
    let live = MODE.load(Relaxed) == LIVE;
    let us = |t: u64| t as f64 / TSC_PER_US.load(Relaxed) as f64;
    let g = |x: C| c[x as usize];
    tracing::info!(
        "range lock (LARP_RANGE_LOCK={}) {}: slot_ensure calls {}, overlapping another thread's {} ({}), on the same \
         slot {} ({}); {}; time in the title's function {:.1} us, longest {:.1} us{}; slots not tracked (all {} cells \
         taken) {}; re-entry on one thread {} (must be zero)",
        if live { "1" } else { "report" },
        if exit { "at exit, the whole run" } else { "the last 5 s" },
        g(C::Calls),
        g(C::Overlap),
        if live { "contended: waited for the lock" } else { "unlocked, as the title runs it" },
        g(C::SameSlot),
        if live { "queued on the lock" } else { "THE RACE: two threads resizing one slot at once" },
        if live {
            format!("lock wait {:.1} us, longest {:.1} us", us(g(C::WaitTicks)), us(long[0]))
        } else {
            "no lock taken".to_owned()
        },
        us(g(C::HoldTicks)),
        us(long[1]),
        if live { " (= the lock's hold)" } else { "" },
        CELLS,
        g(C::NoCell),
        g(C::Reentry),
    );
}

/// The line at exit (`crate::hookguard::exit_summary`); nothing when off.
pub(crate) fn at_exit() {
    if MODE.load(Relaxed) != OFF {
        line(true);
    }
}

/// Whether the `len` bytes at `at` are `want`.
///
/// # Safety
/// `at` is mapped code of the title's image.
unsafe fn bytes_are(at: usize, want: &[u8]) -> bool {
    // SAFETY: by the contract.
    unsafe { std::slice::from_raw_parts(at as *const u8, want.len()) == want }
}

/// `LARP_RANGE_PATCH=1` (off by default; independent of `LARP_RANGE_LOCK`,
/// meant to fly with `LARP_RANGE_LOCK=1`): one byte in the allocator's node
/// check, title+0xAD52D0 (`is_node(i) -> bool`, 31 bytes, its two callers in
/// the free at +0xAD5174 / +0xAD5182 ask it of the freed range's two
/// neighbours before merging with them, +0xAD52F0).
///
/// Credit: VIctory-xmem pull request 466 (issue 395), carried in the
/// cnf-source-2026-12-06e drop (larp-dilih, GPL-3.0-or-later,
/// `is_free_node_head`); our own code, the reasoning re-checked in our exe
/// bytes (7 Dec 2026):
/// - the check: `xor eax,eax; cmp [W0],cx; ja ret; cmp [W1],cx; je ret;
///   cmp [W2],cx; setne al; ret` with W0/W1/W2 the words at +0x908F02E /
///   +0x908F030 / +0x908F032: "i >= W0 and i != W1 and i != W2".
/// - the one writer of W0..W2 (the allocator's init, +0x5BA9270, its one
///   caller +0xCC4389): it sizes the node array to `4n + 3` (the only call of
///   the array's grow, +0x1DB25B0), then W0 = 2n, W1 = count-2, W2 =
///   count-1: the two list heads are the array's LAST two nodes, and the count
///   never changes after.
/// - so for every index inside the array the check is "W0 <= i < W1"; the
///   `je` at +0xAD52E2 becoming `jbe` (`74` -> `76`, same target) makes it
///   exactly that for every 16-bit i: unchanged inside the array; false for
///   an index past it, -1 (0xFFFF) included, where the stock check says true
///   and the merge then writes 20 * i bytes off the node array (title heap
///   corruption). A broken link is left unmerged instead: no repair, no
///   wild write.
/// Checked before writing: the known build's hash, the whole 31-byte check,
/// and the init's W1/W2 stores. No counter (the check is a leaf called on
/// every free; counting would need a detour on it).
const NODE_CHECK: usize = 0xAD_52D0;
const NODE_CHECK_CODE: [u8; 31] = [
    0x31, 0xC0, 0x66, 0x39, 0x0D, 0x55, 0x9D, 0x5B, 0x08, 0x77, 0x13, 0x66, 0x39, 0x0D, 0x4E, 0x9D, 0x5B, 0x08, 0x74,
    0x0A, 0x66, 0x39, 0x0D, 0x47, 0x9D, 0x5B, 0x08, 0x0F, 0x95, 0xC0, 0xC3,
];
/// The `je` (offset 18 of the check: title+0xAD52E2).
const NODE_CHECK_JE: usize = NODE_CHECK + 18;
/// The init's `mov ecx,[count]; lea edx,[rcx-2]; dec ecx; mov [W1],dx;
/// mov [W2],cx` (title+0x5BA929B).
const INIT_HEADS: usize = 0x5BA_929B;
const INIT_HEADS_CODE: [u8; 25] = [
    0x8B, 0x0D, 0x7B, 0x5D, 0x4E, 0x03, 0x8D, 0x51, 0xFE, 0xFF, 0xC9, 0x66, 0x89, 0x15, 0x83, 0x5D, 0x4E, 0x03, 0x66,
    0x89, 0x0D, 0x7E, 0x5D, 0x4E, 0x03,
];

/// Applies `LARP_RANGE_PATCH=1` (see [`NODE_CHECK`]); nothing when unset.
///
/// # Safety
/// `base` is the mapped title image and no title code runs yet.
unsafe fn node_check_patch(blake3_hex: &str, base: usize) {
    match std::env::var("LARP_RANGE_PATCH").ok().as_deref().map(str::trim) {
        None | Some("") | Some("0") => return,
        Some("1") => {}
        Some(other) => {
            tracing::warn!("range patch (LARP_RANGE_PATCH={other}): not 1; nothing patched");
            return;
        }
    }
    let refuse = |why: String| {
        let text = format!("range patch (LARP_RANGE_PATCH=1): refused: {why}; nothing patched");
        eprintln!("{text}");
        tracing::error!("{text}");
    };
    if !blake3_hex.eq_ignore_ascii_case(KNOWN_BLAKE3) {
        refuse(format!("the image hash {blake3_hex} is not the known build's"));
        return;
    }
    // SAFETY: the known build mapped at `base`; code bytes read only.
    let (check_ok, init_ok) =
        unsafe { (bytes_are(base + NODE_CHECK, &NODE_CHECK_CODE), bytes_are(base + INIT_HEADS, &INIT_HEADS_CODE)) };
    if !check_ok || !init_ok {
        refuse(format!(
            "the node check at title+{NODE_CHECK:#x} / the heads' init at title+{INIT_HEADS:#x} are not the expected \
             code ({check_ok} / {init_ok})"
        ));
        return;
    }
    // SAFETY: as above, before the title runs; `patch` compares the byte.
    match unsafe { larp_loader::patch(base + NODE_CHECK_JE, &[0x74], &[0x76]) } {
        Ok(()) => tracing::info!(
            "range patch (LARP_RANGE_PATCH=1): the allocator's node check at title+{NODE_CHECK_JE:#x} `je` -> `jbe`: \
             an index past the node array (-1 included) is no longer merged with; indices inside unchanged"
        ),
        Err(e) => refuse(format!("title+{NODE_CHECK_JE:#x} not written: {e}")),
    }
}

/// Places the lock if `LARP_RANGE_LOCK` is `report` or `1`; nothing
/// otherwise. Only for the known build, with its bytes as expected. Applies
/// `LARP_RANGE_PATCH=1` first ([`node_check_patch`]).
///
/// # Safety
/// `base` is the mapped title image and no title code runs yet.
pub unsafe fn install(blake3_hex: &str, base: usize) {
    // SAFETY: by this function's contract.
    unsafe { node_check_patch(blake3_hex, base) };
    let mode = match std::env::var("LARP_RANGE_LOCK").ok().as_deref().map(str::trim) {
        None | Some("") | Some("0") => return,
        Some("report") => REPORT,
        Some("1") => LIVE,
        Some(other) => {
            tracing::warn!("range lock (LARP_RANGE_LOCK={other}): not report or 1; nothing placed");
            return;
        }
    };
    let name = if mode == LIVE { "1" } else { "report" };
    let refuse = |why: String| {
        let text = format!("range lock (LARP_RANGE_LOCK={name}): refused: {why}; nothing placed");
        eprintln!("{text}");
        tracing::error!("{text}");
    };
    if !blake3_hex.eq_ignore_ascii_case(KNOWN_BLAKE3) {
        refuse(format!("the image hash {blake3_hex} is not the known build's"));
        return;
    }
    // SAFETY: the known build mapped at `base`; code bytes read only.
    let (lock_ok, unlock_ok) =
        unsafe { (bytes_are(base + LOCK_FN, &LOCK_FN_ENTRY), bytes_are(base + UNLOCK_FN, &UNLOCK_FN_ENTRY)) };
    if !lock_ok || !unlock_ok {
        refuse(format!(
            "the lock functions at title+{LOCK_FN:#x} / title+{UNLOCK_FN:#x} are not the expected code ({lock_ok} / \
             {unlock_ok})"
        ));
        return;
    }
    let (t0, i0) = (tsc(), Instant::now());
    std::thread::sleep(Duration::from_millis(20));
    TSC_PER_US.store((tsc().wrapping_sub(t0) / (i0.elapsed().as_micros() as u64).max(1)).max(1), Relaxed);
    BASE.store(base, Relaxed);
    MODE.store(mode, Relaxed);
    // SAFETY: the known build mapped at `base`, before the title runs; the
    // entry bytes are compared by the detour.
    match unsafe {
        larp_loader::detour(base + SLOT_ENSURE, &SLOT_ENSURE_ENTRY, &[], ensure as *const () as usize, &ORIGINAL)
    } {
        Ok(()) => {
            tracing::info!(
                "range lock (LARP_RANGE_LOCK={name}): placed on slot_ensure at title+{SLOT_ENSURE:#x}; {}; a `range \
                 lock` line every 5 s and at exit",
                if mode == LIVE {
                    "the allocator's lock is held across the whole call"
                } else {
                    "report only: calls and same-slot overlaps counted, no lock taken"
                }
            );
            let spawned = std::thread::Builder::new().name("larp-rangelock-report".into()).spawn(|| {
                loop {
                    std::thread::sleep(Duration::from_secs(5));
                    line(false);
                }
            });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "range lock: the report thread was not started (line at exit only)");
            }
        }
        Err(e) => {
            MODE.store(OFF, Relaxed);
            refuse(format!("the hook at title+{SLOT_ENSURE:#x} was not placed: {e}"));
        }
    }
}
