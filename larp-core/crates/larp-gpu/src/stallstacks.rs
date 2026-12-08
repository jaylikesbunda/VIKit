//! Every thread's state and stack while no frame begins
//! (`LARP_STALL_STACKS=report`; off by default).
//!
//! Two runs stopped beginning frames for about 30 s and then ended themselves
//! (the title's own hang abort, a write to 0 from its watchdog thread),
//! with the stall report ([`crate::stall`]) seeing no wait of ours: the
//! stuck thread is one of the title's. This says, from the stall watcher
//! (which never suspends itself), when no frame has begun for 5, 15 and 25 s
//! (the title ends itself at 30 s), for every thread of the process:
//!
//! - its name, scheduler state and wait reason, how long since it last
//!   waited, its priority, and its user and kernel time and context
//!   switches over one second (running or blocked);
//! - its stack: the thread is suspended only while its context is read and
//!   its stack's live part is copied into a buffer allocated beforehand
//!   (no allocation, lock or log while it is suspended), resumed at once,
//!   and the copy unwound afterwards; each frame `module+offset` (the
//!   title's images by their offsets), a frame in the layer's exe with the
//!   nearest hook export below it;
//! - what a title thread waits on where the layer's hooks see it (`larp-hle`
//!   `waits`, `files`): the object, the title's call site, since when; for
//!   an event or semaphore the last thread that signalled it and when, for
//!   a critical section its owner now; and the lines other modules
//!   registered ([`lines_from`]: storage requests in flight).
//!
//! The thread that begins frames comes first, marked. The same dump, once,
//! with no one-second delta, runs inside the crash report of the first
//! fatal exception during a stall ([`crash_lines`]): the title's abort
//! comes from its watchdog thread, whose own stack the crash report already
//! prints; the threads it gave up on are the ones that matter.
//!
//! Each dump's head line has the wall clock (UTC), the last frame's age and
//! the title's watchdog words (heartbeat age, pause, feed-once, open GPU
//! sections, quit, kill callback: none / main-waits-for-render / other),
//! read only from the image whose addresses were read in Ghidra. Stacks are
//! taken at the mark itself; the CPU delta follows a second later.
//!
//! `LARP_TITLE_STALL_HOLD=report|<seconds>` (off by default): during a stall
//! of the title's own (no frame for 10 s, no wait of the layer's open) sets
//! the title watchdog's own feed-once byte once a second, for at most the
//! seconds given, and says the stall's length and what ended it; `report`
//! only says what it would do. Refused (said) for an unknown image.
//!
//! `LARP_STALL_STACKS=selftest` also dumps once 60 s after the first frame,
//! with what it cost, to prove it with no stall. Off, each hook is one
//! relaxed load; on, a wait the title makes notes four words in a slot of
//! its thread's own.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, AtomicUsize, Ordering::Relaxed};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, LocalFree};
use windows_sys::Win32::System::Diagnostics::Debug::{
    CONTEXT, CONTEXT_FULL_AMD64, GetThreadContext, RtlLookupFunctionEntry, RtlVirtualUnwind, UNW_FLAG_NHANDLER,
};
use windows_sys::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, GetThreadDescription, OpenThread, ResumeThread, SuspendThread,
    THREAD_GET_CONTEXT, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME,
};

// ---------------------------------------------------------------- switch

const UNSET: u8 = u8::MAX;
const OFF: u8 = 0;
const REPORT: u8 = 1;
const SELFTEST: u8 = 2;
static MODE: AtomicU8 = AtomicU8::new(UNSET);

fn mode() -> u8 {
    match MODE.load(Relaxed) {
        UNSET => {
            let m = match std::env::var("LARP_STALL_STACKS").ok().as_deref().map(str::trim) {
                Some("report" | "1") => REPORT,
                Some("selftest") => SELFTEST,
                _ => OFF,
            };
            MODE.store(m, Relaxed);
            m
        }
        m => m,
    }
}

/// Whether `LARP_STALL_STACKS` is on (`report` or `selftest`).
#[inline]
pub fn on() -> bool {
    mode() != OFF
}

