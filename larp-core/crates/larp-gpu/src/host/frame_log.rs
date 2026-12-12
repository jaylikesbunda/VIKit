//! Measurement for unattended runs; every part off unless its variable is set,
//! and nothing done at a present when all are off (a `None` and a `bool`).
//!
//! - `LARP_BENCH_CSV=<path>` (or `LARP_FRAME_CSV`, the same): one row per
//!   present, `frame,elapsed_ms,frame_ms,draws` (with `LARP_REFLEX_SLEEP`
//!   seven more after them: `sleep_ms,sim_ms,build_ms,handover_ms,
//!   submit_ms,present_ms,between_ms`, `crate::reflex`; with `LARP_PACE_MS`
//!   a last column `pace_wait_ms`, `crate::pace`; unset, the file is as
//!   before byte for byte). The presenting thread only
//!   sends the numbers down a channel; a thread of ours writes them (buffered,
//!   flushed every 64 rows and when no row came for 250 ms), so a slow disk
//!   never holds a present. `elapsed_ms` counts from the `unix_ms` the log line
//!   names; the file must not exist yet. The log line carries the key the
//!   bench scorer looks for (`frame CSV (VICTORY_BENCH_CSV)`), and with the CSV
//!   on, the frame-rate line is said once more under the target the scorer
//!   reads (`victory_gpu::host: X fps, Y ms/frame ..., N draws/frame`).
//! - `frame times:` line each second (the scorer's per-second form): with the
//!   CSV on, or `LARP_FRAME_TIMES=1`.
//! - `LARP_EXIT_AFTER=<seconds>` (or `LARP_EXIT_AFTER_S`): the program ends
//!   itself that long after the first presented frame. `LARP_EXIT_WHEN=<file>`
//!   (or `LARP_EXIT_WHEN_FILE`): it ends itself once that file exists. Both
//!   end it as a close of the window does: a close command is posted to the
//!   window the picture is shown in, whose procedure (`larp-hle` lifecycle)
//!   suspends the title and ends the process; nothing is killed. The close is
//!   posted again every 5 s while the process lives (the ending runs once).

use std::fs::File;
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime};

/// Rows between flushes.
const FLUSH_EVERY: u64 = 64;
/// A pause after which what is buffered is flushed.
const FLUSH_IDLE: Duration = Duration::from_millis(250);

