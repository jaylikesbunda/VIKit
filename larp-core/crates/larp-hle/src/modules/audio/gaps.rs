//! `LARP_AUDIO_REPORT=gaps`: every audio gap, one line each (at most
//! [`LINES_PER_WINDOW`] per 5 s, the rest counted), a 5 s summary, and
//! eight columns at the end of frames.csv (`larp_gpu::audiocsv`). Off
//! unless the variable is `gaps` (it also turns on the 20 s line).
//!
//! Two kinds of gap are seen:
//! - a device dry-out: the title's WASAPI stream (seen through `dev`) had
//!   nothing queued while started: what the listener hears as a drop-out of
//!   everything. Found by polling the stream's padding on the decoder thread
//!   every pass (~2 ms), and timed from the padding last seen (the moment it
//!   was predicted to run out) to the title's next write;
//! - a voice gap: an XMA output ring left empty after a title read while its
//!   input had data, until the decoder put a block back. Shorter than one
//!   title block (5.33 ms) it is not heard (the title had not come back to
//!   read yet): counted only. Longer: one line.
//!
//! Each line names one cause:
//! - `mixer not running`: the title's feeding thread (the one writing the
//!   WASAPI buffer; for a voice gap, the reading of rings came after the
//!   mixer was away over 12 ms and caught up) was not running; the line says
//!   what the thread was found doing when sampled (ready with no processor,
//!   waiting on the title, sleeping, a kernel lock);
//! - `page fault`: that thread (or, for a voice gap, the decoder) was found
//!   in a page wait, or the decoder was blocked in its passes for over half
//!   the gap while the process's page faults rose;
//! - `XMA decode`: the decoder had not refilled the ring (busy, or not
//!   scheduled: its longest rest is given);
//! - `device period`: the feeder wrote on its normal beat and the buffer
//!   still ran dry: the WASAPI buffer is too short for that beat.
//!
//! Cost: on the title's threads an `Instant` and a few atomics per read
//! command and per WASAPI call (~50 ns); on the decoder thread per pass
//! (~500 a second) one padding query, one process memory query and two
//! cycle-counter reads (a few microseconds), plus one thread query per 2 ms
//! while a feeding thread is silent. The summary says what it measured.

use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

use larp_gpu::audiocsv as csv;

/// Whether `LARP_AUDIO_REPORT=gaps`.
pub(super) fn on() -> bool {
    csv::on()
}

/// Microseconds since the first call, never 0 (0 means "none").
pub(super) fn now_us() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64 + 1
}

/// Lines said one by one per 5 s window.
const LINES_PER_WINDOW: u32 = 20;
/// One title mix block (256 samples at 48 kHz): a ring empty for less is not heard.
const HEARD_US: u64 = 5_333;
/// A mixer away for longer than this (two blocks and a bit) is "not running".
const MIXER_AWAY_US: u64 = 12_000;

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ------------------------------------------------------------ title side

/// The thread that sends XMA read commands (the title's mixer), its last read, and the
/// gap before the current burst of reads (reads come a burst per mix block).
static MIX_TID: AtomicU32 = AtomicU32::new(0);
static MIX_LAST_US: AtomicU64 = AtomicU64::new(0);
static BURST_GAP_US: AtomicU64 = AtomicU64::new(0);
/// Calls counted on the title's threads (for the cost line).
pub(super) static TITLE_CALLS: AtomicU64 = AtomicU64::new(0);

/// At each XMA read command, on the title's thread: the gap before this burst of reads.
pub(super) fn read_command() -> u64 {
    let now = now_us();
    let prev = MIX_LAST_US.swap(now, Relaxed);
    if prev != 0 && now.saturating_sub(prev) > 3_000 {
        BURST_GAP_US.store(now - prev, Relaxed);
    }
    // SAFETY: plain query.
    MIX_TID.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Relaxed);
    TITLE_CALLS.fetch_add(1, Relaxed);
    BURST_GAP_US.load(Relaxed)
}

