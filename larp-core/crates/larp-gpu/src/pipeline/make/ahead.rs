//! `LARP_PIPE_AHEAD` (off unset) and `LARP_PIPE_STALLS=report`.
//!
//! A host pipeline is made from a saved blob in milliseconds on a warm run,
//! but the driver compiles it again when its own shader cache misses: 11-18x
//! longer for the same blob, up to seconds (`pipeline blobs` and the
//! blob-reload note). When that making runs on a thread a frame waits on (a
//! recording lane, or the title's own thread) the frame loses the seconds.
//! The census says which pipelines are made in the world and what each one
//! cost; the switch makes them ahead of their first draw, off the lanes.
//!
//! # `LARP_PIPE_STALLS=report` (nothing changes)
//!
//! From the first frame the world is drawn (a second averaging 500 or more
//! draws a frame, the same mark `LARP_FIRST_DRAW` and the drive bench use):
//!
//! - one line for every host pipeline created, with its kind (compute,
//!   graphics, mesh, quad variant, state sibling), its key, the thread that
//!   made it (lane, title thread, worker, urgent thread), its milliseconds
//!   split into what the blob path found (blob, no entry, damaged, refused by
//!   the driver and its code), the file read, the load from the blob, the
//!   full compile and the rest, whether the warm's used list named it,
//!   whether it had been warmed and released, and whether a lane or a title
//!   thread was waiting for it when it finished;
//! - one line for every wait of 50 ms or more on a lane or a title thread,
//!   with the pipeline's key, how long, and whether it was still being made
//!   or still queued when the wait began;
//! - a line every 5 s with the counts, and one at exit. Creations before the
//!   world (the menu's warm, where the seconds-long loads of the existing
//!   flights are) are summed in that line, not printed one by one.
//!
//! # `LARP_PIPE_AHEAD=1` (behaviour)
//!
//! - A pipeline the title creates in the world, and one a list first binds,
//!   is put at the front of the makers' queue at once (`queue_front`), so
//!   its making starts at the earliest point the layer knows it is needed
//!   instead of at the first draw. It is kept when made (a draw is coming).
//!   A pipeline the warm deferred is made the same way, not at its draw.
//! - Its key is added to the drawn list the next start warms and keeps
//!   (`drawn-pipelines.txt`), unless the list already names it, so the
//!   pipelines first created in play are ready in the next run's loading.
//! - A lane never makes a pipeline itself: a creation on a lane blocks the
//!   lane for the whole driver compile, and the submit thread waits for the
//!   lane (`2188.81 ms the longest` in one flight). The lane asks for it at
//!   the front of the queue and waits for a maker. When the frame's budget
//!   runs out the lane still waits for the pipeline rather than leaving the
//!   draw out: a dropped draw is not provably harmless (two cold runs that
//!   dropped the first frames' work stayed wrong), so the wait is kept and
//!   counted, never hidden. The creation is off the lane either way.
//!
//! `LARP_PIPE_AHEAD=verify`: the same behaviour, and the report above plus
//! the counts of pipelines started ahead (at a creation, at a bind), found
//! ready at their first ask, still waited for (making, queued), and added to
//! the warm list. `LARP_PIPE_AHEAD=1` with `LARP_PIPE_STALLS=report` or
//! `verify` is the same combination.
//!
//! Switch unset: nothing here runs, no line is said, and every path is as it
//! was.

use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Mutex, Once, OnceLock};
use std::time::{Duration, Instant};

use super::Pending;
use crate::pipeline::blobs::Parts;

/// Creations and waits of this length or more get a line of their own.
const SLOW: Duration = Duration::from_millis(50);

/// Draws a frame from which the world is taken to be shown (the mark
/// `LARP_FIRST_DRAW`'s `arm_by_draws` and the drive bench use).
const WORLD_DRAWS: u64 = 500;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::pipeline) enum Mode {
    Off,
    /// `LARP_PIPE_STALLS=report`: the census only.
    Census,
    /// `LARP_PIPE_AHEAD=1`: the behaviour only.
    Ahead,
    /// `LARP_PIPE_AHEAD=verify`: both.
    Verify,
}

