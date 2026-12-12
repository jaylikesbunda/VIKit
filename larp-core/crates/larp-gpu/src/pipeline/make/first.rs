//! Pipelines made at a first draw, `LARP_FIRST_DRAW` (off unset):
//!
//! - `report`: nothing changes. Every make on a title thread is split into
//!   its parts (`super::super::blobs::take_parts`: what was found on disk,
//!   read, load and compile milliseconds, the blob's bytes) and one INFO
//!   line is said for each of 50 ms or more, with what the other threads
//!   were doing in the host then (creations running, workers and title
//!   threads making, the submitting thread). Counted: waits for a worker
//!   ([`worker_waited`]); creations in play, whether on a thread that also
//!   draws, and their lead time to the first draw ([`created`],
//!   [`first_ask`]); the sibling class of each first-draw make in play
//!   (state sibling of a drawn pipeline, shares its pixel stage, shares its
//!   geometry stages, unrelated, on the drawn list itself, quad variant);
//!   and what a late draw (mode `1`) would have cost: for each
//!   first-draw make in play the frames its draw would have been left out
//!   (1, 2, 3, more; make ms over the frame time), by mesh stage, vertex
//!   input and screen pass. A 20 s line while counts change, and one at the
//!   end.
//! - `verify`: the same picture; in play no title thread makes a pipeline.
//!   Two threads `larp-pipelines-urgent-N` (normal priority, not bound to
//!   the slow cores by `LARP_BULK_CORES`) take only the pipelines asked for
//!   (`super::Queue::urgent`, then `requested`); a creation in play is
//!   handed to them at once and kept (`Pending::wanted`), and a draw whose
//!   pipeline is not made waits for them (`super::wait_for`). Must be zero:
//!   `title_thread_makes_in_play`.
//! - `1`: in play, a graphics draw with a mesh stage or vertex inputs may
//!   be left out until its pipeline is ready; lasting work still waits.
//! - `LARP_URGENT_THREADS` (6 Dec; only with `verify` or `1`): `report`, a line
//!   every 5 s and at exit with each urgent thread's priority, processors,
//!   makes and ms, and the blob loads that waited while a blob-less compile
//!   ran; `1`, as report, the urgent threads at highest priority and bound
//!   as the layer's frame threads, and a third, `larp-pipelines-urgent-blob`,
//!   that takes only asks with a blob to load ([`next_blob`]).
//!
//! "In play": from the first return of the title's wait at its render
//! phases (`super::wait_until_all_made`) after the menu's warm is over, or
//! (the title builds its phases once, during the warm, so that alone never
//! arms) from the first second after the warm averaging 500 or more draws
//! a frame ([`arm_by_draws`], 6 Dec).
//!
//! What waiting for an urgent thread gains over making on the title thread:
//! for a pipeline first asked for at its draw (the steady 12-19 ms loads
//! from a blob), nothing: the same work on another thread plus a hand-over,
//! the title thread blocked all along. The gain is for a pipeline the title
//! creates in play: its making starts at its creation, not at its first
//! draw, so the wait is shorter by the lead time `report` measures
//! (`lead_to_first_draw`); and `verify` proves the worker path that a late
//! draw (mode `1`) needs, with nothing made on title threads.
//!
//! Not built here (left for later): `LARP_KEEP_SIBLINGS`
//! (`super::keep::kept_at_warm` also keeping the state siblings of listed
//! pipelines up to `LARP_KEEP_MB`, built only if this report shows half or
//! more of the first-draw makes are state siblings; `listed_siblings` and
//! their MB below are its premise).

use std::cell::Cell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Pending;
use crate::pipeline::blobs::Parts;

#[derive(Clone, Copy, PartialEq, Debug)]
enum Mode {
    Off,
    Report,
    Verify,
    Live,
}

fn parse_mode(text: &str) -> Option<Mode> {
    match text.trim() {
        "" | "0" | "off" => Some(Mode::Off),
        "report" => Some(Mode::Report),
        "verify" => Some(Mode::Verify),
        "1" | "on" => Some(Mode::Live),
        _ => None,
    }
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let text = std::env::var("LARP_FIRST_DRAW").unwrap_or_default();
        let mode = parse_mode(&text).unwrap_or_else(|| {
            tracing::warn!("first draw: LARP_FIRST_DRAW={text} is none of report, verify and 1; off");
            Mode::Off
        });
        if mode != Mode::Off {
            tracing::info!(
                mode = ?mode,
                "first draw (LARP_FIRST_DRAW): {}",
                if mode == Mode::Live {
                    "in play, unfinished mesh or vertex-input draws are left out while urgent threads make their pipelines"
                } else if mode == Mode::Verify {
                    "in play, pipelines asked for are made by two urgent threads, never by a title thread; counted as \
                     in report"
                } else {
                    "report only: makes on title threads split into parts, waits, creations in play, sibling classes \
                     and would-be-late frames counted"
                }
            );
        }
        mode
    })
}

/// Whether the switch is on.
pub(in crate::pipeline) fn on() -> bool {
    mode() != Mode::Off
}

/// The frame play began in ([`phases_built`]), `u64::MAX` before.
static IN_PLAY: AtomicU64 = AtomicU64::new(u64::MAX);

/// Whether play has begun (never with the switch off).
pub(in crate::pipeline) fn in_play() -> bool {
    IN_PLAY.load(Relaxed) != u64::MAX
}

/// Whether pipelines asked for now go to the urgent threads (`verify`, in
/// play).
pub(in crate::pipeline) fn urgent_in_play() -> bool {
    matches!(mode(), Mode::Verify | Mode::Live) && in_play()
}

fn skip_decision(mode: Mode, play: bool, computes: bool, lasting: bool, class: usize) -> bool {
    mode == Mode::Live && play && !computes && !lasting && class < 2
}

pub(in crate::pipeline) fn skips_draw(p: &Pending) -> bool {
    skip_decision(mode(), in_play(), p.computes(), p.lasting(), late_class(p))
}

static SKIPPED_IN_PLAY: AtomicU64 = AtomicU64::new(0);

pub(in crate::pipeline) fn skipped_draw() {
    count(&SKIPPED_IN_PLAY);
}