/// A voice ring that was empty got a block back (any thread).
pub(super) fn voice_refilled(index: u32, since: u64, burst_gap: u64) {
    let end = now_us();
    lock(&EVENTS).push(VoiceGap { index, since, end, burst_gap });
}

struct VoiceGap {
    index: u32,
    since: u64,
    end: u64,
    burst_gap: u64,
}

static EVENTS: Mutex<Vec<VoiceGap>> = Mutex::new(Vec::new());

/// XMA blocks the decoder owed at its last pass (free room in enabled rings).
pub(super) static PASS_OWED: AtomicU32 = AtomicU32::new(0);

// ------------------------------------------------------------ thread queries

/// `SYSTEM_THREAD_INFORMATION` (x64), from `NtQueryInformationThread` class 40.
#[repr(C)]
#[derive(Default)]
#[allow(dead_code)] // filled by the system; two fields read
struct ThreadInfo {
    kernel: i64,
    user: i64,
    create: i64,
    wait_time: u32,
    start: usize,
    client: [usize; 2],
    priority: i32,
    base_priority: i32,
    switches: u32,
    state: u32,
    wait_reason: u32,
}

type NtQit = unsafe extern "system" fn(*mut c_void, u32, *mut c_void, u32, *mut u32) -> i32;
type Qtct = unsafe extern "system" fn(*mut c_void, *mut u64) -> i32;

fn proc_of(dll: &str, name: &[u8]) -> usize {
    use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
    let wide: Vec<u16> = dll.encode_utf16().chain([0]).collect();
    // SAFETY: NUL-terminated names; both modules are always loaded.
    unsafe {
        let module = GetModuleHandleW(wide.as_ptr());
        if module.is_null() {
            return 0;
        }
        GetProcAddress(module, name.as_ptr()).map_or(0, |f| f as usize)
    }
}

fn nt_query_thread() -> Option<NtQit> {
    static F: OnceLock<usize> = OnceLock::new();
    let f = *F.get_or_init(|| proc_of("ntdll.dll", b"NtQueryInformationThread\0"));
    // SAFETY: the export has this signature.
    (f != 0).then(|| unsafe { std::mem::transmute::<usize, NtQit>(f) })
}

fn cycle_time_fn() -> Option<Qtct> {
    static F: OnceLock<usize> = OnceLock::new();
    let f = *F.get_or_init(|| proc_of("kernel32.dll", b"QueryThreadCycleTime\0"));
    // SAFETY: the export has this signature.
    (f != 0).then(|| unsafe { std::mem::transmute::<usize, Qtct>(f) })
}

fn cycles_of(handle: *mut c_void) -> u64 {
    let mut c = 0u64;
    if let Some(f) = cycle_time_fn() {
        // SAFETY: a thread handle with query rights (or the pseudo handle).
        unsafe { f(handle, &mut c) };
    }
    c
}

/// The calling thread's cycles.
pub(super) fn cycles_self() -> u64 {
    // SAFETY: the pseudo handle.
    cycles_of(unsafe { windows_sys::Win32::System::Threading::GetCurrentThread() })
}

/// Process page faults so far (all kinds).
fn page_faults() -> u64 {
    use windows_sys::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    let mut c: PROCESS_MEMORY_COUNTERS = unsafe { std::mem::zeroed() };
    c.cb = size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
    // SAFETY: own process, a counters struct of the size given.
    unsafe {
        K32GetProcessMemoryInfo(windows_sys::Win32::System::Threading::GetCurrentProcess(), &mut c, c.cb);
    }
    u64::from(c.PageFaultCount)
}

/// What a sampled thread was doing.
const RUNNING: usize = 0;
const READY: usize = 1;
const PAGE: usize = 2;
const TITLE_WAIT: usize = 3;
const SLEEPING: usize = 4;
const KERNEL_LOCK: usize = 5;
const OTHER: usize = 6;
const UNKNOWN: usize = 7;
const STATES: usize = 8;
const STATE_NAMES: [&str; STATES] = [
    "running",
    "ready with no processor",
    "in a page wait",
    "waiting on the title",
    "sleeping",
    "in a kernel lock",
    "other wait",
    "not readable",
];