fn parse_ahead(text: &str) -> Option<Mode> {
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" => Some(Mode::Off),
        "1" | "on" => Some(Mode::Ahead),
        "verify" => Some(Mode::Verify),
        _ => None,
    }
}

fn parse_stalls(text: &str) -> Option<bool> {
    match text.trim().to_ascii_lowercase().as_str() {
        "" | "0" | "off" => Some(false),
        "report" | "verify" | "1" | "on" => Some(true),
        _ => None,
    }
}

/// The mode of the two independent switches together: `LARP_PIPE_AHEAD=1`
/// with `LARP_PIPE_STALLS` is the same combination as `LARP_PIPE_AHEAD=verify`.
fn combine(ahead: Mode, stalls: bool) -> Mode {
    match ahead {
        Mode::Ahead if stalls => Mode::Verify,
        Mode::Ahead | Mode::Verify => ahead,
        Mode::Off if stalls => Mode::Census,
        Mode::Off => Mode::Off,
        Mode::Census => Mode::Census,
    }
}

fn resolve() -> Mode {
    let ahead_text = std::env::var("LARP_PIPE_AHEAD").unwrap_or_default();
    let ahead = parse_ahead(&ahead_text).unwrap_or_else(|| {
        tracing::warn!("pipeline stalls: LARP_PIPE_AHEAD={ahead_text} is none of 1 and verify; off");
        Mode::Off
    });
    let stalls_text = std::env::var("LARP_PIPE_STALLS").unwrap_or_default();
    let stalls = parse_stalls(&stalls_text).unwrap_or_else(|| {
        tracing::warn!("pipeline stalls: LARP_PIPE_STALLS={stalls_text} is none of report, verify and 1; off");
        false
    });
    let mode = combine(ahead, stalls);
    if mode != Mode::Off {
        tracing::info!(
            ahead = %if ahead_text.trim().is_empty() { "unset".to_owned() } else { ahead_text.trim().to_owned() },
            stalls = %if stalls_text.trim().is_empty() { "unset".to_owned() } else { stalls_text.trim().to_owned() },
            "pipeline stalls (LARP_PIPE_AHEAD, LARP_PIPE_STALLS): {}",
            match mode {
                Mode::Off => "off",
                Mode::Census => "report only: pipelines created and waited for in the world are counted; nothing changes",
                Mode::Ahead => "pipelines created or first bound in the world are started at the front of the makers' \
                               queue and kept; a lane never makes one; keys join the next start's warm list",
                Mode::Verify => "as LARP_PIPE_AHEAD=1, and the census with the pipelines started ahead, found ready, \
                                 still waited for and added to the warm list",
            }
        );
    }
    mode
}

pub(in crate::pipeline) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(resolve)
}

/// Whether the behaviour is on.
pub(in crate::pipeline) fn on() -> bool {
    matches!(mode(), Mode::Ahead | Mode::Verify)
}

/// Whether the census is on (its lines and counts).
fn census() -> bool {
    matches!(mode(), Mode::Census | Mode::Verify)
}

/// Whether anything at all is tracked (the behaviour or the census).
pub(in crate::pipeline) fn watching() -> bool {
    mode() != Mode::Off
}

/// Whether the drawn list is written for this switch (`super::keep`), even
/// with `LARP_KEEP_DRAWN` and `LARP_WARM` off: the next start's warm needs
/// the keys of the pipelines first created in play.
pub(in crate::pipeline) fn records() -> bool {
    on()
}

// --- the world ---------------------------------------------------------------

/// The world has been drawn: creations and waits are counted from then on.
static ARMED: AtomicBool = AtomicBool::new(false);

/// Whether the world is being drawn (armed once, never unarmed: a hitch
/// frame of a second under the draw mark is still the world).
pub(in crate::pipeline) fn in_world() -> bool {
    ARMED.load(Relaxed) || super::warm::in_play()
}

