//! The mesh count report (`LARP_MESH_EXACT=report` or `verify`,
//! `larp_shader::emit::mesh_exact`): how many vertex and primitive slots
//! mesh groups use of the declared maxima the host is told today, and in
//! verify the counters that must stay zero before the exact counts go live.
//!
//! A translation made with the switch has thread 0 of each group add its
//! counts to one of 64 buckets of a buffer every view heap shows at one slot
//! (`larp_shader::emit::mesh_report_slot`, [`show`]). The buffer lies in
//! memory the CPU maps; the cells are running sums (u32, wrapping), which
//! the report differences every 5 s and at exit, never clearing them (no
//! race with the card's adds).
//!
//! With `LARP_MESH_EXACT=1` there is no buffer; the translation tally
//! (programs by class, `larp_shader::emit::mesh_exact_summary`) is still
//! printed every 5 s while it changes, and at exit.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use larp_shader::emit::{MESH_REPORT_BUCKETS, MESH_REPORT_DWORDS, MeshExact, mesh_report_cell as cell};
use windows::Win32::Graphics::Direct3D12::ID3D12Resource;

use crate::host::host;
use crate::hostmem::Pool;

/// The buffer's dwords.
const DWORDS: usize = (MESH_REPORT_BUCKETS * MESH_REPORT_DWORDS) as usize;
/// Cells summed over the buckets.
const CELLS: usize = cell::USED as usize;

struct Made {
    buffer: ID3D12Resource,
    data: usize,
}

// SAFETY: D3D12 objects are free-threaded; `data` is a persistent mapping.
unsafe impl Send for Made {}
// SAFETY: as above.
unsafe impl Sync for Made {}

static MADE: OnceLock<Option<Made>> = OnceLock::new();

/// The switch's mode.
fn mode() -> MeshExact {
    larp_shader::emit::mesh_exact_setting().0
}

fn made() -> Option<&'static Made> {
    MADE.get_or_init(|| {
        let bytes = DWORDS as u64 * 4;
        let (buffer, data) = host()?.shared_buffer(Pool::Diagnostics, bytes)?;
        crate::host::name(&buffer, || "mesh count report".into());
        tracing::info!(
            slot = larp_shader::emit::mesh_report_slot(),
            bytes,
            "mesh exact (LARP_MESH_EXACT={}): mesh groups add their own counts to the report buffer; \
             a line every 5 s and at exit (not a timing run: the adds cost card time)",
            mode().name()
        );
        Some(Made { buffer, data: data as usize })
    })
    .as_ref()
}

/// Shows the report's buffer in view heap `heap` at the slot shaders add
/// through, if the switch counts and `first_dynamic`, the heap's first
/// dynamic slot, puts that slot where shaders know it. Also starts the
/// report (any mode but off), once.
pub(crate) fn show(heap: &crate::descriptor::host::HostHeap, first_dynamic: u32) {
    start();
    if !mode().counts() {
        return;
    }
    let slot = larp_shader::emit::mesh_report_slot();
    if first_dynamic + 3 != slot {
        tracing::warn!(first_dynamic, slot, "mesh exact: report buffer not shown in a view heap whose slots lie elsewhere");
        return;
    }
    if let Some(made) = made() {
        heap.raw_uav_at(slot, &made.buffer, 0, DWORDS as u64 * 4);
    }
}

/// Whether the view heaps keep the report's slot out of the dynamic ones
/// (`descriptor::host`).
pub(crate) fn reserves_slot() -> bool {
    mode().counts()
}

