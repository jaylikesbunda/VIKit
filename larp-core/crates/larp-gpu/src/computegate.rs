//! `LARP_COMPUTE_LIST_GATE`: the gate of compute-type host lists, which is
//! also their classifier (`RESEARCH-COMPUTE-QUEUE-7DEC.md`, section 3).
//!
//! A compute-type list (`LARP_COMPUTE_QUEUE=compute`: the host lists of
//! the title's compute lists) takes copy and compute commands only; one
//! graphics-only command and its close fails. Every recording site of a
//! graphics-only class asks [`crate::host::HostList::takes`] first:
//! - direct and copy lists: yes;
//! - a compute-type list with the gate on (`verify`, `1`): no, counted by
//!   class, the first class and call site kept per list and per report.
//!   State (a replay's targets and fixed-function state, the title's own
//!   fixed-function calls) is withheld, the title's shadow kept. What must
//!   draw (draws, mesh dispatches, draw-type indirect, clears, resolves,
//!   occlusion queries, the pass that draws a depth twin into its plane,
//!   vendor evaluates) continues the title list on a direct part
//!   (`crate::list::go_direct`), which runs on the graphics queue in its
//!   place (`crate::host` `execute_split`).
//! - `report`: classified and counted, nothing changed. With the compute
//!   queue off it watches the host lists of the title's compute lists
//!   (direct lists then), i.e. what would go to a compute queue.
//!
//! The layer's own small lists of a compute submission (the sync list for
//! a list sent again, a list's prelude, the compare of card copies) are
//! made compute-type under the gate, so the submission is not split; the
//! list of copies back behind stays direct (it moves title textures out of
//! any layout) and is counted.
//!
//! Cross-queue waits: every wait the layer places between the two host
//! queues is counted a frame by queue and reason (release build), those
//! skipped because the other queue had already run that far too, with an
//! estimate of the time the waiting queue stood: from when its work before
//! the wait had run (or the wait was placed) to when the other queue
//! reached the value, both seen by polling the fences at each submission
//! (CPU-observed, so coarse; an estimate, not a card timestamp).
//!
//! Off (unset) nothing here records, waits or polls; the path is as before.

use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

/// The gate's mode ([`mode`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Off,
    Report,
    Verify,
    On,
}

/// `LARP_COMPUTE_LIST_GATE`: unset off; `report`; `verify`; `1` (on).
pub(crate) fn mode() -> Mode {
    static MODE: std::sync::OnceLock<Mode> = std::sync::OnceLock::new();
    *MODE.get_or_init(|| {
        let text = std::env::var("LARP_COMPUTE_LIST_GATE").unwrap_or_default();
        let mode = parse(&text);
        if mode == Mode::Off && !text.trim().is_empty() && text.trim() != "0" {
            tracing::warn!("compute list gate: LARP_COMPUTE_LIST_GATE={text} is not report, verify or 1; off");
        }
        if mode != Mode::Off {
            let queue = crate::queues::compute_queue();
            tracing::info!(
                ?mode,
                compute_queue = queue,
                "compute list gate (LARP_COMPUTE_LIST_GATE): {}",
                match (mode, queue) {
                    (Mode::Report, true) => "classify and count on compute-type lists, record as before (a close may still fail)",
                    (Mode::Report, false) | (_, false) =>
                        "the compute queue is off: classify and count the host lists of the title's compute lists \
                         (what would go to a compute queue), record as before",
                    (Mode::Verify, true) => "gate on; a compute-type close with a graphics-only class recorded fails at once",
                    _ => "gate on",
                }
            );
        }
        mode
    })
}

fn parse(text: &str) -> Mode {
    match text.trim() {
        "report" => Mode::Report,
        "verify" => Mode::Verify,
        "1" | "on" => Mode::On,
        _ => Mode::Off,
    }
}

/// The switch is set (any mode): classify, count, poll.
#[inline]
pub(crate) fn watching() -> bool {
    mode() != Mode::Off
}