/// The title's wait at its render phases returned (`super::wait_until_all_made`):
/// play begins here if the menu's warm is over.
pub(in crate::pipeline) fn phases_built() {
    if !on() {
        return;
    }
    PHASES_BUILT.store(true, Relaxed);
    if !super::bulk::WARM_OVER.load(Relaxed) {
        tracing::debug!("first draw: the title's render phases are built during the menu's warm; not yet in play");
        return;
    }
    let frame = crate::frame::current();
    if IN_PLAY.compare_exchange(u64::MAX, frame, Relaxed, Relaxed).is_ok() {
        tracing::info!(frame, "first draw (LARP_FIRST_DRAW): in play from this frame (the title's render phases are built)");
    }
}

/// The title's render phases were built ([`phases_built`]), warm or not.
static PHASES_BUILT: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Draws a frame from which the world is taken to be shown (the drive
/// bench's own "world reached" mark is 500 a frame over 5 s).
const WORLD_DRAWS: u64 = 500;

/// The second way into play, from [`tick`] (once a second): the title
/// builds its render phases once, during the menu's warm (6 Dec flights:
/// 3 s before the warm ends), so [`phases_built`] alone never arms. After
/// the warm (or after the phases were built, where there is no warm hold),
/// the first second averaging [`WORLD_DRAWS`] or more draws a frame
/// begins play.
fn arm_by_draws(frames: u64, draws: u64) {
    if in_play() || frames == 0 || draws / frames < WORLD_DRAWS {
        return;
    }
    if !(super::bulk::WARM_OVER.load(Relaxed) || PHASES_BUILT.load(Relaxed)) {
        return;
    }
    let frame = crate::frame::current();
    if IN_PLAY.compare_exchange(u64::MAX, frame, Relaxed, Relaxed).is_ok() {
        tracing::info!(
            frame,
            draws_a_frame = draws / frames,
            "first draw (LARP_FIRST_DRAW): in play from this frame (warm over and the world drawn: {WORLD_DRAWS} or more draws a frame over a second)"
        );
    }
}

/// A count, its total (in microseconds) and the longest.
struct Timed([AtomicU64; 3]);

impl Timed {
    const fn new() -> Timed {
        Timed([const { AtomicU64::new(0) }; 3])
    }

    fn add(&self, took: Duration) {
        self.add_us(took.as_micros() as u64);
    }

    fn add_us(&self, us: u64) {
        self.0[0].fetch_add(1, Relaxed);
        self.0[1].fetch_add(us, Relaxed);
        self.0[2].fetch_max(us, Relaxed);
        EVENTS.fetch_add(1, Relaxed);
    }

    fn text(&self) -> String {
        let ms = |i: usize| self.0[i].load(Relaxed) as f64 / 1e3;
        format!("{} in {:.1} ms, longest {:.1} ms", self.0[0].load(Relaxed), ms(1), ms(2))
    }
}

/// Anything counted (the 20 s line is said when this changed).
static EVENTS: AtomicU64 = AtomicU64::new(0);

fn count(c: &AtomicU64) {
    c.fetch_add(1, Relaxed);
    EVENTS.fetch_add(1, Relaxed);
}

/// Makes of this length or more get a line of their own.
const SLOW: Duration = Duration::from_millis(50);

// --- the frame time, for the would-be-late frames ---------------------------

/// The frame time estimate in µs: the median of the last 20 one-second
/// means ([`tick`]); 33.3 ms before there are any.
static FRAME_US: AtomicU64 = AtomicU64::new(33_333);

fn frame_ms() -> f64 {
    FRAME_US.load(Relaxed) as f64 / 1e3
}

/// Called once a second by the host's sweep (`blobs::save_soon`): the frame
/// time sample, and the 20 s line when counts changed.
pub(in crate::pipeline) fn tick() {
    if !on() {
        return;
    }
    struct Rate {
        frame: u64,
        at: Instant,
        drawn: u64,
        means: VecDeque<u64>,
        said: Instant,
        said_events: u64,
    }
    static RATE: Mutex<Option<Rate>> = Mutex::new(None);
    let mut rate = RATE.lock().unwrap_or_else(|e| e.into_inner());
    let now = Instant::now();
    let frame = crate::frame::current();
    let drawn = crate::draw::drawn();
    if rate.is_none() {
        *rate = Some(Rate { frame, at: now, drawn, means: VecDeque::new(), said: now, said_events: 0 });
        return;
    }
    let Some(r) = rate.as_mut() else { return };
    let frames = frame.saturating_sub(r.frame);
    arm_by_draws(frames, drawn.saturating_sub(r.drawn));
    r.drawn = drawn;
    if frames > 0 {
        r.means.push_back(now.duration_since(r.at).as_micros() as u64 / frames);
        if r.means.len() > 20 {
            r.means.pop_front();
        }
        let mut sorted: Vec<u64> = r.means.iter().copied().collect();
        sorted.sort_unstable();
        FRAME_US.store(sorted[sorted.len() / 2], Relaxed);
    }
    (r.frame, r.at) = (frame, now);
    let events = EVENTS.load(Relaxed);
    if now.duration_since(r.said) >= Duration::from_secs(20) && events != r.said_events {
        (r.said, r.said_events) = (now, events);
        drop(rate);
        say("every 20 s");
    }
}

// --- what other threads do --------------------------------------------------

/// What the other threads were doing in the host as a make began.
#[derive(Clone, Copy, Default)]
pub(in crate::pipeline) struct Before {
    creations: usize,
    workers: u64,
    title: u64,
    urgent: u64,
}

/// [`Before`] now (nothing with the switch off). Called before this thread's
/// make is counted anywhere but in `HERE_NOW`/`URGENT_BUSY`.
pub(in crate::pipeline) fn before(on_title: bool) -> Before {
    if !on() {
        return Before::default();
    }
    Before {
        creations: crate::pipeline::blobs::calls_running(),
        workers: super::BUSY.load(Relaxed),
        title: super::HERE_NOW.load(Relaxed).saturating_sub(u64::from(on_title)),
        urgent: URGENT_BUSY.load(Relaxed).saturating_sub(u64::from(!on_title)),
    }
}

// --- signatures and sibling classes ----------------------------------------

/// The shader set of a pipeline: all its shaders, its geometry stages, its
/// pixel stage (0: none).
#[derive(Clone, Copy)]
struct Sig {
    full: u64,
    geometry: u64,
    pixel: u64,
}

fn sig_of(p: &Pending) -> Sig {
    let fnv = |h: u64, s: &str| s.bytes().fold(h, |h, b| (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3));
    const BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    let (mut full, mut geometry, mut pixel) = (BASIS, BASIS, 0);
    for s in &p.shaders {
        full = fnv(fnv(full, s.stage), &s.hash);
        match s.stage {
            "pixel" => pixel = fnv(fnv(BASIS, s.stage), &s.hash),
            "compute" => {}
            _ => geometry = fnv(fnv(geometry, s.stage), &s.hash),
        }
    }
    Sig { full, geometry, pixel }
}

/// Sibling classes of a first-draw make (by its first ask, [`first_ask`]).
const CLASSES: [&str; 6] = ["state_sibling", "shares_pixel", "shares_geometry", "unrelated", "on_drawn_list", "quad_variant"];
const UNCLASSED: u8 = u8::MAX;

/// Shader sets of the pipelines drawn: those the drawn list of earlier runs
/// names (`super::keep`) and those first asked for in this run.
#[derive(Default)]
struct Drawn {
    full: HashSet<u64>,
    geometry: HashSet<u64>,
    pixel: HashSet<u64>,
}

static DRAWN: Mutex<Option<Drawn>> = Mutex::new(None);

impl Drawn {
    fn insert(&mut self, s: Sig) {
        self.full.insert(s.full);
        self.geometry.insert(s.geometry);
        if s.pixel != 0 {
            self.pixel.insert(s.pixel);
        }
    }
}

/// The listed creations (`super::listed`): key, shader set, whether the
/// drawn list names it; and the shader sets the drawn list names.
#[derive(Default)]
struct Listed {
    all: Vec<(u128, u64, bool)>,
    drawn: HashSet<u64>,
}

static LISTED: Mutex<Option<Listed>> = Mutex::new(None);

fn key_bits(key: &str) -> u128 {
    u128::from_str_radix(key, 16).unwrap_or_default()
}

/// A pipeline the list of earlier runs names was queued (`super::listed`).
pub(in crate::pipeline) fn listed(p: &Pending) {
    if !on() || p.computes() {
        return;
    }
    let sig = sig_of(p);
    let drawn = super::keep::on_list(&p.key);
    if drawn {
        DRAWN.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(Drawn::default).insert(sig);
    }
    let mut listed = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    let listed = listed.get_or_insert_with(Listed::default);
    listed.all.push((key_bits(&p.key), sig.full, drawn));
    if drawn {
        listed.drawn.insert(sig.full);
    }
}

/// The blob bytes of the pipelines the warm made or passed over, by key.
static WARM_BYTES: Mutex<Option<HashMap<u128, u64>>> = Mutex::new(None);

/// The warm made the pipeline with `key` for its blob alone, or passed it
/// over with its blob on disk, of `bytes` (0: not known).
pub(in crate::pipeline) fn warm_blob(key: &str, bytes: u64) {
    if !on() || bytes == 0 {
        return;
    }
    WARM_BYTES.lock().unwrap_or_else(|e| e.into_inner()).get_or_insert_with(HashMap::new).insert(key_bits(key), bytes);
}

/// The listed pipelines that are state siblings of a pipeline the drawn
/// list names (same shaders, other state) and not on it themselves; their
/// blobs' bytes, and those of them whose blob size is not known. Worked
/// out once, after the warm.
fn listed_siblings() -> Option<(u64, u64, u64)> {
    static DONE: OnceLock<(u64, u64, u64)> = OnceLock::new();
    if let Some(done) = DONE.get() {
        return Some(*done);
    }
    if !super::bulk::WARM_OVER.load(Relaxed) {
        return None;
    }
    let listed = LISTED.lock().unwrap_or_else(|e| e.into_inner());
    let bytes = WARM_BYTES.lock().unwrap_or_else(|e| e.into_inner());
    let (mut n, mut total, mut unknown) = (0, 0, 0);
    if let Some(listed) = listed.as_ref() {
        for (key, full, drawn) in &listed.all {
            if !drawn && listed.drawn.contains(full) {
                n += 1;
                match bytes.as_ref().and_then(|b| b.get(key)) {
                    Some(b) => total += b,
                    None => unknown += 1,
                }
            }
        }
    }
    Some(*DONE.get_or_init(|| (n, total, unknown)))
}

// --- in play: creations, first asks, makes ---------------------------------

thread_local! {
    /// This thread has asked for a pipeline at a draw or dispatch.
    static DRAWS: Cell<bool> = const { Cell::new(false) };
}

/// A draw or dispatch on this thread asks for a pipeline (`super::ready`).
pub(in crate::pipeline) fn drawing() {
    if on() {
        DRAWS.set(true);
    }
}

/// Creations in play: new to this run, and of a pipeline it had (the list
/// named it, or the title created it before); on a thread that also draws.
static CREATED_NEW: AtomicU64 = AtomicU64::new(0);
static CREATED_KNOWN: AtomicU64 = AtomicU64::new(0);
static CREATED_ON_DRAWING_THREAD: AtomicU64 = AtomicU64::new(0);
/// From a creation in play to the first draw with it; of those, the ones
/// made by then.
static LEAD: Timed = Timed::new();
static LEAD_MADE: AtomicU64 = AtomicU64::new(0);

/// The title created `p` (`super::created`); `new`: this run had no
/// pipeline with its key.
pub(in crate::pipeline) fn created(p: &Pending, new: bool) {
    if !on() || !in_play() {
        return;
    }
    count(if new { &CREATED_NEW } else { &CREATED_KNOWN });
    if DRAWS.get() {
        count(&CREATED_ON_DRAWING_THREAD);
    }
    if p.asked.load(Relaxed) == u64::MAX {
        let _ = p.created_in_play.compare_exchange(u64::MAX, crate::host::now_us(), Relaxed, Relaxed);
    }
}

/// A draw or dispatch first asked for `p` (`super::ready`): its sibling
/// class, worked out before it joins the drawn sets, and its lead time if
/// it was created in play.
pub(in crate::pipeline) fn first_ask(p: &Pending) {
    if !on() {
        return;
    }
    let stamp = p.created_in_play.load(Relaxed);
    if stamp != u64::MAX {
        LEAD.add_us(crate::host::now_us().saturating_sub(stamp));
        if p.made.get().is_some() {
            count(&LEAD_MADE);
        }
    }
    if p.computes() {
        return;
    }
    let sig = sig_of(p);
    let mut drawn = DRAWN.lock().unwrap_or_else(|e| e.into_inner());
    let drawn = drawn.get_or_insert_with(Drawn::default);
    let class = if p.base.is_some() {
        5
    } else if super::keep::on_list(&p.key) {
        4
    } else if drawn.full.contains(&sig.full) {
        0
    } else if sig.pixel != 0 && drawn.pixel.contains(&sig.pixel) {
        1
    } else if drawn.geometry.contains(&sig.geometry) {
        2
    } else {
        3
    };
    drawn.insert(sig);
    p.sibling.store(class, Relaxed);
}

/// Makes on title threads (all, and in play: must be zero in `verify`) and
/// the lines said for those of [`SLOW`] or more.
static TITLE_MAKES: Timed = Timed::new();
static TITLE_MAKES_IN_PLAY: Timed = Timed::new();
static SLOW_LINES: AtomicU64 = AtomicU64::new(0);
/// Waits of a title thread for a worker that had the pipeline (all, in play).
static WORKER_WAITS: Timed = Timed::new();
static WORKER_WAITS_IN_PLAY: Timed = Timed::new();
/// First-draw makes in play by sibling class ([`CLASSES`]).
static SIBLINGS: [AtomicU64; 6] = [const { AtomicU64::new(0) }; 6];
/// Would-be-late frames (1, 2, 3, more) by mesh stage, vertex input,
/// screen pass; and the names of the last two classes' pipelines.
static LATE: [[AtomicU64; 4]; 3] = [const { [const { AtomicU64::new(0) }; 4] }; 3];
const LATE_CLASSES: [&str; 3] = ["mesh", "vertex_input", "screen_pass"];
static LATE_NAMES: Mutex<[Vec<String>; 2]> = Mutex::new([Vec::new(), Vec::new()]);
const NAMES_KEPT: usize = 24;

/// The geometry class of a graphics pipeline ([`LATE_CLASSES`]).
fn late_class(p: &Pending) -> usize {
    if p.shaders.iter().any(|s| s.stage == "mesh") {
        return 0;
    }
    let graphics = p.graphics.as_deref().or_else(|| p.base.as_ref().and_then(|b| b.graphics.as_deref()));
    if graphics.is_some_and(|g| g.has_inputs()) { 1 } else { 2 }
}

/// Its shaders by the title's names (the hash where a container has none).
fn names(p: &Pending) -> String {
    let named: Vec<String> = p
        .shaders
        .iter()
        .map(|s| super::entry_name(&s.container.get(crate::memman::Kind::Container)).map_or_else(|| format!("{} {}", s.stage, s.hash), str::to_owned))
        .collect();
    named.join(" + ")
}

fn stages(p: &Pending) -> String {
    let stages: Vec<&str> = p.shaders.iter().map(|s| s.stage).collect();
    stages.join("+")
}

/// A first draw in play waited `took` for `p` to be made (on the title
/// thread, or by an urgent thread): its sibling class and the frames a
/// late draw would have been left out. Once per pipeline.
fn first_draw_make(p: &Pending, took: Duration) {
    if !in_play() || p.computes() || p.first_counted.swap(true, Relaxed) {
        return;
    }
    let class = p.sibling.load(Relaxed);
    if class != UNCLASSED {
        count(&SIBLINGS[usize::from(class).min(CLASSES.len() - 1)]);
    }
    let frames = (took.as_secs_f64() * 1e3 / frame_ms()).ceil().max(1.0) as usize;
    let geometry = late_class(p);
    count(&LATE[geometry][frames.min(4) - 1]);
    if geometry > 0 {
        let mut kept = LATE_NAMES.lock().unwrap_or_else(|e| e.into_inner());
        let kept = &mut kept[geometry - 1];
        if kept.len() < NAMES_KEPT {
            let name = names(p);
            if !kept.contains(&name) {
                kept.push(name);
            }
        }
    }
}

/// A title thread made `p` in `took` (`super::make_here`), with `parts`;
/// `warmed`: it had been released after the warm.
pub(in crate::pipeline) fn made_on_title(p: &Pending, warmed: bool, took: Duration, parts: Parts, before: Before) {
    if !on() {
        return;
    }
    TITLE_MAKES.add(took);
    if in_play() {
        TITLE_MAKES_IN_PLAY.add(took);
    }
    first_draw_make(p, took);
    if took >= SLOW {
        slow(p, "a title thread", warmed, took, parts, before);
    }
}

/// A title thread waited `took` for a worker making `p` (`super::wait_for`).
pub(in crate::pipeline) fn worker_waited(took: Duration) {
    if !on() {
        return;
    }
    WORKER_WAITS.add(took);
    if in_play() {
        WORKER_WAITS_IN_PLAY.add(took);
    }
}

/// The line of a make of [`SLOW`] or more.
fn slow(p: &Pending, by: &str, warmed: bool, took: Duration, parts: Parts, before: Before) {
    count(&SLOW_LINES);
    let ms = |us: u64| format!("{:.1}", us as f64 / 1e3);
    let accounted = parts.read_us + parts.load_us + parts.compile_us + parts.get_blob_us;
    tracing::info!(
        by,
        key = %p.key,
        stages = %stages(p),
        quad_variant = p.base.is_some(),
        released_after_warm = warmed,
        on_drawn_list = super::keep::on_list(&p.key),
        created_in_play = p.created_in_play.load(Relaxed) != u64::MAX,
        in_play = in_play(),
        frame = crate::frame::current(),
        ms = %ms(took.as_micros() as u64),
        found = parts.found,
        refused_code = %format!("{:#x}", parts.refused as u32),
        no_blob_from_host = parts.empty_blob,
        read_ms = %ms(parts.read_us),
        load_ms = %ms(parts.load_us),
        compile_ms = %ms(parts.compile_us),
        get_blob_ms = %ms(parts.get_blob_us),
        other_ms = %ms((took.as_micros() as u64).saturating_sub(accounted)),
        blob_kb = parts.bytes / 1024,
        host_creations = parts.calls,
        other_creations_running_at_start = before.creations,
        creations_running_at_end = crate::pipeline::blobs::calls_running(),
        workers_making_at_start = before.workers,
        other_title_threads_making_at_start = before.title,
        other_urgent_making_at_start = before.urgent,
        submitting_at_end = %crate::host::submitting_now(),
        frame_ms = %format!("{:.1}", frame_ms()),
        shaders = %names(p),
        "first draw (LARP_FIRST_DRAW): a make of 50 ms or more, in parts (found on disk: blob, no blob, damaged, \
         refused; read, load from the blob, compile without, GetCachedBlob, other = translation and root signature) \
         and what the other threads were doing in the host"
    );
}

// --- verify: the urgent threads ---------------------------------------------

/// Urgent threads making now; asked to taken; made; title threads' waits for
/// them; pipelines handed to them at a creation, and at a draw.
static URGENT_BUSY: AtomicU64 = AtomicU64::new(0);
static URGENT_TAKEN: Timed = Timed::new();
static URGENT_MADE: Timed = Timed::new();
static URGENT_WAITS: Timed = Timed::new();
static URGENT_FROM_CREATION: AtomicU64 = AtomicU64::new(0);
static URGENT_FROM_DRAW: AtomicU64 = AtomicU64::new(0);

/// Urgent threads making a pipeline now.
pub(in crate::pipeline) fn urgent_busy() -> u64 {
    URGENT_BUSY.load(Relaxed)
}

/// `p` was handed to the urgent threads, at a creation or a draw.
pub(in crate::pipeline) fn handed(p: &Pending, at_creation: bool) {
    let _ = p.urgent_at.compare_exchange(u64::MAX, crate::host::now_us(), Relaxed, Relaxed);
    count(if at_creation { &URGENT_FROM_CREATION } else { &URGENT_FROM_DRAW });
}

/// A title thread waited `took` for `p` handed to the urgent threads.
pub(in crate::pipeline) fn urgent_waited(p: &Pending, took: Duration) {
    URGENT_WAITS.add(took);
    first_draw_make(p, took);
}

/// The urgent threads are running (started on first use); whether there are any.
pub(in crate::pipeline) fn urgent_threads() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        // `LARP_URGENT_THREADS=1`: a third, for asks with a blob to load.
        let live = urgent_mode() == Urgent::Live;
        let threads: usize = if live { URGENT_MAX } else { 2 };
        let mut running = false;
        for i in 0..threads {
            let name = if i == BLOB_THREAD { "larp-pipelines-urgent-blob".to_owned() } else { format!("larp-pipelines-urgent-{i}") };
            let spawned = std::thread::Builder::new().name(name).spawn(move || urgent_thread(i));
            match spawned {
                Ok(_) => running = true,
                Err(e) => tracing::warn!(error = %e, "first draw: an urgent pipeline thread not started"),
            }
        }
        match urgent_mode() {
            Urgent::Off => tracing::info!(
                running,
                threads,
                "first draw: urgent pipeline threads started (normal priority, not bound to the \
                 slow cores)"
            ),
            Urgent::Report => tracing::info!(
                running,
                threads,
                "first draw: urgent pipeline threads started (normal priority, not bound to the \
                 slow cores); LARP_URGENT_THREADS=report: a line every 5 s and at exit"
            ),
            Urgent::Live => tracing::info!(
                running,
                threads,
                "first draw: urgent pipeline threads started; LARP_URGENT_THREADS=1: highest \
                 priority, bound as the layer's frame threads (the fast processors), the third (urgent-blob) only for \
                 asks with a blob to load (released after the warm, its blob on disk); a line every 5 s and at exit"
            ),
        }
        if running && urgent_mode() != Urgent::Off {
            let _ = std::thread::Builder::new().name("larp-urgent-watch".into()).spawn(urgent_watch);
        }
        running
    })
}

