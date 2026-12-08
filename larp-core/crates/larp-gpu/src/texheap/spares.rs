//! `LARP_TEX_SPARES=report|1` (off by default; read once, when the
//! allocator is made): empty heaps of the placed textures' pools kept as
//! spares instead of given back to the system.
//!
//! Idea credit: the public fork "larp-dilih" 1.2 (DropItLikeItsHot, commit
//! 48e671e, GPL-3.0-or-later): `cardmem::spare_blocks`, `texheap::
//! keep_spares` and a patched D3D12MA `SetSpareBlocks` (their device-removed
//! fix: a heap given back the moment it empties got a late title read in its
//! range). Our own version: the patch is `larp_spares` in
//! `d3d12ma/D3D12MemAlloc.cpp`, with our bound and our counters.
//!
//! Stock D3D12MA keeps at most one empty heap a pool and gives the next one
//! back at once (and that one too at the pool's next free), so the
//! streamed textures' coming and going makes and destroys 64 MiB heaps in
//! play, each a call into the kernel (LEARNINGS 2.3: such calls can wait
//! tens of ms). Here:
//!
//! - `report`: stock behaviour; the bound is simulated: a heap stock gives
//!   back that the bound would have kept ("would keep"), a heap made while a
//!   simulated spare of that pool was there ("would spare a make").
//! - `1`: such heaps are kept, up to `LARP_TEX_SPARES_N` (default 8) and
//!   `LARP_TEX_SPARES_MB` (default 512) across the three pools (the lower
//!   bound holds; a heap is [`super::BLOCK`] bytes), beyond stock's one
//!   empty heap a pool. A texture then takes a spare where it finds no room
//!   in a heap in use ("reused": a heap not made).
//!
//! Pressure: the card's memory, not the PC's (`LARP_MEM` is the PC's RAM
//! and these heaps are on the card): while the card's use is over the
//! layer's target (`crate::cardmem` `Figures::target`, looked at once a
//! frame by the first texture placed in it) nothing is kept and the spares
//! there are are given back (report: forgotten). The allocator's own budget
//! check (use at or over the system's budget) gives heaps back as stock does.
//!
//! Counters, a line every 5 s and at exit: heaps made and given back, and
//! their ms (the kernel calls); kept, reused, spares now and most; given back
//! because the bound was full / for the card's pressure / for the
//! allocator's budget; frames over the target; report: would keep, would
//! spare a make, would give back. Must be zero: none (a spare costs memory,
//! not correctness: an empty heap holds no texture); watch the card's use
//! stays under the target (`LARP_CARD_RESERVE_MB=report` line).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

unsafe extern "C" {
    fn larp_d3d12ma_spares_mode(mode: u32, cap: u64);
    fn larp_d3d12ma_spares_pressure(heaps: *mut c_void, over: i32);
    fn larp_d3d12ma_spares_counts(out: *mut u64);
}

/// 0 off, 1 report, 2 live (read once).
pub(crate) fn mode() -> u32 {
    static M: OnceLock<u32> = OnceLock::new();
    *M.get_or_init(|| {
        let v = std::env::var("LARP_TEX_SPARES").unwrap_or_default().trim().to_ascii_lowercase();
        match v.as_str() {
            "" | "0" | "off" => 0,
            "report" => 1,
            "1" | "on" => 2,
            other => {
                tracing::warn!(value = other, "LARP_TEX_SPARES: report or 1; anything else is off");
                0
            }
        }
    })
}

fn env_u64(var: &str, default: u64) -> u64 {
    std::env::var(var).ok().and_then(|v| v.trim().parse().ok()).unwrap_or(default)
}

/// Spare heaps kept at most: the lower of the count and the MiB bounds.
fn cap() -> u64 {
    let n = env_u64("LARP_TEX_SPARES_N", 8).min(256);
    let mb = env_u64("LARP_TEX_SPARES_MB", 512).min(16 << 10);
    n.min((mb << 20) / super::BLOCK)
}

/// The allocator is made (`heaps`, the shim's): the switch goes to the
/// patch before its first allocation, and the line starts.
pub(super) fn made() {
    let m = mode();
    if m == 0 {
        return;
    }
    let cap = cap();
    // SAFETY: plain stores into the patch's switches.
    unsafe { larp_d3d12ma_spares_mode(m, cap) };
    tracing::info!(
        "LARP_TEX_SPARES={}: empty texture heaps {} up to {cap} spares ({} MB; LARP_TEX_SPARES_N / _MB) beyond \
         stock's one a pool, none while the card is over its target; a line every 5 s and at exit",
        if m == 2 { "1" } else { "report" },
        if m == 2 { "kept" } else { "given back as stock (the bound simulated)" },
        (cap * super::BLOCK) >> 20,
    );
    crate::stall::on_exit(|| line(true));
    let spawned = std::thread::Builder::new().name("larp-texspares-report".into()).spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            line(false);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "LARP_TEX_SPARES: the report thread was not started (line at exit only)");
    }
}

/// The frame of the last pressure look, plus one.
static LOOKED: AtomicU64 = AtomicU64::new(0);
/// Frames found over the target; looks.
static OVER_FRAMES: AtomicU64 = AtomicU64::new(0);
static LOOKS: AtomicU64 = AtomicU64::new(0);

/// At each texture placed (switch on): once a frame, the card's use against
/// the target, told to the patch (over: the spares given back).
pub(super) fn frame(heaps: *mut c_void) {
    let frame = crate::frame::current() + 1;
    if LOOKED.swap(frame, Relaxed) == frame {
        return;
    }
    LOOKS.fetch_add(1, Relaxed);
    let over = crate::cardmem::figures().is_some_and(|f| f.used > f.target());
    if over {
        OVER_FRAMES.fetch_add(1, Relaxed);
    }
    // SAFETY: the allocator is live for the run.
    unsafe { larp_d3d12ma_spares_pressure(heaps, i32::from(over)) };
}

const K: usize = 14;

fn line(exit: bool) {
    static LAST: Mutex<([u64; K], [u64; 2])> = Mutex::new(([0; K], [0; 2]));
    let mut now = [0u64; K];
    // SAFETY: 14 values into our array.
    unsafe { larp_d3d12ma_spares_counts(now.as_mut_ptr()) };
    let looks = [OVER_FRAMES.load(Relaxed), LOOKS.load(Relaxed)];
    let (before, before_looks) = {
        let mut last = LAST.lock().unwrap_or_else(|e| e.into_inner());
        let b = if exit { ([0; K], [0; 2]) } else { *last };
        *last = (now, looks);
        b
    };
    let d = |i: usize| now[i].saturating_sub(before[i]);
    let ms = |ns: u64| ns as f64 / 1e6;
    let live = mode() == 2;
    tracing::info!(
        "texture spares (LARP_TEX_SPARES={}) {}: heaps made {} ({:.2} ms), given back {} ({:.2} ms); kept {}, reused \
         {} (heap makes avoided), spares now {} (most {}, {} MB at most); given back with the bound full {}, for the \
         card over its target {}, for the allocator's budget {}; frames over the target {} of {} looked; report: \
         would keep {}, would spare a make {}, would give back for pressure {}",
        if live { "1" } else { "report" },
        if exit { "at exit, the whole run" } else { "the last 5 s" },
        d(0),
        ms(d(1)),
        d(2),
        ms(d(3)),
        d(4),
        d(5),
        now[13],
        now[12],
        (now[12] * super::BLOCK) >> 20,
        d(6),
        d(7),
        d(8),
        looks[0] - before_looks[0],
        looks[1] - before_looks[1],
        d(9),
        d(10),
        d(11),
    );
}