/// The gate withholds and redirects: `verify` or `1` with the compute
/// queue on.
#[inline]
pub(crate) fn gating() -> bool {
    matches!(mode(), Mode::Verify | Mode::On) && crate::queues::compute_queue()
}

/// The command classes a compute-type list does not take.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(usize)]
pub(crate) enum Class {
    /// A state replay's render targets (or their unbind) on a continuation part.
    ReplayTargets,
    /// A state replay's topology, viewports, scissors, blend factor, stencil reference, depth bounds.
    ReplayState,
    /// The title's own fixed-function calls (topology, viewports, scissors, blend factor,
    /// stencil reference, depth bounds, render targets).
    TitleState,
    /// Draws, mesh dispatches, draw-type indirect executions.
    Draw,
    /// Clears of colour and depth targets.
    Clear,
    /// Resolves.
    Resolve,
    /// Occlusion queries.
    OcclusionQuery,
    /// The pass that draws a depth twin into its plane.
    PlanePass,
    /// A graphics root signature or pipeline at a bind.
    GraphicsBind,
    /// Legacy resource states with graphics-only bits.
    LegacyState,
    /// Upscaler, sharpen and the other vendor's upscaler evaluate.
    ForeignEvaluate,
}

pub(crate) const CLASSES: usize = 11;
const NAMES: [&str; CLASSES] = [
    "replay_targets",
    "replay_state",
    "title_state",
    "draw",
    "clear",
    "resolve",
    "occlusion_query",
    "plane_pass",
    "graphics_bind",
    "legacy_state",
    "foreign_evaluate",
];

impl Class {
    pub(crate) fn name(self) -> &'static str {
        NAMES[self as usize]
    }
    /// What cannot be withheld without changing the picture: continued on a
    /// direct part.
    pub(crate) fn must_draw(self) -> bool {
        matches!(
            self,
            Class::Draw | Class::Clear | Class::Resolve | Class::OcclusionQuery | Class::PlanePass | Class::ForeignEvaluate
        )
    }
}

/// What the gate says of a command of a class on a host list
/// ([`decide`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Verdict {
    /// Not watched: record, count nothing.
    Pass,
    /// Watched: count; record (report mode, or the compute queue off).
    Noted,
    /// A compute-type list under the gate: count, do not record.
    Withheld,
}

/// The gate's decision: `mode`, the compute queue on, the list
/// compute-type, the list the host side of a title compute list.
pub(crate) fn decide(mode: Mode, queue: bool, typed: bool, bound: bool) -> Verdict {
    if mode == Mode::Off {
        return Verdict::Pass;
    }
    let watched = if queue { typed } else { bound };
    if !watched {
        return Verdict::Pass;
    }
    if queue && typed && matches!(mode, Mode::Verify | Mode::On) { Verdict::Withheld } else { Verdict::Noted }
}

/// What a host list keeps for the gate.
#[derive(Default)]
pub(crate) struct OnList {
    /// The host side of a title compute list (kind 2), whatever its type.
    bound: std::sync::atomic::AtomicBool,
    /// Its place among the title list's parts (0 the first).
    part: std::sync::atomic::AtomicU32,
    /// The first class noted on it since its reset, with the call site;
    /// whether a graphics-only class was recorded into it while it is
    /// compute-type.
    first: std::sync::Mutex<Option<(Class, &'static std::panic::Location<'static>)>>,
    reached: std::sync::atomic::AtomicBool,
}

impl OnList {
    pub(crate) fn set_bound(&self, bound: bool) {
        self.bound.store(bound, Relaxed);
    }
    pub(crate) fn bound(&self) -> bool {
        self.bound.load(Relaxed)
    }
    pub(crate) fn set_part(&self, part: u32) {
        self.part.store(part, Relaxed);
    }
    pub(crate) fn part(&self) -> u32 {
        self.part.load(Relaxed)
    }
    /// The list was reset: nothing noted.
    pub(crate) fn reset(&self) {
        self.part.store(0, Relaxed);
        *self.first.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.reached.store(false, Relaxed);
    }
    pub(crate) fn first(&self) -> Option<(Class, &'static std::panic::Location<'static>)> {
        *self.first.lock().unwrap_or_else(|e| e.into_inner())
    }
    pub(crate) fn reached(&self) -> bool {
        self.reached.load(Relaxed)
    }