/// An urgent thread `i`: normal priority, on all of the process's
/// processors (`LARP_BULK_CORES` binds only the ordinary makers and the blob
/// writer); takes only what is asked for (`super::next_urgent`). With
/// `LARP_URGENT_THREADS=1`: highest priority, bound as a layer frame thread
/// (`crate::host::frame_thread`), and thread [`BLOB_THREAD`] takes only asks
/// with a blob to load ([`next_blob`]).
fn urgent_thread(i: usize) {
    let watched = urgent_mode() != Urgent::Off;
    let live = urgent_mode() == Urgent::Live;
    // SAFETY: plain calls on our own thread.
    // Keep fast blob-loading urgent-blob at highest priority, while heavy
    // shader-compiling urgent threads stay at normal priority so an uncached
    // compile does not preempt frame recording/render/relay threads.
    unsafe {
        use windows::Win32::System::Threading::*;
        let prio = if live && i == BLOB_THREAD { THREAD_PRIORITY_HIGHEST } else { THREAD_PRIORITY_NORMAL };
        let _ = SetThreadPriority(GetCurrentThread(), prio);
    }
    if live {
        // (The layer's binding for its frame threads: the fast processors
        // under `LARP_CORES=fast`, larp-hle's placement.)
        crate::host::frame_thread();
    }
    let slot = &SLOTS[i];
    if watched {
        note_self(slot);
        slot.idle_from.store(crate::host::now_us(), Relaxed);
        slot.started.store(true, Relaxed);
    }
    let blob_thread = live && i == BLOB_THREAD;
    loop {
        let p = if blob_thread { next_blob() } else { super::next_urgent() };
        let taken = crate::host::now_us();
        if watched {
            slot.idle_from.store(u64::MAX, Relaxed);
            slot.since.store(taken, Relaxed);
        }
        let asked = p.urgent_at.swap(u64::MAX, Relaxed);
        if asked != u64::MAX {
            URGENT_TAKEN.add_us(taken.saturating_sub(asked));
        }
        let predicted = has_blob(&p);
        URGENT_BUSY.fetch_add(1, Relaxed);
        let before = before(false);
        let warmed = p.warmed.load(Relaxed);
        let had = p.made.get().is_some();
        crate::pipeline::blobs::take_parts();
        let began = Instant::now();
        p.make();
        let took = began.elapsed();
        let parts = crate::pipeline::blobs::take_parts();
        if !had {
            super::ahead::made(&p, super::ahead::By::Urgent, took, parts);
        }
        URGENT_BUSY.fetch_sub(1, Relaxed);
        URGENT_MADE.add(took);
        if took >= SLOW && !p.computes() {
            slow(&p, "an urgent thread", warmed, took, parts, before);
        }
        if watched {
            urgent_made(i, asked, taken, crate::host::now_us(), parts.found, predicted);
            note_self(slot);
            slot.since.store(u64::MAX, Relaxed);
            slot.idle_from.store(crate::host::now_us(), Relaxed);
        }
        super::finished();
    }
}

