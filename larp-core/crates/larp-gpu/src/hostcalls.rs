//! `LARP_TABLE_REUSE=report`: the host calls a draw issues, and the draws
//! that could run as one indirect execution.
//!
//! The per-draw bench prices a call in isolation; this counts the calls the
//! recording path actually makes and leaves out, by type, and times one in
//! [`SAMPLE`] of each with its own counter (as `LARP_DRAW_TIMES` does), so the
//! line says which call type the driver cost of a draw is in. The same switch
//! drives `crate::drawruns`, the runs of consecutive draws whose fixed state
//! is one.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::OnceLock;

use crate::tablereuse::on;

/// The host call types the draw path issues.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Call {
    SetPipelineState = 0,
    SetGraphicsRootSignature,
    SetComputeRootSignature,
    SetDescriptorHeaps,
    RootTable,
    RootView,
    RootConstants,
    IaVertex,
    IaIndex,
    IaTopology,
    OmTargets,
    RsViewport,
    RsScissor,
    OmBlend,
    OmStencil,
    Barrier,
    Draw,
    Dispatch,
    ExecuteIndirect,
}
const CALLS: usize = Call::ExecuteIndirect as usize + 1;
const NAMES: [&str; CALLS] = [
    "SetPipelineState",
    "SetGraphicsRootSignature",
    "SetComputeRootSignature",
    "SetDescriptorHeaps",
    "root descriptor tables",
    "root CBV/SRV/UAV",
    "root 32-bit constants",
    "IASetVertexBuffers",
    "IASetIndexBuffer",
    "IASetPrimitiveTopology",
    "OMSetRenderTargets",
    "RSSetViewports",
    "RSSetScissorRects",
    "OMSetBlendFactor",
    "OMSetStencilRef",
    "barriers",
    "draws",
    "dispatches",
    "ExecuteIndirect",
];

/// One call in this many of each type is timed.
const SAMPLE: u64 = 64;

static ISSUED: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
static SKIPPED: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
static TICKS: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
static TIMED: [AtomicU64; CALLS] = [const { AtomicU64::new(0) }; CALLS];
/// Root parameters set for one draw, by count (the last bucket is "64 or
/// more"), for the mean and p90.
static ROOTS: [AtomicU64; 65] = [const { AtomicU64::new(0) }; 65];

fn tsc() -> u64 {
    // SAFETY: reads the counter, no memory.
    unsafe { core::arch::x86_64::_rdtsc() }
}

fn sampled(call: usize) -> bool {
    use std::cell::Cell;
    thread_local! {
        static N: Cell<[u64; CALLS]> = const { Cell::new([0; CALLS]) };
    }
    N.with(|n| {
        let mut counts = n.get();
        counts[call] = counts[call].wrapping_add(1);
        n.set(counts);
        counts[call] % SAMPLE == 0
    })
}

/// The timer of one issued call: [`Call`]'s ticks at the scope's drop.
pub(crate) struct Timed(Option<(usize, u64)>);

impl Drop for Timed {
    fn drop(&mut self) {
        if let Some((call, at)) = self.0 {
            TICKS[call].fetch_add(tsc().wrapping_sub(at), Relaxed);
            TIMED[call].fetch_add(1, Relaxed);
        }
    }
}

/// Counts an issued call and times it if it is the sample.
#[inline]
pub(crate) fn issue(call: Call) -> Timed {
    if !on() {
        return Timed(None);
    }
    let call = call as usize;
    ISSUED[call].fetch_add(1, Relaxed);
    Timed(sampled(call).then(|| (call, tsc())))
}

/// Counts a call left out as redundant.
#[inline]
pub(crate) fn skip(call: Call) {
    if on() {
        SKIPPED[call as usize].fetch_add(1, Relaxed);
    }
}

/// Notes the root parameters set for one draw.
#[inline]
pub(crate) fn roots(n: u32) {
    if on() {
        ROOTS[(n as usize).min(64)].fetch_add(1, Relaxed);
    }
}

/// The `host calls:` line of the 5 s report. Nothing is printed with the
/// switch off.
pub(crate) fn report(frames: f64, draws: f64) {
    if !on() || frames <= 0.0 {
        return;
    }
    static HZ: OnceLock<f64> = OnceLock::new();
    let hz = *HZ.get_or_init(|| {
        let at = std::time::Instant::now();
        let before = tsc();
        while at.elapsed() < std::time::Duration::from_millis(50) {
            std::hint::spin_loop();
        }
        (tsc() - before) as f64 / at.elapsed().as_secs_f64()
    });
    let per_frame = |a: &AtomicU64| a.swap(0, Relaxed) as f64 / frames;
    let mut issued = Vec::with_capacity(CALLS);
    let mut skipped = Vec::with_capacity(CALLS);
    let mut us = Vec::with_capacity(CALLS);
    for call in 0..CALLS {
        issued.push(per_frame(&ISSUED[call]));
        skipped.push(per_frame(&SKIPPED[call]));
        let ticks = TICKS[call].swap(0, Relaxed) as f64;
        let n = TIMED[call].swap(0, Relaxed) as f64;
        us.push(if n > 0.0 { ticks / n * 1e6 / hz / frames } else { 0.0 });
    }
    let total_us: f64 = us.iter().sum();
    let total_calls: f64 = issued.iter().sum();
    let text = (0..CALLS)
        .map(|call| {
            let share = if total_us > 0.0 { us[call] / total_us * 100.0 } else { 0.0 };
            let flag = if share > 30.0 { " *" } else { "" };
            format!(
                "{} {:.0} sent, {:.0} left out, {:.2} us ({share:.1}%{flag})",
                NAMES[call],
                issued[call],
                skipped[call],
                us[call]
            )
        })
        .collect::<Vec<_>>()
        .join("; ");
    let roots: Vec<u64> = ROOTS.iter().map(|n| n.swap(0, Relaxed)).collect();
    let n: u64 = roots.iter().sum();
    let sum: u64 = roots.iter().enumerate().map(|(i, &c)| i as u64 * c).sum();
    let mean = if n > 0 { sum as f64 / n as f64 } else { 0.0 };
    let mut at = 0u64;
    let mut p90 = 0;
    for (i, &c) in roots.iter().enumerate() {
        at += c;
        if n > 0 && at as f64 >= n as f64 * 0.9 {
            p90 = i;
            break;
        }
    }
    tracing::info!(
        "host calls (LARP_TABLE_REUSE) per frame, the last 5 s ({frames:.0} frames): {:.1} calls a draw; root \
         parameters set a draw: mean {mean:.1}, p90 {p90}; {text}",
        if draws > 0.0 { total_calls / draws } else { 0.0 }
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_sample_counter_is_per_call_type() {
        // Every type samples one call in SAMPLE on its own count, wherever
        // the other types' counts are.
        for call in 0..CALLS {
            let hits = (0..SAMPLE).filter(|_| sampled(call)).count();
            assert_eq!(hits, 1, "{call}");
        }
    }
}