/// Starts the 5 s line and the exit line, once; says an unknown value.
fn start() {
    static STARTED: AtomicBool = AtomicBool::new(false);
    if STARTED.swap(true, Relaxed) {
        return;
    }
    let (mode, unknown) = larp_shader::emit::mesh_exact_setting();
    if let Some(v) = unknown {
        tracing::warn!(value = v, "LARP_MESH_EXACT: not report, verify, 1 or 0; off");
    }
    if mode == MeshExact::Off {
        return;
    }
    if mode == MeshExact::Live {
        tracing::info!(
            "mesh exact (LARP_MESH_EXACT=1): mesh programs with a count plan tell the host their own counts; \
             the others keep the declared maxima (tally every 5 s while it changes, and at exit)"
        );
    }
    crate::stall::on_exit(at_exit);
    let spawned = std::thread::Builder::new().name("larp-mesh-report".into()).spawn(|| {
        loop {
            std::thread::sleep(Duration::from_secs(5));
            line(false);
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "mesh exact: the report thread was not started (lines at exit only)");
    }
}

/// What the last line read: each dword of the buffer, the frames presented
/// and the time; and the sums since the first read.
struct Seen {
    dwords: Vec<u32>,
    frames: u64,
    at: Instant,
    total: [u64; CELLS],
    total_frames: u64,
    summary: Option<String>,
}

static SEEN: Mutex<Option<Seen>> = Mutex::new(None);

fn at_exit() {
    line(true);
}

/// The report: the translation tally when it changed (always at exit),
/// and with a buffer the counts since the last line and since the start.
fn line(exit: bool) {
    let mode = mode();
    let summary = larp_shader::emit::mesh_exact_summary();
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let frames = crate::queue::presented();
    let first = seen.is_none();
    let s = seen.get_or_insert_with(|| Seen {
        dwords: vec![0; DWORDS],
        frames,
        at: now,
        total: [0; CELLS],
        total_frames: 0,
        summary: None,
    });
    if let Some(summary) = summary
        && (exit || s.summary.as_ref() != Some(&summary))
    {
        if exit {
            tracing::info!("{summary} (at exit)");
        } else {
            tracing::info!("{summary}");
        }
        s.summary = Some(summary);
    }
    if !mode.counts() {
        return;
    }
    let Some(Some(made)) = MADE.get() else { return };
    let data = made.data as *const u32;
    let mut window = [0u64; CELLS];
    for (i, prev) in s.dwords.iter_mut().enumerate() {
        // SAFETY: the mapping of DWORDS dwords; the card adds to it while it is read: a cell
        // read before an add shows it at the next line.
        let d = unsafe { data.add(i).read_volatile() };
        let k = i % MESH_REPORT_DWORDS as usize;
        if k < CELLS {
            window[k] += u64::from(d.wrapping_sub(*prev));
        }
        *prev = d;
    }
    let window_frames = frames.saturating_sub(s.frames);
    let secs = now.duration_since(s.at).as_secs_f64();
    s.frames = frames;
    s.at = now;
    if first && !exit {
        // (the first read only sets the base: what came before has no frames to go with)
        return;
    }
    for k in 0..CELLS {
        s.total[k] += window[k];
    }
    s.total_frames += window_frames;
    let say = |w: &[u64; CELLS], frames: u64| -> String {
        let per = |x: u64| if frames == 0 { 0.0 } else { x as f64 / frames as f64 };
        let pct = |a: u64, b: u64| if b == 0 { 0.0 } else { 100.0 * a as f64 / b as f64 };
        let c = |k: u32| w[k as usize];
        let mut t = format!(
            "frames {frames}, groups/frame {:.0}, vertices used/declared per frame {:.0}/{:.0} ({:.1} %), \
             primitives used/declared per frame {:.0}/{:.0} ({:.1} %), groups without a plan per frame {:.0}",
            per(c(cell::GROUPS)),
            per(c(cell::VERTICES)),
            per(c(cell::VERTICES_DECLARED)),
            pct(c(cell::VERTICES), c(cell::VERTICES_DECLARED)),
            per(c(cell::PRIMITIVES)),
            per(c(cell::PRIMITIVES_DECLARED)),
            pct(c(cell::PRIMITIVES), c(cell::PRIMITIVES_DECLARED)),
            per(c(cell::FALLBACK_GROUPS)),
        );
        if mode == MeshExact::Verify {
            t.push_str(&format!(
                "; must be zero: cut_primitives {}, cut_vertices {}, cut_indices {}, over_max {}, unequal {}",
                c(cell::CUT_PRIMITIVES),
                c(cell::CUT_VERTICES),
                c(cell::CUT_INDICES),
                c(cell::OVER_MAX),
                c(cell::UNEQUAL),
            ));
        }
        t
    };
    if exit {
        tracing::info!(
            "mesh exact (LARP_MESH_EXACT={}): since start (at exit): {}",
            mode.name(),
            say(&s.total, s.total_frames)
        );
    } else {
        tracing::info!(
            "mesh exact (LARP_MESH_EXACT={}): last {secs:.1} s: {}; since start: {}",
            mode.name(),
            say(&window, window_frames),
            say(&s.total, s.total_frames)
        );
    }
}