// --- LARP_URGENT_THREADS: the urgent threads' priority, binding and blob thread

/// `LARP_URGENT_THREADS` (only with `LARP_FIRST_DRAW=verify`, where the
/// urgent threads run): unset/`0` as before; `report`: a line every 5 s and
/// at exit (per thread its priority, processors, makes and ms; blob loads
/// that waited while a blob-less compile ran on an urgent thread); `1`: as
/// report, the urgent threads at highest priority and bound as the layer's
/// frame threads, and a third thread only for asks with a blob to load.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Urgent {
    Off,
    Report,
    Live,
}

fn urgent_mode() -> Urgent {
    static MODE: OnceLock<Urgent> = OnceLock::new();
    *MODE.get_or_init(|| {
        let urgent = match std::env::var("LARP_URGENT_THREADS").as_deref().map(str::trim) {
            Err(_) | Ok("") | Ok("0") => Urgent::Off,
            Ok("report") => Urgent::Report,
            Ok("1") => Urgent::Live,
            Ok(other) => {
                tracing::warn!("urgent threads: LARP_URGENT_THREADS={other} is none of report and 1; off");
                Urgent::Off
            }
        };
        if urgent != Urgent::Off && !matches!(mode(), Mode::Verify | Mode::Live) {
            tracing::warn!(
                "urgent threads: LARP_URGENT_THREADS is set but the urgent threads run only with LARP_FIRST_DRAW=verify or 1; \
                 nothing changes and no line is said"
            );
        }
        urgent
    })
}

