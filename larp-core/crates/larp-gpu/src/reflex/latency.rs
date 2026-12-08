//! `LARP_REFLEX_LATENCY=report`: the driver's own per-frame latency report
//! (Reflex), asked about once a second on the presenting thread, as frame
//! CSV columns ([`HEADER`], after every column before) and a 5 s INFO line.
//! Unset: nothing here runs (one cached load at each present and row).
//! No change of behaviour: the report is read, nothing is set.
//!
//! Sources, both read at the same ask:
//! - Streamline's `slReflexGetState` (`crate::streamline::reflex_report`)
//!   where Streamline is set up: the report the driver keeps of the last 64
//!   frames, by the frame numbers the layer's markers carry. Its copy of the
//!   driver's report leaves frame generation's time out.
//! - The driver's own `NvAPI_D3D_GetLatency` on the host device (the same
//!   report Streamline copies, through `nvapi64.dll` which the layer already
//!   loads for Reflex, `super::interface`): the only source without
//!   Streamline, and with Streamline the source of frame generation's time
//!   (`aiFrameTimeUs`), matched by frame number. The two are compared on
//!   the frames both have (the line's `sources disagree`).
//!
//! The report needs the six markers (simulation, submission and present,
//! start and end, each with the frame's number) and the driver's low
//! latency mode or Streamline's Reflex up: the layer sets all six where
//! Reflex is active (`super::mark`); input sample is not set and not used.
//! With Reflex inactive (mode off, no frame generation) no marker goes out
//! and the report stays empty (the line says so). Frames whose marker times
//! are 0 are counted per marker in the line (`markers missing`).
//!
//! Matching to our rows: each row carries `rl_row_frame`, the Reflex frame
//! number its present carried (`super::presenting_frame`), and the report of
//! the oldest reported frame not yet written (`rl_frame`); a reported frame
//! lands in a row about a second after its own (the report is read once a
//! second and only holds completed frames). Join `rl_frame` to
//! `rl_row_frame` to put a frame's report beside its own row.
//!
//! Columns (ms; times relative to the frame's own simulation start as the
//! driver stamped it, empty where the driver gave 0): `rl_row_frame`,
//! `rl_frame`, `rl_sim_start_ms` (0, or empty if the driver has none),
//! `rl_sim_end_ms`, `rl_submit_start_ms`, `rl_submit_end_ms`,
//! `rl_present_start_ms`, `rl_present_end_ms`, `rl_driver_start_ms`,
//! `rl_driver_end_ms`, `rl_osq_start_ms`, `rl_osq_end_ms`,
//! `rl_gpu_start_ms`, `rl_gpu_end_ms`, then `gpu_active_ms` (the driver's
//! card-active time: GPU render start to end without idles), `gpu_frame_ms`
//! (GPU render end to the previous frame's), `os_queue_ms` (OS render queue
//! end minus start), `driver_ms` (driver end minus start), `rl_fg_ms` (frame
//! generation's time from the driver's own call; empty without it) and
//! `rl_fg_reported` (1: the driver gave a frame-generation time above 0;
//! 0: it gave 0; empty: no driver call).
//!
//! Against `LARP_CARD_FRAME_MS=report` (`crate::cardmem::frametime`, its
//! columns come before these): `card_frame_ms` (our timestamps, first to
//! last list of the frame on the graphics queue) is the counterpart of the
//! span `rl_gpu_end_ms - rl_gpu_start_ms`, and `card_busy_ms` of
//! `gpu_active_ms`. Those are matched by the card's frame (its own
//! `card_frame_lag`), these by the Reflex number: a flight with both
//! compares the medians over a lap, not row by row.

use std::collections::VecDeque;
use std::ffi::c_void;
use std::io::{self, Write};
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use windows::core::Interface;