/// Milliseconds on the process clock the stall watcher keeps.
pub fn now_ms() -> u64 {
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Stores [`now_ms`] in `at` when the switch is on (a module's last
/// progress, for its stall lines).
#[inline]
pub fn stamp(at: &AtomicU64) {
    if on() {
        at.store(now_ms().max(1), Relaxed);
    }
}

// ------------------------------------------------------- title waits

/// What a title thread waits on, as a hook of the layer saw it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u32)]
pub enum Wait {
    None = 0,
    /// `WaitForSingleObject(Ex)` (object: the handle; arg: the time-out).
    Single,
    /// `WaitForMultipleObjects` (object: the handle array; arg: count | all << 32).
    Multiple,
    /// `EnterCriticalSection`, the section held by another thread.
    CriticalSection,
    /// `AcquireSRWLockExclusive`, the lock held.
    SrwExclusive,
    /// `Sleep` (arg: the milliseconds).
    Sleep,
    /// `ReadFile` (object: the file; arg: the bytes asked).
    ReadFile,
}

impl Wait {
    fn from(n: u32) -> Wait {
        const ALL: [Wait; 7] =
            [Wait::None, Wait::Single, Wait::Multiple, Wait::CriticalSection, Wait::SrwExclusive, Wait::Sleep, Wait::ReadFile];
        ALL.get(n as usize).copied().unwrap_or(Wait::None)
    }
}

const WAIT_SLOTS: usize = 1024;

#[repr(align(64))]
struct WaitSlot {
    thread: AtomicU32,
    kind: AtomicU32,
    object: AtomicU64,
    arg: AtomicU64,
    caller: AtomicU64,
    since: AtomicU64,
}

static WAITS: [WaitSlot; WAIT_SLOTS] = [const {
    WaitSlot {
        thread: AtomicU32::new(0),
        kind: AtomicU32::new(0),
        object: AtomicU64::new(0),
        arg: AtomicU64::new(0),
        caller: AtomicU64::new(0),
        since: AtomicU64::new(0),
    }
}; WAIT_SLOTS];
static WAITS_TAKEN: AtomicUsize = AtomicUsize::new(0);

thread_local! {
    static MY_WAIT: std::cell::Cell<u32> = const { std::cell::Cell::new(u32::MAX) };
}

fn wait_slot() -> Option<&'static WaitSlot> {
    MY_WAIT
        .try_with(|m| {
            if m.get() == u32::MAX {
                let i = WAITS_TAKEN.fetch_add(1, Relaxed).min(WAIT_SLOTS) as u32;
                if (i as usize) < WAIT_SLOTS {
                    // SAFETY: a plain query.
                    WAITS[i as usize].thread.store(unsafe { GetCurrentThreadId() }, Relaxed);
                }
                m.set(i);
            }
            m.get()
        })
        .ok()
        .and_then(|i| WAITS.get(i as usize))
}

/// What [`title_wait`] returns: the slot back as it was when dropped.
pub struct TitleWaitNoted(Option<(&'static WaitSlot, u32)>);

impl Drop for TitleWaitNoted {
    fn drop(&mut self) {
        if let Some((slot, kind)) = self.0 {
            slot.kind.store(kind, Relaxed);
        }
    }
}

/// A title thread begins a wait of `kind` on `object` from `caller` (the
/// return address into the title); noted in its slot until what this
/// returns is dropped. Off: one relaxed load.
#[inline]
pub fn title_wait(kind: Wait, object: usize, arg: u64, caller: usize) -> TitleWaitNoted {
    if !on() {
        return TitleWaitNoted(None);
    }
    let Some(slot) = wait_slot() else {
        return TitleWaitNoted(None);
    };
    let before = slot.kind.load(Relaxed);
    slot.object.store(object as u64, Relaxed);
    slot.arg.store(arg, Relaxed);
    slot.caller.store(caller as u64, Relaxed);
    slot.since.store(now_ms(), Relaxed);
    slot.kind.store(kind as u32, Relaxed);
    TitleWaitNoted(Some((slot, before)))
}

/// Last signal of an object (`SetEvent`, `ReleaseSemaphore`): its handle,
/// the signalling thread and caller, when; by the handle's hash.
const SIGNALS: usize = 4096;
static SIGNAL: [[AtomicU64; 4]; SIGNALS] = [const { [const { AtomicU64::new(0) }; 4] }; SIGNALS];

fn signal_index(object: usize) -> usize {
    ((object as u64 >> 2).wrapping_mul(0x9E37_79B9_7F4A_7C15) >> 52) as usize & (SIGNALS - 1)
}

/// A title thread signals `object` from `caller`. Off: one relaxed load.
#[inline]
pub fn signalled(object: usize, caller: usize) {
    if !on() {
        return;
    }
    let s = &SIGNAL[signal_index(object)];
    s[0].store(object as u64, Relaxed);
    // SAFETY: a plain query.
    s[1].store(u64::from(unsafe { GetCurrentThreadId() }), Relaxed);
    s[2].store(caller as u64, Relaxed);
    s[3].store(now_ms(), Relaxed);
}

/// Failed `ReadFile` calls (the title retries a failed synchronous read
/// forever): count, last error, when.
static READ_FAILS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

/// A title `ReadFile` failed with `error`. Off: one relaxed load.
#[inline]
pub fn read_failed(error: u32) {
    if on() {
        READ_FAILS[0].fetch_add(1, Relaxed);
        READ_FAILS[1].store(u64::from(error), Relaxed);
        READ_FAILS[2].store(now_ms(), Relaxed);
    }
}

// -------------------------------------------------- registered sources

const LINES_MOST: usize = 8;
static LINES: [AtomicUsize; LINES_MOST] = [const { AtomicUsize::new(0) }; LINES_MOST];
static LINES_TAKEN: AtomicUsize = AtomicUsize::new(0);

/// Adds `f` to every dump: lines of a module's own state (outstanding
/// requests and their ages). It must not block (try its locks).
pub fn lines_from(f: fn(&mut dyn FnMut(String))) {
    let i = LINES_TAKEN.fetch_add(1, Relaxed);
    if i < LINES_MOST {
        LINES[i].store(f as usize, Relaxed);
    }
}

static NAMES: std::sync::OnceLock<fn() -> Vec<(usize, &'static str)>> = std::sync::OnceLock::new();

/// The layer's hook exports (entry, name), to name frames in the layer.
pub fn names_from(f: fn() -> Vec<(usize, &'static str)>) {
    let _ = NAMES.set(f);
}

/// The thread that begins frames ([`crate::stall::start`] each frame).
pub(crate) static FRAME_THREAD: AtomicU32 = AtomicU32::new(0);

// -------------------------------------------------------- the title image

/// The title image the watchdog words were read from (`title_image`):
/// its base when its hash is the one whose addresses were read in Ghidra
/// (`re\notes\lookup-6dec-stall-watchdog.md`), else 0.
static TITLE_BASE: AtomicUsize = AtomicUsize::new(0);
/// The hash given when it was not the known one (said by the hold).
static TITLE_OTHER: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// The image whose watchdog addresses are known.
const KNOWN_IMAGE: &str = "b99f876b74d4a77f03af5f878223b27bd647b5c35a79d5decd9f716504239e93";

/// The title's watchdog words (image offsets, `Thread_Watchdog1Hz`
/// 0x142215a60): heartbeat (a QPC value) qword, pause byte (bit 0),
/// feed-once byte (bit 0), open GPU-work sections dword, quit byte, kill
/// callback qword.
const WD_HEARTBEAT: usize = 0x71b_6338;
const WD_PAUSE: usize = 0x71b_6330;
const WD_FEED: usize = 0x71b_6331;
const WD_SECTIONS: usize = 0x71b_6334;
const WD_QUIT: usize = 0x71b_6340;
const WD_CALLBACK: usize = 0x71b_6348;
/// The callback `Frame_KickRenderAndWait` sets around the main thread's
/// wait for the render thread (0x1423cf620).
const CB_RENDER_WAIT: usize = 0x23c_f620;
/// Return addresses in the render thread's loop (0x1423cf104, 0x1423cf2d3,
/// 0x1423cf4f2), seen in its stack each frame.
const RENDER_LOOP: [usize; 3] = [0x23c_f104, 0x23c_f2d3, 0x23c_f4f2];

/// The title's main image (`blake3`, its base): the watchdog words are
/// read, and the hold writes, only when the hash is the known one.
pub fn title_image(blake3: &str, base: usize) {
    if blake3.eq_ignore_ascii_case(KNOWN_IMAGE) {
        TITLE_BASE.store(base, Relaxed);
    } else {
        let _ = TITLE_OTHER.set(blake3.to_owned());
    }
}

/// The watchdog words as one text.
fn watchdog_text() -> String {
    let base = TITLE_BASE.load(Relaxed);
    if base == 0 {
        return match TITLE_OTHER.get() {
            Some(h) => format!("title watchdog: not read (image {h} is not the known one)"),
            None => "title watchdog: not read (no title image given)".into(),
        };
    }
    let (Some(hb), Some(bytes), Some(quit), Some(cb)) = (
        read_word(base + WD_HEARTBEAT),
        read_word(base + WD_PAUSE),
        read_word(base + WD_QUIT),
        read_word(base + WD_CALLBACK),
    ) else {
        return "title watchdog: words not readable".into();
    };
    let (mut now, mut freq) = (0i64, 0i64);
    // SAFETY: plain queries.
    unsafe {
        windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut now);
        windows_sys::Win32::System::Performance::QueryPerformanceFrequency(&mut freq);
    }
    let age = if freq > 0 { format!("{:.2} s", (now - hb as i64) as f64 / freq as f64) } else { "?".into() };
    let callback = match cb as usize {
        0 => "none (the main thread is in no wait the title guards)".to_owned(),
        c if c == base + CB_RENDER_WAIT => "main-waits-for-render".to_owned(),
        c => format!("other ({})", if c > base { format!("title+{:#x}", c - base) } else { format!("{c:#x}") }),
    };
    format!(
        "title watchdog: heartbeat age {age}, pause {}, feed-once {}, open GPU sections {}, quit {}, kill callback {callback}",
        bytes & 1,
        (bytes >> ((WD_FEED - WD_PAUSE) * 8)) & 1,
        (bytes >> ((WD_SECTIONS - WD_PAUSE) * 8)) as u32,
        quit & 1
    )
}

/// The wall clock in UTC, to the millisecond.
fn utc_now() -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    let (secs, ms) = (t.as_secs(), t.subsec_millis());
    let (days, rest) = ((secs / 86_400) as i64, secs % 86_400);
    // Days to a civil date (H. Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02}.{ms:03} UTC", rest / 3600, rest / 60 % 60, rest % 60)
}

// -------------------------------------------------------- the hold

/// `LARP_TITLE_STALL_HOLD`: 0 off, `u64::MAX` report, else the most
/// seconds to feed.
fn hold() -> u64 {
    static HOLD: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *HOLD.get_or_init(|| match std::env::var("LARP_TITLE_STALL_HOLD").ok().as_deref().map(str::trim) {
        Some("report") => u64::MAX,
        Some(v) => v.parse().unwrap_or(0),
        None => 0,
    })
}

/// Whether the stall watcher has work here (either switch on).
pub(crate) fn watching() -> bool {
    on() || hold() != 0
}

/// A title-side stall is held from this long without a frame.
const HOLD_FROM: Duration = Duration::from_secs(10);

#[derive(Default)]
struct Hold {
    /// Feeding (or, in report, would be) since the stall reached [`HOLD_FROM`].
    active: bool,
    feeds: u64,
    last: Option<Instant>,
    bound_said: bool,
    refused_said: bool,
}

/// Each tick: during a stall of the title's own (no frame for
/// [`HOLD_FROM`], no wait of the layer's open), sets the title's feed-once
/// byte once a second, for at most the switch's seconds; says the stall's
/// length and what ended it.
fn hold_tick(h: &mut Hold, frame: u64, stalled: Duration) {
    let bound = hold();
    if bound == 0 {
        return;
    }
    let report = bound == u64::MAX;
    if stalled.is_zero() {
        if h.active {
            tracing::warn!(
                "title stall hold: frames resumed after the stall of the title's own (frame {frame}); {} feeds{}",
                h.feeds,
                if report { " would have been made (report)" } else { " made" }
            );
            let line = format!("{} title stall hold: frames resumed, {} feeds", utc_now(), h.feeds);
            to_stalls_log(&[line]);
        }
        *h = Hold { refused_said: h.refused_said, ..Hold::default() };
        return;
    }
    if stalled < HOLD_FROM || crate::stall::our_wait_open() {
        return;
    }
    let base = TITLE_BASE.load(Relaxed);
    if base == 0 {
        if !h.refused_said {
            h.refused_said = true;
            tracing::warn!(
                "title stall hold: refused: {}",
                TITLE_OTHER.get().map_or("no title image given".to_owned(), |x| format!("image {x} is not the known one"))
            );
        }
        return;
    }
    let held_s = (stalled - HOLD_FROM).as_secs();
    if !h.active {
        h.active = true;
        tracing::warn!(
            "title stall hold: a stall of the title's own ({} s, frame {frame}, no wait of ours open): {} the watchdog's feed-once byte once a second for at most {} s; {}",
            stalled.as_secs(),
            if report { "would set (report)" } else { "setting" },
            if report { 0 } else { bound },
            watchdog_text()
        );
    }
    if !report && held_s >= bound {
        if !h.bound_said {
            h.bound_said = true;
            tracing::warn!(
                "title stall hold: bound of {bound} s reached after {} s without a frame; feeding stops, the title's watchdog ends the run about 30 s on",
                stalled.as_secs()
            );
            to_stalls_log(&[format!("{} title stall hold: bound {bound} s reached at {} s", utc_now(), stalled.as_secs())]);
        }
        return;
    }
    if h.last.is_some_and(|t| t.elapsed() < Duration::from_secs(1)) {
        return;
    }
    h.last = Some(Instant::now());
    h.feeds += 1;
    if !report {
        // SAFETY: the known image's feed-once byte (a writable data byte the
        // watchdog reads and clears each second); set as its own event
        // 0x25 handler sets it.
        unsafe { AtomicU8::from_ptr((base + WD_FEED) as *mut u8).fetch_or(1, Relaxed) };
    }
    if h.feeds % 10 == 1 {
        tracing::warn!(
            "title stall hold: {} s without a frame, {} feeds{}; {}",
            stalled.as_secs(),
            h.feeds,
            if report { " (report: none made)" } else { "" },
            watchdog_text()
        );
    }
}

fn to_stalls_log(lines: &[String]) {
    let file = std::env::var_os("LARP_DATA_DIR").and_then(|dir| {
        std::fs::OpenOptions::new().create(true).append(true).open(std::path::Path::new(&dir).join("stalls.log")).ok()
    });
    if let Some(mut file) = file {
        use std::io::Write;
        for l in lines {
            let _ = writeln!(file, "{l}");
        }
    }
}

// -------------------------------------------------------- the watcher

/// Stacks taken; the states and CPU delta follow a second later.
struct Pending {
    why: String,
    head: String,
    at: Instant,
    frame: u64,
    caught: Caught,
    cost: Duration,
}

#[derive(Default)]
struct State {
    said: u8,
    selftest_done: bool,
    started: Option<Instant>,
    pending: Option<Pending>,
    hold: Hold,
}

static STATE: std::sync::Mutex<Option<State>> = std::sync::Mutex::new(None);
/// How long no frame has begun, as the watcher last saw it (ms).
static STALLED_MS: AtomicU64 = AtomicU64::new(0);
/// A dump is running (the watcher's or a crash report's).
static DUMPING: AtomicBool = AtomicBool::new(false);

/// The stall watcher's tick (every 100 ms; `stalled`: since the last frame
/// began, zero when one just did).
pub(crate) fn tick(frame: u64, stalled: Duration) {
    if !watching() {
        return;
    }
    STALLED_MS.store(stalled.as_millis() as u64, Relaxed);
    let mut guard = STATE.lock().unwrap_or_else(|e| e.into_inner());
    let state = guard.get_or_insert_with(|| {
        // Resolved now, long before any stall.
        let _ = ntdll();
        State { started: Some(Instant::now()), ..State::default() }
    });
    hold_tick(&mut state.hold, frame, stalled);
    if !on() {
        return;
    }
    if stalled.is_zero() {
        state.said = 0;
    }
    if state.pending.as_ref().is_some_and(|p| p.at.elapsed() >= Duration::from_secs(1)) {
        if let Some(p) = state.pending.take() {
            finish(p, frame);
        }
    }
    if state.pending.is_some() {
        return;
    }
    let s = stalled.as_secs();
    let why = if state.said < 3 && s >= [5, 15, 25][state.said as usize] {
        state.said += 1;
        format!("no frame begun for {s} s (frame {frame}; the title ends itself at about 30 s)")
    } else if mode() == SELFTEST
        && !state.selftest_done
        && state.started.is_some_and(|t| t.elapsed() >= Duration::from_secs(60))
    {
        state.selftest_done = true;
        format!("selftest at 60 s after the first frame (frame {frame}, no stall)")
    } else {
        return;
    };
    if DUMPING.swap(true, Relaxed) {
        return;
    }
    let began = Instant::now();
    // The head and the stacks now, at the mark; the times a second later.
    let head = head_line(stalled);
    let caught = catch();
    DUMPING.store(false, Relaxed);
    state.pending = Some(Pending { why, head, at: Instant::now(), frame, caught, cost: began.elapsed() });
}

/// The head line: wall clock, last frame, the title's watchdog words.
fn head_line(stalled: Duration) -> String {
    format!("{}; last frame begun {} ms ago; {}", utc_now(), stalled.as_millis(), watchdog_text())
}

/// The second half of a dump, a second after its stacks: states, CPU
/// delta, then everything printed.
fn finish(p: Pending, frame_now: u64) {
    let began = Instant::now();
    let after = threads().unwrap_or_default();
    let moved = if frame_now != p.frame {
        format!("a frame began during the second after the stacks (now frame {frame_now})")
    } else {
        "no frame began during the second after the stacks".to_owned()
    };
    let mut lines = Vec::new();
    render(&format!("{}; {}; {moved}", p.why, p.head), &p.caught, Some(after.as_slice()), &mut |l| lines.push(l));
    let h = &p.caught.health;
    let cost = p.cost + began.elapsed();
    lines.push(format!(
        "stall stacks: done: {} threads, {} stacks; suspended {} times, longest {} us, all {} us; failed to suspend {}, to read a context {}; stacks taken in {:.1} ms at the mark, the dump took {:.1} ms of the watcher in all (the 1 s between the two time samples not counted)",
        h.threads,
        h.stacks,
        h.suspends,
        h.longest_us,
        h.total_us,
        h.suspend_failed,
        h.context_failed,
        p.caught.took.as_secs_f64() * 1e3,
        cost.as_secs_f64() * 1e3
    ));
    to_stalls_log(&lines);
    for l in &lines {
        tracing::warn!("{l}");
    }
}

/// For the crash report (`larp_loader::crash_lines_from`): once, when the
/// exception comes during a stall of 5 s or more, every thread's state and
/// stack (no one-second delta).
pub fn crash_lines(out: &mut dyn FnMut(String)) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !on() || STALLED_MS.load(Relaxed) < 5000 || DONE.swap(true, Relaxed) {
        return;
    }
    if DUMPING.swap(true, Relaxed) {
        out("stall stacks: the watcher's dump is running; none here".into());
        return;
    }
    let stalled = Duration::from_millis(STALLED_MS.load(Relaxed));
    let head = head_line(stalled);
    let caught = catch();
    DUMPING.store(false, Relaxed);
    render(&format!("fatal exception during a stall; {head}"), &caught, None, out);
    out(format!(
        "stall stacks: done: {} threads, {} stacks, longest suspend {} us",
        caught.health.threads, caught.health.stacks, caught.health.longest_us
    ));
}

// ----------------------------------------------------------- the dump

#[derive(Default)]
struct Health {
    threads: usize,
    stacks: usize,
    suspends: u64,
    longest_us: u64,
    total_us: u64,
    suspend_failed: u64,
    context_failed: u64,
}

/// Frames kept per thread.
const MAX_FRAMES: usize = 48;
/// Stack bytes copied per thread; a slack of zeros after it covers the
/// reads of a frame that ends past the copy.
const COPY: usize = 256 << 10;
const SLACK: usize = 64 << 10;

#[repr(C, align(16))]
struct Aligned(CONTEXT);

struct Module {
    base: usize,
    size: usize,
    name: String,
}

/// Modules and hook names, to name addresses.
#[derive(Default)]
struct Places {
    modules: Vec<Module>,
    own: Option<usize>,
    names: Vec<(usize, &'static str)>,
}

impl Places {
    fn new() -> Places {
        let modules = modules();
        let me = catch as fn() -> Caught as usize;
        let own = modules.iter().position(|m| (m.base..m.base + m.size).contains(&me));
        let mut names = NAMES.get().map(|f| f()).unwrap_or_default();
        names.sort_unstable();
        Places { modules, own, names }
    }

    fn locate(&self, pc: u64) -> String {
        let pc = pc as usize;
        match self.modules.iter().enumerate().find(|(_, m)| pc >= m.base && pc < m.base + m.size) {
            Some((i, m)) => {
                let mut s = format!("{}+{:#x}", m.name, pc - m.base);
                if Some(i) == self.own {
                    let k = self.names.partition_point(|&(a, _)| a <= pc);
                    if k > 0 && pc - self.names[k - 1].0 < 0x4000 {
                        s.push_str(&format!(" (nearest hook below: {}+{:#x})", self.names[k - 1].1, pc - self.names[k - 1].0));
                    }
                }
                s
            }
            None => format!("{pc:#x}"),
        }
    }
}

/// One thread as caught at the mark.
struct Caught1 {
    info: ThreadInfo,
    name: String,
    start: usize,
    frames: Result<Vec<u64>, &'static str>,
    ours: String,
    theirs: String,
}

#[derive(Default)]
struct Caught {
    places: Places,
    threads: Vec<Caught1>,
    frame_thread: u32,
    submitting: String,
    health: Health,
    /// Lines of registered modules and the read failures, at the mark.
    extra: Vec<String>,
    took: Duration,
}

/// Every thread's state, waits and stack now.
fn catch() -> Caught {
    let began = Instant::now();
    let mut h = Health::default();
    // SAFETY: plain queries.
    let me = unsafe { GetCurrentThreadId() };
    let places = Places::new();
    let now = threads().unwrap_or_default();
    let frame_thread = FRAME_THREAD.load(Relaxed);
    h.threads = now.len();
    // Allocated before any thread is suspended.
    let mut copy: Vec<u64> = vec![0; (COPY + SLACK) / 8];
    let mut list = Vec::with_capacity(now.len());
    for t in now {
        let locate = |pc: u64| places.locate(pc);
        let ours = crate::stall::noted(t.id).map(|n| format!("; layer wait: {n}")).unwrap_or_default();
        let theirs = title_wait_text(t.id, &locate);
        // SAFETY: opens a thread of this process.
        let handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, t.id) };
        let (name, start) = if handle.is_null() { (String::new(), 0) } else { (name_of(handle), start_of(handle)) };
        let frames = if handle.is_null() {
            Err("not opened")
        } else if t.id == me {
            Err("this thread: not suspended")
        } else {
            let mut frames = Vec::with_capacity(MAX_FRAMES);
            capture(handle, &mut copy, &mut frames, &mut h).map(|()| frames)
        };
        if frames.is_ok() {
            h.stacks += 1;
        }
        if !handle.is_null() {
            // SAFETY: we opened it.
            unsafe { CloseHandle(handle) };
        }
        list.push(Caught1 { info: t, name, start, frames, ours, theirs });
    }
    let mut extra = Vec::new();
    let fails = READ_FAILS[0].load(Relaxed);
    if fails > 0 {
        extra.push(format!(
            "stall stacks: title ReadFile failures {fails}, last error {} {} ms ago",
            READ_FAILS[1].load(Relaxed),
            now_ms().saturating_sub(READ_FAILS[2].load(Relaxed))
        ));
    }
    for i in 0..LINES_TAKEN.load(Relaxed).min(LINES_MOST) {
        let f = LINES[i].load(Relaxed);
        if f != 0 {
            // SAFETY: stored by `lines_from` from a function of this type.
            let f = unsafe { std::mem::transmute::<usize, fn(&mut dyn FnMut(String))>(f) };
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                f(&mut |l| extra.push(format!("stall stacks: {l}")))
            }));
        }
    }
    extra.push("stall stacks: audio/XMA work: no state of it is registered with this report".into());
    Caught {
        places,
        threads: list,
        frame_thread,
        submitting: crate::host::submitting_now(),
        health: h,
        extra,
        took: began.elapsed(),
    }
}