fn urgent_text() -> &'static str {
    match urgent_mode() {
        Urgent::Off => "unset",
        Urgent::Report => "report",
        Urgent::Live => "1",
    }
}

/// Urgent threads at most, and the index of the one for blob loads.
const URGENT_MAX: usize = 3;
const BLOB_THREAD: usize = 2;
/// An ask waiting this long with a thread idle that could take it is
/// counted (must be zero).
const NOT_TAKEN_US: u64 = 50_000;

/// One urgent thread's counts.
struct Slot {
    started: std::sync::atomic::AtomicBool,
    /// The make running now began (µs, `crate::host::now_us`); `u64::MAX`: none.
    since: AtomicU64,
    /// Idle (waiting for an ask) since (µs); `u64::MAX`: making.
    idle_from: AtomicU64,
    makes: AtomicU64,
    us: AtomicU64,
    loads: AtomicU64,
    compiles: AtomicU64,
    /// Its priority (relative) and processors, as it read them itself.
    priority: std::sync::atomic::AtomicI32,
    mask: AtomicU64,
}

impl Slot {
    const fn new() -> Slot {
        Slot {
            started: std::sync::atomic::AtomicBool::new(false),
            since: AtomicU64::new(u64::MAX),
            idle_from: AtomicU64::new(u64::MAX),
            makes: AtomicU64::new(0),
            us: AtomicU64::new(0),
            loads: AtomicU64::new(0),
            compiles: AtomicU64::new(0),
            priority: std::sync::atomic::AtomicI32::new(0),
            mask: AtomicU64::new(0),
        }
    }
}