    /// Notes `class` at `site` on the list ([`Verdict::Noted`] or
    /// [`Verdict::Withheld`]); `recorded`: it goes into a compute-type list.
    pub(crate) fn note(&self, class: Class, site: &'static std::panic::Location<'static>, withheld: bool, recorded: bool) {
        COUNTS[if withheld { WITHHELD } else { NOTED } + class as usize].fetch_add(1, Relaxed);
        {
            let mut first = self.first.lock().unwrap_or_else(|e| e.into_inner());
            if first.is_none() {
                *first = Some((class, site));
            }
        }
        {
            let mut frame = FRAME_FIRST.lock().unwrap_or_else(|e| e.into_inner());
            if frame.is_none() {
                *frame = Some((class, site, self.part()));
            }
        }
        if recorded {
            self.reached.store(true, Relaxed);
            COUNTS[REACHED].fetch_add(1, Relaxed);
        }
    }
}

// Counters since the last report line.
const NOTED: usize = 0; // + class: noted and recorded
const WITHHELD: usize = CLASSES; // + class: withheld or continued on a direct part
/// Must be zero (verify): a graphics-only class recorded into a compute-type list.
const REACHED: usize = 2 * CLASSES;
/// Must be zero: a compute-type host list did not close.
const CLOSE_FAILED: usize = REACHED + 1;
/// Must be zero: a compute-destined part needed a draw and no direct part could be had.
const NOT_CONTINUED: usize = REACHED + 2;
/// Parts of compute lists recorded as direct.
const CONTINUED: usize = REACHED + 3;
/// The layer's lists of a compute submission made compute-type: sync lists, preludes,
/// compare lists; and left direct (lists of copies back behind).
const LAYER_TYPED: usize = REACHED + 4;
const LAYER_DIRECT: usize = REACHED + 5;
/// Host list cuts: at waits for memory values, at bottom-of-pipe writes; of
/// them on host sides of the title's compute lists.
const CUT_WAIT: usize = REACHED + 6;
const CUT_WRITE: usize = REACHED + 7;
const CUT_WAIT_COMPUTE: usize = REACHED + 8;
const CUT_WRITE_COMPUTE: usize = REACHED + 9;
/// The layer's sends to the graphics queue that asked the compute flights' order.
const SENDS: usize = REACHED + 10;
/// Cross-queue waits by the waiting queue and reason ([`WHY_SPLIT`] is the split's).
const WAITS: usize = REACHED + 11; // + queue * REASONS + why
pub(crate) const REASONS: usize = 7;
/// The split of a compute submission's direct lists (`crate::host` `execute_split`).
pub(crate) const WHY_SPLIT: usize = 6;
/// Skipped: the other queue had run that far (per waiting queue), or the
/// queue was told to wait for that much before.
const SKIP_DONE: usize = WAITS + 2 * REASONS;
const SKIP_WAITED: usize = SKIP_DONE + 2;
/// The estimated time the queues stood at the waits, in microseconds, per
/// waiting queue, and the waits measured.
const STOOD_US: usize = SKIP_WAITED + 2;
const STOOD_N: usize = STOOD_US + 2;
/// `LARP_COMPUTE_WAITS` ([`waits`]), copies back behind a compute-type
/// list: a compute list may hold them (made compute-type with `1`, what
/// would be with `report`); left direct for a texture in a layout only a
/// direct list may name, for the alias pool's work with them.
const BEHIND_LEGAL: usize = STOOD_N + 2;
const BEHIND_LAYOUT: usize = BEHIND_LEGAL + 1;
const BEHIND_ALIAS: usize = BEHIND_LEGAL + 2;
/// Must be zero: layouts a compute list may name, bracketed to one it may
/// not (left direct).
const BEHIND_BAD: usize = BEHIND_LEGAL + 3;
/// `LARP_COMPUTE_WAITS=1`: the graphics queue's shared wait folded into its
/// could-not-tell wait for as much or more (asked); split waits not placed,
/// the queue told to wait for that much before or the other run that far.
const FOLDED: usize = BEHIND_LEGAL + 4;
const SPLIT_SKIPPED: usize = BEHIND_LEGAL + 5;
/// Could-not-tell waits placed, by what asked ([`untold_wait`],
/// [`untold_found`]).
const UNTOLD_BY: usize = BEHIND_LEGAL + 6;
const UNTOLD_KINDS: usize = 5;
/// Per waiting queue, what made the newest flight sharing something with a
/// submission ask the order (asks before skips, [`shared_causes`]).
const CAUSES_AT: usize = UNTOLD_BY + UNTOLD_KINDS;
pub(crate) const CAUSES: usize = 6;
const COUNT: usize = CAUSES_AT + 2 * CAUSES;