/// The caught threads as lines: the frame-begin, main and render threads
/// first, marked; with `after`, each thread's CPU over the second since.
fn render(why: &str, c: &Caught, after: Option<&[ThreadInfo]>, out: &mut dyn FnMut(String)) {
    let base = TITLE_BASE.load(Relaxed);
    let is_render = |t: &Caught1| {
        base != 0 && t.frames.as_ref().is_ok_and(|f| f.iter().any(|&pc| RENDER_LOOP.iter().any(|&o| pc as usize == base + o)))
    };
    let rank = |t: &Caught1| {
        if t.info.id == c.frame_thread {
            0
        } else if t.name == "title-main" {
            1
        } else if is_render(t) {
            2
        } else {
            3
        }
    };
    let mut order: Vec<&Caught1> = c.threads.iter().collect();
    order.sort_by_key(|t| (rank(t), t.info.id));
    out(format!(
        "stall stacks: {why}: {} threads; frame-begin thread {}; {}",
        order.len(),
        c.frame_thread,
        c.submitting
    ));
    for t in order {
        let mut marks = String::new();
        if t.info.id == c.frame_thread {
            marks.push_str(" <<< FRAME-BEGIN THREAD");
        }
        if t.name == "title-main" {
            marks.push_str(" <<< TITLE MAIN THREAD");
        }
        if is_render(t) {
            marks.push_str(" <<< TITLE RENDER THREAD");
        }
        let delta = after.and_then(|a| a.iter().find(|x| x.id == t.info.id)).map(|a| {
            let b = &t.info;
            let (user, kernel) = (a.user.saturating_sub(b.user), a.kernel.saturating_sub(b.kernel));
            let switches = a.switches.wrapping_sub(b.switches);
            format!(
                "; over the next 1 s: user {:.1} ms, kernel {:.1} ms, {switches} switches ({}), then {}",
                user as f64 / 1e4,
                kernel as f64 / 1e4,
                if user + kernel > 100_000 { "RUNNING" } else if switches > 0 { "waking" } else { "BLOCKED" },
                a.state_text()
            )
        });
        out(format!(
            "stall stacks: thread {} \"{}\"{marks}: {} prio {}/{}, last waited {}{}; start {}{}{}",
            t.info.id,
            t.name,
            t.info.state_text(),
            t.info.priority,
            t.info.base_priority,
            t.info.waited_text(),
            delta.unwrap_or_default(),
            c.places.locate(t.start as u64),
            t.ours,
            t.theirs
        ));
        match &t.frames {
            Ok(frames) => {
                for (i, pc) in frames.iter().enumerate() {
                    out(format!("    #{i:<2} {}", c.places.locate(*pc)));
                }
            }
            Err(e) => out(format!("    (no stack: {e})")),
        }
    }
    for l in &c.extra {
        out(l.clone());
    }
}

