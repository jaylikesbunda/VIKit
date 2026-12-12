//! `LARP_SUBMIT_SPLIT=report` (unset: nothing here runs but one cached
//! load per hook): where in the "submit" stage of a frame (origin event to
//! present begin, [`super`]) the time goes, whose code holds it and whether
//! the title's render side is blocked or pre-empted. No change of
//! behaviour. Implies the stage columns of `LARP_REFLEX_SLEEP=report` (the
//! new columns follow `between_ms`); the Reflex mode must be on (it is by
//! default) for frames to carry numbers.
//!
//! Four parts, all keyed by the frame's Reflex number through a ring of 16
//! like the stage stamps:
//!
//! - A, where: first and last draw or dispatch recorded and first and last
//!   `ExecuteCommandLists`, against the origin event; the longest quiet
//!   stretch of the render side (no list call of the layer's on any thread
//!   and no `ExecuteCommandLists`, none in progress), where it begins and
//!   where it ends against the next flip of the frame heaps. The render
//!   side's frame is the one whose token the render thread last posted
//!   ([`frame_posted`]); a quiet stretch counts from that post at the
//!   earliest, so the render side's idle wait between frames is not one.
//! - B, whose code: per recording thread, the longest single list call in
//!   the layer and the longest time in the title between two calls of the
//!   same open list (Reset to Close), the most per frame; and how many
//!   threads were at once 3 ms or more in the title inside an open list.
//! - C, blocked or pre-empted: `QueryThreadCycleTime` of every thread seen,
//!   read once a frame at present begin, summed per class (recording,
//!   render, submit, other title, layer) as ms at the TSC's rate. A thread's
//!   class is what it was seen to do: post a frame's token (render), begin a
//!   frame at the origin event or call `ExecuteCommandLists` (submit),
//!   record into a list (recording), call a hooked wait or `Sleep` of the
//!   title's (other title), start as one of the layer's frame threads
//!   (layer); the highest of those it has done.
//! - D, the place of a title wait: the title's `WaitForSingleObject(Ex)`,
//!   `WaitForMultipleObjects`, and contended `EnterCriticalSection` /
//!   `AcquireSRWLockExclusive` (`larp-hle` waits module) of 1 ms or more, by
//!   return address and class: a census every 5 s and at exit; per frame the
//!   ms such waits took on recording and render threads while a list was
//!   open (inside a packet), and the place of the longest.

use std::cell::Cell;
use std::ffi::c_void;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicU8, AtomicU64, AtomicUsize, Ordering::{Acquire, Relaxed, Release}};
use std::time::Instant;

use super::RING;

/// The CSV columns after `between_ms` (`crate::host::frame_log`): the
/// floats, then `title_wait_at` (the place, hex, written apart).
/// The first [`MAIN`] go before `title_wait_at`; the rest ([`EXTRA_HEADER`])
/// follow it, at the row's end (added later; older readers keep their
/// positions).
pub(crate) const COLUMNS: usize = 26;
pub(crate) const MAIN: usize = 17;
/// The CSV header of the columns after `title_wait_at`.
pub(crate) const EXTRA_HEADER: &str = ",lists_closed,ecl_calls,vm_render_ms,vm_render_n,vm_rec_ms,vm_other_ms,loader_vq_calls,loader_vq_ms,layer_vq_ms";
pub(crate) const NAMES: [&str; COLUMNS] = [
    "rec_first",
    "rec_last",
    "ecl_first",
    "ecl_last_end",
    "ecl_in",
    "quiet",
    "quiet_at",
    "quiet_to_flip",
    "rec_in_layer_long",
    "rec_in_title_long",
    "rec_stalled",
    "rec_cpu",
    "render_cpu",
    "submit_cpu",
    "other_title_cpu",
    "layer_cpu",
    "title_wait",
    "lists_closed",
    "ecl_calls",
    "vm_render",
    "vm_render_n",
    "vm_rec",
    "vm_other",
    "loader_vq_calls",
    "loader_vq",
    "layer_vq",
];

/// Whether `LARP_SUBMIT_SPLIT=report` or `sample` (report plus the render
/// thread's sampler, [`sampler`]); read once.
pub(crate) fn on() -> bool {
    mode() != 0
}

/// Whether `LARP_SUBMIT_SPLIT=sample`.
fn sampling() -> bool {
    mode() == 2
}

/// Whether `LARP_HITCH_REPORT=1`: one line for every frame over 50 ms, with
/// the split's counters kept behind it (as `LARP_SUBMIT_SPLIT=report` keeps
/// them). Read once; unset changes nothing.
pub(crate) fn hitch_on() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| std::env::var("LARP_HITCH_REPORT").is_ok_and(|v| v.trim() == "1"))
}

/// 0 off, 1 `report`, 2 `sample`; read once.
fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let text = std::env::var("LARP_SUBMIT_SPLIT").unwrap_or_default().trim().to_ascii_lowercase();
        match text.as_str() {
            "" if hitch_on() => {
                tracing::info!(
                    "LARP_HITCH_REPORT=1: a line for every frame over 50 ms, naming the split's longest waits and calls \
                     by thread and place (the counters of LARP_SUBMIT_SPLIT=report run behind it); no change of behaviour"
                );
                crate::stall::on_exit(at_exit);
                1
            }
            "" | "0" | "off" => 0,
            "report" | "sample" => {
                tracing::info!(
                    "LARP_SUBMIT_SPLIT=report: the submit stage split by thread and place: frame CSV columns after between_ms \
                     (the stage columns are on with it), a 5 s INFO line for the late frames and a census of the title's waits \
                     of 1 ms or more; no change of behaviour"
                );
                crate::stall::on_exit(at_exit);
                if text == "sample" {
                    tracing::info!(
                        "LARP_SUBMIT_SPLIT=sample: as report, plus a sampler of the render thread (thread larp-split-sampler): \
                         every {} us while the render side's quiet stretch has been open {} ms or more and the frame's present \
                         has not begun, the render thread is suspended for its instruction pointer and resumed; the places are \
                         filed by the frame's verdict (late or normal); also recording and render threads {} ms or more inside \
                         one layer call (up to {} a wake), by the call's kind; printed every {} s and at exit",
                        sampler::PERIOD_US,
                        QUIET_MIN / 1_000_000,
                        sampler::LONG_NS / 1_000_000,
                        sampler::LONG_PER_WAKE,
                        sampler::PRINT_S
                    );
                    2
                } else {
                    1
                }
            }
            other => {
                tracing::warn!("LARP_SUBMIT_SPLIT: {other:?} is none of report and sample; off");
                0
            }
        }
    })
}

/// Nanoseconds in the stage stamps' time ([`super::ns`]).
fn now() -> u64 {
    super::ns(Instant::now())
}

// ---------------------------------------------------------------- threads

/// What a thread was seen to do; a thread has the highest it has done (0
/// in [`Thread::class`]: not yet).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
enum Class {
    OtherTitle = 1,
    Layer = 2,
    Recording = 3,
    Render = 4,
    Submit = 5,
}

const CLASS_NAMES: [&str; 6] = ["-", "other title", "layer", "recording", "render", "submit"];

/// The CPU columns' order ([`NAMES`] from `rec_cpu`): the class of each.
const CPU_CLASSES: [Class; 5] = [Class::Recording, Class::Render, Class::Submit, Class::OtherTitle, Class::Layer];

/// A thread seen: a handle to read its cycles with, its class, its cycles
/// at the last read; since when it is in a call of the layer's (0: not),
/// and since when it is in the title with a list open (0: not). One cache
/// line each: only its own thread writes the last two, at every call.
#[repr(align(64))]
struct Thread {
    handle: AtomicUsize,
    class: AtomicU8,
    cycles: AtomicU64,
    in_call: AtomicU64,
    open: AtomicU64,
    /// The [`Kind`] of the call `in_call` times.
    in_kind: AtomicU8,
    /// With `sample`: a handle with suspend and context rights, and the
    /// thread's TEB (0: none).
    target: AtomicUsize,
    teb: AtomicUsize,
}

const THREADS: usize = 256;
static REG: [Thread; THREADS] = [const {
    Thread {
        handle: AtomicUsize::new(0),
        class: AtomicU8::new(0),
        cycles: AtomicU64::new(0),
        in_call: AtomicU64::new(0),
        open: AtomicU64::new(0),
        in_kind: AtomicU8::new(0),
        target: AtomicUsize::new(0),
        teb: AtomicUsize::new(0),
    }
}; THREADS];
static REGISTERED: AtomicUsize = AtomicUsize::new(0);
/// Threads past [`THREADS`]: not seen.
static NOT_SEEN: AtomicU64 = AtomicU64::new(0);

fn registered() -> &'static [Thread] {
    &REG[..REGISTERED.load(Acquire).min(THREADS)]
}

thread_local! {
    /// This thread's index in [`REG`] plus one (0: none yet; `u16::MAX`:
    /// none to be had) and its class as last raised here.
    static ME: Cell<(u16, u8)> = const { Cell::new((0, 0)) };
    /// The list this thread records into (0: none open) and when its last
    /// call of the layer on it returned.
    static OPEN: Cell<(usize, u64)> = const { Cell::new((0, 0)) };
    /// Inside a timed list call (nested calls count once).
    static IN_REC: Cell<bool> = const { Cell::new(false) };
}

#[link(name = "kernel32")]
unsafe extern "system" {
    fn QueryThreadCycleTime(thread: *mut c_void, cycles: *mut u64) -> i32;
}

/// This thread, seen doing `class`: registered the first time.
fn me(class: Class) -> Option<&'static Thread> {
    let (index, known) = ME.get();
    if index == u16::MAX {
        return None;
    }
    if index != 0 {
        let thread = &REG[usize::from(index) - 1];
        if class as u8 > known {
            thread.class.fetch_max(class as u8, Relaxed);
            ME.set((index, class as u8));
        }
        return Some(thread);
    }
    let at = REGISTERED.fetch_add(1, Relaxed);
    if at >= THREADS {
        REGISTERED.store(THREADS, Relaxed);
        NOT_SEEN.fetch_add(1, Relaxed);
        ME.set((u16::MAX, 0));
        return None;
    }
    use windows_sys::Win32::System::Threading::{GetCurrentThreadId, OpenThread, THREAD_QUERY_LIMITED_INFORMATION};
    // SAFETY: plain calls; a null handle is kept as none.
    let handle = unsafe { OpenThread(THREAD_QUERY_LIMITED_INFORMATION, 0, GetCurrentThreadId()) };
    let thread = &REG[at];
    if sampling() {
        let (target, teb) = sampler::this_thread();
        thread.teb.store(teb, Relaxed);
        thread.target.store(target, Release);
    }
    thread.class.store(class as u8, Relaxed);
    thread.handle.store(handle as usize, Release);
    ME.set((at as u16 + 1, class as u8));
    Some(thread)
}

/// Hand-over for `LARP_TEX_MAKE` (`crate::texheap::make`): the calling
/// thread's class as this split has seen it (1 other title, 2 layer, 3
/// recording, 4 render, 5 submit; 0: not seen, or the split is off). A
/// thread-local read only; registers nothing.
pub(crate) fn this_class() -> u8 {
    let (index, class) = ME.get();
    if index == 0 || index == u16::MAX { 0 } else { class }
}