/// One reported frame (times in the driver's microseconds).
#[derive(Clone, Copy)]
pub(crate) struct Frame {
    pub id: u64,
    /// sim start, sim end, render submit start, render submit end, present
    /// start, present end, driver start, driver end, OS render queue start,
    /// OS render queue end, GPU render start, GPU render end.
    pub times: [u64; 12],
    pub gpu_active_us: u32,
    pub gpu_frame_us: u32,
    /// The driver's own call only: frame generation's time.
    pub fg_us: Option<u32>,
}

const SIM_S: usize = 0;
const SIM_E: usize = 1;
const SUB_S: usize = 2;
const SUB_E: usize = 3;
const PRES_S: usize = 4;
const PRES_E: usize = 5;
const DRV_S: usize = 6;
const DRV_E: usize = 7;
const OSQ_S: usize = 8;
const OSQ_E: usize = 9;
const GPU_S: usize = 10;
const GPU_E: usize = 11;
const TIME_NAMES: [&str; 12] = [
    "sim start",
    "sim end",
    "submit start",
    "submit end",
    "present start",
    "present end",
    "driver start",
    "driver end",
    "OS queue start",
    "OS queue end",
    "GPU start",
    "GPU end",
];

/// The CSV header of the columns, after the last columns the file has.
pub(crate) const HEADER: &str = ",rl_row_frame,rl_frame,rl_sim_start_ms,rl_sim_end_ms,rl_submit_start_ms,rl_submit_end_ms,\
rl_present_start_ms,rl_present_end_ms,rl_driver_start_ms,rl_driver_end_ms,rl_osq_start_ms,rl_osq_end_ms,rl_gpu_start_ms,\
rl_gpu_end_ms,gpu_active_ms,gpu_frame_ms,os_queue_ms,driver_ms,rl_fg_ms,rl_fg_reported";

/// Whether the switch is on; read once.
pub(crate) fn on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let text = std::env::var("LARP_REFLEX_LATENCY").unwrap_or_default().trim().to_ascii_lowercase();
        match text.as_str() {
            "" | "0" | "off" => false,
            "report" => {
                tracing::info!(
                    "LARP_REFLEX_LATENCY=report: the driver's Reflex latency report read about once a second on the presenting \
                     thread (Streamline's slReflexGetState where it is up, and the driver's NvAPI_D3D_GetLatency for frame \
                     generation's time), frame CSV columns{} after the last ones, an INFO line every 5 s; no change of behaviour",
                    HEADER
                );
                true
            }
            other => {
                tracing::warn!("LARP_REFLEX_LATENCY: {other:?} is not report; off");
                false
            }
        }
    })
}

/// A row's columns ([`write`]).
pub(crate) struct Columns {
    row_frame: u64,
    frame: Option<Frame>,
}

/// The longest a reported frame waits for a row; older ones are dropped
/// (counted).
const BACKLOG: usize = 512;
/// Between two asks of the report.
const EVERY: Duration = Duration::from_secs(1);
const LINE_EVERY: Duration = Duration::from_secs(5);

#[derive(Default)]
struct State {
    last_ask: Option<Instant>,
    /// The newest frame number taken from a report.
    last_id: u64,
    /// Reported frames not yet in a row, oldest first.
    pending: VecDeque<Frame>,
    /// The 5 s window's new frames.
    window: Vec<Frame>,
    since: Option<Instant>,
    asks: u64,
    /// Streamline: asks that failed (last result), asks without its report,
    /// its low-latency flag false.
    sl_failed: u64,
    sl_last_result: i32,
    sl_no_report: u64,
    sl_no_low_latency: u64,
    sl_asked: u64,
    /// The driver's call: asks that failed (last status), or not there.
    nv_failed: u64,
    nv_last_status: i32,
    nv_absent: Option<String>,
    /// Frames both sources had, and those whose card-active times differ.
    both: u64,
    disagree: u64,
    dropped: u64,
    rows_without: u64,
    rows: u64,
}