/// The title wait noted for `thread`, with what is known of its object.
fn title_wait_text(thread: u32, locate: &dyn Fn(u64) -> String) -> String {
    let taken = WAITS_TAKEN.load(Relaxed).min(WAIT_SLOTS);
    let Some(s) = WAITS[..taken].iter().find(|s| s.thread.load(Relaxed) == thread) else {
        return String::new();
    };
    let kind = Wait::from(s.kind.load(Relaxed));
    if kind == Wait::None {
        return String::new();
    }
    let (object, arg) = (s.object.load(Relaxed) as usize, s.arg.load(Relaxed));
    let age = now_ms().saturating_sub(s.since.load(Relaxed));
    let mut text =
        format!("; title wait: {kind:?} on {object:#x} (arg {arg:#x}) from {} for {age} ms", locate(s.caller.load(Relaxed)));
    match kind {
        Wait::Single => text.push_str(&signal_text(object, locate)),
        Wait::Multiple => {
            let n = (arg & 0xffff_ffff).min(8) as usize;
            for i in 0..n {
                if let Some(h) = read_word(object + 8 * i) {
                    text.push_str(&format!(" [{i}: {h:#x}{}]", signal_text(h as usize, locate)));
                }
            }
        }
        Wait::CriticalSection => {
            // RTL_CRITICAL_SECTION: LockCount +8, RecursionCount +0xc,
            // OwningThread +0x10.
            if let (Some(counts), Some(owner)) = (read_word(object + 8), read_word(object + 0x10)) {
                let owner = owner as u32;
                text.push_str(&format!(
                    ", owner thread {owner} \"{}\" (lock count {}, recursion {})",
                    crate::stall::name_of(owner),
                    counts as u32 as i32,
                    (counts >> 32) as u32 as i32
                ));
            }
        }
        Wait::SrwExclusive => {
            if let Some(word) = read_word(object) {
                text.push_str(&format!(", lock word {word:#x}"));
            }
        }
        _ => {}
    }
    text
}