/// The TSC's rate, from the time since the first look (`None` for the
/// first half second): `QueryThreadCycleTime` counts at it.
fn tsc_hz() -> Option<f64> {
    #[allow(unused_unsafe)]
    // SAFETY: reads the time stamp counter.
    let tsc = || unsafe { core::arch::x86_64::_rdtsc() };
    static START: OnceLock<(u64, Instant)> = OnceLock::new();
    let (first, at) = *START.get_or_init(|| (tsc(), Instant::now()));
    let seconds = at.elapsed().as_secs_f64();
    (seconds >= 0.5).then(|| tsc().saturating_sub(first) as f64 / seconds)
}

// ------------------------------------------------------------- per frame

const REC_FIRST: usize = 0;
const REC_LAST: usize = 1;
const ECL_FIRST: usize = 2;
const ECL_LAST_END: usize = 3;
const ECL_IN: usize = 4;
/// Length in µs above bit 40, start in µs (since the stamps' base) below.
const QUIET: usize = 5;
const IN_LAYER: usize = 6;
const IN_TITLE: usize = 7;
const STALLED: usize = 8;
const WAIT_NS: usize = 9;
/// µs above bit 32, the place (offset in the title's image plus one) below.
const WAIT_TOP: usize = 10;
/// Five: cycles per class in [`CPU_CLASSES`]' order.
const CPU: usize = 11;
const LISTS_CLOSED: usize = 16;
const ECL_CALLS: usize = 17;
/// ns in the title's memory calls ([`vm`]) by the caller's class: render
/// (and its calls), recording, others.
const VM_RENDER: usize = 18;
const VM_RENDER_N: usize = 19;
const VM_REC: usize = 20;
const VM_OTHER: usize = 21;
/// The render thread's queries in `larp-loader`'s console-instruction
/// handler ([`loader_query`]): calls and ns; and ns in the other timed
/// `VirtualQuery` sites on it ([`vq`]).
const LOADER_VQ_CALLS: usize = 22;
const LOADER_VQ_NS: usize = 23;
const LAYER_VQ_NS: usize = 24;
const VALUES: usize = 25;

struct Frame {
    frame: AtomicU64,
    v: [AtomicU64; VALUES],
}

static FRAMES: [Frame; RING] = [const { Frame { frame: AtomicU64::new(0), v: [const { AtomicU64::new(0) }; VALUES] } }; RING];
/// A slot being emptied for a newer frame.
const BUSY: u64 = u64::MAX;

/// The values of `frame`, its slot taken (and emptied) if an older frame
/// holds it; `None` for frame 0, a slot a newer frame holds or one being
/// taken.
fn values(frame: u64) -> Option<&'static [AtomicU64; VALUES]> {
    if frame == 0 {
        return None;
    }
    let slot = &FRAMES[frame as usize % RING];
    let held = slot.frame.load(Acquire);
    if held == frame {
        return Some(&slot.v);
    }
    if held > frame {
        return None;
    }
    if slot.frame.compare_exchange(held, BUSY, Acquire, Relaxed).is_err() {
        return (slot.frame.load(Acquire) == frame).then_some(&slot.v);
    }
    for v in &slot.v {
        v.store(0, Relaxed);
    }
    slot.frame.store(frame, Release);
    Some(&slot.v)
}

/// The values of `frame` if its slot has them (no taking).
fn peek(frame: u64) -> Option<&'static [AtomicU64; VALUES]> {
    let slot = &FRAMES[frame as usize % RING];
    (frame != 0 && slot.frame.load(Acquire) == frame).then_some(&slot.v)
}

fn set_max(a: &AtomicU64, v: u64) {
    if a.load(Relaxed) < v {
        a.fetch_max(v, Relaxed);
    }
}

/// The lowest non-zero.
fn set_min(a: &AtomicU64, v: u64) {
    let mut held = a.load(Relaxed);
    while held == 0 || v < held {
        match a.compare_exchange_weak(held, v, Relaxed, Relaxed) {
            Ok(_) => return,
            Err(now) => held = now,
        }
    }
}

/// The render side's frame (the number of the token the render thread
/// last posted) and when it was posted; the frame the submit thread is in.
static REC_FRAME: AtomicU64 = AtomicU64::new(0);
static REC_START: AtomicU64 = AtomicU64::new(0);
static SUBMIT_FRAME: AtomicU64 = AtomicU64::new(0);
/// The render side's last event (any thread), and the last heap flip.
static LAST_EVENT: AtomicU64 = AtomicU64::new(0);
static LAST_FLIP: AtomicU64 = AtomicU64::new(0);

/// Events this close to the last one are not stored (the quiet stretches
/// asked for are of a millisecond and more).
const THROTTLE: u64 = 50_000;
/// A quiet stretch: no event for this long.
const QUIET_MIN: u64 = 1_000_000;
/// A thread "stalled" in the title with a list open.
const STALL_NS: u64 = 3_000_000;
/// The title's waits counted.
const WAIT_MIN: u64 = 1_000_000;

/// The render thread posted the token of `frame` (`super::frame_posted`).
pub(super) fn frame_posted(frame: u64) {
    crate::hoststall::seen(1);
    me(Class::Render);
    REC_START.store(now(), Relaxed);
    REC_FRAME.store(frame, Relaxed);
    values(frame);
    if sampling() {
        sampler::render_thread();
    }
}

/// The submit thread begins `frame` at the origin event.
pub(super) fn submit_begin(frame: u64) {
    me(Class::Submit);
    SUBMIT_FRAME.store(frame, Relaxed);
    values(frame);
}

/// The update thread flipped the frame heaps (a tick's first flip).
pub(super) fn flipped(at: u64) {
    LAST_FLIP.store(at, Relaxed);
}

/// The present of `frame` begins (submit thread): the render side's last
/// quiet stretch ends here, and the threads' cycles are read.
pub(super) fn present_begin(frame: u64) {
    event(now(), None);
    if sampling() {
        sampler::PRESENTED.fetch_max(frame, Relaxed);
    }
    let hz = tsc_hz();
    let mut sums = [0u64; 5];
    for thread in registered() {
        let handle = thread.handle.load(Acquire);
        if handle == 0 {
            continue;
        }
        let mut cycles = 0u64;
        // SAFETY: a thread handle of ours with query rights, kept open.
        if unsafe { QueryThreadCycleTime(handle as *mut c_void, &mut cycles) } == 0 {
            continue;
        }
        let last = thread.cycles.swap(cycles, Relaxed);
        let class = thread.class.load(Relaxed);
        if last == 0 || cycles < last {
            continue;
        }
        if let Some(i) = CPU_CLASSES.iter().position(|c| *c as u8 == class) {
            sums[i] += cycles - last;
        }
    }
    if hz.is_some()
        && let Some(v) = values(frame)
    {
        for (i, sum) in sums.into_iter().enumerate() {
            v[CPU + i].store(sum, Relaxed);
        }
    }
}

/// An event of the render side at `at` (a list call's begin or end, an
/// `ExecuteCommandLists` begin or end, a present's begin); `own`: when the
/// call this ends began. A stretch of [`QUIET_MIN`] since the last event
/// with no call in progress over it is quiet.
fn event(at: u64, own: Option<u64>) {
    let last = LAST_EVENT.load(Relaxed);
    if at < last.saturating_add(THROTTLE) {
        return;
    }
    let prev = LAST_EVENT.fetch_max(at, Relaxed);
    if prev == 0 || at < prev.saturating_add(QUIET_MIN) {
        return;
    }
    let covered = |since: u64| since != 0 && since <= prev + THROTTLE;
    if own.is_some_and(covered) || registered().iter().any(|t| covered(t.in_call.load(Relaxed))) {
        return;
    }
    let start = prev.max(REC_START.load(Relaxed));
    if at < start.saturating_add(QUIET_MIN) {
        return;
    }
    let packed = ((at - start) / 1000).min((1 << 24) - 1) << 40 | (start / 1000) & ((1 << 40) - 1);
    if let Some(v) = values(REC_FRAME.load(Relaxed)) {
        set_max(&v[QUIET], packed);
    }
}

/// A draw or dispatch recorded (`crate::list`).
pub(crate) fn drawn() {
    if !on() {
        return;
    }
    let at = now();
    if let Some(v) = values(REC_FRAME.load(Relaxed)) {
        set_min(&v[REC_FIRST], at);
        set_max(&v[REC_LAST], at);
    }
}

/// The kinds of the layer's calls timed, for the 5 s line's longest.
#[derive(Clone, Copy)]
#[repr(usize)]
pub(crate) enum Kind {
    /// A list call through the draw state (draws, dispatches, binds,
    /// tables, constants, targets, indirect).
    State,
    Reset,
    Close,
    Barrier,
    /// `ExecuteCommandLists` (the submit thread's; not in B's columns).
    Execute,
    /// The layer's ray-tracing answer recorded into the title's list
    /// (`crate::list::with_recording`, from the builder hooks).
    Rt,
}
const KINDS: usize = 6;
const KIND_NAMES: [&str; KINDS] =
    ["list state/draw", "list Reset", "list Close", "barrier", "ExecuteCommandLists", "ray-tracing record (with_recording)"];
/// The longest call of each kind since the last line, ns.
static KIND_LONGEST: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