/// A variable's value, if set and not empty.
fn var(name: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

struct Row {
    frame: u64,
    elapsed_ms: f64,
    frame_ms: f64,
    draws: u64,
    /// (`LARP_REFLEX_SLEEP` or `LARP_SUBMIT_SPLIT`) The frame's stages after
    /// `draws` ([`STAGE_COLUMNS`], then [`SPLIT_COLUMNS`] with the split);
    /// NaN written as an empty field.
    stages: Option<crate::reflex::StageRow>,
    /// (`LARP_TEX_MAKE`) The host textures made since the last present,
    /// after every column before ([`crate::texheap::make::HEADER`]).
    tex: Option<[f32; crate::texheap::make::COLUMNS]>,
    /// (`LARP_CARD_FRAME_MS`) The card's time of the oldest final frame not
    /// written yet ([`crate::cardmem::frametime::HEADER`]), after `tex`.
    card: Option<[f32; crate::cardmem::frametime::COLUMNS]>,
    /// (`LARP_REFLEX_LATENCY`) The driver's latency report
    /// ([`crate::reflex::latency::HEADER`]), after `card`.
    latency: Option<crate::reflex::latency::Columns>,
    /// (`LARP_PLACE_LINE`) Copies left in the PC's memory asked since the
    /// last present ([`crate::cardmem::placeline::HEADER`]), after `latency`.
    place: Option<[f32; crate::cardmem::placeline::COLUMNS]>,
    /// (`LARP_BUS_ACCOUNT`) MB over the bus since the last present by path
    /// ([`crate::busacct::HEADER`]), after `place`.
    bus: Option<[f32; crate::busacct::COLUMNS]>,
    /// (`LARP_HOST_STALL`) Host makes and releases since the last present
    /// ([`crate::hoststall::HEADER`]), after `bus`.
    stall: Option<[f32; crate::hoststall::COLUMNS]>,
    /// (`LARP_AUDIO_REPORT=gaps`) Audio gaps closed since the last present
    /// ([`crate::audiocsv::HEADER`]), after `stall`.
    audio: Option<[f32; crate::audiocsv::COLUMNS]>,
    /// (`LARP_STALL_STACKS`) The longest card wait, all card waits and the
    /// present call in the frame, ms ([`crate::stallstacks::HEADER`]), last.
    waits: Option<[f32; crate::stallstacks::COLUMNS]>,
    /// (`LARP_PACE_MS`) The wait of the present for the pacing floor, ms
    /// ([`crate::pace::HEADER`]), after `waits`.
    pace: Option<f32>,
}

/// The columns after `draws` with `LARP_REFLEX_SLEEP` (`crate::reflex::stages_at_present`).
const STAGE_COLUMNS: &str = ",sleep_ms,sim_ms,build_ms,handover_ms,submit_ms,present_ms,between_ms";
/// With `LARP_SUBMIT_SPLIT=report`, after [`STAGE_COLUMNS`]
/// (`crate::reflex::split`): ms against the origin event, ms, a thread
/// count, CPU ms per thread class, and the place (hex offset in the
/// title's image) of the frame's longest wait on the render side.
const SPLIT_COLUMNS: &str = ",rec_first_ms,rec_last_ms,ecl_first_ms,ecl_last_end_ms,ecl_in_ms,quiet_ms,quiet_at_ms,quiet_to_flip_ms,rec_in_layer_long_ms,rec_in_title_long_ms,rec_stalled,rec_cpu_ms,render_cpu_ms,submit_cpu_ms,other_title_cpu_ms,layer_cpu_ms,title_wait_ms,title_wait_at";

/// `LARP_BENCH_CSV`'s file.
pub(super) struct FrameLog {
    tx: Option<Sender<Row>>,
    writer: Option<JoinHandle<()>>,
    start: Instant,
    last: Instant,
    drawn: u64,
    frame: u64,
}

impl FrameLog {
    /// The file `LARP_BENCH_CSV` names, made now; `None` if the variable is
    /// not set or the file cannot be made (said in the log).
    pub(super) fn open(now: Instant, drawn: u64) -> Option<Self> {
        let path = var("LARP_BENCH_CSV").or_else(|| var("LARP_FRAME_CSV"))?;
        let path = Path::new(&path);
        let unix_ms = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64() * 1000.0);
        Self::create(path, now, drawn)
            .inspect(|_| {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| crate::stall::on_exit(at_exit));
                tracing::info!(
                    path = %path.display(),
                    unix_ms = format_args!("{unix_ms:.3}"),
                    "frame CSV (VICTORY_BENCH_CSV) from LARP_BENCH_CSV: one line per present from now, elapsed_ms counted from unix_ms"
                );
            })
            .inspect_err(|error| {
                tracing::warn!(path = %path.display(), %error, "frame CSV: cannot create it (it must not exist yet)");
            })
            .ok()
    }

    fn create(path: &Path, now: Instant, drawn: u64) -> io::Result<Self> {
        let mut file = BufWriter::with_capacity(64 << 10, File::create_new(path)?);
        let stages = if crate::reflex::stages_on() { STAGE_COLUMNS } else { "" };
        let split = if crate::reflex::split_on() { SPLIT_COLUMNS } else { "" };
        let extra = if crate::reflex::split_on() { crate::reflex::SPLIT_EXTRA_HEADER } else { "" };
        // Switches of ours that add columns, each after all before it.
        let tex = if crate::texheap::make::report_on() { crate::texheap::make::HEADER } else { "" };
        let card = if crate::cardmem::frametime::on() { crate::cardmem::frametime::HEADER } else { "" };
        let latency = if crate::reflex::latency::on() { crate::reflex::latency::HEADER } else { "" };
        let place = if crate::cardmem::placeline::on() { crate::cardmem::placeline::HEADER } else { "" };
        let bus = if crate::busacct::on() { crate::busacct::HEADER } else { "" };
        let stall = if crate::hoststall::on() { crate::hoststall::HEADER } else { "" };
        let audio = if crate::audiocsv::on() { crate::audiocsv::HEADER } else { "" };
        let waits = if crate::stallstacks::on() { crate::stallstacks::HEADER } else { "" };
        let pace = if crate::pace::on() { crate::pace::HEADER } else { "" };
        writeln!(file, "frame,elapsed_ms,frame_ms,draws{stages}{split}{extra}{tex}{card}{latency}{place}{bus}{stall}{audio}{waits}{pace}")?;
        let (tx, rx) = mpsc::channel::<Row>();
        let writer = std::thread::Builder::new().name("larp-frame-csv".into()).spawn(move || write_rows(file, &rx))?;
        Ok(Self { tx: Some(tx), writer: Some(writer), start: now, last: now, drawn, frame: 0 })
    }

    /// A present at `now` with `drawn` draws so far, and the frame's stages
    /// (`Some` exactly when `LARP_REFLEX_SLEEP` or `LARP_SUBMIT_SPLIT` gave
    /// the header its columns).
    pub(super) fn present(&mut self, now: Instant, drawn: u64, stages: Option<crate::reflex::StageRow>) {
        self.frame += 1;
        let row = Row {
            frame: self.frame,
            elapsed_ms: now.duration_since(self.start).as_secs_f64() * 1000.0,
            frame_ms: now.duration_since(self.last).as_secs_f64() * 1000.0,
            draws: drawn.saturating_sub(self.drawn),
            stages,
            tex: crate::texheap::make::frame_columns(),
            card: crate::cardmem::frametime::columns(),
            latency: crate::reflex::latency::columns(),
            place: crate::cardmem::placeline::columns(),
            bus: crate::busacct::columns(),
            stall: crate::hoststall::columns(),
            audio: crate::audiocsv::columns(),
            waits: crate::stallstacks::columns(),
            pace: crate::pace::column(),
        };
        self.last = now;
        self.drawn = drawn;
        if crate::reflex::split::hitch_on() && row.frame_ms > 50.0 {
            hitch_line(&row);
        }
        if let Some(tx) = &self.tx {
            if tx.send(row).is_err() {
                // The writer stopped (said in the log); no more rows.
                self.tx = None;
            } else {
                ROWS_SENT.fetch_add(1, Relaxed);
            }
        }
    }
}