fn signal_text(object: usize, locate: &dyn Fn(u64) -> String) -> String {
    let s = &SIGNAL[signal_index(object)];
    let (thread, caller, at) = (s[1].load(Relaxed), s[2].load(Relaxed), s[3].load(Relaxed));
    if s[0].load(Relaxed) != object as u64 || at == 0 {
        return ", no signal of it seen".into();
    }
    format!(
        ", last signalled by thread {thread} \"{}\" from {} {} ms ago",
        crate::stall::name_of(thread as u32),
        locate(caller),
        now_ms().saturating_sub(at)
    )
}

/// The word at `at` if its page is committed and readable.
fn read_word(at: usize) -> Option<u64> {
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, PAGE_GUARD, PAGE_NOACCESS, VirtualQuery};
    if at == 0 || at % 8 != 0 {
        return None;
    }
    // SAFETY: a zeroed MEMORY_BASIC_INFORMATION is valid; the query reads
    // the address space's bookkeeping only.
    let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
    // SAFETY: as above.
    if unsafe { VirtualQuery(at as *const _, &mut info, size_of_val(&info)) } == 0 {
        return None;
    }
    if info.State != MEM_COMMIT || info.Protect & (PAGE_GUARD | PAGE_NOACCESS) != 0 || info.Protect == 0 {
        return None;
    }
    // SAFETY: committed and readable, checked above; an aligned word stays
    // in its page.
    Some(unsafe { std::ptr::read_volatile(at as *const u64) })
}

/// Suspends `thread`, reads its context and copies its stack's live part
/// into `copy`, resumes it; then unwinds the copy into `frames`.
fn capture(thread: HANDLE, copy: &mut [u64], frames: &mut Vec<u64>, h: &mut Health) -> Result<(), &'static str> {
    let nt = ntdll().ok_or("ntdll functions not found")?;
    let mut info = [0usize; 6];
    // SAFETY: THREAD_BASIC_INFORMATION (0x30 bytes) into `info`.
    let status = unsafe { (nt.query_thread)(thread, 0, info.as_mut_ptr().cast(), 0x30, std::ptr::null_mut()) };
    let teb = info[1];
    if status != 0 || teb == 0 {
        return Err("no TEB");
    }
    // SAFETY: the TEB of a live thread of this process: NT_TIB's stack base
    // at +8, its limit at +0x10.
    let (high, low) = unsafe { (std::ptr::read_volatile((teb + 8) as *const u64), std::ptr::read_volatile((teb + 0x10) as *const u64)) };
    // SAFETY: zeroed is a valid CONTEXT.
    let mut context = Aligned(unsafe { std::mem::zeroed() });
    context.0.ContextFlags = CONTEXT_FULL_AMD64;
    let mut copied = 0usize;
    let began = Instant::now();
    // SAFETY: suspends, reads and resumes a thread that is not this one.
    // Between suspend and resume: a context read, a copy into memory
    // allocated before, a clock read; no allocation, lock or log.
    let got = unsafe {
        if SuspendThread(thread) == u32::MAX {
            h.suspend_failed += 1;
            return Err("suspend refused");
        }
        let got = GetThreadContext(thread, &mut context.0) != 0;
        if got {
            let rsp = context.0.Rsp;
            if rsp % 8 == 0 && rsp >= low && rsp < high {
                copied = ((high - rsp) as usize).min(COPY);
                std::ptr::copy_nonoverlapping(rsp as *const u8, copy.as_mut_ptr().cast::<u8>(), copied);
            }
        }
        ResumeThread(thread);
        got
    };
    let us = began.elapsed().as_micros() as u64;
    h.suspends += 1;
    h.total_us += us;
    h.longest_us = h.longest_us.max(us);
    if !got {
        h.context_failed += 1;
        return Err("context not read");
    }
    let slack = (copied / 8 + SLACK / 8).min(copy.len());
    copy[copied / 8..slack].fill(0);
    unwind_copy(context.0, copy, copied, frames);
    Ok(())
}