/// A list call of the layer's being timed ([`rec`]).
pub(crate) struct Rec(Option<(u64, usize, Kind, &'static Thread)>);

/// The title called the layer on the list `list` (`crate::list`): timed
/// until what this returns is dropped.
pub(crate) fn rec(list: *const c_void, kind: Kind) -> Rec {
    crate::hoststall::seen(0);
    if !on() || IN_REC.replace(true) {
        return Rec(None);
    }
    let Some(thread) = me(Class::Recording) else {
        IN_REC.set(false);
        return Rec(None);
    };
    let at = now();
    thread.in_kind.store(kind as u8, Relaxed);
    thread.in_call.store(at, Relaxed);
    thread.open.store(0, Relaxed);
    let (open, last_exit) = OPEN.get();
    if open == list as usize
        && last_exit != 0
        && !matches!(kind, Kind::Reset)
        && let Some(v) = values(REC_FRAME.load(Relaxed))
    {
        let gap = at.saturating_sub(last_exit);
        set_max(&v[IN_TITLE], gap);
        if gap >= STALL_NS {
            let others = registered()
                .iter()
                .filter(|t| !std::ptr::eq(*t, thread))
                .filter(|t| {
                    let since = t.open.load(Relaxed);
                    since != 0 && at.saturating_sub(since) >= STALL_NS
                })
                .count();
            set_max(&v[STALLED], 1 + others as u64);
        }
    }
    event(at, None);
    Rec(Some((at, list as usize, kind, thread)))
}

impl Drop for Rec {
    fn drop(&mut self) {
        let Some((began, list, kind, thread)) = self.0 else { return };
        IN_REC.set(false);
        let at = now();
        thread.in_call.store(0, Relaxed);
        let took = at.saturating_sub(began);
        set_max(&KIND_LONGEST[kind as usize], took);
        if let Some(v) = values(REC_FRAME.load(Relaxed)) {
            set_max(&v[IN_LAYER], took);
            if matches!(kind, Kind::Close) {
                v[LISTS_CLOSED].fetch_add(1, Relaxed);
            }
        }
        event(at, Some(began));
        if matches!(kind, Kind::Close) {
            OPEN.set((0, 0));
        } else {
            OPEN.set((list, at));
            thread.open.store(at, Relaxed);
        }
    }
}

/// An `ExecuteCommandLists` being timed ([`execute`]).
pub(crate) struct Execute(Option<(u64, u64, &'static Thread)>);

/// The title's `ExecuteCommandLists` begins (`crate::framewaits::call`).
pub(crate) fn execute() -> Execute {
    crate::hoststall::seen(2);
    if !on() {
        return Execute(None);
    }
    let Some(thread) = me(Class::Submit) else { return Execute(None) };
    let at = now();
    thread.in_kind.store(Kind::Execute as u8, Relaxed);
    thread.in_call.store(at, Relaxed);
    let frame = SUBMIT_FRAME.load(Relaxed);
    if let Some(v) = values(frame) {
        set_min(&v[ECL_FIRST], at);
    }
    event(at, None);
    Execute(Some((at, frame, thread)))
}

impl Drop for Execute {
    fn drop(&mut self) {
        let Some((began, frame, thread)) = self.0 else { return };
        let at = now();
        thread.in_call.store(0, Relaxed);
        let took = at.saturating_sub(began);
        set_max(&KIND_LONGEST[Kind::Execute as usize], took);
        if let Some(v) = values(frame) {
            set_max(&v[ECL_LAST_END], at);
            v[ECL_IN].fetch_add(took, Relaxed);
            v[ECL_CALLS].fetch_add(1, Relaxed);
        }
        event(at, Some(began));
    }
}

/// A memory call of the title's being timed ([`vm`]).
pub struct Vm(Option<(u64, Option<&'static Thread>)>);

thread_local! {
    /// Inside a timed memory call (nested calls count once: the scattered
    /// mapping's runs).
    static IN_VM: Cell<bool> = const { Cell::new(false) };
}

/// The title's memory call (mapping physical pages, the write-combined
/// heap's commit and decommit) begins: timed until what this returns is
/// dropped, by the calling thread's class, on the render side's frame.
pub fn vm() -> Vm {
    if !on() || IN_VM.replace(true) {
        return Vm(None);
    }
    Vm(Some((now(), me(Class::OtherTitle))))
}

impl Drop for Vm {
    fn drop(&mut self) {
        let Some((began, thread)) = self.0 else { return };
        IN_VM.set(false);
        let took = now().saturating_sub(began);
        let class = thread.map_or(0, |t| t.class.load(Relaxed));
        if let Some(v) = values(REC_FRAME.load(Relaxed)) {
            if class == Class::Render as u8 {
                v[VM_RENDER].fetch_add(took, Relaxed);
                v[VM_RENDER_N].fetch_add(1, Relaxed);
            } else if class == Class::Recording as u8 {
                v[VM_REC].fetch_add(took, Relaxed);
            } else {
                v[VM_OTHER].fetch_add(took, Relaxed);
            }
        }
    }
}

/// The places of `VirtualQuery` timed ([`vq`]): the title's
/// `XMemVirtualQuery` (`larp-hle` xmem) and the layer's own.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Vq {
    Title = 0,
    /// `watch::is_view` (its loop of queries, whole).
    WatchIsView = 1,
    WatchUncommittedEnd = 2,
    WatchAccessible = 3,
    WatchWritable = 4,
    /// `host::read_sparse`, the query only.
    HostReadSparse = 5,
    /// `larp-hle` xmem's fault handler for reserved pages of the pool.
    XmemFault = 6,
}
const VQ_SITES: usize = 7;
const VQ_NAMES: [&str; VQ_SITES] = [
    "XMemVirtualQuery (title)",
    "watch is_view",
    "watch uncommitted_end",
    "watch accessible",
    "watch writable",
    "host read_sparse",
    "xmem fault handler",
];
/// Per site since the start: calls, ns, longest ns (any thread); calls and
/// ns on the render thread.
static VQ_ALL: [[AtomicU64; 5]; VQ_SITES] = [const { [const { AtomicU64::new(0) }; 5] }; VQ_SITES];
/// `larp-loader`'s console-instruction handler's queries by why they were
/// asked ([`LOADER_WHY`]): calls, ns, longest ns; on the render thread
/// calls and ns.
static LOADER_ALL: [[AtomicU64; 5]; 3] = [const { [const { AtomicU64::new(0) }; 5] }; 3];
const LOADER_WHY: [&str; 3] = ["writable region, first ask", "writable region, uses ran out", "next page readable"];
/// Per registered thread (index) and why: queries (the last slot: threads
/// not registered).
static LOADER_BY_THREAD: [[AtomicU64; 3]; THREADS + 1] = [const { [const { AtomicU64::new(0) }; 3] }; THREADS + 1];
/// Queries of 0.1 ms or more whose place could not be noted (the table
/// busy: the handler never waits for it).
static LOADER_PLACES_BUSY: AtomicU64 = AtomicU64::new(0);

/// The loader's queries of 0.1 ms or more by region base: size, calls, ns,
/// longest ns. At most 4,096 places.
fn loader_places() -> &'static std::sync::Mutex<std::collections::HashMap<u64, [u64; 4]>> {
    static PLACES: OnceLock<std::sync::Mutex<std::collections::HashMap<u64, [u64; 4]>>> = OnceLock::new();
    PLACES.get_or_init(Default::default)
}

/// `larp-loader`'s console-instruction handler asked Windows about memory
/// (`why`: 0 a writable region not remembered, 1 one whose uses ran out,
/// 2 the next page's readability), for `ns`; the answer's region. Runs in
/// the faulting thread's exception handler: atomics, a thread-local, and a
/// try-lock only.
pub fn loader_query(why: u8, ns: u64, base: u64, size: u64) {
    if !on() {
        return;
    }
    let why = usize::from(why).min(2);
    let all = &LOADER_ALL[why];
    all[0].fetch_add(1, Relaxed);
    all[1].fetch_add(ns, Relaxed);
    all[2].fetch_max(ns, Relaxed);
    let (index, _) = ME.get();
    let slot = if index != 0 && index != u16::MAX { usize::from(index) - 1 } else { THREADS };
    LOADER_BY_THREAD[slot][why].fetch_add(1, Relaxed);
    if on_render_thread() {
        all[3].fetch_add(1, Relaxed);
        all[4].fetch_add(ns, Relaxed);
        if let Some(v) = values(REC_FRAME.load(Relaxed)) {
            v[LOADER_VQ_CALLS].fetch_add(1, Relaxed);
            v[LOADER_VQ_NS].fetch_add(ns, Relaxed);
        }
    }
    if ns >= 100_000 {
        match loader_places().try_lock() {
            Ok(mut places) => {
                let n = places.len();
                if let Some(p) = places.get_mut(&base) {
                    p[1] += 1;
                    p[2] += ns;
                    p[3] = p[3].max(ns);
                } else if n < 4096 {
                    places.insert(base, [size, 1, ns, ns]);
                }
            }
            Err(_) => {
                LOADER_PLACES_BUSY.fetch_add(1, Relaxed);
            }
        }
    }
}

/// The title's `XMemVirtualQuery` calls of 0.1 ms or more by (region base,
/// caller): region size, calls, ns, longest ns. At most 4,096 places.
fn vq_places() -> std::sync::MutexGuard<'static, std::collections::HashMap<(u64, u64), [u64; 4]>> {
    static PLACES: OnceLock<std::sync::Mutex<std::collections::HashMap<(u64, u64), [u64; 4]>>> = OnceLock::new();
    PLACES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// A `VirtualQuery` being timed ([`vq`]).
pub struct VqTimed(Option<(u64, Vq, u64, u64)>);

impl VqTimed {
    /// The region the query answered (the title's site: base and size).
    pub fn region(&mut self, base: u64, size: u64) {
        if let Some(t) = &mut self.0 {
            t.2 = base;
            t.3 = size;
        }
    }
}

/// A `VirtualQuery` of `site` begins: timed until what this returns is
/// dropped. Does not register the thread (a layer thread stays unseen).
pub fn vq(site: Vq) -> VqTimed {
    if !on() {
        return VqTimed(None);
    }
    VqTimed(Some((now(), site, 0, 0)))
}

/// Whether this thread is the render thread (no registration).
fn on_render_thread() -> bool {
    let (index, _) = ME.get();
    index != 0 && index != u16::MAX && REG[usize::from(index) - 1].class.load(Relaxed) == Class::Render as u8
}

impl Drop for VqTimed {
    fn drop(&mut self) {
        let Some((began, site, base, size)) = self.0 else { return };
        let took = now().saturating_sub(began);
        let all = &VQ_ALL[site as usize];
        all[0].fetch_add(1, Relaxed);
        all[1].fetch_add(took, Relaxed);
        all[2].fetch_max(took, Relaxed);
        if on_render_thread() {
            all[3].fetch_add(1, Relaxed);
            all[4].fetch_add(took, Relaxed);
            if let Some(v) = values(REC_FRAME.load(Relaxed)) {
                v[LAYER_VQ_NS].fetch_add(took, Relaxed);
            }
        }
        if site == Vq::Title && took >= 100_000 {
            // The title's caller: the first return address outside the
            // layer exe (still in the export's frame here).
            let caller = first_outside_ours();
            let mut places = vq_places();
            let n = places.len();
            if let Some(p) = places.get_mut(&(base, caller)) {
                p[1] += 1;
                p[2] += took;
                p[3] = p[3].max(took);
            } else if n < 4096 {
                places.insert((base, caller), [size, 1, took, took]);
            }
        }
    }
}

/// The first return address on this thread's stack outside the layer exe
/// (0: none in 16 frames).
fn first_outside_ours() -> u64 {
    use windows_sys::Win32::System::Diagnostics::Debug::RtlCaptureStackBackTrace;
    let (base, end) = ours();
    let mut frames = [std::ptr::null_mut::<c_void>(); 16];
    // SAFETY: room for the frames asked for.
    let n = unsafe { RtlCaptureStackBackTrace(1, frames.len() as u32, frames.as_mut_ptr(), std::ptr::null_mut()) } as usize;
    frames[..n.min(frames.len())].iter().map(|&f| f as u64).find(|&f| f != 0 && !(base <= f && f < end)).unwrap_or(0)
}

/// The layer exe's range.
fn ours() -> (u64, u64) {
    static OURS: OnceLock<(u64, u64)> = OnceLock::new();
    *OURS.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
        // SAFETY: our own exe's handle and its headers (`e_lfanew` at 0x3c,
        // `SizeOfImage` at 0x50 into the NT headers).
        unsafe {
            let base = GetModuleHandleW(std::ptr::null()) as usize;
            let nt = base + std::ptr::read_unaligned((base + 0x3c) as *const u32) as usize;
            let size = std::ptr::read_unaligned((nt + 0x50) as *const u32) as usize;
            (base as u64, (base + size) as u64)
        }
    })
}

/// `address` as `module+0x...` (`title` for a title image of 64 MB or more,
/// `larp` for the layer exe), for lines.
fn place_name(address: u64) -> String {
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
    };
    if address == 0 {
        return "(unknown)".to_owned();
    }
    let mut module = std::ptr::null_mut();
    // SAFETY: a lookup by address that takes no reference.
    let known = unsafe {
        GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            address as *const u16,
            &mut module,
        )
    } != 0;
    if !known || module.is_null() {
        return format!("{address:#x}");
    }
    let base = module as u64;
    if base == ours().0 {
        return format!("larp+{:#x}", address - base);
    }
    // SAFETY: a mapped image's headers.
    let size = unsafe {
        let nt = base as usize + std::ptr::read_unaligned((base as usize + 0x3c) as *const u32) as usize;
        std::ptr::read_unaligned((nt + 0x50) as *const u32) as u64
    };
    let mut wide = [0u16; 520];
    // SAFETY: a buffer of its length.
    let n = unsafe { GetModuleFileNameW(module, wide.as_mut_ptr(), wide.len() as u32) } as usize;
    let path = String::from_utf16_lossy(&wide[..n.min(wide.len())]);
    let name = path.rsplit(['\\', '/']).next().unwrap_or("").to_owned();
    if name.to_ascii_lowercase().starts_with("larp-image-") && size >= 64 << 20 {
        format!("title+{:#x}", address - base)
    } else {
        format!("{name}+{:#x}", address - base)
    }
}