/// Called once a second by the host's sweep (`blobs::save_soon`): arms the
/// census at the first second of 500 or more draws a frame, and says the 5 s
/// line.
pub(in crate::pipeline) fn tick() {
    if !watching() {
        return;
    }
    arm();
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    if !in_world() {
        return;
    }
    let due = stats.last_line.is_none_or(|at| at.elapsed() >= Duration::from_secs(5));
    if !due {
        return;
    }
    stats.last_line = Some(Instant::now());
    let window = std::mem::take(&mut stats.window);
    drop(stats);
    if window.any() {
        say("5 s", &window);
    }
}

fn arm() {
    if ARMED.load(Relaxed) {
        return;
    }
    struct Sample {
        frame: u64,
        drawn: u64,
        at: Instant,
    }
    static SAMPLE: Mutex<Option<Sample>> = Mutex::new(None);
    let now = Instant::now();
    let frame = crate::frame::current();
    let drawn = crate::draw::drawn();
    let mut sample = SAMPLE.lock().unwrap_or_else(|e| e.into_inner());
    match sample.as_mut() {
        None => *sample = Some(Sample { frame, drawn, at: now }),
        Some(last) => {
            if now.duration_since(last.at) < Duration::from_millis(900) {
                return;
            }
            let frames = frame.saturating_sub(last.frame);
            let draws = drawn.saturating_sub(last.drawn);
            (last.frame, last.drawn, last.at) = (frame, drawn, now);
            if frames == 0 || draws / frames < WORLD_DRAWS {
                return;
            }
            if !ARMED.swap(true, Relaxed) {
                tracing::info!(
                    frame,
                    draws_a_frame = draws / frames,
                    "pipeline stalls: in the world from this frame; host pipelines created and waited for from here are \
                     counted"
                );
            }
        }
    }
}

// --- the counts --------------------------------------------------------------

const KIND_NAMES: [&str; 5] = ["compute", "graphics", "mesh", "variant", "sibling"];
const KIND_COMPUTE: usize = 0;
const KIND_GRAPHICS: usize = 1;
const KIND_MESH: usize = 2;
const KIND_VARIANT: usize = 3;
const KIND_SIBLING: usize = 4;

const BY_NAMES: [&str; 2] = ["lane", "title"];
const BY_LANE: usize = 0;
const BY_TITLE: usize = 1;

const STILL_NAMES: [&str; 3] = ["making", "queued", "other"];

/// What one kind of event did: creations, waits, the ahead counts.
#[derive(Clone, Copy, Default)]
struct Tally {
    made: [u64; KIND_NAMES.len()],
    slow: u64,
    slow_us: u64,
    slow_longest_us: u64,
    blob: u64,
    compiled: u64,
    refused: u64,
    wait_n: [u64; 2],
    wait_us: [u64; 2],
    wait_longest_us: [u64; 2],
    wait_over_5ms: [u64; 2],
    ahead_creation: u64,
    ahead_bind: u64,
    found_ready: u64,
    found_ready_us: u64,
    still_n: [u64; 3],
    still_us: [u64; 3],
    still_longest_us: [u64; 3],
    warm_added: u64,
}

impl Tally {
    fn any(&self) -> bool {
        self.made.iter().any(|&n| n != 0)
            || self.wait_n.iter().any(|&n| n != 0)
            || self.ahead_creation != 0
            || self.ahead_bind != 0
            || self.warm_added != 0
    }

    fn merge(&mut self, other: &Tally) {
        for (to, from) in self.made.iter_mut().zip(&other.made) {
            *to += from;
        }
        self.slow += other.slow;
        self.slow_us += other.slow_us;
        self.slow_longest_us = self.slow_longest_us.max(other.slow_longest_us);
        self.blob += other.blob;
        self.compiled += other.compiled;
        self.refused += other.refused;
        for i in 0..2 {
            self.wait_n[i] += other.wait_n[i];
            self.wait_us[i] += other.wait_us[i];
            self.wait_longest_us[i] = self.wait_longest_us[i].max(other.wait_longest_us[i]);
            self.wait_over_5ms[i] += other.wait_over_5ms[i];
        }
        self.ahead_creation += other.ahead_creation;
        self.ahead_bind += other.ahead_bind;
        self.found_ready += other.found_ready;
        self.found_ready_us += other.found_ready_us;
        for i in 0..3 {
            self.still_n[i] += other.still_n[i];
            self.still_us[i] += other.still_us[i];
            self.still_longest_us[i] = self.still_longest_us[i].max(other.still_longest_us[i]);
        }
        self.warm_added += other.warm_added;
    }
}