/// Unwinds a thread's stack from its copy: register values that point
/// into the copied range are moved into the copy, before each step and
/// after it (a frame register popped from the stack holds the original
/// address).
fn unwind_copy(context: CONTEXT, copy: &[u64], copied: usize, frames: &mut Vec<u64>) {
    let mut a = Aligned(context);
    let c = &mut a.0;
    let orig = c.Rsp;
    let base = copy.as_ptr() as u64;
    let end = base + copied as u64;
    let moved = |v: u64| if v >= orig && v < orig + copied as u64 { v - orig + base } else { v };
    let relocate = |c: &mut CONTEXT| {
        for r in [&mut c.Rsp, &mut c.Rbp, &mut c.Rbx, &mut c.Rsi, &mut c.Rdi, &mut c.R12, &mut c.R13, &mut c.R14, &mut c.R15] {
            *r = moved(*r);
        }
    };
    frames.push(c.Rip);
    if copied == 0 {
        return;
    }
    relocate(&mut *c);
    while frames.len() < MAX_FRAMES {
        if c.Rsp < base || c.Rsp + 8 > end {
            break;
        }
        let mut image = 0;
        // SAFETY: looks up the function table entry covering `Rip`, if any.
        let entry = unsafe { RtlLookupFunctionEntry(c.Rip, &mut image, std::ptr::null_mut()) };
        if entry.is_null() {
            // SAFETY: `Rsp` is inside the copy.
            c.Rip = unsafe { (c.Rsp as *const u64).read() };
            c.Rsp += 8;
        } else {
            let (mut data, mut frame) = (std::ptr::null_mut(), 0);
            // SAFETY: `entry` belongs to `image`; the context is ours and
            // its stack reads land in the copy (or its zeroed slack).
            unsafe { RtlVirtualUnwind(UNW_FLAG_NHANDLER, image, c.Rip, entry, &mut *c, &mut data, &mut frame, std::ptr::null_mut()) };
        }
        relocate(&mut *c);
        if c.Rip == 0 {
            break;
        }
        frames.push(c.Rip);
    }
}

/// The loaded modules from the loader's list, read without its lock (a
/// stuck thread may hold it).
fn modules() -> Vec<Module> {
    let mut list = Vec::new();
    // SAFETY: the PEB's loader data and its in-load-order list
    // (LDR_DATA_TABLE_ENTRY: DllBase +0x30, SizeOfImage +0x40, BaseDllName
    // +0x58: length, then the buffer at +0x60); read as it stands.
    unsafe {
        let peb: usize;
        std::arch::asm!("mov {}, gs:[0x60]", out(reg) peb, options(nostack, readonly, preserves_flags));
        let ldr = *((peb + 0x18) as *const usize);
        if ldr == 0 {
            return list;
        }
        let head = ldr + 0x10;
        let mut link = *(head as *const usize);
        while link != head && link != 0 && list.len() < 2048 {
            let base = *((link + 0x30) as *const usize);
            let size = *((link + 0x40) as *const u32) as usize;
            let len = *((link + 0x58) as *const u16) as usize / 2;
            let buf = *((link + 0x60) as *const *const u16);
            let name = if buf.is_null() { String::new() } else { String::from_utf16_lossy(std::slice::from_raw_parts(buf, len)) };
            list.push(Module { base, size, name });
            link = *(link as *const usize);
        }
    }
    list
}

fn name_of(thread: HANDLE) -> String {
    let mut name = std::ptr::null_mut();
    // SAFETY: the system allocates the string; freed with LocalFree.
    unsafe {
        if GetThreadDescription(thread, &mut name) < 0 || name.is_null() {
            return String::new();
        }
        let len = (0..256).take_while(|&i| *name.add(i) != 0).count();
        let text = String::from_utf16_lossy(std::slice::from_raw_parts(name, len));
        LocalFree(name.cast());
        text
    }
}

fn start_of(thread: HANDLE) -> usize {
    let Some(nt) = ntdll() else { return 0 };
    let mut start = 0usize;
    // SAFETY: ThreadQuerySetWin32StartAddress (9): one pointer.
    unsafe { (nt.query_thread)(thread, 9, (&raw mut start).cast(), 8, std::ptr::null_mut()) };
    start
}

// ---------------------------------------------- threads of the process

type QueryThread = unsafe extern "system" fn(HANDLE, u32, *mut core::ffi::c_void, u32, *mut u32) -> i32;
type QuerySystem = unsafe extern "system" fn(u32, *mut core::ffi::c_void, u32, *mut u32) -> i32;

struct Ntdll {
    query_thread: QueryThread,
    query_system: QuerySystem,
}

fn ntdll() -> Option<&'static Ntdll> {
    static NT: std::sync::OnceLock<Option<Ntdll>> = std::sync::OnceLock::new();
    NT.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
        let name: Vec<u16> = "ntdll.dll\0".encode_utf16().collect();
        // SAFETY: ntdll is always loaded; the functions' types are theirs.
        unsafe {
            let module = GetModuleHandleW(name.as_ptr());
            if module.is_null() {
                return None;
            }
            let thread = GetProcAddress(module, c"NtQueryInformationThread".as_ptr().cast())?;
            let system = GetProcAddress(module, c"NtQuerySystemInformation".as_ptr().cast())?;
            Some(Ntdll {
                query_thread: std::mem::transmute::<unsafe extern "system" fn() -> isize, QueryThread>(thread),
                query_system: std::mem::transmute::<unsafe extern "system" fn() -> isize, QuerySystem>(system),
            })
        }
    })
    .as_ref()
}

/// A thread as the system's process list has it.
#[derive(Clone)]
struct ThreadInfo {
    id: u32,
    /// 100 ns units.
    kernel: u64,
    user: u64,
    /// The tick the thread last began to wait.
    wait_tick: u32,
    priority: i32,
    base_priority: i32,
    switches: u32,
    state: u32,
    reason: u32,
}

impl ThreadInfo {
    fn state_text(&self) -> String {
        const STATES: [&str; 10] = [
            "initialized", "ready", "RUNNING", "standby", "terminated", "waiting", "transition", "deferred-ready", "gate-wait",
            "waiting-for-swap",
        ];
        const REASONS: [&str; 39] = [
            "Executive", "FreePage", "PageIn", "PoolAllocation", "DelayExecution", "Suspended", "UserRequest", "WrExecutive",
            "WrFreePage", "WrPageIn", "WrPoolAllocation", "WrDelayExecution", "WrSuspended", "WrUserRequest", "WrEventPair",
            "WrQueue", "WrLpcReceive", "WrLpcReply", "WrVirtualMemory", "WrPageOut", "WrRendezvous", "WrKeyedEvent",
            "WrTerminated", "WrProcessInSwap", "WrCpuRateControl", "WrCalloutStack", "WrKernel", "WrResource", "WrPushLock",
            "WrMutex", "WrQuantumEnd", "WrDispatchInt", "WrPreempted", "WrYieldExecution", "WrFastMutex", "WrGuardedMutex",
            "WrRundown", "WrAlertByThreadId", "WrDeferredPreempt",
        ];
        let state = STATES.get(self.state as usize).copied().unwrap_or("state?");
        if self.state == 5 {
            format!("{state} ({})", REASONS.get(self.reason as usize).copied().unwrap_or("reason?"))
        } else {
            state.to_string()
        }
    }

    /// How long since the thread last began to wait, from the system's tick
    /// (KUSER_SHARED_DATA's tick count and multiplier).
    fn waited_text(&self) -> String {
        if self.wait_tick == 0 {
            return "?".into();
        }
        // SAFETY: KUSER_SHARED_DATA is mapped read-only at 0x7ffe0000 in
        // every process: TickCountMultiplier at +4, TickCount at +0x320.
        let (multiplier, now) = unsafe {
            (std::ptr::read_volatile(0x7ffe_0004 as *const u32), std::ptr::read_volatile(0x7ffe_0320 as *const u32))
        };
        let ticks = now.wrapping_sub(self.wait_tick);
        let ms = (u64::from(ticks) * u64::from(multiplier)) >> 24;
        if multiplier == 0 || ms > 86_400_000 { "?".into() } else { format!("{ms} ms ago") }
    }
}