fn class_of(state: u32, reason: u32) -> usize {
    match state {
        2 => RUNNING,
        1 | 3 | 7 => READY,
        5 => match reason {
            1 | 2 | 8 | 9 | 18 | 19 | 39 => PAGE,
            4 | 11 => SLEEPING,
            6 | 13 | 14 | 15 | 16 | 17 | 21 | 37 => TITLE_WAIT,
            27 | 28 | 29 | 34 | 35 => KERNEL_LOCK,
            30 | 31 | 32 | 38 => READY,
            _ => OTHER,
        },
        _ => OTHER,
    }
}

/// The state class of a thread now.
fn sample(handle: *mut c_void) -> usize {
    let Some(f) = nt_query_thread() else {
        return UNKNOWN;
    };
    let mut info = ThreadInfo::default();
    let mut got = 0u32;
    // SAFETY: class 40 fills a SYSTEM_THREAD_INFORMATION of this size.
    let status = unsafe { f(handle, 40, (&raw mut info).cast(), size_of::<ThreadInfo>() as u32, &mut got) };
    if status < 0 { UNKNOWN } else { class_of(info.state, info.wait_reason) }
}

// ------------------------------------------------------------ decoder side

/// One decoder pass.
#[derive(Clone, Copy, Default)]
struct Pass {
    start: u64,
    end: u64,
    cpu_us: u64,
    faults: u64,
}

/// A silence of a feeding thread (the WASAPI writer, or the XMA reader).
#[derive(Clone, Copy, Default)]
struct Silence {
    /// Its last activity before the silence.
    since: u64,
    tid: u32,
    samples: [u32; STATES],
    sampled_at: u64,
    faults0: u64,
    cycles0: u64,
    /// At its end (0: still open).
    ended: u64,
    cpu_us: u64,
    faults: u64,
}

impl Silence {
    fn dominant(&self) -> usize {
        let mut best = UNKNOWN;
        let mut most = 0;
        for (i, &n) in self.samples.iter().enumerate() {
            if n > most {
                (best, most) = (i, n);
            }
        }
        best
    }

    fn samples_text(&self) -> String {
        let parts: Vec<String> = (0..STATES)
            .filter(|&i| self.samples[i] > 0)
            .map(|i| format!("{} {}", STATE_NAMES[i], self.samples[i]))
            .collect();
        if parts.is_empty() { "not sampled".into() } else { parts.join(", ") }
    }
}

/// An open device dry-out.
#[derive(Clone, Copy)]
struct Dry {
    start: u64,
    feed_last: u64,
    pad_at_write_us: u64,
    owed: u32,
    frame: u64,
    frame_running_ms: f64,
    last_frame_ms: f64,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Cause {
    MixerNotRunning,
    XmaDecode,
    PageFault,
    DevicePeriod,
}

const CAUSES: usize = 4;
const CAUSE_NAMES: [&str; CAUSES] = ["mixer not running", "XMA decode", "page fault", "device period"];

impl Cause {
    fn at(self) -> usize {
        self as usize
    }
}

#[derive(Default)]
struct Window {
    dry_n: [u64; CAUSES],
    dry_us: u64,
    dry_long: u64,
    voice_n: [u64; CAUSES],
    voice_long: u64,
    voice_short: u64,
    feed_silences: u64,
    feed_silent_long: u64,
    mix_silences: u64,
    mix_silent_long: u64,
    page_waits: [u64; 2],
    blocked_us: u64,
    said: u32,
    unsaid: u32,
    cost_us: u64,
    passes: u64,
}

struct State {
    passes: [Pass; 64],
    next: usize,
    cycles_per_us: f64,
    faults_now: u64,
    frame: u64,
    frame_at: u64,
    last_frame_us: u64,
    handles: HashMap<u32, usize>,
    feed: Option<Silence>,
    feed_prev: Option<Silence>,
    mix: Option<Silence>,
    last_pad_at: u64,
    last_pad_us: u64,
    dry: Option<Dry>,
    window: Window,
    window_at: Instant,
}

static STATE: Mutex<Option<State>> = Mutex::new(None);

/// Cycles per microsecond of the thread cycle counter, measured once (a 2 ms spin).
fn calibrate() -> f64 {
    let t = Instant::now();
    let c = cycles_self();
    while t.elapsed().as_micros() < 2_000 {
        std::hint::spin_loop();
    }
    let cycles = cycles_self().saturating_sub(c) as f64;
    let us = t.elapsed().as_micros().max(1) as f64;
    if cycles > 0.0 { cycles / us } else { 3_000.0 }
}

impl State {
    fn new() -> Self {
        let cycles_per_us = calibrate();
        tracing::info!(
            cycles_per_us = format_args!("{cycles_per_us:.0}"),
            "audio gaps (LARP_AUDIO_REPORT=gaps): on; a line per gap (at most {LINES_PER_WINDOW} per 5 s), a \
             summary every 5 s, columns aud_* at the end of frames.csv"
        );
        State {
            passes: [Pass::default(); 64],
            next: 0,
            cycles_per_us,
            faults_now: page_faults(),
            frame: larp_gpu::frame::current(),
            frame_at: now_us(),
            last_frame_us: 0,
            handles: HashMap::new(),
            feed: None,
            feed_prev: None,
            mix: None,
            last_pad_at: 0,
            last_pad_us: 0,
            dry: None,
            window: Window::default(),
            window_at: Instant::now(),
        }
    }