struct Stats {
    /// Since the world was drawn.
    total: Tally,
    /// Since the last 5 s line.
    window: Tally,
    /// Before the world (the menu's warm): summed, never printed per event.
    before: Tally,
    last_line: Option<Instant>,
}

static STATS: Mutex<Stats> = Mutex::new(Stats {
    total: Tally {
        made: [0; KIND_NAMES.len()],
        slow: 0,
        slow_us: 0,
        slow_longest_us: 0,
        blob: 0,
        compiled: 0,
        refused: 0,
        wait_n: [0; 2],
        wait_us: [0; 2],
        wait_longest_us: [0; 2],
        wait_over_5ms: [0; 2],
        ahead_creation: 0,
        ahead_bind: 0,
        found_ready: 0,
        found_ready_us: 0,
        still_n: [0; 3],
        still_us: [0; 3],
        still_longest_us: [0; 3],
        warm_added: 0,
    },
    window: Tally {
        made: [0; KIND_NAMES.len()],
        slow: 0,
        slow_us: 0,
        slow_longest_us: 0,
        blob: 0,
        compiled: 0,
        refused: 0,
        wait_n: [0; 2],
        wait_us: [0; 2],
        wait_longest_us: [0; 2],
        wait_over_5ms: [0; 2],
        ahead_creation: 0,
        ahead_bind: 0,
        found_ready: 0,
        found_ready_us: 0,
        still_n: [0; 3],
        still_us: [0; 3],
        still_longest_us: [0; 3],
        warm_added: 0,
    },
    before: Tally {
        made: [0; KIND_NAMES.len()],
        slow: 0,
        slow_us: 0,
        slow_longest_us: 0,
        blob: 0,
        compiled: 0,
        refused: 0,
        wait_n: [0; 2],
        wait_us: [0; 2],
        wait_longest_us: [0; 2],
        wait_over_5ms: [0; 2],
        ahead_creation: 0,
        ahead_bind: 0,
        found_ready: 0,
        found_ready_us: 0,
        still_n: [0; 3],
        still_us: [0; 3],
        still_longest_us: [0; 3],
        warm_added: 0,
    },
    last_line: None,
});

/// Bumps the total and the window (in the world only).
fn bump(f: impl Fn(&mut Tally)) {
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    if !in_world() {
        return;
    }
    f(&mut stats.total);
    f(&mut stats.window);
}

// --- what the makers and the askers say --------------------------------------

/// Who made a pipeline.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(in crate::pipeline) enum By {
    /// A lane's thread (`LARP_LANES`).
    Lane,
    /// A thread of the title's (recording, render, submit).
    Title,
    /// One of the host pipeline workers.
    Worker,
    /// One of the urgent threads (`LARP_FIRST_DRAW=verify`).
    Urgent,
    /// The calling thread where no worker runs (`LARP_PIPELINE_WORKERS`).
    Caller,
}

impl By {
    /// The maker of a pipeline made by `make_here`: a lane or a title thread.
    pub(in crate::pipeline) fn here() -> By {
        if crate::lane::is_lane_thread() { By::Lane } else { By::Title }
    }

    fn text(self) -> &'static str {
        match self {
            By::Lane => "lane",
            By::Title => "title",
            By::Worker => "worker",
            By::Urgent => "urgent",
            By::Caller => "caller",
        }
    }
}

/// The kind of a pipeline for the census.
fn kind_of(p: &Pending) -> usize {
    if p.base.is_some() {
        KIND_VARIANT
    } else if p.computes() {
        KIND_COMPUTE
    } else if p.shaders.iter().any(|s| s.stage == "mesh") {
        KIND_MESH
    } else if super::keep::is_drawn_sibling(p) {
        KIND_SIBLING
    } else {
        KIND_GRAPHICS
    }
}