/// This process's threads from `NtQuerySystemInformation`
/// (SystemProcessInformation; SYSTEM_PROCESS_INFORMATION is 0x100 bytes,
/// then its SYSTEM_THREAD_INFORMATION entries of 0x50).
fn threads() -> Option<Vec<ThreadInfo>> {
    let nt = ntdll()?;
    // SAFETY: plain query.
    let pid = unsafe { GetCurrentProcessId() } as usize;
    let mut size = 4usize << 20;
    let mut buf: Vec<u64>;
    loop {
        buf = vec![0; size / 8];
        let mut need = 0u32;
        // SAFETY: the buffer and its size.
        let status = unsafe { (nt.query_system)(5, buf.as_mut_ptr().cast(), size as u32, &mut need) };
        if status == 0 {
            break;
        }
        // STATUS_INFO_LENGTH_MISMATCH
        if status as u32 != 0xC000_0004 || size >= 64 << 20 {
            return None;
        }
        size = (need as usize + (1 << 20)).max(size * 2);
    }
    let bytes = buf.as_ptr().cast::<u8>();
    let at = |off: usize| -> u64 {
        // SAFETY: within the buffer the system filled (offsets from its
        // own entries).
        unsafe { (bytes.add(off) as *const u64).read_unaligned() }
    };
    let at32 = |off: usize| -> u32 {
        // SAFETY: as above.
        unsafe { (bytes.add(off) as *const u32).read_unaligned() }
    };
    let mut off = 0usize;
    loop {
        if off + 0x100 > size {
            return None;
        }
        let next = at32(off) as usize;
        let count = at32(off + 4) as usize;
        if at(off + 0x50) as usize == pid {
            let mut list = Vec::with_capacity(count);
            for i in 0..count {
                let t = off + 0x100 + i * 0x50;
                if t + 0x50 > size {
                    break;
                }
                list.push(ThreadInfo {
                    kernel: at(t),
                    user: at(t + 8),
                    wait_tick: at32(t + 0x18),
                    id: at(t + 0x30) as u32,
                    priority: at32(t + 0x38) as i32,
                    base_priority: at32(t + 0x3c) as i32,
                    switches: at32(t + 0x40),
                    state: at32(t + 0x44),
                    reason: at32(t + 0x48),
                });
            }
            return Some(list);
        }
        if next == 0 {
            return None;
        }
        off += next;
    }
}

// ------------------------------------------- short stalls (one long frame)
//
// Under `LARP_STALL_STACKS=report`: when the frame in progress has run
// `LARP_STALL_STACKS_MS` (120 by default) since the last present, one
// capture of that frame: the title's main and render threads' stacks (and
// the frame-begin thread's), the layer's noted waits, and whether a card
// wait or the present call is open and for how long. At most one a frame
// and [`SHORT_MOST`] a run; a line at exit lists them.
//
// Safe for the title: a thread of ours (`larp-stall-short`) does it; it
// suspends at most three threads, one at a time, each only for a context
// read and a copy of its stack into a buffer it allocated at its start
// (tens of microseconds); it holds no lock while one is suspended (its
// list is locked only after the resume) and neither allocates nor logs
// then. Which threads are main and render is found once, 30 s after the
// first present, between long frames (names, and the render loop's return
// addresses in each thread's stack: one brief suspend per thread).
//
// Per frame (frames.csv, [`COLUMNS`]): the longest single card wait, all
// card waits, and the present call, in ms.

/// Captures a run at most.
const SHORT_MOST: usize = 40;

static PRESENTS: AtomicU64 = AtomicU64::new(0);
static LAST_PRESENT_US: AtomicU64 = AtomicU64::new(0);
static FRAME_CARD_LONG_US: AtomicU64 = AtomicU64::new(0);
static FRAME_CARD_SUM_US: AtomicU64 = AtomicU64::new(0);
static FRAME_PRESENT_US: AtomicU64 = AtomicU64::new(0);
/// A card wait / the present call open since (us; 0: none).
static IN_CARD_SINCE_US: AtomicU64 = AtomicU64::new(0);
static IN_PRESENT_SINCE_US: AtomicU64 = AtomicU64::new(0);
/// The present count a capture was taken at, and the frame's whole length
/// once the next present came (us).
static CAPTURED_AT: AtomicU64 = AtomicU64::new(u64::MAX);
static CAPTURED_FINAL_US: AtomicU64 = AtomicU64::new(0);
static SHORT_SKIPPED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

fn now_us() -> u64 {
    now_ms(); // the same start
    static START: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_micros() as u64
}

/// What [`card_wait`] / [`present_call`] return: timed until dropped.
pub(crate) struct Timed(u8, u64);

/// A layer thread begins a wait for the card (a fence). Off: one load.
#[inline]
pub(crate) fn card_wait() -> Timed {
    if !on() {
        return Timed(0, 0);
    }
    let at = now_us().max(1);
    IN_CARD_SINCE_US.store(at, Relaxed);
    Timed(1, at)
}

/// The swap chain's present call begins. Off: one load.
#[inline]
pub(crate) fn present_call() -> Timed {
    if !on() {
        return Timed(0, 0);
    }
    let at = now_us().max(1);
    IN_PRESENT_SINCE_US.store(at, Relaxed);
    Timed(2, at)
}

impl Drop for Timed {
    fn drop(&mut self) {
        let took = match self.0 {
            0 => return,
            _ => now_us().saturating_sub(self.1),
        };
        if self.0 == 1 {
            FRAME_CARD_LONG_US.fetch_max(took, Relaxed);
            FRAME_CARD_SUM_US.fetch_add(took, Relaxed);
            IN_CARD_SINCE_US.store(0, Relaxed);
        } else {
            FRAME_PRESENT_US.fetch_add(took, Relaxed);
            IN_PRESENT_SINCE_US.store(0, Relaxed);
        }
    }
}

/// A present returned (`crate::host::presented`). Off: one load.
#[inline]
pub(crate) fn presented() {
    if !on() {
        return;
    }
    let now = now_us();
    let n = PRESENTS.fetch_add(1, Relaxed) + 1;
    let last = LAST_PRESENT_US.swap(now, Relaxed);
    if CAPTURED_AT.load(Relaxed) == n - 1 {
        CAPTURED_FINAL_US.store(now.saturating_sub(last).max(1), Relaxed);
    }
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        crate::stall::on_exit(short_exit);
        let _ = std::thread::Builder::new().name("larp-stall-short".into()).spawn(short_watch);
    });
}

/// frames.csv columns (with `LARP_STALL_STACKS`), after every other.
pub(crate) const HEADER: &str = ",card_wait_long_ms,card_wait_ms,present_call_ms";
pub(crate) const COLUMNS: usize = 3;

/// This frame's columns, and the sums begun again.
pub(crate) fn columns() -> Option<[f32; COLUMNS]> {
    on().then(|| {
        [&FRAME_CARD_LONG_US, &FRAME_CARD_SUM_US, &FRAME_PRESENT_US].map(|a| a.swap(0, Relaxed) as f32 / 1e3)
    })
}

/// The threshold (`LARP_STALL_STACKS_MS`, 120 by default).
fn short_ms() -> u64 {
    static MS: std::sync::OnceLock<u64> = std::sync::OnceLock::new();
    *MS.get_or_init(|| {
        std::env::var("LARP_STALL_STACKS_MS").ok().and_then(|v| v.trim().parse().ok()).filter(|&m| m > 0).unwrap_or(120)
    })
}

struct Role {
    label: &'static str,
    tid: u32,
    handle: usize,
}