fn state() -> MutexGuard<'static, State> {
    static STATE: OnceLock<Mutex<State>> = OnceLock::new();
    STATE.get_or_init(Mutex::default).lock().unwrap_or_else(PoisonError::into_inner)
}

/// At each present's end, on the presenting thread (`super::present_end`):
/// asks the report once a second. One cached load when off.
pub(crate) fn poll() {
    if !on() {
        return;
    }
    let now = Instant::now();
    let mut st = state();
    if st.last_ask.is_some_and(|t| now - t < EVERY) {
        return;
    }
    st.last_ask = Some(now);
    st.asks += 1;
    let _zone = larp_tracy::zone!("LARP_REFLEX_LATENCY: the driver's latency report");

    // This build has no Streamline proxy (direct NGX): the driver's own
    // NVAPI report is the only source of latency frames.
    let mut frames: Vec<Frame> = Vec::new();
    // The driver's own call: frame generation's time, and the whole report
    // without Streamline.
    match driver_report() {
        Err(DriverError::Absent(why)) => {
            if st.nv_absent.is_none() {
                tracing::info!("LARP_REFLEX_LATENCY: no driver call ({why}); no frame-generation time");
            }
            st.nv_absent = Some(why);
        }
        Err(DriverError::Status(status)) => {
            st.nv_failed += 1;
            st.nv_last_status = status;
        }
        Ok(driver) => {
            if frames.is_empty() {
                frames = driver;
            } else {
                for f in &mut frames {
                    if let Some(d) = driver.iter().find(|d| d.id == f.id) {
                        f.fg_us = d.fg_us;
                        st.both += 1;
                        if d.gpu_active_us != f.gpu_active_us || d.times[GPU_E] != f.times[GPU_E] {
                            st.disagree += 1;
                        }
                    }
                }
            }
        }
    }
    frames.sort_unstable_by_key(|f| f.id);
    let last = st.last_id;
    for f in frames.into_iter().filter(|f| f.id > last) {
        st.last_id = f.id;
        st.window.push(f);
        st.pending.push_back(f);
    }
    while st.pending.len() > BACKLOG {
        st.pending.pop_front();
        st.dropped += 1;
    }
    let since = *st.since.get_or_insert(now);
    if now - since >= LINE_EVERY {
        line(&mut st);
        st.since = Some(now);
    }
}

/// A present's row (`crate::host` frame log, on the presenting thread
/// while the present is made): the Reflex number it carries and the oldest
/// reported frame not yet written. `None` when off.
pub(crate) fn columns() -> Option<Columns> {
    if !on() {
        return None;
    }
    let mut st = state();
    st.rows += 1;
    let frame = st.pending.pop_front();
    if frame.is_none() {
        st.rows_without += 1;
    }
    Some(Columns { row_frame: super::presenting_frame(), frame })
}

fn us_to_ms(us: u64) -> f32 {
    us as f32 / 1000.0
}

/// The span `to - from` (µs stamps) in ms; `None` where either is 0.
fn span(from: u64, to: u64) -> Option<f32> {
    (from != 0 && to != 0).then(|| (to as i64 - from as i64) as f32 / 1000.0)
}

/// Writes the columns ([`HEADER`]); empty fields where there is nothing.
pub(crate) fn write(out: &mut impl Write, c: &Columns) -> io::Result<()> {
    let opt = |out: &mut dyn Write, v: Option<f32>| match v {
        Some(v) if v.is_finite() => write!(out, ",{v:.3}"),
        _ => write!(out, ","),
    };
    if c.row_frame != 0 { write!(out, ",{}", c.row_frame)? } else { write!(out, ",")? }
    let Some(f) = &c.frame else {
        return write!(out, "{}", ",".repeat(19));
    };
    write!(out, ",{}", f.id)?;
    let sim = f.times[SIM_S];
    for &t in &f.times {
        opt(out, span(sim, t))?;
    }
    opt(out, Some(f.gpu_active_us as f32 / 1000.0))?;
    opt(out, (f.gpu_frame_us != 0).then(|| f.gpu_frame_us as f32 / 1000.0))?;
    opt(out, span(f.times[OSQ_S], f.times[OSQ_E]))?;
    opt(out, span(f.times[DRV_S], f.times[DRV_E]))?;
    match f.fg_us {
        Some(us) => write!(out, ",{:.3},{}", us_to_ms(u64::from(us)), u8::from(us != 0)),
        None => write!(out, ",,"),
    }
}

