//! `LARP_SCOPED_SYNC`: pipeline-sync waits scoped by the console flags.
//!
//! Off, every wait for earlier work is the full drain it has always been.
//! The console flags name which pipeline parts the command processor waits
//! for; where they name compute, graphics, copies or stream-out only, the
//! host barrier can name the same execution scopes before everything after
//! it instead of draining every earlier stage. Cache invalidation and
//! write-back bits are not execution scopes: memory visibility without an
//! execution edge is not a queue ordering, and the access half of the host
//! barrier carries visibility for the scopes it does order.
//!
//! `=verify` keeps the full drain authoritative and reports what the scoped
//! decision would have been, with a readiness sample of the list's recorded
//! shading stages. `=1` records the scoped barrier (or nothing, for a wait
//! with no execution scope).

use super::{
    ACCESS_COMMON, FULL, Global, HostList, STAGE_COMPUTE, STAGE_DRAW, SYNC_ALL,
    SYNC_COMPUTE_SHADING, SYNC_COPY, SYNC_DRAW, SYNC_EXECUTE_INDIRECT, SYNC_NON_PIXEL_SHADING,
    SYNC_PIXEL_SHADING, SYNC_RAYTRACING, SYNC_VERTEX_SHADING,
};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU64, Ordering};

/// How the switch was set. Read once.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Mode {
    Off,
    On,
    Verify,
}

fn setting(value: Option<&str>) -> Mode {
    match value.map(str::trim) {
        Some("verify") => Mode::Verify,
        Some(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("on") => Mode::On,
        _ => Mode::Off,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = setting(std::env::var("LARP_SCOPED_SYNC").ok().as_deref());
        match mode {
            Mode::On => tracing::warn!(
                "LARP_SCOPED_SYNC: pipeline sync waits whose flags name pipeline parts become scoped barriers; cache-only waits record nothing"
            ),
            Mode::Verify => tracing::warn!(
                "LARP_SCOPED_SYNC=verify: full drains stay authoritative; scoped decisions and list readiness are counted"
            ),
            Mode::Off => {}
        }
        mode
    })
}

// Console pipeline-sync bits whose execution ordering can be represented in
// a host barrier. The values are part of the emulated interface, not title
// data. Control bits are engine/sequence choices, not ordering scopes.
const XSYNC_SYNC_CPDMA: u32 = 0x2_0000;
const XSYNC_CS_PARTIAL: u32 = 0x10_0000;
const XSYNC_VS_PARTIAL: u32 = 0x20_0000;
const XSYNC_PS_PARTIAL: u32 = 0x40_0000;
const XSYNC_STREAMOUT: u32 = 0x80_0000;
const XSYNC_IDLE: u32 = 0x8000_0000;
// Every defined sync flag bit (cache, coherency, engine, partial-flush and
// idle bits). Anything outside them is conservatively kept full.
const XSYNC_KNOWN: u32 = 0xfffe_dfff;
const XSYNC_CONTROL_KNOWN: u32 = 0xe103_0000;

/// What a pipeline-sync wait becomes.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Decision {
    /// No host barrier: the flags ask for no execution ordering.
    Omit,
    /// A barrier of these scopes before everything after it.
    Scoped(Global, u32),
    /// Keep the old full drain (idle or unknown control bits).
    Full,
}