static COUNTS: [AtomicU64; COUNT] = [const { AtomicU64::new(0) }; COUNT];

/// The first class noted since the last report, its site and part.
static FRAME_FIRST: std::sync::Mutex<Option<(Class, &'static std::panic::Location<'static>, u32)>> =
    std::sync::Mutex::new(None);

fn bump(at: usize) {
    COUNTS[at].fetch_add(1, Relaxed);
}

thread_local! {
    /// Inside a state replay ([`replaying`]): the fixed-function helpers
    /// were classified by it.
    static REPLAYING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// A recording asked for a direct part ([`ask_direct`]); a direct part
    /// could not be had ([`without_direct`]).
    static ASKED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static NO_DIRECT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Runs `f` as a state replay: the fixed-function helpers do not classify
/// again ([`helper_takes`]).
pub(crate) fn replaying<R>(f: impl FnOnce() -> R) -> R {
    let was = REPLAYING.with(|r| r.replace(true));
    let out = f();
    REPLAYING.with(|r| r.set(was));
    out
}

/// A fixed-function helper of `crate::draw` about to record on `list`:
/// whether it may (classified as the title's state outside a replay).
#[track_caller]
#[inline]
pub(crate) fn helper_takes(list: &crate::host::HostList) -> bool {
    if !watching() || REPLAYING.with(std::cell::Cell::get) {
        return true;
    }
    list.takes(Class::TitleState)
}

/// A recording deep in the layer (the title's barriers) found a class
/// that must draw on a list that refuses it: it asks its caller for a
/// direct part and records nothing. False where a direct part could not be
/// had ([`without_direct`]): the caller records without the class.
pub(crate) fn ask_direct() -> bool {
    if NO_DIRECT.with(std::cell::Cell::get) {
        return false;
    }
    ASKED.with(|a| a.set(true));
    true
}

/// Whether [`ask_direct`] was called since (taken).
pub(crate) fn take_ask() -> bool {
    ASKED.with(|a| a.replace(false))
}

/// Runs `f` where no direct part could be had: [`ask_direct`] says no.
pub(crate) fn without_direct<R>(f: impl FnOnce() -> R) -> R {
    let was = NO_DIRECT.with(|r| r.replace(true));
    let out = f();
    NO_DIRECT.with(|r| r.set(was));
    out
}

/// A title compute list continued on a direct part.
pub(crate) fn continued() {
    bump(CONTINUED);
}

/// A part that had to draw could not be continued on a direct part (the
/// command is left out; must be zero).
pub(crate) fn not_continued() {
    bump(NOT_CONTINUED);
}

/// A layer list of a compute submission: made compute-type, or left direct.
pub(crate) fn layer_list(typed: bool) {
    bump(if typed { LAYER_TYPED } else { LAYER_DIRECT });
}

/// A host list was cut at a wait for a memory value (`write` false) or
/// ended at a bottom-of-pipe write; `compute`: of a title compute list.
pub(crate) fn cut(write: bool, compute: bool) {
    if !watching() {
        return;
    }
    bump(if write { CUT_WRITE } else { CUT_WAIT });
    if compute {
        bump(if write { CUT_WRITE_COMPUTE } else { CUT_WAIT_COMPUTE });
    }
}

/// A layer send to the graphics queue asked the compute flights' order.
pub(crate) fn send() {
    if watching() {
        bump(SENDS);
    }
}

/// A compute-type list did not close (counted before the failure).
pub(crate) fn close_failed() {
    bump(CLOSE_FAILED);
}

// ----- `LARP_COMPUTE_WAITS` -----

/// `LARP_COMPUTE_WAITS`'s mode ([`waits`]).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Waits {
    Off,
    Report,
    On,
}