/// The `VirtualQuery` line (5 s and at exit), since the start.
fn vq_line(at_exit: bool) {
    let sites: Vec<String> = VQ_ALL
        .iter()
        .zip(VQ_NAMES)
        .filter(|(a, _)| a[0].load(Relaxed) != 0)
        .map(|(a, name)| {
            let [n, ns, longest, rn, rns] = a.each_ref().map(|c| c.load(Relaxed));
            format!(
                "{name} {n} calls, {:.1} ms, longest {:.2} ms, on the render thread {rn} calls {:.1} ms",
                ns as f64 / 1e6,
                longest as f64 / 1e6,
                rns as f64 / 1e6
            )
        })
        .collect();
    let loader: Vec<String> = LOADER_ALL
        .iter()
        .zip(LOADER_WHY)
        .filter(|(a, _)| a[0].load(Relaxed) != 0)
        .map(|(a, why)| {
            let [n, ns, longest, rn, rns] = a.each_ref().map(|c| c.load(Relaxed));
            format!(
                "{why} {n} calls, {:.1} ms, longest {:.2} ms, on the render thread {rn} calls {:.1} ms",
                ns as f64 / 1e6,
                longest as f64 / 1e6,
                rns as f64 / 1e6
            )
        })
        .collect();
    if sites.is_empty() && loader.is_empty() {
        return;
    }
    let mut threads: Vec<(usize, [u64; 3])> = LOADER_BY_THREAD
        .iter()
        .enumerate()
        .map(|(i, c)| (i, c.each_ref().map(|c| c.load(Relaxed))))
        .filter(|(_, c)| c.iter().any(|&n| n != 0))
        .collect();
    threads.sort_unstable_by_key(|(_, c)| std::cmp::Reverse(c.iter().sum::<u64>()));
    let threads: Vec<String> = threads
        .iter()
        .take(12)
        .map(|&(i, [first, ran_out, next_page])| {
            let class = if i < THREADS { CLASS_NAMES[usize::from(REG[i].class.load(Relaxed)).min(5)] } else { "not seen" };
            let who = if i < THREADS { format!("thread {i} ({class})") } else { "threads not seen".to_owned() };
            format!("{who}: first ask {first}, uses ran out {ran_out}, next page {next_page}")
        })
        .collect();
    let mut regions: Vec<(u64, [u64; 4])> =
        loader_places().lock().unwrap_or_else(|e| e.into_inner()).iter().map(|(&k, &v)| (k, v)).collect();
    regions.sort_unstable_by_key(|r| std::cmp::Reverse(r.1[2]));
    let regions: Vec<String> = regions
        .iter()
        .take(5)
        .map(|&(base, [size, n, ns, longest])| {
            format!("region {base:#x} size {size:#x}: {n} calls, {:.1} ms, longest {:.2} ms", ns as f64 / 1e6, longest as f64 / 1e6)
        })
        .collect();
    let mut places: Vec<((u64, u64), [u64; 4])> = vq_places().iter().map(|(&k, &v)| (k, v)).collect();
    places.sort_unstable_by_key(|p| std::cmp::Reverse(p.1[2]));
    let top: Vec<String> = places
        .iter()
        .take(5)
        .map(|&((base, caller), [size, n, ns, longest])| {
            format!(
                "region {base:#x} size {size:#x} from {}: {n} calls, {:.1} ms, longest {:.2} ms",
                place_name(caller),
                ns as f64 / 1e6,
                longest as f64 / 1e6
            )
        })
        .collect();
    tracing::info!(
        "Submit split{}: larp-loader console-instruction handler's VirtualQuery since the start: {}; by thread (asks): {}; its queries of 0.1 ms or more, heaviest 5 regions by time: {} (not noted, table busy: {}); other VirtualQuery sites: {}; the title's XMemVirtualQuery of 0.1 ms or more, heaviest 5 by time (region, the title's caller): {}",
        if at_exit { " at exit" } else { "" },
        if loader.is_empty() { "none".to_owned() } else { loader.join("; ") },
        if threads.is_empty() { "none".to_owned() } else { threads.join("; ") },
        if regions.is_empty() { "none".to_owned() } else { regions.join("; ") },
        LOADER_PLACES_BUSY.load(Relaxed),
        if sites.is_empty() { "none".to_owned() } else { sites.join("; ") },
        if top.is_empty() { "none".to_owned() } else { top.join("; ") },
    );
}

/// One of the layer's frame threads starts (`crate::host::frame_thread`).
pub(crate) fn layer_thread() {
    crate::hoststall::seen(6);
    if on() {
        me(Class::Layer);
    }
}

// ----------------------------------------------------------------- waits

/// The title's waits counted by place (`larp-hle` waits module).
#[derive(Clone, Copy)]
#[repr(u8)]
pub enum TitleWait {
    Single = 0,
    SingleEx = 1,
    Multiple = 2,
    CriticalSection = 3,
    SrwExclusive = 4,
}
const WAIT_NAMES: [&str; 5] =
    ["WaitForSingleObject", "WaitForSingleObjectEx", "WaitForMultipleObjects", "EnterCriticalSection", "AcquireSRWLockExclusive"];

/// A place of a wait: key (place plus one in bits 0-31, the wait's kind in
/// 32-39, the waiting thread's class in 40-47; 0: free), since the last
/// line: waits, ns, longest ns, of them with a list open on a recording or
/// render thread; since the start: waits, ns, longest, with a list open.
struct Place {
    key: AtomicU64,
    now: [AtomicU64; 4],
    all: [AtomicU64; 4],
}

const PLACES: usize = 256;
static PLACES_SEEN: [Place; PLACES + 1] =
    [const { Place { key: AtomicU64::new(0), now: [const { AtomicU64::new(0) }; 4], all: [const { AtomicU64::new(0) }; 4] } }; PLACES + 1];

fn place(key: u64) -> &'static Place {
    for place in &PLACES_SEEN[..PLACES] {
        let at = match place.key.load(Relaxed) {
            0 => place.key.compare_exchange(0, key, Relaxed, Relaxed).err().unwrap_or(key),
            at => at,
        };
        if at == key {
            return place;
        }
    }
    &PLACES_SEEN[PLACES]
}

/// A thread of the title's called a hooked wait or `Sleep`: seen as one.
pub(crate) fn title_thread_seen() {
    if on() {
        me(Class::OtherTitle);
    }
}

/// The title waits (`kind`, from `at`: the return address's offset in its
/// image, 0 below it); `wait` makes the call. Only with [`on`].
pub(crate) fn title_wait<R>(at: usize, kind: TitleWait, wait: impl FnOnce() -> R) -> R {
    let thread = me(Class::OtherTitle);
    let began = Instant::now();
    let result = wait();
    let took = began.elapsed().as_nanos() as u64;
    if took >= WAIT_MIN {
        let class = thread.map_or(0, |t| t.class.load(Relaxed));
        let render_side = class == Class::Recording as u8 || class == Class::Render as u8;
        let in_list = render_side && OPEN.get().0 != 0;
        // (A place 4 GB or more past the image's base is outside it.)
        let spot = if at < 0xFFFF_FFF0 { at as u64 + 1 } else { 1 };
        let key = spot | (kind as u64) << 32 | u64::from(class) << 40;
        let p = place(key);
        for sums in [&p.now, &p.all] {
            sums[0].fetch_add(1, Relaxed);
            sums[1].fetch_add(took, Relaxed);
            sums[2].fetch_max(took, Relaxed);
            sums[3].fetch_add(u64::from(in_list), Relaxed);
        }
        if in_list && let Some(v) = values(REC_FRAME.load(Relaxed)) {
            v[WAIT_NS].fetch_add(took, Relaxed);
            set_max(&v[WAIT_TOP], (took / 1000).min(u64::from(u32::MAX)) << 32 | spot);
        }
    }
    result
}

/// The census's entries, heaviest first, taken from `now` (emptied) or
/// `all`.
fn census(all: bool) -> Vec<(u64, [u64; 4])> {
    let mut places: Vec<(u64, [u64; 4])> = PLACES_SEEN
        .iter()
        .filter_map(|p| {
            let sums = if all { p.all.each_ref().map(|c| c.load(Relaxed)) } else { p.now.each_ref().map(|c| c.swap(0, Relaxed)) };
            (sums[0] > 0).then(|| (p.key.load(Relaxed), sums))
        })
        .collect();
    places.sort_by_key(|p| std::cmp::Reverse(p.1[1]));
    places
}

fn describe(places: &[(u64, [u64; 4])], render_side: bool) -> String {
    let named: Vec<String> = places
        .iter()
        .filter(|(key, _)| {
            let class = (key >> 40) as u8;
            !render_side || class == Class::Recording as u8 || class == Class::Render as u8
        })
        .take(12)
        .map(|&(key, [n, ns, longest, in_list])| {
            let spot = key & 0xFFFF_FFFF;
            let at = match spot {
                0 => "further places".to_owned(),
                1 => "outside the title's image".to_owned(),
                s => format!("+{:#x}", s - 1),
            };
            let kind = WAIT_NAMES.get(((key >> 32) & 0xFF) as usize).copied().unwrap_or("?");
            let class = CLASS_NAMES.get((key >> 40) as usize).copied().unwrap_or("?");
            format!(
                "{at} {kind} ({class}) {n} waits, {:.1} ms, longest {:.2}, with a list open {in_list}",
                ns as f64 / 1e6,
                longest as f64 / 1e6
            )
        })
        .collect();
    if named.is_empty() { "none".to_owned() } else { named.join("; ") }
}