struct ShortCapture {
    present: u64,
    at_ms: u64,
    final_ms: Option<f64>,
    top: String,
}

static SHORT: std::sync::Mutex<Vec<ShortCapture>> = std::sync::Mutex::new(Vec::new());

/// Finds the main thread (by name) and the render thread (by its loop's
/// return addresses), keeping a handle to each.
fn identify(roles: &mut Vec<Role>, copy: &mut [u64]) {
    // SAFETY: plain query.
    let me = unsafe { GetCurrentThreadId() };
    let base = TITLE_BASE.load(Relaxed);
    let mut h = Health::default();
    let mut frames = Vec::with_capacity(MAX_FRAMES);
    for t in threads().unwrap_or_default() {
        if t.id == me || roles.iter().any(|r| r.tid == t.id) {
            continue;
        }
        // SAFETY: opens a thread of this process.
        let handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, t.id) };
        if handle.is_null() {
            continue;
        }
        let mut role = None;
        if name_of(handle) == "title-main" {
            role = Some("title-main");
        } else if base != 0 && !roles.iter().any(|r| r.label == "title-render") {
            frames.clear();
            if capture(handle, copy, &mut frames, &mut h).is_ok()
                && frames.iter().any(|&pc| RENDER_LOOP.iter().any(|&o| pc as usize == base + o))
            {
                role = Some("title-render");
            }
        }
        match role {
            Some(label) if !roles.iter().any(|r| r.label == label) => roles.push(Role { label, tid: t.id, handle: handle as usize }),
            // SAFETY: we opened it.
            _ => unsafe {
                CloseHandle(handle);
            },
        }
    }
    tracing::info!(
        "stall stacks (short): threads found: {}; {} suspends, longest {} us",
        roles.iter().map(|r| format!("{} {}", r.label, r.tid)).collect::<Vec<_>>().join(", "),
        h.suspends,
        h.longest_us
    );
}

/// The thread that watches each frame's length.
fn short_watch() {
    let threshold = short_ms() * 1000;
    let mut roles: Vec<Role> = Vec::new();
    let mut tries = 0u32;
    let mut next_try = Instant::now() + Duration::from_secs(30);
    // Allocated once, before any suspend.
    let mut copy: Vec<u64> = vec![0; (COPY + SLACK) / 8];
    let mut frames: [Vec<u64>; 3] = std::array::from_fn(|_| Vec::with_capacity(MAX_FRAMES));
    let mut done_for = u64::MAX;
    tracing::info!("stall stacks (short): a capture when a frame runs {} ms (LARP_STALL_STACKS_MS), {SHORT_MOST} at most", short_ms());
    loop {
        let final_us = CAPTURED_FINAL_US.swap(0, Relaxed);
        if final_us != 0
            && let Some(c) = SHORT.lock().unwrap_or_else(|e| e.into_inner()).last_mut()
        {
            c.final_ms = Some(final_us as f64 / 1e3);
        }
        let (last, now) = (LAST_PRESENT_US.load(Relaxed), now_us());
        let age = now.saturating_sub(last);
        if last == 0 || age < threshold {
            if tries < 5 && roles.len() < 2 && Instant::now() >= next_try && age < threshold / 2 {
                tries += 1;
                next_try = Instant::now() + Duration::from_secs(60);
                identify(&mut roles, &mut copy);
            }
            let wait = if last == 0 { 50_000 } else { (threshold - age).clamp(2_000, 50_000) };
            std::thread::sleep(Duration::from_micros(wait));
            continue;
        }
        let present = PRESENTS.load(Relaxed);
        if done_for == present {
            std::thread::sleep(Duration::from_millis(20));
            continue;
        }
        done_for = present;
        if SHORT.lock().unwrap_or_else(|e| e.into_inner()).len() >= SHORT_MOST {
            SHORT_SKIPPED[0].fetch_add(1, Relaxed);
            continue;
        }
        if DUMPING.swap(true, Relaxed) {
            SHORT_SKIPPED[1].fetch_add(1, Relaxed);
            continue;
        }
        // The open waits now, then the stacks (each thread a moment).
        let card = IN_CARD_SINCE_US.load(Relaxed);
        let call = IN_PRESENT_SINCE_US.load(Relaxed);
        let mut h = Health::default();
        let frame_thread = FRAME_THREAD.load(Relaxed);
        let mut taken: Vec<(&'static str, u32, Result<(), &'static str>)> = Vec::with_capacity(3);
        for (i, r) in roles.iter().enumerate() {
            frames[i].clear();
            let got = capture(r.handle as HANDLE, &mut copy, &mut frames[i], &mut h);
            taken.push((r.label, r.tid, got));
        }
        if frame_thread != 0 && !roles.iter().any(|r| r.tid == frame_thread) {
            // SAFETY: opens a thread of this process.
            let handle = unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, frame_thread) };
            if !handle.is_null() {
                let i = taken.len();
                frames[i].clear();
                let got = capture(handle, &mut copy, &mut frames[i], &mut h);
                taken.push(("frame-begin", frame_thread, got));
                // SAFETY: we opened it.
                unsafe { CloseHandle(handle) };
            }
        }
        DUMPING.store(false, Relaxed);
        CAPTURED_AT.store(present, Relaxed);
        if taken.is_empty() {
            SHORT_SKIPPED[2].fetch_add(1, Relaxed);
        }
        // Printed after every resume.
        let now = now_us();
        let open = |since: u64, what: &str| {
            if since == 0 { format!("{what}: none open") } else { format!("{what}: open {:.1} ms", now.saturating_sub(since) as f64 / 1e3) }
        };
        let places = Places::new();
        let mut lines = vec![format!(
            "stall stacks (short): present {present}: frame running {:.1} ms at {}; {}; {}; {}; layer waits: {}; suspends {}, longest {} us",
            age as f64 / 1e3,
            utc_now(),
            open(card, "card wait"),
            open(call, "present call"),
            crate::host::submitting_now(),
            crate::stall::noted_all(),
            h.suspends,
            h.longest_us
        )];
        let mut top = Vec::new();
        for (i, (label, tid, got)) in taken.iter().enumerate() {
            match got {
                Ok(()) => {
                    let all: Vec<String> = frames[i].iter().take(20).map(|&pc| places.locate(pc)).collect();
                    top.push(format!("{label}: {}", all.iter().take(4).cloned().collect::<Vec<_>>().join(" < ")));
                    lines.push(format!("  {label} {tid}: {}", all.join(" < ")));
                }
                Err(e) => lines.push(format!("  {label} {tid}: no stack ({e})")),
            }
        }
        to_stalls_log(&lines);
        for l in &lines {
            tracing::warn!("{l}");
        }
        SHORT.lock().unwrap_or_else(|e| e.into_inner()).push(ShortCapture {
            present,
            at_ms: now_ms(),
            final_ms: None,
            top: top.join(" | "),
        });
    }
}

/// The end-of-run line of the captures.
fn short_exit() {
    let list = SHORT.lock().unwrap_or_else(|e| e.into_inner());
    tracing::warn!(
        "stall stacks (short): summary at exit: {} captures (frames over {} ms); skipped: {} over the limit of {SHORT_MOST}, {} while a dump ran, {} with no thread known",
        list.len(),
        short_ms(),
        SHORT_SKIPPED[0].load(Relaxed),
        SHORT_SKIPPED[1].load(Relaxed),
        SHORT_SKIPPED[2].load(Relaxed)
    );
    for c in list.iter() {
        tracing::warn!(
            "stall stacks (short):   present {} at {:.1} s, frame {} ms: {}",
            c.present,
            c.at_ms as f64 / 1e3,
            c.final_ms.map_or("?".to_owned(), |m| format!("{m:.1}")),
            c.top
        );
    }
}