/// `LARP_COMPUTE_WAITS`: fewer cross-queue waits of the layer's own, with
/// the gate on and the compute queue on ([`gating`]); nothing otherwise.
/// - `1`: the list of copies back behind a compute-type list is made
///   compute-type where a compute list may hold every command of it (every
///   texture copied in layouts a compute list may name, the alias pool's
///   work not with it), so the submission is not split; the split's waits
///   that the queue was told before or the other has run past are not
///   placed; the graphics queue's shared wait is folded into its
///   could-not-tell wait where that is for as much or more of the same
///   fence. Counted on the gate's line.
/// - `report`: counts what `1` would make compute-type; nothing changed.
/// - unset: on with a compute queue, otherwise off; `0` or `off`: off.
fn parse_waits(text: Option<&str>, compute_queue: bool) -> Waits {
    match text.map(str::trim) {
        None if compute_queue => Waits::On,
        Some("report") => Waits::Report,
        Some("1" | "on") => Waits::On,
        _ => Waits::Off,
    }
}

pub(crate) fn waits() -> Waits {
    static WAITS: std::sync::OnceLock<Waits> = std::sync::OnceLock::new();
    *WAITS.get_or_init(|| {
        let text = std::env::var("LARP_COMPUTE_WAITS").ok();
        let waits = parse_waits(text.as_deref(), crate::queues::compute_queue());
        if let Some(text) = text.as_deref()
            && !matches!(text.trim(), "" | "0" | "off" | "report" | "1" | "on")
        {
            tracing::warn!("compute list gate: LARP_COMPUTE_WAITS={text} is not report or 1; off");
        }
        if waits != Waits::Off {
            tracing::info!(
                ?waits,
                gating = gating(),
                "compute waits (LARP_COMPUTE_WAITS): {}",
                if !gating() {
                    "needs LARP_COMPUTE_QUEUE=compute and LARP_COMPUTE_LIST_GATE=verify or 1; nothing done"
                } else if waits == Waits::On {
                    "copies back behind compute lists on compute lists where legal, split waits already covered \
                     not placed, the graphics queue's shared wait folded into a could-not-tell wait that covers it"
                } else {
                    "count the copies back behind compute lists a compute list may hold; nothing changed"
                }
            );
        }
        waits
    })
}

/// [`waits`] is `1` and the gate is on with the compute queue.
#[inline]
pub(crate) fn waits_on() -> bool {
    waits() == Waits::On && gating()
}

/// [`waits`] is set (`report` or `1`) and the gate is on with the compute
/// queue.
#[inline]
pub(crate) fn waits_watch() -> bool {
    waits() != Waits::Off && gating()
}

/// The copies back behind a compute-type list (`crate::copyback::behind`,
/// with [`waits_watch`]): every texture in layouts a compute list may name
/// (`layouts`), their brackets too (`bracketed`, must hold where `layouts`
/// does), the alias pool's work with them (`alias`).
pub(crate) fn behind_decided(layouts: bool, bracketed: bool, alias: bool) {
    bump(if !layouts {
        BEHIND_LAYOUT
    } else if !bracketed {
        BEHIND_BAD
    } else if alias {
        BEHIND_ALIAS
    } else {
        BEHIND_LEGAL
    });
}

/// The graphics queue's shared wait was folded into its could-not-tell
/// wait ([`waits`]).
pub(crate) fn folded() {
    bump(FOLDED);
}