impl Drop for FrameLog {
    /// Ends the channel and waits for the writer to write and flush the rest.
    fn drop(&mut self) {
        drop(self.tx.take());
        if let Some(writer) = self.writer.take() {
            let _ = writer.join();
        }
    }
}

/// (`LARP_HITCH_REPORT=1`) One line for a frame over 50 ms: every column the
/// row carries, by name, so a hitch's longest wait, its place, the thread
/// class that held it and the card's time can be read without the CSV.
fn hitch_line(row: &Row) {
    fn add(parts: &mut Vec<String>, header: &str, values: &[f32]) {
        for (name, v) in header.split(',').filter(|s| !s.is_empty()).zip(values) {
            if v.is_finite() && *v != 0.0 {
                parts.push(format!("{name} {v:.2}"));
            }
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if let Some(stages) = &row.stages {
        for (name, v) in stages.named() {
            if v.is_finite() && v != 0.0 {
                parts.push(format!("{name} {v:.2}"));
            }
        }
        if let Some(at) = stages.wait_at() {
            parts.push(format!("title_wait_at {:#x}", at.saturating_sub(1)));
        }
    }
    if let Some(tex) = &row.tex {
        add(&mut parts, crate::texheap::make::HEADER, tex);
    }
    if let Some(card) = &row.card {
        add(&mut parts, crate::cardmem::frametime::HEADER, card);
    }
    if let Some(waits) = &row.waits {
        add(&mut parts, crate::stallstacks::HEADER, waits);
    }
    tracing::warn!(
        target: "larp_gpu::hitch",
        "hitch frame {} at {:.1} ms: {:.1} ms, {} draws, {}",
        row.frame,
        row.elapsed_ms,
        row.frame_ms,
        row.draws,
        parts.join(", ")
    );
}

/// Rows sent to the writer, and rows it has flushed to the file (for the
/// end-of-run line, [`at_exit`]); whether the writer stopped.
static ROWS_SENT: AtomicU64 = AtomicU64::new(0);
static ROWS_FLUSHED: AtomicU64 = AtomicU64::new(0);
static WRITER_STOPPED: AtomicBool = AtomicBool::new(false);

/// The writer thread: until the channel ends or a write fails.
fn write_rows(mut file: BufWriter<File>, rx: &Receiver<Row>) {
    let mut unflushed = 0u64;
    let result = (|| -> io::Result<()> {
        loop {
            match rx.recv_timeout(FLUSH_IDLE) {
                Ok(r) => {
                    write!(file, "{},{:.3},{:.3},{}", r.frame, r.elapsed_ms, r.frame_ms, r.draws)?;
                    if let Some(stages) = &r.stages {
                        for ms in stages.values() {
                            if ms.is_finite() { write!(file, ",{ms:.3}")? } else { write!(file, ",")? }
                        }
                        match stages.wait_at() {
                            None => {}
                            Some(0) => write!(file, ",")?,
                            Some(at) => write!(file, ",{:#x}", at - 1)?,
                        }
                        for v in stages.extras() {
                            if v.is_finite() { write!(file, ",{v:.3}")? } else { write!(file, ",")? }
                        }
                    }
                    for v in r.tex.iter().flatten().chain(r.card.iter().flatten()) {
                        if v.is_finite() { write!(file, ",{v:.3}")? } else { write!(file, ",")? }
                    }
                    if let Some(latency) = &r.latency {
                        crate::reflex::latency::write(&mut file, latency)?;
                    }
                    for v in r.place.iter().flatten().chain(r.bus.iter().flatten()).chain(r.stall.iter().flatten()).chain(r.audio.iter().flatten()).chain(r.waits.iter().flatten()) {
                        if v.is_finite() { write!(file, ",{v:.3}")? } else { write!(file, ",")? }
                    }
                    if let Some(ms) = r.pace {
                        write!(file, ",{ms:.3}")?;
                    }
                    writeln!(file)?;
                    unflushed += 1;
                    if unflushed >= FLUSH_EVERY {
                        file.flush()?;
                        ROWS_FLUSHED.fetch_add(unflushed, Relaxed);
                        unflushed = 0;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {
                    if unflushed > 0 {
                        file.flush()?;
                        ROWS_FLUSHED.fetch_add(unflushed, Relaxed);
                        unflushed = 0;
                    }
                }
                Err(RecvTimeoutError::Disconnected) => {
                    file.flush()?;
                    ROWS_FLUSHED.fetch_add(unflushed, Relaxed);
                    return Ok(());
                }
            }
        }
    })();
    if let Err(error) = result {
        tracing::warn!(%error, "frame CSV: stopped writing it");
    }
    WRITER_STOPPED.store(true, Relaxed);
}

/// The end-of-run line (`crate::stall::exit_summaries`): waits up to 1 s for
/// the writer to flush what was sent (the window-close end does not drop
/// the log, so its last rows would otherwise be lost), then says the counts.
fn at_exit() {
    let started = Instant::now();
    while ROWS_FLUSHED.load(Relaxed) < ROWS_SENT.load(Relaxed)
        && !WRITER_STOPPED.load(Relaxed)
        && started.elapsed() < Duration::from_secs(1)
    {
        std::thread::sleep(Duration::from_millis(20));
    }
    let (sent, flushed) = (ROWS_SENT.load(Relaxed), ROWS_FLUSHED.load(Relaxed));
    tracing::info!(
        "frame CSV (LARP_BENCH_CSV): summary at exit: {sent} rows sent, {flushed} flushed to the file{}",
        if flushed < sent { " (the rest not written before the end)" } else { "" }
    );
}

/// Whether the `frame times:` line is wanted: with the CSV, or
/// `LARP_FRAME_TIMES=1`.
pub(super) fn frame_times_wanted() -> bool {
    var("LARP_BENCH_CSV").is_some()
        || var("LARP_FRAME_CSV").is_some()
        || std::env::var("LARP_FRAME_TIMES").is_ok_and(|v| v.trim() == "1")
}

/// Logs the times between presents in `intervals` (ms), then empties it: the
/// count, median, 95th and 99th percentile, longest, and how many took over 50
/// and over 100 ms.
pub(super) fn frame_times_line(intervals: &mut Vec<f32>) {
    if intervals.is_empty() {
        return;
    }
    intervals.sort_unstable_by(f32::total_cmp);
    let at = |q: f32| intervals[((intervals.len() - 1) as f32 * q).round() as usize];
    let over = |ms: f32| intervals.iter().filter(|&&t| t > ms).count();
    tracing::info!(
        target: "larp_gpu::frame_times",
        "frame times: {} frames, median {:.1} ms, p95 {:.1}, p99 {:.1}, longest {:.1}; {} over 50 ms, {} over 100 ms",
        intervals.len(),
        at(0.5),
        at(0.95),
        at(0.99),
        intervals[intervals.len() - 1],
        over(50.0),
        over(100.0),
    );
    intervals.clear();
}

/// With the CSV on: the frame-rate figures once more, under the target and in
/// the form the bench scorer reads.
pub(super) fn scorer_frame_line(fps: f64, ms: f64, draws: f64) {
    tracing::info!(
        target: "victory_gpu::host",
        "{fps:.1} fps, {ms:.1} ms/frame (LARP_BENCH_CSV: the frame line in the scorer's form), {draws:.0} draws/frame"
    );
}

/// The window the close is posted to (the newest presenter's).
static EXIT_WINDOW: AtomicUsize = AtomicUsize::new(0);

/// What `LARP_EXIT_AFTER` asks: seconds above 0, whole or not.
fn exit_after_seconds(text: &str) -> Option<Duration> {
    let seconds = text.trim().parse::<f64>().ok().filter(|s| s.is_finite() && *s > 0.0)?;
    Duration::try_from_secs_f64(seconds).ok()
}

/// At the first present of a presenter showing in `hwnd`: with
/// `LARP_EXIT_AFTER` or `LARP_EXIT_WHEN` set, starts (once) the thread that
/// ends the program by itself. Does nothing otherwise.
pub(super) fn arm_exit(hwnd: usize) {
    static ONCE: std::sync::Once = std::sync::Once::new();
    EXIT_WINDOW.store(hwnd, Relaxed);
    ONCE.call_once(|| {
        let after = std::env::var("LARP_EXIT_AFTER").or_else(|_| std::env::var("LARP_EXIT_AFTER_S")).ok();
        let seconds = after.as_deref().and_then(exit_after_seconds);
        if after.is_some() && seconds.is_none() {
            tracing::warn!("LARP_EXIT_AFTER: not a number of seconds above 0; the program is not ended by it");
        }
        let file = var("LARP_EXIT_WHEN").or_else(|| var("LARP_EXIT_WHEN_FILE")).map(PathBuf::from);
        if seconds.is_none() && file.is_none() {
            return;
        }
        tracing::info!(
            "the program ends by itself (LARP_EXIT_AFTER={:?} s after the first frame, LARP_EXIT_WHEN={:?})",
            seconds.map(|s| s.as_secs_f64()),
            file
        );
        let start = Instant::now();
        let spawned = std::thread::Builder::new().name("larp-exit-watch".into()).spawn(move || {
            let why = loop {
                std::thread::sleep(Duration::from_millis(250));
                if seconds.is_some_and(|s| start.elapsed() >= s) {
                    break "LARP_EXIT_AFTER elapsed";
                }
                if file.as_deref().is_some_and(Path::exists) {
                    break "LARP_EXIT_WHEN's file is there";
                }
            };
            tracing::info!(ran_s = format_args!("{:.1}", start.elapsed().as_secs_f64()), "the program ends by itself: {why}; closing its window");
            loop {
                post_close(EXIT_WINDOW.load(Relaxed));
                std::thread::sleep(Duration::from_secs(5));
            }
        });
        if let Err(error) = spawned {
            tracing::warn!(%error, "the program cannot end by itself: no thread to watch for it");
        }
    });
}

/// Posts the close a user's close button sends to `hwnd`.
fn post_close(hwnd: usize) {
    use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows::Win32::UI::WindowsAndMessaging::{PostMessageW, SC_CLOSE, WM_SYSCOMMAND};
    if hwnd == 0 {
        return;
    }
    // SAFETY: posting a message takes any handle; a stale one fails.
    if let Err(error) = unsafe { PostMessageW(Some(HWND(hwnd as *mut _)), WM_SYSCOMMAND, WPARAM(SC_CLOSE as usize), LPARAM(0)) } {
        tracing::warn!(%error, "the program cannot end by itself: the close was not posted to its window");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_rows_are_intervals_and_draw_deltas() {
        let dir = std::env::temp_dir().join(format!("larp-frame-log-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("frames.csv");
        let _ = std::fs::remove_file(&path);
        let start = Instant::now();
        let mut log = FrameLog::create(&path, start, 10).unwrap();
        log.present(start + Duration::from_millis(12), 14, None);
        log.present(start + Duration::from_millis(27), 19, None);
        drop(log);
        assert!(FrameLog::create(&path, start, 10).is_err());
        let csv = std::fs::read_to_string(&path).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(csv, "frame,elapsed_ms,frame_ms,draws\n1,12.000,12.000,4\n2,27.000,15.000,5\n");
    }

    #[test]
    fn exit_after_takes_positive_seconds() {
        assert_eq!(exit_after_seconds("90"), Some(Duration::from_secs(90)));
        assert_eq!(exit_after_seconds(" 1.5 "), Some(Duration::from_millis(1500)));
        assert_eq!(exit_after_seconds("0"), None);
        assert_eq!(exit_after_seconds("x"), None);
    }
}