static SLOTS: [Slot; URGENT_MAX] = [const { Slot::new() }; URGENT_MAX];

/// Blob loads that waited (ask to taken) while a blob-less compile ran on an
/// urgent thread: count and µs of the overlap; the asks taken that the
/// blob test called right / wrong / missed; the blob thread's makes that
/// compiled (the test was wrong: must be zero); asks waiting
/// [`NOT_TAKEN_US`] with a general urgent thread idle (dropped, must be
/// zero); asks with a blob waiting that long with the blob thread idle (must
/// be zero).
static LOAD_BEHIND_COMPILE: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static PREDICTED: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];
static BLOB_THREAD_COMPILES: AtomicU64 = AtomicU64::new(0);
static DROPPED: AtomicU64 = AtomicU64::new(0);
static BLOB_NOT_TAKEN: AtomicU64 = AtomicU64::new(0);
/// Blob-less compiles on urgent threads (begin, end µs), and blob loads'
/// waits (asked, taken µs) not yet settled ([`settle`]).
static COMPILES: Mutex<VecDeque<(u64, u64)>> = Mutex::new(VecDeque::new());
static PENDING_LOADS: Mutex<Vec<(u64, u64)>> = Mutex::new(Vec::new());
const KEPT_SPANS: usize = 1024;

/// Whether `p`, asked for, has a blob to load: it was made (or passed over)
/// for its blob alone and released after the warm (`Pending::warmed`), and
/// blobs are kept. The test is checked after each make by what the host
/// call found (`PREDICTED`).
fn has_blob(p: &Pending) -> bool {
    let has_dir = crate::pipeline::blobs::dir().is_some();
    let warmed = p.warmed.load(Relaxed);
    has_blob_with(warmed, has_dir, has_dir && !warmed && crate::pipeline::blobs::has_blob_for_key(&p.key))
}

fn has_blob_with(warmed: bool, has_dir: bool, indexed: bool) -> bool {
    has_dir && (warmed || indexed)
}

#[cfg(test)]
mod blob_tests {
    use super::{Mode, has_blob_with, parse_mode, skip_decision};

    #[test]
    fn indexed_unwarmed_pipeline_has_blob() {
        assert!(has_blob_with(false, true, true));
        assert!(has_blob_with(true, true, false));
        assert!(!has_blob_with(false, true, false));
        assert!(!has_blob_with(true, false, true));
    }

    #[test]
    fn live_skips_only_nonlasting_mesh_or_vertex_draws_in_play() {
        assert_eq!(parse_mode("1"), Some(Mode::Live));
        assert_eq!(parse_mode("verify"), Some(Mode::Verify));
        assert_eq!(parse_mode("invalid"), None);
        assert!(skip_decision(Mode::Live, true, false, false, 0));
        assert!(skip_decision(Mode::Live, true, false, false, 1));
        assert!(!skip_decision(Mode::Live, true, false, false, 2));
        assert!(!skip_decision(Mode::Live, true, false, false, 3));
        assert!(!skip_decision(Mode::Live, false, false, false, 0));
        assert!(!skip_decision(Mode::Live, true, true, false, 0));
        assert!(!skip_decision(Mode::Live, true, false, true, 0));
        assert!(!skip_decision(Mode::Verify, true, false, false, 0));
    }
}