/// A split wait was not placed: covered ([`waits`]).
pub(crate) fn split_skipped() {
    bump(SPLIT_SKIPPED);
}

/// Could-not-tell waits by what asked: a send of the layer's to the
/// graphics queue; per waiting queue, its own textures taken to a copy
/// layout for a copy back, the other queue's flights' copy-back textures.
pub(crate) const UNTOLD_SEND: usize = 0;

/// A could-not-tell wait of kind `kind` was placed.
pub(crate) fn untold_wait(kind: usize) {
    if watching() {
        bump(UNTOLD_BY + kind.min(UNTOLD_KINDS - 1));
    }
}

/// A could-not-tell wait was placed for host queue `queue` by the textures
/// `found` (`crate::host` `untold`, `bracketed`).
pub(crate) fn untold_found(queue: usize, found: [u32; 2]) {
    if !watching() {
        return;
    }
    let base = UNTOLD_BY + 1 + 2 * queue.min(1);
    if found[0] > 0 {
        bump(base);
    }
    if found[1] > 0 {
        bump(base + 1);
    }
}

/// A submission to host queue `queue` asked the order behind a flight of
/// the other queue for `causes`: the flight's touch not known, a texture
/// one writes, a texture one takes to a copy layout for a copy back, a
/// range of a host copy one writes, the layer's copies, compare or fills
/// on the card, two compares in the card's memory.
pub(crate) fn shared_causes(queue: usize, causes: [bool; CAUSES]) {
    if !watching() {
        return;
    }
    for (k, on) in causes.into_iter().enumerate() {
        if on {
            bump(CAUSES_AT + queue.min(1) * CAUSES + k);
        }
    }
}

/// Waits placed and the queues' fences, for the time stood at them.
struct Pending {
    /// The waiting queue, the value of its own fence behind what was sent
    /// to it before the wait, the other queue's value it waits for.
    queue: usize,
    reach: u64,
    value: u64,
    placed: std::time::Instant,
    reached: Option<std::time::Instant>,
}

static PENDING: std::sync::Mutex<Vec<Pending>> = std::sync::Mutex::new(Vec::new());

/// Host queue `queue` was told to wait for the other queue's fence at
/// `value`, for `why` (a `WHY_` place of `crate::queues`, or
/// [`WHY_SPLIT`]); `reach`: its own fence's value behind what was sent to
/// it before the wait (0: not followed for the time stood).
pub(crate) fn wait_placed(queue: usize, why: usize, reach: u64, value: u64) {
    if !watching() {
        return;
    }
    bump(WAITS + queue * REASONS + why.min(REASONS - 1));
    if reach == 0 {
        return;
    }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    // (Bounded: the oldest are dropped unmeasured if polling stops.)
    if pending.len() >= 512 {
        pending.remove(0);
    }
    pending.push(Pending { queue, reach, value, placed: std::time::Instant::now(), reached: None });
}

/// A wait for host queue `queue` was not placed: the other queue had run
/// that far (`done`), or the queue was told to wait for that much before.
pub(crate) fn wait_skipped(queue: usize, done: bool) {
    if watching() {
        bump(if done { SKIP_DONE } else { SKIP_WAITED } + queue);
    }
}

/// The fences as `completed` reads them (per host queue): the waits whose
/// queue's earlier work has run and whose value the other has reached are
/// measured and let go.
pub(crate) fn poll(completed: impl Fn(usize) -> u64) {
    if !watching() {
        return;
    }
    let mut pending = PENDING.lock().unwrap_or_else(|e| e.into_inner());
    if pending.is_empty() {
        return;
    }
    let now = std::time::Instant::now();
    let done = [completed(0), completed(1)];
    pending.retain_mut(|w| {
        if w.reached.is_none() && done[w.queue] >= w.reach {
            w.reached = Some(now.max(w.placed));
        }
        if done[crate::queues::other(w.queue)] < w.value {
            return true;
        }
        // The other queue has reached the value by now; the queue stood from
        // when it reached the wait (now at the latest) to then.
        let from = w.reached.unwrap_or(now);
        let stood = now.saturating_duration_since(from);
        COUNTS[STOOD_US + w.queue].fetch_add(stood.as_micros() as u64, Relaxed);
        COUNTS[STOOD_N + w.queue].fetch_add(1, Relaxed);
        false
    });
}