fn at_exit() {
    // First: the sampler stopped and the render thread surely running (a
    // thread left suspended may hold the allocator this summary needs).
    if sampling() {
        sampler::stop_and_print();
    }
    vq_line(true);
    let places = census(true);
    tracing::info!(
        "LARP_SUBMIT_SPLIT: summary at exit: the title's waits of 1 ms or more by place (return address, kind, thread class), heaviest \
         of {} places by total ms: {}; on the render side (recording and render threads): {}",
        places.len(),
        describe(&places, false),
        describe(&places, true),
    );
}

// ---------------------------------------------------------------- reading

/// The frame `frame`'s columns ([`NAMES`]) against its origin event at
/// `origin` (stage stamps' ns, 0: none), NaN where there is nothing; and the
/// place of its longest wait (offset plus one, 0: none).
pub(super) fn columns(frame: u64, origin: u64) -> ([f32; COLUMNS], u32) {
    let mut out = [f32::NAN; COLUMNS];
    let Some(v) = peek(frame) else { return (out, 0) };
    let a: [u64; VALUES] = std::array::from_fn(|i| v[i].load(Relaxed));
    let ms = |ns: u64| ns as f64 as f32 / 1e6;
    let since_origin =
        |at: u64| if at != 0 && origin != 0 { (at as i64 - origin as i64) as f64 as f32 / 1e6 } else { f32::NAN };
    out[0] = since_origin(a[REC_FIRST]);
    out[1] = since_origin(a[REC_LAST]);
    out[2] = since_origin(a[ECL_FIRST]);
    out[3] = since_origin(a[ECL_LAST_END]);
    out[4] = ms(a[ECL_IN]);
    let (quiet, quiet_start) = ((a[QUIET] >> 40) * 1000, (a[QUIET] & ((1 << 40) - 1)) * 1000);
    out[5] = ms(quiet);
    if quiet != 0 {
        out[6] = since_origin(quiet_start);
        // The flip after the origin event is the next frame's: on a frame
        // presented after it (a late one) it is known here.
        let flip = LAST_FLIP.load(Relaxed);
        if flip > origin && origin != 0 {
            out[7] = (flip as i64 - (quiet_start + quiet) as i64) as f64 as f32 / 1e6;
        }
    }
    out[8] = ms(a[IN_LAYER]);
    out[9] = ms(a[IN_TITLE]);
    out[10] = a[STALLED] as f32;
    if let Some(hz) = tsc_hz() {
        let cpu: [u64; 5] = std::array::from_fn(|i| a[CPU + i]);
        if cpu.iter().any(|&c| c != 0) {
            for (i, c) in cpu.into_iter().enumerate() {
                out[11 + i] = (c as f64 / hz * 1000.0) as f32;
            }
        }
    }
    out[16] = ms(a[WAIT_NS]);
    out[17] = a[LISTS_CLOSED] as f32;
    out[18] = a[ECL_CALLS] as f32;
    out[19] = ms(a[VM_RENDER]);
    out[20] = a[VM_RENDER_N] as f32;
    out[21] = ms(a[VM_REC]);
    out[22] = ms(a[VM_OTHER]);
    out[23] = a[LOADER_VQ_CALLS] as f32;
    out[24] = ms(a[LOADER_VQ_NS]);
    out[25] = ms(a[LAYER_VQ_NS]);
    (out, (a[WAIT_TOP] & 0xFFFF_FFFF) as u32)
}

/// A frame of the 5 s window: its columns, its interval's excess over the
/// running median if late, its interval, its longest wait's place.
pub(super) struct Seen<'a> {
    pub(super) values: &'a [f32],
    pub(super) late: Option<f32>,
    pub(super) interval: f32,
    pub(super) wait_at: u32,
}

/// The 5 s INFO line: for the late frames, the mean of each column against
/// its median over the window, and a hint of the cause; the census of the
/// title's waits since the last line; the longest layer call by kind.
pub(super) fn line(frames: &[Seen]) {
    let median = |mut v: Vec<f32>| {
        if v.is_empty() {
            return f32::NAN;
        }
        v.sort_unstable_by(f32::total_cmp);
        v[v.len() / 2]
    };
    let mean = |v: Vec<f32>| if v.is_empty() { f32::NAN } else { v.iter().sum::<f32>() / v.len() as f32 };
    let late: Vec<&Seen> = frames.iter().filter(|f| f.late.is_some()).collect();
    let medians: [f32; COLUMNS] =
        std::array::from_fn(|i| median(frames.iter().map(|f| f.values[i]).filter(|v| v.is_finite()).collect()));
    let means: [f32; COLUMNS] =
        std::array::from_fn(|i| mean(late.iter().map(|f| f.values[i]).filter(|v| v.is_finite()).collect()));
    let excess = mean(late.iter().filter_map(|f| f.late).collect());
    let ratio = mean(late.iter().map(|f| f.interval).collect()) / median(frames.iter().map(|f| f.interval).collect());
    let mut held = String::new();
    for (i, name) in NAMES.iter().enumerate() {
        held.push_str(&format!("{name} {:.2}/{:.2}, ", means[i], medians[i]));
    }
    // A class's CPU is up when its late mean is over what the longer
    // interval alone gives, by 5 ms (or a tenth) more.
    let up = |i: usize| {
        let (m, d) = (means[11 + i], medians[11 + i]);
        m.is_finite() && d.is_finite() && m > d * ratio.max(1.0) + (0.1 * d).max(5.0)
    };
    let classes_up: Vec<&str> = (0..5).filter(|&i| up(i)).map(|i| NAMES[11 + i]).collect();
    let quiet_big = means[5] - medians[5].max(0.0) >= 0.5 * excess;
    let layer_long = means[8] - medians[8] >= 0.5 * excess;
    let hint = if late.is_empty() {
        "-"
    } else if up(0) || layer_long {
        "recorder busy"
    } else if quiet_big && (up(3) || up(4)) {
        "quiet gap, other class CPU up"
    } else if quiet_big {
        "quiet gap, all flat"
    } else {
        "no quiet gap"
    };
    let mut places: Vec<(u32, u32)> = Vec::new();
    for f in late.iter().filter(|f| f.wait_at != 0) {
        match places.iter_mut().find(|p| p.0 == f.wait_at) {
            Some(p) => p.1 += 1,
            None => places.push((f.wait_at, 1)),
        }
    }
    places.sort_by_key(|p| std::cmp::Reverse(p.1));
    let late_places: Vec<String> = places
        .iter()
        .take(6)
        .map(|&(at, n)| if at == 1 { format!("outside the title's image x{n}") } else { format!("+{:#x} x{n}", at - 1) })
        .collect();
    let longest: Vec<String> = KIND_LONGEST
        .iter()
        .zip(KIND_NAMES)
        .map(|(c, name)| format!("{name} {:.2}", c.swap(0, Relaxed) as f64 / 1e6))
        .collect();
    let mut counts = [0usize; 6];
    for t in registered() {
        counts[usize::from(t.class.load(Relaxed)).min(5)] += 1;
    }
    tracing::info!(
        "Submit split (LARP_SUBMIT_SPLIT) over {} frames: late frames {} ({:+.2} ms on average, interval {:.2}x the median); \
         their mean / the 5 s median (ms; rec_stalled threads): {}hint: {}{}; classes up: {}; late frames with a wait of 1 ms or more \
         inside a list on the render side: {} ({}); longest layer call by kind (ms): {}; threads seen: recording {}, render {}, submit {}, \
         other title {}, layer {}{}",
        frames.len(),
        late.len(),
        excess,
        ratio,
        held,
        hint,
        if hint == "no quiet gap" { " (slowed, or the tail after rec_last)" } else { "" },
        if classes_up.is_empty() { "none".to_owned() } else { classes_up.join(", ") },
        late.iter().filter(|f| f.wait_at != 0).count(),
        if late_places.is_empty() { "-".to_owned() } else { late_places.join(", ") },
        longest.join(", "),
        counts[Class::Recording as usize],
        counts[Class::Render as usize],
        counts[Class::Submit as usize],
        counts[Class::OtherTitle as usize],
        counts[Class::Layer as usize],
        match NOT_SEEN.load(Relaxed) {
            0 => String::new(),
            n => format!(", {n} more not seen (table full)"),
        },
    );
    vq_line(false);
    let places = census(false);
    if !places.is_empty() {
        tracing::info!(
            "Submit split: the title's waits of 1 ms or more since the last line by place (return address, kind, thread class), heaviest \
             of {} by total ms: {}; on the render side: {}",
            places.len(),
            describe(&places, false),
            describe(&places, true),
        );
    }
}

/// The verdict of `frame`'s row (`super::stages_at_present`: late when its
/// interval is [`super::LATE_MS`] or more over the running median): the
/// sampler files the frame's samples by it.
pub(super) fn verdict(frame: u64, late: bool) {
    if sampling() && frame != 0 {
        sampler::VERDICT[frame as usize % RING].store(frame << 1 | u64::from(late), Release);
    }
}

// ---------------------------------------------------------------- sampler