/// Maps a console pipeline-sync wait to a host barrier. The console operation
/// stops command processing until the named pipeline parts have finished; the
/// host barrier therefore has those parts in SyncBefore and every host scope
/// in SyncAfter. Work outside the named parts is not drained.
fn decision(flags: u32, control: u32) -> Decision {
    if flags & XSYNC_IDLE != 0 || flags & !XSYNC_KNOWN != 0 || control & !XSYNC_CONTROL_KNOWN != 0 {
        return Decision::Full;
    }
    let mut before = 0;
    if flags & XSYNC_SYNC_CPDMA != 0 {
        before |= SYNC_COPY;
    }
    if flags & XSYNC_CS_PARTIAL != 0 {
        before |= SYNC_COMPUTE_SHADING | SYNC_RAYTRACING;
    }
    if flags & XSYNC_VS_PARTIAL != 0 {
        before |= SYNC_VERTEX_SHADING | SYNC_NON_PIXEL_SHADING;
    }
    if flags & XSYNC_PS_PARTIAL != 0 {
        before |= SYNC_PIXEL_SHADING;
    }
    if flags & XSYNC_STREAMOUT != 0 {
        before |= SYNC_DRAW;
    }
    if before == 0 {
        return Decision::Omit;
    }
    let g = Global {
        sync: [before, SYNC_ALL],
        access: [ACCESS_COMMON, ACCESS_COMMON],
    };
    if !g.global_takes() {
        return Decision::Full;
    }
    Decision::Scoped(g, before)
}

static WAITS: AtomicU64 = AtomicU64::new(0);
static DRAINS_REMOVED: AtomicU64 = AtomicU64::new(0);
static SCOPED: AtomicU64 = AtomicU64::new(0);
static OMITTED: AtomicU64 = AtomicU64::new(0);
static FULL_KEPT: AtomicU64 = AtomicU64::new(0);
static VERIFY_EXACT: AtomicU64 = AtomicU64::new(0);
static VERIFY_RELAXED: AtomicU64 = AtomicU64::new(0);
static VERIFY_WOULD_REMOVE: AtomicU64 = AtomicU64::new(0);

fn inc(counter: &AtomicU64) {
    counter.fetch_add(1, Ordering::Relaxed);
}

/// The measured offline cost of one full drain on the reference adapter is
/// 1.2-1.5 us; use the midpoint for the report's estimate.
const DRAIN_COST_US: f64 = 1.3;

/// Records a title wait for earlier work. The caller still accounts the
/// barrier's site and cause as before.
pub(crate) fn sync_wait(list: &HostList, flags: u32, control: u32) {
    list.noted_barrier();
    super::count_global(super::GC_TITLE_SYNC);
    inc(&WAITS);
    let mode = mode();
    let decision = if mode == Mode::Off {
        Decision::Full
    } else {
        decision(flags, control)
    };
    if mode == Mode::Verify {
        if !matches!(decision, Decision::Full) {
            inc(&VERIFY_WOULD_REMOVE);
        }
        if let Decision::Scoped(_, before) = decision {
            // A readiness sample of the list: whether the scoped before-mask
            // covers every shading stage recorded since its last drain. A
            // relaxation is not a failure of the console ordering (it is the
            // point of the flags), but it is counted separately.
            let dirty = list.dirty_stages();
            let compute = before & (SYNC_COMPUTE_SHADING | SYNC_RAYTRACING) != 0;
            let draw = before
                & (SYNC_DRAW | SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_NON_PIXEL_SHADING)
                != 0;
            if (dirty & STAGE_COMPUTE == 0 || compute) && (dirty & STAGE_DRAW == 0 || draw) {
                inc(&VERIFY_EXACT);
            } else {
                inc(&VERIFY_RELAXED);
            }
        }
        super::record_for_list(list, &mut [FULL], &mut [], &[]);
        return;
    }
    match decision {
        Decision::Full => {
            inc(&FULL_KEPT);
            super::record_for_list(list, &mut [FULL], &mut [], &[]);
        }
        Decision::Omit => {
            inc(&DRAINS_REMOVED);
            inc(&OMITTED);
        }
        Decision::Scoped(mut g, _) => {
            inc(&DRAINS_REMOVED);
            inc(&SCOPED);
            super::record_for_list(list, &mut std::slice::from_mut(&mut g), &mut [], &[]);
        }
    }
}