/// The gate's line, per frame (only with the switch set).
pub(crate) fn log(frames: f64) {
    let c = COUNTS.each_ref().map(|c| c.swap(0, Relaxed));
    let first = FRAME_FIRST.lock().unwrap_or_else(|e| e.into_inner()).take();
    if !watching() {
        return;
    }
    let frames = frames.max(1.0);
    let f = |i: usize| c[i] as f64 / frames;
    let by = |base: usize| {
        let parts: Vec<String> =
            (0..CLASSES).filter(|&k| c[base + k] > 0).map(|k| format!("{} {:.2}", NAMES[k], f(base + k))).collect();
        if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
    };
    let first = match first {
        Some((class, site, part)) => format!("{} at {}:{} (part {part})", class.name(), site.file(), site.line()),
        None => "none".to_owned(),
    };
    let reasons = ["title", "shared", "send", "could-not-tell", "setup", "fetch", "split"];
    let waits = |queue: usize| {
        let parts: Vec<String> = (0..REASONS)
            .filter(|&w| c[WAITS + queue * REASONS + w] > 0)
            .map(|w| format!("{} {:.2}", reasons[w], f(WAITS + queue * REASONS + w)))
            .collect();
        let all: u64 = (0..REASONS).map(|w| c[WAITS + queue * REASONS + w]).sum();
        format!(
            "{:.2} ({})",
            all as f64 / frames,
            if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
        )
    };
    let stood = |queue: usize| c[STOOD_US + queue] as f64 / 1000.0 / frames;
    let layer_made: u64 = (0..2)
        .map(|q| c[WAITS + q * REASONS + crate::queues::WHY_SEND] + c[WAITS + q * REASONS + crate::queues::WHY_UNTOLD]
            + c[WAITS + q * REASONS + WHY_SPLIT])
        .sum();
    let causes = |queue: usize| {
        let names = ["touch not known", "texture written", "copy-back bracket", "host-copy range written", "layer card copies/compare/fills", "two compares"];
        let parts: Vec<String> = (0..CAUSES)
            .filter(|&k| c[CAUSES_AT + queue * CAUSES + k] > 0)
            .map(|k| format!("{} {:.2}", names[k], f(CAUSES_AT + queue * CAUSES + k)))
            .collect();
        if parts.is_empty() { "none".to_owned() } else { parts.join(", ") }
    };
    // `LARP_COMPUTE_WAITS`'s counts and the could-not-tell and shared waits'
    // causes, ahead of the gate's line.
    tracing::info!(
        "compute waits (LARP_COMPUTE_WAITS {:?}): per frame: copies back behind compute-type lists a compute list \
         may hold {:.2} (made compute-type with 1, see the gate line's layer lists), left direct for a texture in a \
         direct-only layout {:.2}, for the alias pool's work {:.2}; shared waits folded into a covering \
         could-not-tell wait {:.2}; split waits not placed as covered {:.2}; could-not-tell waits placed by what \
         asked: graphics for a layer send {:.2}, for its own copy-back textures {:.2}, for compute flights' \
         copy-back textures {:.2}; compute for its own copy-back textures {:.2}, for graphics flights' copy-back \
         textures {:.2}; what made the newest shared flight ask the order (asks before skips): graphics behind \
         compute [{}], compute behind graphics [{}]; must be 0: compute-legal layouts bracketed to a direct-only \
         one {}",
        self::waits(),
        f(BEHIND_LEGAL),
        f(BEHIND_LAYOUT),
        f(BEHIND_ALIAS),
        f(FOLDED),
        f(SPLIT_SKIPPED),
        f(UNTOLD_BY),
        f(UNTOLD_BY + 1),
        f(UNTOLD_BY + 2),
        f(UNTOLD_BY + 3),
        f(UNTOLD_BY + 4),
        causes(crate::queues::GRAPHICS),
        causes(crate::queues::COMPUTE),
        c[BEHIND_BAD],
    );
    tracing::info!(
        "compute list gate ({:?}, {}): per frame: withheld or continued by class [{}]; noted and recorded by class \
         [{}]; first noted {first}; parts of compute lists recorded as direct {:.2}; layer lists of compute \
         submissions made compute-type {:.2}, left direct {:.2}; cuts at waits {:.2} (of compute lists {:.2}), at \
         bottom-of-pipe writes {:.2} ({:.2}); layer sends to the graphics queue {:.2}; cross-queue waits placed: \
         graphics for compute {}, compute for graphics {}; layer-made (send, could-not-tell, split) {:.2}; skipped \
         as complete {:.2} / {:.2}, as waited before {:.2} / {:.2}; time stood at them (estimate, CPU-polled fences): \
         graphics {:.3} ms over {:.2} waits, compute {:.3} ms over {:.2}; must be 0: graphics-only class recorded on a \
         compute-type list {}, compute-type list failed to close {}, needed a draw and not continued on a direct part \
         {}",
        mode(),
        if crate::queues::compute_queue() { "compute queue" } else { "compute queue off: lists that would go there" },
        by(WITHHELD),
        by(NOTED),
        f(CONTINUED),
        f(LAYER_TYPED),
        f(LAYER_DIRECT),
        f(CUT_WAIT),
        f(CUT_WAIT_COMPUTE),
        f(CUT_WRITE),
        f(CUT_WRITE_COMPUTE),
        f(SENDS),
        waits(crate::queues::GRAPHICS),
        waits(crate::queues::COMPUTE),
        layer_made as f64 / frames,
        f(SKIP_DONE),
        f(SKIP_DONE + 1),
        f(SKIP_WAITED),
        f(SKIP_WAITED + 1),
        stood(crate::queues::GRAPHICS),
        f(STOOD_N),
        stood(crate::queues::COMPUTE),
        f(STOOD_N + 1),
        c[REACHED],
        c[CLOSE_FAILED],
        c[NOT_CONTINUED],
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modes() {
        assert_eq!(parse(""), Mode::Off);
        assert_eq!(parse("report"), Mode::Report);
        assert_eq!(parse(" verify "), Mode::Verify);
        assert_eq!(parse("1"), Mode::On);
        assert_eq!(parse("2"), Mode::Off);
    }

    #[test]
    fn waits_default_to_compute_queue_and_allow_overrides() {
        assert_eq!(parse_waits(None, false), Waits::Off);
        assert_eq!(parse_waits(None, true), Waits::On);
        assert_eq!(parse_waits(Some("0"), true), Waits::Off);
        assert_eq!(parse_waits(Some("off"), true), Waits::Off);
        assert_eq!(parse_waits(Some("report"), true), Waits::Report);
        assert_eq!(parse_waits(Some("1"), false), Waits::On);
    }

    #[test]
    fn decisions() {
        use Verdict::*;
        // Off: nothing watched.
        assert_eq!(decide(Mode::Off, true, true, true), Pass);
        // Compute queue on: compute-type lists only.
        assert_eq!(decide(Mode::On, true, true, true), Withheld);
        assert_eq!(decide(Mode::Verify, true, true, false), Withheld);
        assert_eq!(decide(Mode::Report, true, true, true), Noted);
        assert_eq!(decide(Mode::On, true, false, true), Pass);
        // Compute queue off: the title's compute lists' host sides, noted, never withheld.
        assert_eq!(decide(Mode::Report, false, false, true), Noted);
        assert_eq!(decide(Mode::On, false, false, true), Noted);
        assert_eq!(decide(Mode::Report, false, false, false), Pass);
    }

    #[test]
    fn must_draw() {
        assert!(Class::Draw.must_draw() && Class::PlanePass.must_draw() && Class::ForeignEvaluate.must_draw());
        assert!(!Class::ReplayTargets.must_draw() && !Class::TitleState.must_draw());
    }
}