/// `LARP_SUBMIT_SPLIT=sample`: what the title's threads run where the split
/// cannot see. One thread, `larp-split-sampler`, wakes every [`PERIOD_US`]
/// on a high-resolution waitable timer and takes two kinds of sample:
///
/// - the render thread while the render side is quiet (no layer list call
///   on any thread for 1 ms or more, none in progress, the frame's present
///   not begun); filed by the frame's verdict (late or normal) once its row
///   is made ([`verdict`]);
/// - any recording or render thread 2 ms or more inside one timed layer
///   call ([`Thread::in_call`]), at most [`LONG_PER_WAKE`] a wake; filed at
///   once by the call's kind, with the thread's running share between two
///   samples of the same call (its cycle counter against the clock).
///
/// A sample suspends the thread, reads its context (`CONTEXT_CONTROL`:
/// `Rip`, `Rsp`) and copies up to [`SCAN`] stack words from `Rsp` up
/// (within the thread's committed stack, from its TEB), and resumes it.
/// Between suspend and resume: `GetThreadContext`, `GetExitCodeThread`,
/// plain loads and atomics; no allocation, lock or log (the suspended thread
/// may hold the allocator or a logging lock). With the thread running, the
/// first [`KEEP`] words that fall inside a title image or the layer exe are
/// kept: a leaf in a system module still names the title or layer function
/// above it. Tables, module names and lines are made with no thread
/// suspended.
mod sampler {
    use std::collections::HashMap;
    use std::ffi::c_void;
    use std::sync::{Mutex, OnceLock};
    use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering::{AcqRel, Acquire, Relaxed, Release}};
    use std::time::{Duration, Instant};

    use windows_sys::Win32::Foundation::{CloseHandle, HMODULE};
    use windows_sys::Win32::System::Diagnostics::Debug::{CONTEXT, CONTEXT_CONTROL_AMD64, GetThreadContext};
    use windows_sys::Win32::System::LibraryLoader::{
        GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS, GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT, GetModuleFileNameW, GetModuleHandleExW,
        GetModuleHandleW,
    };
    use windows_sys::Win32::System::Memory::{MEM_COMMIT, MEMORY_BASIC_INFORMATION, VirtualQuery};
    use windows_sys::Win32::System::ProcessStatus::K32EnumProcessModules;
    use windows_sys::Win32::System::Threading::{
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentThread, GetCurrentThreadId,
        GetExitCodeThread, OpenThread, ResumeThread, SetThreadPriority, SetWaitableTimer, SuspendThread, THREAD_GET_CONTEXT,
        THREAD_PRIORITY_TIME_CRITICAL, THREAD_QUERY_INFORMATION, THREAD_SUSPEND_RESUME, TIMER_ALL_ACCESS, WaitForSingleObject,
    };

    use super::{Class, KIND_NAMES, KINDS, QUIET_MIN, RING, THREADS};

    /// The sampler's period.
    pub(super) const PERIOD_US: u64 = 250;
    /// The tables' line, and at exit.
    pub(super) const PRINT_S: u64 = 60;
    /// Render-thread samples a frame holds at most (a 64 ms stretch).
    const PER_FRAME: usize = 256;
    /// Stack words copied per sample, and kept (title or layer code).
    const SCAN: usize = 64;
    const KEEP: usize = 8;
    /// A layer call this long is sampled (second target).
    pub(super) const LONG_NS: u64 = 2_000_000;
    /// Threads in long calls sampled per wake at most.
    pub(super) const LONG_PER_WAKE: usize = 4;
    /// A wake this late (past its due time) is an overrun.
    const OVERRUN: Duration = Duration::from_millis(1);
    /// Places printed per list.
    const TOP: usize = 20;
    /// `STILL_ACTIVE`.
    const STILL_ACTIVE: u32 = 259;

    /// The render thread: its id (0: none yet) and a handle with suspend,
    /// context and query rights.
    static TID: AtomicU32 = AtomicU32::new(0);
    static HANDLE: AtomicUsize = AtomicUsize::new(0);
    /// Frames posted by another thread than the first render thread.
    static MOVED: AtomicU64 = AtomicU64::new(0);
    /// The highest frame whose present began ([`super::present_begin`]).
    pub(super) static PRESENTED: AtomicU64 = AtomicU64::new(0);
    /// Each frame's verdict by its ring slot: `frame << 1 | late`.
    pub(super) static VERDICT: [AtomicU64; RING] = [const { AtomicU64::new(0) }; RING];

    /// The handle of the thread the sampler holds suspended (0: none):
    /// whoever takes it resumes the thread, once (the sampler, or the exit).
    static SUSPENDED: AtomicUsize = AtomicUsize::new(0);
    static STOP: AtomicBool = AtomicBool::new(false);
    static RUNNING: AtomicBool = AtomicBool::new(false);

    // Health (must-be-zero: SUSPENDS - RESUMES, RESUME_FAILED).
    static SUSPENDS: AtomicU64 = AtomicU64::new(0);
    static RESUMES: AtomicU64 = AtomicU64::new(0);
    static SUSPEND_FAILED: AtomicU64 = AtomicU64::new(0);
    static RESUME_FAILED: AtomicU64 = AtomicU64::new(0);
    static CONTEXT_FAILED: AtomicU64 = AtomicU64::new(0);
    /// Stack not read: `Rsp` outside the committed stack or misaligned, or
    /// the thread gone.
    static STACK_SKIPPED: AtomicU64 = AtomicU64::new(0);
    static OVERRUNS: AtomicU64 = AtomicU64::new(0);
    static WAKES: AtomicU64 = AtomicU64::new(0);
    /// The longest suspend-to-resume, measured around it (µs).
    static LONGEST_US: AtomicU64 = AtomicU64::new(0);
    /// Suspend-to-resume windows of 1 ms or more.
    static SLOW_WINDOWS: AtomicU64 = AtomicU64::new(0);
    /// Frames whose samples lost their verdict (the ring went round) and
    /// samples dropped at a full frame buffer.
    static UNFILED: AtomicU64 = AtomicU64::new(0);
    static FULL: AtomicU64 = AtomicU64::new(0);
    static RESUMED_AT_EXIT: AtomicU64 = AtomicU64::new(0);
    /// Long calls seen with no handle to sample them by.
    static LONG_NO_HANDLE: AtomicU64 = AtomicU64::new(0);
    /// The wait used: 1 high-resolution timer, 2 `thread::sleep`.
    static WAIT_KIND: AtomicU32 = AtomicU32::new(0);

    /// The calling thread's handle with suspend, context and query rights
    /// (0: refused) and its TEB.
    pub(super) fn this_thread() -> (usize, usize) {
        // SAFETY: plain calls; a null handle is kept as none.
        let handle =
            unsafe { OpenThread(THREAD_SUSPEND_RESUME | THREAD_GET_CONTEXT | THREAD_QUERY_INFORMATION, 0, GetCurrentThreadId()) };
        let teb: usize;
        // SAFETY: reads this thread's TEB address (`NT_TIB.Self`).
        unsafe { std::arch::asm!("mov {}, gs:[0x30]", out(reg) teb, options(nostack, readonly, preserves_flags)) };
        (handle as usize, teb)
    }

    /// The render thread posted a frame ([`super::frame_posted`]): the
    /// first time, its handle is kept and the sampler starts.
    pub(super) fn render_thread() {
        // SAFETY: plain call.
        let me = unsafe { GetCurrentThreadId() };
        match TID.compare_exchange(0, me, Relaxed, Relaxed) {
            Ok(_) => {}
            Err(first) => {
                if first != me {
                    MOVED.fetch_add(1, Relaxed);
                }
                return;
            }
        }
        let (handle, teb) = this_thread();
        if handle == 0 {
            tracing::warn!(error = %std::io::Error::last_os_error(), "LARP_SUBMIT_SPLIT=sample: the render thread could not be opened; no sampler");
            return;
        }
        HANDLE.store(handle, Release);
        RUNNING.store(true, Release);
        let spawned = std::thread::Builder::new().name("larp-split-sampler".into()).spawn(move || {
            run(handle, teb);
            RUNNING.store(false, Release);
        });
        match spawned {
            Ok(_) => tracing::info!(thread = me, "LARP_SUBMIT_SPLIT=sample: the render thread is sampled from now on"),
            Err(e) => {
                RUNNING.store(false, Release);
                tracing::warn!(error = %e, "LARP_SUBMIT_SPLIT=sample: the sampler thread could not start");
            }
        }
    }

    /// The frame of an open quiet stretch at `now` (stage stamps' ns), if
    /// any: the render side's frame, its present not begun, no layer list
    /// call or `ExecuteCommandLists` for [`QUIET_MIN`] and none in progress.
    fn quiet(now: u64) -> Option<u64> {
        let frame = super::REC_FRAME.load(Relaxed);
        if frame == 0 || PRESENTED.load(Relaxed) >= frame {
            return None;
        }
        let start = super::LAST_EVENT.load(Relaxed).max(super::REC_START.load(Relaxed));
        if start == 0 || now < start.saturating_add(QUIET_MIN) {
            return None;
        }
        if super::registered().iter().any(|t| t.in_call.load(Relaxed) != 0) {
            return None;
        }
        Some(frame)
    }

    /// A 16-aligned `CONTEXT` (the x64 call needs it).
    #[repr(C, align(16))]
    struct Context(CONTEXT);

    /// Stack words copied from a suspended thread.
    struct Stack {
        words: [u64; SCAN],
        n: usize,
    }

    /// One sample of the thread `handle` (TEB `teb`): its `Rip`, and its
    /// stack words into `stack`. Nothing between suspend and resume
    /// allocates, locks or logs.
    fn sample(handle: usize, teb: usize, context: &mut Context, stack: &mut Stack) -> Option<u64> {
        stack.n = 0;
        let thread = handle as *mut c_void;
        let before = Instant::now();
        // SAFETY: our handle with suspend rights.
        if unsafe { SuspendThread(thread) } == u32::MAX {
            // Not suspended: never resumed for it.
            SUSPEND_FAILED.fetch_add(1, Relaxed);
            return None;
        }
        SUSPENDED.store(handle, Release);
        SUSPENDS.fetch_add(1, Relaxed);
        context.0.ContextFlags = CONTEXT_CONTROL_AMD64;
        // SAFETY: a suspended thread of ours with context rights; an
        // aligned CONTEXT.
        let got = unsafe { GetThreadContext(thread, &mut context.0) } != 0;
        let mut out = None;
        if got {
            let (rip, rsp) = (context.0.Rip, context.0.Rsp);
            let mut code = 0u32;
            // A suspended live thread's TEB and its committed stack (TEB
            // `StackBase` at +8, `StackLimit` at +0x10) are mapped.
            // SAFETY: plain call.
            let alive = unsafe { GetExitCodeThread(thread, &mut code) } != 0 && code == STILL_ACTIVE;
            if alive && teb != 0 {
                // SAFETY: the thread's TEB while it lives.
                let (base, limit) =
                    unsafe { (std::ptr::read_volatile((teb + 8) as *const u64), std::ptr::read_volatile((teb + 0x10) as *const u64)) };
                if rsp % 8 == 0 && rsp >= limit && rsp.saturating_add(8) <= base {
                    let n = (((base - rsp) / 8) as usize).min(SCAN);
                    for (i, word) in stack.words[..n].iter_mut().enumerate() {
                        // SAFETY: within the thread's committed stack.
                        *word = unsafe { std::ptr::read_volatile((rsp as *const u64).add(i)) };
                    }
                    stack.n = n;
                } else {
                    STACK_SKIPPED.fetch_add(1, Relaxed);
                }
            } else {
                STACK_SKIPPED.fetch_add(1, Relaxed);
            }
            out = Some(rip);
        } else {
            CONTEXT_FAILED.fetch_add(1, Relaxed);
        }
        resume_marked();
        let took = before.elapsed().as_micros() as u64;
        LONGEST_US.fetch_max(took, Relaxed);
        if took >= 1000 {
            SLOW_WINDOWS.fetch_add(1, Relaxed);
        }
        out
    }

    /// Resumes the thread marked suspended, if any (once: the mark is taken
    /// first).
    fn resume_marked() -> bool {
        let handle = SUSPENDED.swap(0, AcqRel);
        if handle == 0 {
            return false;
        }
        for _ in 0..3 {
            // SAFETY: our handle with suspend rights; this resume matches
            // one successful suspend.
            if unsafe { ResumeThread(handle as *mut c_void) } != u32::MAX {
                RESUMES.fetch_add(1, Relaxed);
                return true;
            }
            RESUME_FAILED.fetch_add(1, Relaxed);
        }
        // The thread may stay suspended: stop sampling.
        STOP.store(true, Relaxed);
        false
    }

    /// A sample as filed: `Rip`, the word at `Rsp` (0: not read), the first
    /// [`KEEP`] stack words inside a title image or the layer exe (0: none).
    #[derive(Clone, Copy, Default)]
    struct Sample {
        rip: u64,
        top: u64,
        code: [u64; KEEP],
    }

    /// A frame's render-thread samples, until its verdict.
    struct Buffer {
        frame: u64,
        n: usize,
        samples: Box<[Sample; PER_FRAME]>,
    }

    /// Per registered thread: the long call last sampled (its start), the
    /// thread's cycles and the clock then (ns).
    #[derive(Clone, Copy, Default)]
    struct Seen {
        call: u64,
        cycles: u64,
        at: u64,
    }

    fn run(handle: usize, teb: usize) {
        // Time critical: a suspend window must not be pre-empted (flight Z1,
        // above normal: one window of 25.6 ms). The thread sleeps between
        // wakes, so it takes little.
        // SAFETY: this thread's pseudo handle.
        unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) };
        // SAFETY: an unnamed timer, no attributes.
        let timer = unsafe { CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS) };
        WAIT_KIND.store(if timer.is_null() { 2 } else { 1 }, Relaxed);
        let mut buffers: Vec<Buffer> =
            (0..RING).map(|_| Buffer { frame: 0, n: 0, samples: Box::new([Sample::default(); PER_FRAME]) }).collect();
        // SAFETY: CONTEXT is plain data; zero is a valid value.
        let mut context = Context(unsafe { std::mem::zeroed() });
        let mut stack = Stack { words: [0; SCAN], n: 0 };
        let mut seen = vec![Seen::default(); THREADS];
        let mut modules = Modules::default();
        modules.enumerate();
        let mut next_print = Instant::now() + Duration::from_secs(PRINT_S);
        let mut due = Instant::now();
        let mut turn = 0usize;
        while !STOP.load(Relaxed) {
            if timer.is_null() {
                std::thread::sleep(Duration::from_micros(PERIOD_US));
            } else {
                // Relative, in 100 ns units.
                let when = -((PERIOD_US * 10) as i64);
                // SAFETY: our timer; no completion routine.
                unsafe {
                    SetWaitableTimer(timer, &when, 0, None, std::ptr::null(), 0);
                    WaitForSingleObject(timer, 50);
                }
            }
            let woke = Instant::now();
            WAKES.fetch_add(1, Relaxed);
            if woke > due + OVERRUN {
                OVERRUNS.fetch_add(1, Relaxed);
            }
            due = woke + Duration::from_micros(PERIOD_US);
            let now = super::now();
            // First target: the render thread in a quiet stretch.
            if let Some(frame) = quiet(now) {
                let buffer = &mut buffers[frame as usize % RING];
                if buffer.frame != frame {
                    if buffer.n != 0 {
                        UNFILED.fetch_add(1, Relaxed);
                    }
                    buffer.frame = frame;
                    buffer.n = 0;
                }
                if buffer.n >= PER_FRAME {
                    FULL.fetch_add(1, Relaxed);
                } else if let Some(rip) = sample(handle, teb, &mut context, &mut stack) {
                    buffer.samples[buffer.n] = modules.filed(rip, &stack);
                    buffer.n += 1;
                }
            } else {
                // Second target: threads long in one layer call.
                turn = long_calls(now, turn, &mut seen, &mut context, &mut stack, &mut modules);
            }
            file(&mut buffers, &mut modules);
            if woke >= next_print {
                next_print = woke + Duration::from_secs(PRINT_S);
                modules.enumerate();
                print(&mut modules, false);
            }
        }
        if !timer.is_null() {
            // SAFETY: our timer.
            unsafe { CloseHandle(timer) };
        }
        *PARKED.lock().unwrap_or_else(|e| e.into_inner()) = Some(modules);
    }

    /// Samples up to [`LONG_PER_WAKE`] recording or render threads that are
    /// [`LONG_NS`] or more inside one layer call, from `turn` on (round
    /// robin); the next turn.
    fn long_calls(now: u64, turn: usize, seen: &mut [Seen], context: &mut Context, stack: &mut Stack, modules: &mut Modules) -> usize {
        let threads = super::registered();
        if threads.is_empty() {
            return 0;
        }
        let hz = super::tsc_hz();
        let mut taken = 0;
        let mut next = turn;
        for step in 0..threads.len() {
            let i = (turn + step) % threads.len();
            let t = &threads[i];
            let call = t.in_call.load(Relaxed);
            let class = t.class.load(Relaxed);
            if call == 0 || now < call.saturating_add(LONG_NS) || (class != Class::Recording as u8 && class != Class::Render as u8) {
                continue;
            }
            let target = t.target.load(Acquire);
            if target == 0 {
                LONG_NO_HANDLE.fetch_add(1, Relaxed);
                continue;
            }
            let kind = t.in_kind.load(Relaxed);
            // The running share since this call's last sample (cycles at the
            // TSC rate against the clock); read with the thread running.
            let mut cycles = 0u64;
            // SAFETY: our handle with query rights.
            let read = unsafe { super::QueryThreadCycleTime(target as *mut c_void, &mut cycles) } != 0;
            let at = super::now();
            let last = seen[i];
            let share = match hz {
                Some(hz) if read && last.call == call && at > last.at && cycles >= last.cycles => {
                    Some(((cycles - last.cycles) as f64 / hz) / ((at - last.at) as f64 / 1e9))
                }
                _ => None,
            };
            seen[i] = Seen { call, cycles: if read { cycles } else { 0 }, at };
            if let Some(rip) = sample(target, t.teb.load(Relaxed), context, stack) {
                // The call may have ended meanwhile: filed all the same (the
                // place shows it).
                let s = modules.filed(rip, stack);
                let system = modules.of(rip as usize).map(|m| m.kind) == Some(Kind::System);
                let mut tables = tables();
                let long = &mut tables.long[usize::from(kind).min(KINDS - 1)];
                long.samples += 1;
                if let Some(share) = share {
                    long.share_sum += share.min(1.0);
                    long.share_n += 1;
                }
                *long.exact.entry(rip).or_default() += 1;
                if system {
                    *long.callers.entry(s.top).or_default() += 1;
                    *long.system_by_code.entry((rip, s.code[0])).or_default() += 1;
                }
                count_code(&s, modules, &mut long.first_title, &mut long.first_layer);
            }
            next = i + 1;
            taken += 1;
            if taken >= LONG_PER_WAKE {
                break;
            }
        }
        next
    }

    /// The sampler's module cache, handed over at its end for the exit's
    /// line.
    static PARKED: Mutex<Option<Modules>> = Mutex::new(None);

    /// Files each buffered frame whose verdict has come.
    fn file(buffers: &mut [Buffer], modules: &mut Modules) {
        for buffer in buffers.iter_mut().filter(|b| b.n != 0) {
            let held = VERDICT[buffer.frame as usize % RING].load(Acquire);
            let (frame, late) = (held >> 1, held & 1 == 1);
            if frame < buffer.frame {
                continue;
            }
            if frame > buffer.frame {
                UNFILED.fetch_add(1, Relaxed);
            } else {
                let mut tables = tables();
                let table = if late { &mut tables.late } else { &mut tables.normal };
                table.frames += 1;
                for s in &buffer.samples[..buffer.n] {
                    table.samples += 1;
                    *table.exact.entry(s.rip).or_default() += 1;
                    let kind = modules.of(s.rip as usize).map(|m| m.kind);
                    if kind == Some(Kind::System) {
                        table.system += 1;
                        *table.callers.entry(s.top).or_default() += 1;
                        *table.system_by_code.entry((s.rip, s.code[0])).or_default() += 1;
                    } else {
                        *table.pages.entry(s.rip & !0xFFF).or_default() += 1;
                    }
                    count_code(s, modules, &mut table.first_title, &mut table.first_layer);
                }
            }
            buffer.n = 0;
        }
    }

    /// Counts a sample's first title-image and first layer-exe stack word
    /// (0: none).
    fn count_code(s: &Sample, modules: &Modules, first_title: &mut HashMap<u64, u64>, first_layer: &mut HashMap<u64, u64>) {
        let first = |want: Kind| s.code.iter().copied().find(|&w| w != 0 && modules.code_kind(w) == Some(want)).unwrap_or(0);
        *first_title.entry(first(Kind::Title)).or_default() += 1;
        *first_layer.entry(first(Kind::Layer)).or_default() += 1;
    }

    #[derive(Default)]
    struct Table {
        samples: u64,
        frames: u64,
        /// Samples in ntdll, kernel32, kernelbase, win32u.
        system: u64,
        /// By `Rip`.
        exact: HashMap<u64, u64>,
        /// By `Rip`'s 4 KiB page (all but the system modules).
        pages: HashMap<u64, u64>,
        /// The system-module samples by the word at `Rsp` (a leaf's return
        /// address; 0: not read).
        callers: HashMap<u64, u64>,
        /// By the first stack word in a title image / in the layer exe (0:
        /// none among the words kept).
        first_title: HashMap<u64, u64>,
        first_layer: HashMap<u64, u64>,
        /// The system-module samples by (`Rip`, the first stack word in a
        /// title image or the layer exe): each system call with the code
        /// that made it.
        system_by_code: HashMap<(u64, u64), u64>,
    }

    /// Long-call samples of one call kind.
    #[derive(Default)]
    struct Long {
        samples: u64,
        /// Running share between two samples of the same call: sum, count.
        share_sum: f64,
        share_n: u64,
        exact: HashMap<u64, u64>,
        callers: HashMap<u64, u64>,
        first_title: HashMap<u64, u64>,
        first_layer: HashMap<u64, u64>,
        system_by_code: HashMap<(u64, u64), u64>,
    }

    #[derive(Default)]
    struct Tables {
        late: Table,
        normal: Table,
        long: [Long; KINDS],
    }

    /// Locked only with no thread suspended (filing, lines).
    fn tables() -> std::sync::MutexGuard<'static, Tables> {
        static TABLES: OnceLock<Mutex<Tables>> = OnceLock::new();
        TABLES.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Kind {
        /// A title image (the loader's `larp-image-*` copies).
        Title,
        /// The layer's own executable.
        Layer,
        /// ntdll, kernel32, kernelbase, win32u.
        System,
        /// Another module.
        Other,
        /// Memory of no module (an allocation; e.g. the loader's stubs).
        Anonymous,
    }

    struct Module {
        base: usize,
        end: usize,
        kind: Kind,
        name: String,
    }

    /// The modules (and module-less regions) seen, looked up with no thread
    /// suspended; the title images and the layer exe apart, for the stack
    /// words.
    #[derive(Default)]
    struct Modules {
        all: Vec<Module>,
        code: Vec<(u64, u64, Kind)>,
    }

    impl Modules {
        /// Adds every module the process has loaded (at the start and at
        /// each line: the title's images are loaded before its render
        /// thread runs).
        fn enumerate(&mut self) {
            let mut handles = vec![std::ptr::null_mut::<c_void>() as HMODULE; 1024];
            let mut needed = 0u32;
            // SAFETY: a buffer of its size in bytes.
            let ok = unsafe {
                K32EnumProcessModules(GetCurrentProcess(), handles.as_mut_ptr(), (handles.len() * size_of::<HMODULE>()) as u32, &mut needed)
            } != 0;
            if !ok {
                return;
            }
            let n = (needed as usize / size_of::<HMODULE>()).min(handles.len());
            for &h in &handles[..n] {
                let base = h as usize;
                if base != 0 && !self.all.iter().any(|m| m.base == base) {
                    let module = describe(h);
                    self.add(module);
                }
            }
        }

        fn add(&mut self, module: Module) {
            if matches!(module.kind, Kind::Title | Kind::Layer) {
                self.code.push((module.base as u64, module.end as u64, module.kind));
            }
            self.all.push(module);
        }

        fn of(&mut self, address: usize) -> Option<&Module> {
            if address == 0 {
                return None;
            }
            if let Some(i) = self.all.iter().position(|m| m.base <= address && address < m.end) {
                return Some(&self.all[i]);
            }
            let found = find(address)?;
            self.add(found);
            self.all.last()
        }

        /// Whether `word` lies in a title image or the layer exe (no lookup).
        fn code_kind(&self, word: u64) -> Option<Kind> {
            self.code.iter().find(|&&(base, end, _)| base <= word && word < end).map(|c| c.2)
        }

        /// A sample from `rip` and the stack copied with it.
        fn filed(&mut self, rip: u64, stack: &Stack) -> Sample {
            let words = &stack.words[..stack.n];
            let mut s = Sample { rip, top: words.first().copied().unwrap_or(0), code: [0; KEEP] };
            for (slot, w) in s.code.iter_mut().zip(words.iter().copied().filter(|&w| self.code_kind(w).is_some())) {
                *slot = w;
            }
            s
        }

        /// The main title image: the largest of the title's images.
        fn title(&self) -> Option<&Module> {
            self.all.iter().filter(|m| m.kind == Kind::Title).max_by_key(|m| m.end - m.base)
        }

        fn name(&mut self, address: u64) -> String {
            if address == 0 {
                return "(none)".to_owned();
            }
            let title = self.title().map(|m| m.base);
            match self.of(address as usize) {
                Some(m) if m.kind == Kind::Anonymous => format!("anon {address:#x}"),
                Some(m) => {
                    let label = match m.kind {
                        Kind::Title if Some(m.base) == title => "title",
                        Kind::Layer => "larp",
                        _ => m.name.as_str(),
                    };
                    format!("{label}+{:#x}", address as usize - m.base)
                }
                None => format!("other {address:#x}"),
            }
        }
    }

    /// A loaded module: its range from its headers, its file name, its kind.
    fn describe(module: HMODULE) -> Module {
        let base = module as usize;
        // SAFETY: a mapped image's headers: `e_lfanew` at 0x3c,
        // `SizeOfImage` at 0x50 into the NT headers (PE32+).
        let size = unsafe {
            let nt = base + std::ptr::read_unaligned((base + 0x3c) as *const u32) as usize;
            std::ptr::read_unaligned((nt + 0x50) as *const u32) as usize
        };
        let mut wide = [0u16; 520];
        // SAFETY: a buffer of its length.
        let n = unsafe { GetModuleFileNameW(module, wide.as_mut_ptr(), wide.len() as u32) } as usize;
        let path = String::from_utf16_lossy(&wide[..n.min(wide.len())]);
        let name = path.rsplit(['\\', '/']).next().unwrap_or("").to_owned();
        let lower = name.to_ascii_lowercase();
        // SAFETY: our own executable's handle.
        let ours = unsafe { GetModuleHandleW(std::ptr::null()) } as usize;
        let kind = if base == ours {
            Kind::Layer
        } else if lower.starts_with("larp-image-") {
            Kind::Title
        } else if matches!(lower.as_str(), "ntdll.dll" | "kernel32.dll" | "kernelbase.dll" | "win32u.dll") {
            Kind::System
        } else {
            Kind::Other
        };
        Module { base, end: base + size.max(1), kind, name }
    }

    /// The module holding `address` (Windows' loader list; the title's
    /// images are loaded by it), else the committed region holding it.
    fn find(address: usize) -> Option<Module> {
        let mut module: HMODULE = std::ptr::null_mut();
        // SAFETY: a lookup by address that takes no reference.
        let known = unsafe {
            GetModuleHandleExW(
                GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
                address as *const u16,
                &mut module,
            )
        } != 0;
        if known && !module.is_null() {
            return Some(describe(module));
        }
        // SAFETY: an out structure of its size.
        let mut info: MEMORY_BASIC_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { VirtualQuery(address as *const c_void, &mut info, size_of::<MEMORY_BASIC_INFORMATION>()) } == 0
            || info.State != MEM_COMMIT
        {
            return None;
        }
        let base = info.BaseAddress as usize;
        Some(Module { base, end: base + info.RegionSize, kind: Kind::Anonymous, name: String::new() })
    }

    /// The heaviest `TOP` of `counts` as `place n (share %)` against `of`.
    fn heaviest(counts: &HashMap<u64, u64>, of: u64, modules: &mut Modules) -> String {
        let mut places: Vec<(u64, u64)> = counts.iter().map(|(&k, &n)| (k, n)).collect();
        places.sort_unstable_by_key(|&(k, n)| (std::cmp::Reverse(n), k));
        let text: Vec<String> = places
            .iter()
            .take(TOP)
            .map(|&(k, n)| format!("{} {n} ({:.1} %)", modules.name(k), n as f64 * 100.0 / of.max(1) as f64))
            .collect();
        if text.is_empty() { "-".to_owned() } else { text.join(", ") }
    }

    /// The heaviest `TOP` of `counts` by (system place, first code word) as
    /// `place <- code n (share %)` against `of`.
    fn heaviest_pairs(counts: &HashMap<(u64, u64), u64>, of: u64, modules: &mut Modules) -> String {
        let mut places: Vec<((u64, u64), u64)> = counts.iter().map(|(&k, &n)| (k, n)).collect();
        places.sort_unstable_by_key(|&(k, n)| (std::cmp::Reverse(n), k));
        let text: Vec<String> = places
            .iter()
            .take(TOP)
            .map(|&((rip, code), n)| {
                format!("{} <- {} {n} ({:.1} %)", modules.name(rip), modules.name(code), n as f64 * 100.0 / of.max(1) as f64)
            })
            .collect();
        if text.is_empty() { "-".to_owned() } else { text.join(", ") }
    }

    fn print(modules: &mut Modules, at_exit: bool) {
        let tables = tables();
        let (suspends, resumes) = (SUSPENDS.load(Relaxed), RESUMES.load(Relaxed));
        let mut lists = Vec::new();
        for (what, table) in [("late frames", &tables.late), ("normal frames", &tables.normal)] {
            lists.push(format!(
                "render thread in quiet stretches, {what}: {} samples in {} frames ({} in system modules); places: {}; pages (4 KiB, \
                 system modules apart): {}; callers of the system-module samples (word at Rsp): {}; system calls by the first title or layer stack word above them: {}; first title-image stack word: {}; \
                 first layer-exe stack word: {}",
                table.samples,
                table.frames,
                table.system,
                heaviest(&table.exact, table.samples, modules),
                heaviest(&table.pages, table.samples, modules),
                heaviest(&table.callers, table.system, modules),
                heaviest_pairs(&table.system_by_code, table.system, modules),
                heaviest(&table.first_title, table.samples, modules),
                heaviest(&table.first_layer, table.samples, modules),
            ));
        }
        for (kind, long) in tables.long.iter().enumerate().filter(|(_, l)| l.samples != 0) {
            lists.push(format!(
                "threads {} ms or more in one layer call, {}: {} samples, running share {} (of {} pairs); places: {}; callers of the \
                 system-module samples (word at Rsp): {}; system calls by the first title or layer stack word above them: {}; first title-image stack word: {}; first layer-exe stack word: {}",
                LONG_NS / 1_000_000,
                KIND_NAMES[kind],
                long.samples,
                if long.share_n == 0 { "-".to_owned() } else { format!("{:.0} %", long.share_sum * 100.0 / long.share_n as f64) },
                long.share_n,
                heaviest(&long.exact, long.samples, modules),
                heaviest(&long.callers, long.samples, modules),
                heaviest_pairs(&long.system_by_code, long.samples, modules),
                heaviest(&long.first_title, long.samples, modules),
                heaviest(&long.first_layer, long.samples, modules),
            ));
        }
        let images: Vec<String> = modules
            .all
            .iter()
            .filter(|m| m.kind == Kind::Title || m.kind == Kind::Layer)
            .map(|m| format!("{} at {:#x} size {:#x}", m.name, m.base, m.end - m.base))
            .collect();
        let long_total: u64 = tables.long.iter().map(|l| l.samples).sum();
        tracing::info!(
            "Submit split sampler (LARP_SUBMIT_SPLIT=sample){}: render thread samples in quiet stretches: {} (late frames {}, normal {}); \
             long-call samples {}; health: suspends {suspends}, resumes {resumes}, suspended without resume {} (must be 0), suspend \
             failed {}, resume failed {} (must be 0), context failed {}, stack not read {}, overruns {} of {} wakes ({}), longest \
             suspend-to-resume {} us, windows of 1 ms or more {}, frames unfiled {}, samples dropped at a full frame {}, frames posted by another thread {}, long \
             calls with no handle {}, resumed at exit {}; images ('title' = the largest): {}",
            if at_exit { " at exit" } else { "" },
            tables.late.samples + tables.normal.samples,
            tables.late.samples,
            tables.normal.samples,
            long_total,
            suspends.saturating_sub(resumes),
            SUSPEND_FAILED.load(Relaxed),
            RESUME_FAILED.load(Relaxed),
            CONTEXT_FAILED.load(Relaxed),
            STACK_SKIPPED.load(Relaxed),
            OVERRUNS.load(Relaxed),
            WAKES.load(Relaxed),
            match WAIT_KIND.load(Relaxed) {
                1 => "high-resolution timer",
                2 => "thread sleep",
                _ => "not started",
            },
            LONGEST_US.load(Relaxed),
            SLOW_WINDOWS.load(Relaxed),
            UNFILED.load(Relaxed),
            FULL.load(Relaxed),
            MOVED.load(Relaxed),
            LONG_NO_HANDLE.load(Relaxed),
            RESUMED_AT_EXIT.load(Relaxed),
            if images.is_empty() { "-".to_owned() } else { images.join(", ") },
        );
        for list in lists {
            tracing::info!("Submit split sampler, {list}");
        }
    }

    /// At exit: the sampler stopped (waited for up to half a second), a
    /// thread it left suspended resumed, then the tables printed.
    pub(super) fn stop_and_print() {
        STOP.store(true, Relaxed);
        let waited = Instant::now();
        while RUNNING.load(Acquire) && waited.elapsed() < Duration::from_millis(500) {
            std::hint::spin_loop();
            std::thread::yield_now();
        }
        if resume_marked() {
            RESUMED_AT_EXIT.fetch_add(1, Relaxed);
        }
        if HANDLE.load(Acquire) == 0 {
            tracing::info!("Submit split sampler (LARP_SUBMIT_SPLIT=sample) at exit: the render thread was never seen; no samples");
            return;
        }
        let mut modules = PARKED.lock().unwrap_or_else(|e| e.into_inner()).take().unwrap_or_default();
        modules.enumerate();
        print(&mut modules, true);
    }
}