fn median(values: &mut [f32]) -> Option<f32> {
    if values.is_empty() {
        return None;
    }
    values.sort_unstable_by(f32::total_cmp);
    Some(values[values.len() / 2])
}

/// The 5 s line: medians (and p90) of the window's frames.
fn line(st: &mut State) {
    let frames = std::mem::take(&mut st.window);
    let figure = |pick: &dyn Fn(&Frame) -> Option<f32>| {
        let mut v: Vec<f32> = frames.iter().filter_map(pick).filter(|x| x.is_finite()).collect();
        let Some(m) = median(&mut v) else { return "-".to_owned() };
        let p90 = v[((v.len() - 1) as f32 * 0.9).round() as usize];
        format!("{m:.2}/{p90:.2}")
    };
    let active = figure(&|f| (f.gpu_active_us != 0).then(|| f.gpu_active_us as f32 / 1000.0));
    let gpu_frame = figure(&|f| (f.gpu_frame_us != 0).then(|| f.gpu_frame_us as f32 / 1000.0));
    let gpu_span = figure(&|f| span(f.times[GPU_S], f.times[GPU_E]));
    let os_queue = figure(&|f| span(f.times[OSQ_S], f.times[OSQ_E]));
    let driver = figure(&|f| span(f.times[DRV_S], f.times[DRV_E]));
    let submit_to_gpu = figure(&|f| span(f.times[SUB_S], f.times[GPU_S]));
    let present_to_gpu_end = figure(&|f| span(f.times[PRES_E], f.times[GPU_E]));
    let sim_to_gpu_end = figure(&|f| span(f.times[SIM_S], f.times[GPU_E]));
    let sim = figure(&|f| span(f.times[SIM_S], f.times[SIM_E]));
    let submit = figure(&|f| span(f.times[SUB_S], f.times[SUB_E]));
    let present = figure(&|f| span(f.times[PRES_S], f.times[PRES_E]));
    let fg = figure(&|f| f.fg_us.filter(|&u| u != 0).map(|u| u as f32 / 1000.0));
    let fg_frames = frames.iter().filter(|f| f.fg_us.is_some_and(|u| u != 0)).count();
    let fg_asked = frames.iter().filter(|f| f.fg_us.is_some()).count();
    let mut missing = String::new();
    for (i, name) in TIME_NAMES.iter().enumerate() {
        let n = frames.iter().filter(|f| f.times[i] == 0).count();
        if n > 0 {
            missing.push_str(&format!("{name} {n}, "));
        }
    }
    if missing.is_empty() {
        missing.push_str("none, ");
    }
    let empty = if frames.is_empty() {
        " (no frames reported: Reflex inactive, so no markers go out, or the driver has fewer than it needs)"
    } else {
        ""
    };
    tracing::info!(
        "Reflex latency report (LARP_REFLEX_LATENCY) over {} new frames{empty} (ms, median/p90): gpu_active {active}, gpu_frame {gpu_frame}, \
         GPU start to end {gpu_span}, os_queue {os_queue}, driver {driver}, submit start to GPU start {submit_to_gpu}, present end to \
         GPU end {present_to_gpu_end}, sim start to GPU end {sim_to_gpu_end}, sim {sim}, submit {submit}, present {present}; frame generation {fg} on {fg_frames} \
         of {fg_asked} frames the driver's call covered; markers missing (frames with a 0 time): {missing}asks {}, Streamline asks {} \
         (failed {}, last result {}; without its report {}; low latency not available {}), driver call failed {} (last status {}){}; \
         frames in both sources {} of which the sources disagree {}; rows {} (without a reported frame {}), reported frames dropped {}, \
         waiting {}",
        frames.len(),
        st.asks,
        st.sl_asked,
        st.sl_failed,
        st.sl_last_result,
        st.sl_no_report,
        st.sl_no_low_latency,
        st.nv_failed,
        st.nv_last_status,
        st.nv_absent.as_deref().map(|w| format!(", no driver call: {w}")).unwrap_or_default(),
        st.both,
        st.disagree,
        st.rows,
        st.rows_without,
        st.dropped,
        st.pending.len(),
    );
}