    fn handle(&mut self, tid: u32) -> *mut c_void {
        use windows_sys::Win32::System::Threading::{
            OpenThread, THREAD_QUERY_INFORMATION, THREAD_QUERY_LIMITED_INFORMATION,
        };
        *self.handles.entry(tid).or_insert_with(|| {
            // SAFETY: a thread of this process; the handle is kept for the run.
            unsafe { OpenThread(THREAD_QUERY_INFORMATION | THREAD_QUERY_LIMITED_INFORMATION, 0, tid) as usize }
        }) as *mut c_void
    }

    fn cpu_us(&self, cycles: u64) -> u64 {
        (cycles as f64 / self.cycles_per_us) as u64
    }

    /// The passes overlapping `from..to`: wall in passes, CPU in them, page
    /// faults across them, and the longest rest between two of them.
    fn passes_over(&self, from: u64, to: u64) -> (u64, u64, u64, u64) {
        let mut v: Vec<Pass> = self.passes.iter().copied().filter(|p| p.end > from && p.start < to && p.end > 0).collect();
        v.sort_by_key(|p| p.start);
        let wall = v.iter().map(|p| p.end.min(to) - p.start.max(from)).sum();
        let cpu = v.iter().map(|p| p.cpu_us).sum();
        let faults = match (v.first(), v.last()) {
            (Some(a), Some(b)) => b.faults.saturating_sub(a.faults),
            _ => 0,
        };
        let mut rest = v.first().map_or(to - from, |p| p.start.saturating_sub(from));
        for w in v.windows(2) {
            rest = rest.max(w[1].start.saturating_sub(w[0].end));
        }
        if let Some(p) = v.last() {
            rest = rest.max(to.saturating_sub(p.end));
        }
        (wall, cpu, faults, rest)
    }

    fn frame_text(&self, now: u64) -> (u64, f64, f64) {
        (self.frame, now.saturating_sub(self.frame_at) as f64 / 1e3, self.last_frame_us as f64 / 1e3)
    }