/// The blob thread's next ask: the first asked for (handed to the urgent
/// threads, else asked by a draw) with a blob to load; never one without.
/// It passes a wake meant for the others on while a blob-less ask waits.
fn next_blob() -> std::sync::Arc<Pending> {
    let mut queue = super::QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        let asked = |p: &std::sync::Arc<Pending>| p.queue_state.load(Relaxed) == super::REQUESTED;
        let in_urgent = queue.urgent.iter().position(|p| asked(p) && has_blob(p));
        let in_requested =
            if in_urgent.is_none() { queue.requested.iter().position(|p| asked(p) && has_blob(p)) } else { None };
        let found = match (in_urgent, in_requested) {
            (Some(i), _) => queue.urgent.remove(i),
            (None, Some(i)) => queue.requested.remove(i),
            (None, None) => None,
        };
        if let Some(p) = found {
            p.queue_state.store(super::MAKING, Relaxed);
            return p;
        }
        if queue.urgent.iter().any(asked) {
            super::URGENT.notify_one();
        }
        queue = super::URGENT.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// The calling urgent thread's priority and processors, into its slot.
fn note_self(slot: &Slot) {
    use windows_sys::Win32::System::SystemInformation::GROUP_AFFINITY;
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadGroupAffinity, GetThreadPriority};
    // SAFETY: plain queries of our own thread.
    unsafe {
        let me = GetCurrentThread();
        slot.priority.store(GetThreadPriority(me), Relaxed);
        let mut affinity: GROUP_AFFINITY = std::mem::zeroed();
        if GetThreadGroupAffinity(me, &mut affinity) != 0 {
            slot.mask.store(affinity.Mask as u64, Relaxed);
        }
    }
}

/// Urgent thread `i` made an ask taken at `taken` (asked at `asked`,
/// `u64::MAX` if not handed) by `ended`; `found`: what the host call found
/// (`blobs::Parts::found`); `predicted`: [`has_blob`] at its taking.
fn urgent_made(i: usize, asked: u64, taken: u64, ended: u64, found: &str, predicted: bool) {
    let slot = &SLOTS[i];
    slot.makes.fetch_add(1, Relaxed);
    slot.us.fetch_add(ended.saturating_sub(taken), Relaxed);
    let load = found == "blob";
    let compile = matches!(found, "no blob" | "damaged" | "refused");
    if load {
        slot.loads.fetch_add(1, Relaxed);
        if asked != u64::MAX && taken > asked {
            let mut pending = PENDING_LOADS.lock().unwrap_or_else(|e| e.into_inner());
            if pending.len() < KEPT_SPANS {
                pending.push((asked, taken));
            }
        }
    } else if compile {
        slot.compiles.fetch_add(1, Relaxed);
        let mut compiles = COMPILES.lock().unwrap_or_else(|e| e.into_inner());
        if compiles.len() >= KEPT_SPANS {
            compiles.pop_front();
        }
        compiles.push_back((taken, ended));
        if i == BLOB_THREAD && urgent_mode() == Urgent::Live {
            BLOB_THREAD_COMPILES.fetch_add(1, Relaxed);
        }
    }
    match (predicted, load) {
        (true, true) => PREDICTED[0].fetch_add(1, Relaxed),
        (true, false) if compile => PREDICTED[1].fetch_add(1, Relaxed),
        (false, true) => PREDICTED[2].fetch_add(1, Relaxed),
        _ => 0,
    };
}

/// Settles the blob loads' waits whose overlap with blob-less compiles is
/// known: those no make of unknown kind (still running, begun before the
/// load was taken) can overlap. At exit, every one.
fn settle(at_exit: bool) {
    let running: Vec<u64> = SLOTS.iter().map(|s| s.since.load(Relaxed)).filter(|&s| s != u64::MAX).collect();
    let mut compiles = COMPILES.lock().unwrap_or_else(|e| e.into_inner());
    let mut pending = PENDING_LOADS.lock().unwrap_or_else(|e| e.into_inner());
    pending.retain(|&(asked, taken)| {
        if !at_exit && running.iter().any(|&since| since < taken) {
            return true;
        }
        // The overlap of [asked, taken] with the union of the compiles.
        let mut spans: Vec<(u64, u64)> =
            compiles.iter().map(|&(b, e)| (b.max(asked), e.min(taken))).filter(|&(b, e)| e > b).collect();
        spans.sort_unstable();
        let (mut overlap, mut reach) = (0u64, asked);
        for (b, e) in spans {
            let b = b.max(reach);
            if e > b {
                overlap += e - b;
                reach = e;
            }
        }
        if overlap > 0 {
            LOAD_BEHIND_COMPILE[0].fetch_add(1, Relaxed);
            LOAD_BEHIND_COMPILE[1].fetch_add(overlap, Relaxed);
        }
        false
    });
    // Compiles no wait still pending can reach (and none older than 60 s).
    let oldest = pending.iter().map(|&(a, _)| a).min().unwrap_or(u64::MAX).min(crate::host::now_us().saturating_sub(60_000_000));
    while compiles.front().is_some_and(|&(_, e)| e < oldest) {
        compiles.pop_front();
    }
}

/// Every 25 ms: asks handed to the urgent threads waiting [`NOT_TAKEN_US`]
/// with a thread idle that could take them (each ask counted once); every
/// 5 s the line.
fn urgent_watch() {
    let mut flagged: HashSet<(usize, bool)> = HashSet::new();
    let mut last = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(25));
        let now = crate::host::now_us();
        // Idle since, of an idle thread: the general ones, the blob thread.
        let idle = |i: usize| {
            let s = &SLOTS[i];
            let from = s.idle_from.load(Relaxed);
            (s.started.load(Relaxed) && from != u64::MAX).then_some(from)
        };
        let general = [idle(0), idle(1)];
        let blob = if urgent_mode() == Urgent::Live { idle(BLOB_THREAD) } else { None };
        // An idle thread could have taken an ask asked at `at` for 50 ms.
        let late = |from: Option<u64>, at: u64| from.is_some_and(|from| now.saturating_sub(from.max(at)) >= NOT_TAKEN_US);
        {
            let queue = super::QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            let mut still: HashSet<(usize, bool)> = HashSet::new();
            for p in queue.urgent.iter().filter(|p| p.queue_state.load(Relaxed) == super::REQUESTED) {
                let at = p.urgent_at.load(Relaxed);
                if at == u64::MAX {
                    continue;
                }
                let id = std::sync::Arc::as_ptr(p) as usize;
                if general.iter().any(|&g| late(g, at)) {
                    still.insert((id, false));
                    if flagged.insert((id, false)) {
                        DROPPED.fetch_add(1, Relaxed);
                    }
                }
                if has_blob(p) && late(blob, at) {
                    still.insert((id, true));
                    if flagged.insert((id, true)) {
                        BLOB_NOT_TAKEN.fetch_add(1, Relaxed);
                    }
                }
            }
            flagged.retain(|k| still.contains(k));
        }
        if last.elapsed() >= Duration::from_secs(5) {
            last = Instant::now();
            urgent_line("5 s", false);
        }
    }
}