/// The report line, when any wait was seen.
pub(crate) fn report() {
    let syncs = WAITS.load(Ordering::Relaxed);
    if syncs == 0 {
        return;
    }
    let removed = DRAINS_REMOVED.load(Ordering::Relaxed);
    tracing::info!(
        "barriers: scoped sync (LARP_SCOPED_SYNC): waits {}, full drains removed {} (scoped {}, omitted {}, full kept {}), \
         GPU idle saved est {:.3} ms at {:.1} us a drain; verify: would remove {}, list readiness exact {}, relaxed {}",
        syncs,
        removed,
        SCOPED.load(Ordering::Relaxed),
        OMITTED.load(Ordering::Relaxed),
        FULL_KEPT.load(Ordering::Relaxed),
        removed as f64 * DRAIN_COST_US / 1000.0,
        DRAIN_COST_US,
        VERIFY_WOULD_REMOVE.load(Ordering::Relaxed),
        VERIFY_EXACT.load(Ordering::Relaxed),
        VERIFY_RELAXED.load(Ordering::Relaxed),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switch_values() {
        assert_eq!(setting(None), Mode::Off);
        assert_eq!(setting(Some("")), Mode::Off);
        assert_eq!(setting(Some("0")), Mode::Off);
        assert_eq!(setting(Some("off")), Mode::Off);
        assert_eq!(setting(Some("1")), Mode::On);
        assert_eq!(setting(Some("on")), Mode::On);
        assert_eq!(setting(Some("verify")), Mode::Verify);
    }

    #[test]
    fn partial_shader_waits_do_not_drain_the_rest() {
        let all_shaders = XSYNC_CS_PARTIAL | XSYNC_VS_PARTIAL | XSYNC_PS_PARTIAL;
        let Decision::Scoped(g, before) = decision(all_shaders, 0) else {
            panic!("scoped")
        };
        assert!(before & SYNC_COMPUTE_SHADING != 0);
        assert!(before & SYNC_VERTEX_SHADING != 0);
        assert!(before & SYNC_PIXEL_SHADING != 0);
        assert_eq!(before & (SYNC_COPY | SYNC_EXECUTE_INDIRECT), 0);
        assert_eq!(g.sync, [before, SYNC_ALL]);
        assert_eq!(g.access, [ACCESS_COMMON, ACCESS_COMMON]);
        assert!(g.global_takes());

        let Decision::Scoped(g, before) = decision(XSYNC_CS_PARTIAL, 0) else {
            panic!("scoped")
        };
        assert!(before & SYNC_COMPUTE_SHADING != 0);
        assert_eq!(
            before & (SYNC_VERTEX_SHADING | SYNC_PIXEL_SHADING | SYNC_COPY),
            0
        );
        assert!(g.global_takes());
    }

    #[test]
    fn cache_only_waits_are_omitted_and_idle_or_unknown_control_stays_full() {
        assert_eq!(decision(0, 0), Decision::Omit);
        assert_eq!(decision(0x40, 0), Decision::Omit, "engine rendezvous only");
        assert_eq!(
            decision(0xc3c0, 0x8002_0000),
            Decision::Omit,
            "cache operation only"
        );
        assert_eq!(decision(XSYNC_IDLE, 0), Decision::Full);
        assert_eq!(
            decision(XSYNC_CS_PARTIAL, 0x0000_0001),
            Decision::Full,
            "unknown control"
        );
        assert_eq!(
            decision(XSYNC_SYNC_CPDMA, 0),
            decision(XSYNC_SYNC_CPDMA, 0x0100_0000)
        );
    }

    #[test]
    fn copy_and_streamout_have_host_scopes() {
        let Decision::Scoped(copy, before_copy) = decision(XSYNC_SYNC_CPDMA, 0) else {
            panic!("scoped")
        };
        assert_eq!(before_copy & SYNC_COPY, SYNC_COPY);
        assert!(copy.global_takes());
        let Decision::Scoped(stream, before_stream) = decision(XSYNC_STREAMOUT, 0) else {
            panic!("scoped")
        };
        assert_eq!(before_stream & SYNC_DRAW, SYNC_DRAW);
        assert!(stream.global_takes());
    }
}