/// A host pipeline was made in `took`, on `by`, with `parts` from the blob
/// path. Called by every maker (a lane or title thread, a worker, an urgent
/// thread) with the parts of its thread.
pub(in crate::pipeline) fn made(p: &Pending, by: By, took: Duration, parts: Parts) {
    if !watching() {
        return;
    }
    // A make passed over because its blob is on disk creates nothing; one
    // with no host call and no pipeline failed before the driver.
    if parts.calls == 0 && !p.made.get().is_some_and(|made| made.is_some()) {
        return;
    }
    let kind = kind_of(p);
    let us = took.as_micros() as u64;
    let slow = took >= SLOW;
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    let in_world = in_world();
    let t = if in_world { &mut stats.total } else { &mut stats.before };
    t.made[kind] += 1;
    if slow {
        t.slow += 1;
        t.slow_us += us;
        t.slow_longest_us = t.slow_longest_us.max(us);
    }
    match parts.found {
        "blob" => t.blob += 1,
        "refused" => {
            t.refused += 1;
            t.compiled += 1;
        }
        "no blob" | "damaged" => t.compiled += 1,
        _ => {}
    }
    if in_world {
        let w = &mut stats.window;
        w.made[kind] += 1;
        if slow {
            w.slow += 1;
            w.slow_us += us;
            w.slow_longest_us = w.slow_longest_us.max(us);
        }
        match parts.found {
            "blob" => w.blob += 1,
            "refused" => {
                w.refused += 1;
                w.compiled += 1;
            }
            "no blob" | "damaged" => w.compiled += 1,
            _ => {}
        }
    }
    let line = in_world && slow && census();
    drop(stats);
    if line {
        let ms = |us: u64| format!("{:.1}", us as f64 / 1e3);
        let accounted = parts.read_us + parts.load_us + parts.compile_us + parts.get_blob_us;
        let waited_by = match p.wait_by.load(Relaxed) {
            0 => "none",
            1 => "lane",
            2 => "title",
            _ => "lane+title",
        };
        tracing::info!(
            kind = KIND_NAMES[kind],
            key = %p.key,
            by = by.text(),
            frame = crate::frame::current(),
            ms = %ms(us),
            found = parts.found,
            refused_code = %format!("{:#x}", parts.refused as u32),
            read_ms = %ms(parts.read_us),
            load_ms = %ms(parts.load_us),
            compile_ms = %ms(parts.compile_us),
            get_blob_ms = %ms(parts.get_blob_us),
            other_ms = %ms(us.saturating_sub(accounted)),
            blob_kb = parts.bytes / 1024,
            on_used_list = super::keep::on_list(&p.key),
            warmed = p.warmed.load(Relaxed),
            deferred = p.deferred.load(Relaxed),
            waiters = p.waiters.load(Relaxed),
            waiter_lane = p.waiter_lane.load(Relaxed),
            waited_ms = format_args!("{:.1}", p.wait_us.load(Relaxed) as f64 / 1e3),
            waited_by,
            in_play = in_world,
            "pipeline stalls: a host pipeline was created in the world, in parts (found on disk: blob, no blob, \
             damaged, refused; read, load from the blob, compile without, GetCachedBlob, other = translation and root \
             signature)"
        );
    }
}

/// A draw or dispatch asked for `p` at `began` (it was not made then), and
/// the answer was `ready`; `lane`: the ask was on a lane's thread.
pub(in crate::pipeline) fn asked(p: &Pending, began: Instant, ready: bool, lane: bool) {
    if !watching() {
        return;
    }
    let took = began.elapsed();
    let us = took.as_micros() as u64;
    let by = if lane { BY_LANE } else { BY_TITLE };
    let ahead = p.ahead.load(Relaxed);
    let reason = if ready {
        0
    } else {
        match p.queue_state.load(Relaxed) {
            super::MAKING => 0,
            super::QUEUED | super::REQUESTED => 1,
            _ => 2,
        }
    };
    p.wait_us.fetch_add(us, Relaxed);
    p.wait_by.fetch_or(if lane { 1 } else { 2 }, Relaxed);
    bump(|t| {
        t.wait_n[by] += 1;
        t.wait_us[by] += us;
        t.wait_longest_us[by] = t.wait_longest_us[by].max(us);
        if us >= 5_000 {
            t.wait_over_5ms[by] += 1;
        }
        if ahead && !ready {
            t.still_n[reason] += 1;
            t.still_us[reason] += us;
            t.still_longest_us[reason] = t.still_longest_us[reason].max(us);
        }
    });
    if census() && in_world() && took >= SLOW {
        tracing::info!(
            kind = KIND_NAMES[kind_of(p)],
            key = %p.key,
            by = BY_NAMES[by],
            frame = crate::frame::current(),
            ms = %format!("{:.1}", us as f64 / 1e3),
            ready,
            ahead,
            still = if ready { "made" } else { STILL_NAMES[reason] },
            "pipeline stalls: a draw or dispatch waited for a host pipeline in the world"
        );
    }
}