    fn say(&mut self, text: std::fmt::Arguments) {
        if self.window.said < LINES_PER_WINDOW {
            self.window.said += 1;
            tracing::info!("audio gap (LARP_AUDIO_REPORT=gaps): {text}");
        } else {
            self.window.unsaid += 1;
        }
    }
}

/// After each decoder pass, on the decoder thread: `start` its start
/// (`now_us`), `cycles0` the thread's cycles then, `active` the voices
/// enabled.
pub(super) fn after_pass(start: u64, cycles0: u64, active: u32) {
    let t = Instant::now();
    let mut guard = lock(&STATE);
    let st = guard.get_or_insert_with(State::new);
    let end = now_us();
    st.faults_now = page_faults();
    let cpu_us = st.cpu_us(cycles_self().saturating_sub(cycles0));
    let i = st.next % st.passes.len();
    st.passes[i] = Pass { start, end, cpu_us, faults: st.faults_now };
    st.next += 1;
    st.window.passes += 1;
    st.window.blocked_us += end.saturating_sub(start).saturating_sub(cpu_us);
    let owed = PASS_OWED.load(Relaxed);
    csv::max(csv::XMA_OWED, u64::from(owed));
    // Frames begun (the title's frame waits).
    let frame = larp_gpu::frame::current();
    if frame != st.frame {
        st.last_frame_us = end.saturating_sub(st.frame_at);
        st.frame = frame;
        st.frame_at = end;
    }
    voice_gaps(st);
    device(st, end, owed);
    feeder(st, end);
    mixer(st, end, active);
    st.window.cost_us += t.elapsed().as_micros() as u64;
    if st.window_at.elapsed().as_secs() >= 5 {
        summary(st);
    }
}

fn voice_gaps(st: &mut State) {
    let events = std::mem::take(&mut *lock(&EVENTS));
    for e in events {
        let len = e.end.saturating_sub(e.since);
        if len < HEARD_US {
            st.window.voice_short += 1;
            continue;
        }
        csv::add(csv::VOICE_GAP_N, 1);
        csv::max(csv::VOICE_GAP_LONG_US, len);
        st.window.voice_long = st.window.voice_long.max(len);
        let (wall, cpu, faults, rest) = st.passes_over(e.since, e.end);
        let blocked = wall.saturating_sub(cpu);
        let (cause, why) = if e.burst_gap > MIXER_AWAY_US {
            (Cause::MixerNotRunning, format!("the read that emptied it came after the mixer was away {:.1} ms", e.burst_gap as f64 / 1e3))
        } else if blocked * 2 > len && faults > 0 {
            (Cause::PageFault, format!("the decoder was blocked {:.1} ms in its passes while page faults rose {faults}", blocked as f64 / 1e3))
        } else if cpu * 2 > len {
            (Cause::XmaDecode, format!("the decoder was busy ({:.1} ms of processor)", cpu as f64 / 1e3))
        } else {
            (Cause::XmaDecode, format!("the decoder was not running (longest rest {:.1} ms)", rest as f64 / 1e3))
        };
        st.window.voice_n[cause.at()] += 1;
        let (frame, running, last) = st.frame_text(e.end);
        let owed = PASS_OWED.load(Relaxed);
        st.say(format_args!(
            "voice {} ring empty {:.1} ms, cause: {}: {why}; decoder in passes {:.1} ms (processor {:.1} ms), process \
             page faults +{faults}; frame {frame} running {running:.1} ms (the one before {last:.1} ms); XMA blocks \
             owed {owed}; mixer thread {:#x}",
            e.index,
            len as f64 / 1e3,
            CAUSE_NAMES[cause.at()],
            wall as f64 / 1e3,
            cpu as f64 / 1e3,
            MIX_TID.load(Relaxed),
        ));
    }
}

fn device(st: &mut State, now: u64, owed: u32) {
    let Some(pad_us) = super::dev::poll_padding_us() else {
        st.dry = None;
        st.last_pad_at = 0;
        return;
    };
    csv::min(csv::PAD_MIN_US, pad_us);
    if pad_us > 0 {
        if let Some(d) = st.dry.take() {
            let wrote = super::dev::FEED_LAST_US.load(Relaxed);
            let end = if wrote > d.start { wrote.min(now) } else { now };
            dry_out(st, d, end);
        }
        st.last_pad_at = now;
        st.last_pad_us = pad_us;
        return;
    }
    // Empty. Not counted just after the stream started (nothing written yet).
    if st.dry.is_some() || now.saturating_sub(super::dev::STARTED_AT_US.load(Relaxed)) < 50_000 {
        return;
    }
    let start = if st.last_pad_at > 0 { (st.last_pad_at + st.last_pad_us).min(now) } else { now };
    let (frame, running, last) = st.frame_text(now);
    st.dry = Some(Dry {
        start,
        feed_last: super::dev::FEED_LAST_US.load(Relaxed),
        pad_at_write_us: super::dev::PAD_AT_WRITE_US.load(Relaxed),
        owed,
        frame,
        frame_running_ms: running,
        last_frame_ms: last,
    });
}

fn dry_out(st: &mut State, d: Dry, end: u64) {
    let len = end.saturating_sub(d.start);
    let period = super::dev::PERIOD_US.load(Relaxed).max(1);
    let silent = if d.feed_last > 0 { d.start.saturating_sub(d.feed_last) } else { 0 };
    // The feeder's silence that holds the dry-out's start.
    let silence = [st.feed, st.feed_prev]
        .into_iter()
        .flatten()
        .find(|s| s.since <= d.start && (s.ended == 0 || s.ended >= d.start));
    let (cause, why) = if d.feed_last > 0 && silent <= period * 3 / 2 + 2_000 {
        (
            Cause::DevicePeriod,
            format!(
                "the feeder wrote {:.1} ms before (its beat: period {:.1} ms) leaving {:.1} ms queued",
                silent as f64 / 1e3,
                period as f64 / 1e3,
                d.pad_at_write_us as f64 / 1e3
            ),
        )
    } else if silence.is_some_and(|s| s.samples[PAGE] > 0) {
        (Cause::PageFault, "the feeder was found in a page wait".to_string())
    } else {
        let doing = silence.map_or("not sampled", |s| STATE_NAMES[s.dominant()]);
        (Cause::MixerNotRunning, format!("the feeder was silent {:.1} ms, mostly {doing}", silent as f64 / 1e3))
    };
    st.window.dry_n[cause.at()] += 1;
    st.window.dry_us += len;
    st.window.dry_long = st.window.dry_long.max(len);
    csv::add(csv::DRY_N, 1);
    csv::add(csv::DRY_US, len);
    let (samples, cpu, faults, tid) = match silence {
        Some(s) => (s.samples_text(), s.cpu_us, s.faults, s.tid),
        None => ("not sampled".into(), 0, 0, super::dev::FEED_TID.load(Relaxed)),
    };
    let (wall, dcpu, _, _) = st.passes_over(d.start, end);
    st.say(format_args!(
        "device dry {:.1} ms, cause: {}: {why}; feeder thread {tid:#x} sampled: {samples}; its processor over the \
         silence {:.1} ms, process page faults +{faults}; frame {} running {:.1} ms (the one before {:.1} ms); XMA \
         blocks owed {}, decoder in passes {:.1} ms (processor {:.1} ms); padding at the last write {:.1} ms, device \
         period {:.1} ms, buffer {:.1} ms",
        len as f64 / 1e3,
        CAUSE_NAMES[cause.at()],
        cpu as f64 / 1e3,
        d.frame,
        d.frame_running_ms,
        d.last_frame_ms,
        d.owed,
        wall as f64 / 1e3,
        dcpu as f64 / 1e3,
        d.pad_at_write_us as f64 / 1e3,
        period as f64 / 1e3,
        super::dev::BUFFER_US.load(Relaxed) as f64 / 1e3,
    ));
}

/// Samples a silent thread every 2 ms; closes the silence when it acts again.
/// Returns the closed silence.
fn track(st: &mut State, which: Which, now: u64, last: u64, tid: u32, threshold: u64, live: bool) -> Option<Silence> {
    let open = match which {
        Which::Feed => st.feed,
        Which::Mix => st.mix,
    };
    let mut out = None;
    let next = match open {
        Some(mut s) if s.since != last || !live => {
            let handle = st.handle(s.tid);
            s.ended = if s.since != last { last } else { now };
            s.cpu_us = st.cpu_us(cycles_of(handle).saturating_sub(s.cycles0));
            s.faults = st.faults_now.saturating_sub(s.faults0);
            out = Some(s);
            None
        }
        Some(mut s) => {
            if now.saturating_sub(s.sampled_at) >= 2_000 {
                let handle = st.handle(s.tid);
                let class = sample(handle);
                s.samples[class] += 1;
                s.sampled_at = now;
                if class == PAGE {
                    csv::add(csv::PAGE_WAITS, 1);
                    st.window.page_waits[which as usize] += 1;
                }
            }
            Some(s)
        }
        None if live && last != 0 && tid != 0 && now.saturating_sub(last) > threshold => {
            let handle = st.handle(tid);
            let mut s = Silence { since: last, tid, faults0: st.faults_now, cycles0: cycles_of(handle), ..Silence::default() };
            let class = sample(handle);
            s.samples[class] += 1;
            s.sampled_at = now;
            if class == PAGE {
                csv::add(csv::PAGE_WAITS, 1);
                st.window.page_waits[which as usize] += 1;
            }
            Some(s)
        }
        None => None,
    };
    match which {
        Which::Feed => st.feed = next,
        Which::Mix => st.mix = next,
    }
    out
}

#[derive(Clone, Copy)]
enum Which {
    Feed = 0,
    Mix = 1,
}

fn feeder(st: &mut State, now: u64) {
    use super::dev;
    let period = dev::PERIOD_US.load(Relaxed);
    let threshold = (period * 3 / 2).max(8_000);
    let last = dev::FEED_LAST_US.load(Relaxed);
    let live = dev::STARTED.load(Relaxed);
    if let Some(s) = track(st, Which::Feed, now, last, dev::FEED_TID.load(Relaxed), threshold, live) {
        let len = s.ended.saturating_sub(s.since);
        st.window.feed_silences += 1;
        st.window.feed_silent_long = st.window.feed_silent_long.max(len);
        csv::max(csv::FEED_SILENT_US, len);
        st.feed_prev = Some(s);
    }
}

fn mixer(st: &mut State, now: u64, active: u32) {
    let last = MIX_LAST_US.load(Relaxed);
    if let Some(s) = track(st, Which::Mix, now, last, MIX_TID.load(Relaxed), MIXER_AWAY_US, active > 0) {
        let len = s.ended.saturating_sub(s.since);
        st.window.mix_silences += 1;
        st.window.mix_silent_long = st.window.mix_silent_long.max(len);
    }
}

fn summary(st: &mut State) {
    let w = std::mem::take(&mut st.window);
    let secs = st.window_at.elapsed().as_secs_f64().max(0.001);
    st.window_at = Instant::now();
    let by = |n: &[u64; CAUSES]| {
        (0..CAUSES).map(|i| format!("{} {}", CAUSE_NAMES[i], n[i])).collect::<Vec<_>>().join(", ")
    };
    let dev = super::dev::summary_text();
    tracing::info!(
        "audio gaps (LARP_AUDIO_REPORT=gaps, last {secs:.1} s): device dry-outs {} ({:.1} ms in all, longest {:.1} ms) \
         by cause: {}; voice rings empty 5.3 ms+ {} (longest {:.1} ms) by cause: {}; voice rings empty under 5.3 ms \
         (not heard) {}; feeder silences {} (longest {:.1} ms); mixer silences over 12 ms {} (longest {:.1} ms); \
         samples in a page wait: feeder {}, mixer {}; decoder blocked in passes {:.1} ms; {dev}; gap lines not said \
         {}; report cost {:.0} us a second on the decoder thread over {} passes, {} calls on the title's threads",
        w.dry_n.iter().sum::<u64>(),
        w.dry_us as f64 / 1e3,
        w.dry_long as f64 / 1e3,
        by(&w.dry_n),
        w.voice_n.iter().sum::<u64>(),
        w.voice_long as f64 / 1e3,
        by(&w.voice_n),
        w.voice_short,
        w.feed_silences,
        w.feed_silent_long as f64 / 1e3,
        w.mix_silences,
        w.mix_silent_long as f64 / 1e3,
        w.page_waits[0],
        w.page_waits[1],
        w.blocked_us as f64 / 1e3,
        w.unsaid,
        w.cost_us as f64 / secs,
        w.passes,
        TITLE_CALLS.swap(0, Relaxed),
    );
}