/// The line (`at`: "5 s" or "at exit").
fn urgent_line(at: &str, at_exit: bool) {
    if urgent_mode() == Urgent::Off || !SLOTS[0].started.load(Relaxed) {
        return;
    }
    settle(at_exit);
    let base = 8; // (the process's class, normal)
    let threads: Vec<String> = SLOTS
        .iter()
        .enumerate()
        .filter(|(_, s)| s.started.load(Relaxed))
        .map(|(i, s)| {
            let p = s.priority.load(Relaxed);
            let name = match p {
                2 => "highest",
                1 => "above normal",
                0 => "normal",
                -1 => "below normal",
                -2 => "lowest",
                15 => "time critical",
                _ => "other",
            };
            format!(
                "{} prio {} ({name}, relative {p:+}) cpus [{}] makes {} in {:.1} ms (loads {}, compiles {})",
                if i == BLOB_THREAD { "urgent-blob".to_owned() } else { format!("urgent-{i}") },
                base + if p == 15 { 7 } else { p },
                cpus_listed(s.mask.load(Relaxed)),
                s.makes.load(Relaxed),
                s.us.load(Relaxed) as f64 / 1e3,
                s.loads.load(Relaxed),
                s.compiles.load(Relaxed)
            )
        })
        .collect();
    let live = urgent_mode() == Urgent::Live;
    let blob_counts = if live {
        format!(
            "blob asks not taken in 50 ms with the blob thread idle {}, blob thread makes that compiled {}",
            BLOB_NOT_TAKEN.load(Relaxed),
            BLOB_THREAD_COMPILES.load(Relaxed)
        )
    } else {
        "blob asks not taken in 50 ms with the blob thread idle n/a (no blob thread)".to_owned()
    };
    tracing::info!(
        "urgent threads (LARP_URGENT_THREADS={}, {at}): {}; blob loads that waited while a blob-less compile ran on an \
         urgent thread: {}, {:.1} ms of their waits (pending {}); ask to taken {}; blob test (released after the warm): \
         right {}, wrong {}, missed {}; must be zero: urgent asks dropped (waited 50 ms with a general urgent thread idle) \
         {}, {blob_counts}",
        urgent_text(),
        threads.join("; "),
        LOAD_BEHIND_COMPILE[0].load(Relaxed),
        LOAD_BEHIND_COMPILE[1].load(Relaxed) as f64 / 1e3,
        PENDING_LOADS.lock().unwrap_or_else(|e| e.into_inner()).len(),
        URGENT_TAKEN.text(),
        PREDICTED[0].load(Relaxed),
        PREDICTED[1].load(Relaxed),
        PREDICTED[2].load(Relaxed),
        DROPPED.load(Relaxed)
    );
}

/// The processors of `mask` as text: "0-15", "0-5, 16-27".
fn cpus_listed(mask: u64) -> String {
    let mut out: Vec<String> = Vec::new();
    let mut n = 0;
    while n < 64 {
        if mask >> n & 1 == 0 {
            n += 1;
            continue;
        }
        let first = n;
        while n < 64 && mask >> n & 1 == 1 {
            n += 1;
        }
        out.push(if n - 1 == first { format!("{first}") } else { format!("{first}-{}", n - 1) });
    }
    out.join(", ")
}

// --- the lines ---------------------------------------------------------------

/// The line (`at`: every 20 s, the end); at the end with the names of the
/// vertex-input and screen-pass pipelines that would have been late.
pub(in crate::pipeline) fn say(at: &str) {
    let mode = mode();
    if mode == Mode::Off {
        return;
    }
    let load = |c: &AtomicU64| c.load(Relaxed);
    let siblings: Vec<String> = CLASSES.iter().zip(&SIBLINGS).map(|(c, n)| format!("{c} {}", load(n))).collect();
    let late: Vec<String> = LATE_CLASSES
        .iter()
        .zip(&LATE)
        .map(|(c, f)| format!("{c} {}/{}/{}/{}", load(&f[0]), load(&f[1]), load(&f[2]), load(&f[3])))
        .collect();
    let listed = match listed_siblings() {
        Some((n, bytes, unknown)) => format!("{n}, {:.1} MB ({unknown} of unknown size)", bytes as f64 / 1e6),
        None => "after the warm".to_owned(),
    };
    let in_play = IN_PLAY.load(Relaxed);
    let in_play = if in_play == u64::MAX { "not yet".to_owned() } else { in_play.to_string() };
    tracing::info!(
        at,
        mode = ?mode,
        in_play_from_frame = %in_play,
        frame_ms = %format!("{:.1}", frame_ms()),
        title_thread_makes = %TITLE_MAKES.text(),
        title_thread_makes_in_play = %TITLE_MAKES_IN_PLAY.text(),
        slow_make_lines = load(&SLOW_LINES),
        waits_for_a_worker = %WORKER_WAITS.text(),
        waits_for_a_worker_in_play = %WORKER_WAITS_IN_PLAY.text(),
        created_in_play_new = load(&CREATED_NEW),
        created_in_play_known = load(&CREATED_KNOWN),
        created_on_a_drawing_thread = load(&CREATED_ON_DRAWING_THREAD),
        lead_to_first_draw = %LEAD.text(),
        lead_made_by_first_draw = load(&LEAD_MADE),
        first_draw_makes_in_play_by_sibling = %siblings.join(", "),
        would_be_late_frames_1_2_3_more = %late.join(", "),
        listed_state_siblings_of_drawn = %listed,
        urgent_from_creation = load(&URGENT_FROM_CREATION),
        urgent_from_draw = load(&URGENT_FROM_DRAW),
        urgent_ask_to_taken = %URGENT_TAKEN.text(),
        urgent_made = %URGENT_MADE.text(),
        title_waits_for_urgent = %URGENT_WAITS.text(),
        skipped_in_play = load(&SKIPPED_IN_PLAY),
        "first draw (LARP_FIRST_DRAW): makes on title threads (in play: must be zero with verify), waits for a \
         worker, creations in play and their lead to the first draw, first-draw makes in play by sibling class, the \
         frames a late draw would have been left out by class, listed state siblings of drawn pipelines and their \
         blobs' MB, the urgent threads' counts"
    );
    if at == "the end" {
        urgent_line("at exit", true);
        let names = LATE_NAMES.lock().unwrap_or_else(|e| e.into_inner());
        tracing::info!(
            vertex_input = %names[0].join("; "),
            screen_pass = %names[1].join("; "),
            "first draw (LARP_FIRST_DRAW): pipelines of the vertex-input and screen-pass classes a late draw would \
             have left out (the first 24 of each)"
        );
    }
}