/// A pipeline started ahead was found made at its first ask.
pub(in crate::pipeline) fn found_ready(p: &Pending) {
    if !watching() || !in_world() || !p.ahead.load(Relaxed) {
        return;
    }
    bump(|t| {
        t.found_ready += 1;
        t.found_ready_us += crate::host::now_us().saturating_sub(p.ahead_at.load(Relaxed));
    });
}

/// A pipeline was started ahead at the title's creation of it.
pub(in crate::pipeline) fn start_at_creation(p: &std::sync::Arc<Pending>) {
    start(p, true);
}

/// A list first bound `p`: start its making before the draw that needs it.
pub(in crate::pipeline) fn start_at_bind(p: &std::sync::Arc<Pending>) {
    start(p, false);
}

fn start(p: &std::sync::Arc<Pending>, at_creation: bool) {
    if !on() || !in_world() {
        return;
    }
    if p.made.get().is_some() || p.shaders.is_empty() || super::super::skipped_shader(&p.shaders).is_some() {
        return;
    }
    if p.ahead.swap(true, Relaxed) {
        return;
    }
    p.ahead_at.store(crate::host::now_us(), Relaxed);
    super::queue_front(p);
    bump(|t| {
        if at_creation {
            t.ahead_creation += 1;
        } else {
            t.ahead_bind += 1;
        }
    });
}

/// A key joined the next start's warm list (`true`: it was new there).
pub(in crate::pipeline) fn warm_added(added: bool) {
    if !watching() || !added {
        return;
    }
    bump(|t| t.warm_added += 1);
}

// --- the lines ---------------------------------------------------------------

/// Registers the exit line (once), when a switch is on.
pub(in crate::pipeline) fn register() {
    if !watching() {
        return;
    }
    static ONCE: Once = Once::new();
    ONCE.call_once(|| crate::stall::on_exit(at_exit));
}

fn at_exit() {
    let mut stats = STATS.lock().unwrap_or_else(|e| e.into_inner());
    let window = std::mem::take(&mut stats.window);
    stats.total.merge(&window);
    let total = stats.total;
    let before = stats.before;
    drop(stats);
    say("at exit", &total);
    say("before the world", &before);
}