/// `NvAPI_D3D_GetLatency`'s number for `nvapi_QueryInterface`.
const GET_LATENCY: u32 = 0x1A58_7F9C;

/// `NV_LATENCY_RESULT_PARAMS_V1::FrameReport`.
#[repr(C)]
#[derive(Clone, Copy)]
struct NvFrameReport {
    frame_id: u64,
    input_sample_time: u64,
    times: [u64; 12],
    gpu_active_render_time_us: u32,
    gpu_frame_time_us: u32,
    camera_constructed_time: u64,
    cross_adapter_copy_time_us: u32,
    ai_frame_time_us: u32,
    reserved: [u8; 104],
}

/// `NV_LATENCY_RESULT_PARAMS_V1`.
#[repr(C)]
struct NvLatencyResult {
    version: u32,
    frame_report: [NvFrameReport; 64],
    reserved: [u8; 32],
}

const _: () = assert!(size_of::<NvFrameReport>() == 240 && size_of::<NvLatencyResult>() == 15400);

enum DriverError {
    Absent(String),
    Status(i32),
}

type GetLatency = unsafe extern "C" fn(*mut c_void, *mut NvLatencyResult) -> i32;

/// The driver's own report on the host device, frames with a number.
fn driver_report() -> Result<Vec<Frame>, DriverError> {
    static CALL: OnceLock<Result<(GetLatency, usize), String>> = OnceLock::new();
    let (get_latency, device) = CALL
        .get_or_init(|| {
            let host = crate::host::host().ok_or("no host device")?;
            let query = super::interface()?;
            // SAFETY: NVAPI's export (`super::Query`).
            let f = unsafe { query(GET_LATENCY) };
            if f.is_null() {
                return Err("NVAPI has no NvAPI_D3D_GetLatency".to_owned());
            }
            // SAFETY: NVAPI's function of that number, signature from its header.
            let f = unsafe { std::mem::transmute::<*mut c_void, GetLatency>(f) };
            Ok((f, host.device.as_raw() as usize))
        })
        .clone()
        .map_err(DriverError::Absent)?;
    let empty = NvFrameReport {
        frame_id: 0,
        input_sample_time: 0,
        times: [0; 12],
        gpu_active_render_time_us: 0,
        gpu_frame_time_us: 0,
        camera_constructed_time: 0,
        cross_adapter_copy_time_us: 0,
        ai_frame_time_us: 0,
        reserved: [0; 104],
    };
    let mut result = Box::new(NvLatencyResult { version: super::version::<NvLatencyResult>(), frame_report: [empty; 64], reserved: [0; 32] });
    // SAFETY: the host device (it lives as long as the process) and a
    // structure of the version it names, for the driver to write.
    let status = unsafe { get_latency(device as *mut c_void, &mut *result) };
    if status != 0 {
        return Err(DriverError::Status(status));
    }
    Ok(result
        .frame_report
        .iter()
        .filter(|r| r.frame_id != 0)
        .map(|r| Frame {
            id: r.frame_id,
            times: r.times,
            gpu_active_us: r.gpu_active_render_time_us,
            gpu_frame_us: r.gpu_frame_time_us,
            fg_us: Some(r.ai_frame_time_us),
        })
        .collect())
}