fn say(at: &str, t: &Tally) {
    let kinds: Vec<String> = KIND_NAMES
        .iter()
        .zip(&t.made)
        .map(|(name, n)| format!("{name} {n}"))
        .collect();
    let waits: Vec<String> = BY_NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            format!(
                "{name} {} in {:.1} ms (longest {:.1}, over 5 ms {})",
                t.wait_n[i],
                t.wait_us[i] as f64 / 1e3,
                t.wait_longest_us[i] as f64 / 1e3,
                t.wait_over_5ms[i]
            )
        })
        .collect();
    let still: Vec<String> = STILL_NAMES
        .iter()
        .enumerate()
        .map(|(i, name)| {
            format!(
                "{name} {} in {:.1} ms (longest {:.1})",
                t.still_n[i],
                t.still_us[i] as f64 / 1e3,
                t.still_longest_us[i] as f64 / 1e3
            )
        })
        .collect();
    tracing::info!(
        at,
        creations = t.made.iter().sum::<u64>(),
        by_kind = %kinds.join(", "),
        slow = t.slow,
        slow_ms = format_args!("{:.1}", t.slow_us as f64 / 1e3),
        slow_longest_ms = format_args!("{:.1}", t.slow_longest_us as f64 / 1e3),
        from_blobs = t.blob,
        compiled = t.compiled,
        refused = t.refused,
        waits = %waits.join("; "),
        ahead_at_creation = t.ahead_creation,
        ahead_at_bind = t.ahead_bind,
        found_ready = t.found_ready,
        found_ready_lead_ms = format_args!("{:.1}", t.found_ready_us as f64 / 1e3),
        still_waited = %still.join("; "),
        warm_list_additions = t.warm_added,
        "pipeline stalls (LARP_PIPE_STALLS, LARP_PIPE_AHEAD): host pipelines created and waited for, split by kind, \
         by how they were made, and by who waited; the ahead counts are the pipelines started at a creation or a first \
         bind, found ready at their first ask (with the lead), still waited for, and added to the next start's warm list"
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn shader(stage: &'static str, bytes: &[u8]) -> Arc<crate::pipeline::Shader> {
        crate::pipeline::shader(stage, bytes)
    }

    #[test]
    fn switches_parse() {
        assert_eq!(parse_ahead(""), Some(Mode::Off));
        assert_eq!(parse_ahead("0"), Some(Mode::Off));
        assert_eq!(parse_ahead("off"), Some(Mode::Off));
        assert_eq!(parse_ahead("1"), Some(Mode::Ahead));
        assert_eq!(parse_ahead("on"), Some(Mode::Ahead));
        assert_eq!(parse_ahead("verify"), Some(Mode::Verify));
        assert_eq!(parse_ahead("report"), None);
        assert_eq!(parse_stalls("report"), Some(true));
        assert_eq!(parse_stalls("verify"), Some(true));
        assert_eq!(parse_stalls("1"), Some(true));
        assert_eq!(parse_stalls("off"), Some(false));
    }

    #[test]
    fn ahead_and_stalls_combine() {
        assert_eq!(combine(Mode::Ahead, true), Mode::Verify);
        assert_eq!(combine(Mode::Ahead, false), Mode::Ahead);
        assert_eq!(combine(Mode::Verify, true), Mode::Verify);
        assert_eq!(combine(Mode::Off, true), Mode::Census);
        assert_eq!(combine(Mode::Off, false), Mode::Off);
    }

    #[test]
    fn kinds_are_told_apart() {
        let vs = shader("vertex", b"ahead test vertex");
        let ps = shader("pixel", b"ahead test pixel");
        let cs = shader("compute", b"ahead test compute");
        let ms = shader("mesh", b"ahead test mesh");
        let graphics = Pending::new(vec![vs.clone(), ps.clone()], None);
        let compute = Pending::new(vec![cs], None);
        let mesh = Pending::new(vec![vs.clone(), ms], None);
        assert_eq!(kind_of(&graphics), KIND_GRAPHICS);
        assert_eq!(kind_of(&compute), KIND_COMPUTE);
        assert_eq!(kind_of(&mesh), KIND_MESH);
        let base = Arc::new(Pending::new(vec![vs, ps], None));
        assert_eq!(kind_of(&Pending::quad_of(&base)), KIND_VARIANT);
    }

    #[test]
    fn a_plain_thread_is_no_lane() {
        assert!(!crate::lane::is_lane_thread());
    }

    #[test]
    fn a_tally_says_what_it_counted() {
        let mut t = Tally::default();
        assert!(!t.any());
        t.made[KIND_GRAPHICS] = 2;
        t.wait_n[BY_LANE] = 1;
        t.wait_us[BY_LANE] = 2188_810;
        t.wait_longest_us[BY_LANE] = 2188_810;
        t.ahead_creation = 1;
        assert!(t.any());
        let mut other = Tally::default();
        other.made[KIND_COMPUTE] = 1;
        other.still_n[1] = 1;
        other.still_us[1] = 12_000;
        t.merge(&other);
        assert_eq!(t.made[KIND_GRAPHICS], 2);
        assert_eq!(t.made[KIND_COMPUTE], 1);
        assert_eq!(t.still_n[1], 1);
        assert_eq!(t.wait_longest_us[BY_LANE], 2188_810);
    }
}
