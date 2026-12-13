//! Host pipelines are made by workers, from the start on: every pipeline
//! the list of an earlier run names ([`listed`], `super::created`) and
//! every one the title creates is queued at once, and the title is kept at
//! its menu until the queue is empty ([`holding_input`]), with the count
//! across the top of the picture ([`progress`]). Translating a shader and
//! the host driver's compile take from milliseconds to seconds each, and
//! the title draws with any of its 84,000 pipelines with no word before:
//! made at the first draw, each held the title's thread for its making
//! (one run: 1,050 first uses in 19 minutes of driving, 809 made by
//! title threads).
//!
//! A draw or dispatch whose pipeline is still not made (a first run has no
//! list, and the title creates its second batch 23 s before its world)
//! asks for it ahead of the queue and waits ([`ready`]).
//!
//! A graphics pipeline made before any draw asked for it is released as
//! soon as it is made ([`Pending::make`]): what its making leaves is its
//! cached blob on disk (`super::blobs`), compiled if the host had none or
//! refused the one it had, and the first draw with it makes it again from
//! that blob, in milliseconds, on the thread that asks ([`claim`]). Kept
//! alive, each of the 95,000 held its own cache of the driver's code and
//! its SPIR-V in the host's memory for the whole run (11.7 GB resident in
//! one run, the size of the blobs on disk), for the few thousand a
//! session draws with.
//!
//! A compute pipeline is kept from its making on, as the title holds its
//! own: it creates each of its few thousand before its world. They are the
//! slowest to make again from a blob, a thread that dispatches with one not
//! made makes it itself, and a dispatch dropped meanwhile loses what later
//! passes and frames read ([`Pending::lasting`]).

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use super::Shader;
use super::host::{GraphicsState, HostPipeline};

/// What a host pipeline is made from, and the host pipeline once made.
pub(crate) struct Pending {
    shaders: Vec<Arc<Shader>>,
    pub(crate) graphics: Option<Box<GraphicsState>>,
    queue_state: AtomicU8,
    made: OnceLock<Option<HostPipeline>>,
    /// What identifies it across runs (shader containers and state).
    key: String,
    /// The frame a draw or dispatch first asked for it in ([`first_ask`]).
    asked: AtomicU64,
    /// It was made with nothing asking for it and released
    /// ([`Pending::make`]): the title's creation of it queues it no more
    /// ([`queue`]), the first draw or dispatch with it does.
    warmed: AtomicBool,
    /// Draws and dispatches dropped while it was being made: how many, the
    /// first and the last frame ([`note_dropped`]).
    #[cfg(feature = "diagnostics")]
    dropped: Mutex<Option<(u64, u64, u64)>>,
    /// The quad mask variant of this one's pipeline ([`Pending::quad_of`]),
    /// made with its graphics state.
    base: Option<Arc<Pending>>,
    /// `LARP_FIRST_DRAW` ([`first`]): handed to the urgent threads in play
    /// (`verify`) and kept when made, as one the drawn list names
    /// ([`Pending::make`]); when the title created it in play
    /// (`crate::host::now_us`, `u64::MAX`: not); when it was handed to the
    /// urgent threads; its sibling class at its first ask; whether its
    /// first-draw make was counted.
    wanted: AtomicBool,
    created_in_play: AtomicU64,
    urgent_at: AtomicU64,
    sibling: AtomicU8,
    first_counted: AtomicBool,
    /// `LARP_WARM` ([`warm`]): left out of the warm (or, in `report`,
    /// would be).
    deferred: AtomicBool,
    /// `LARP_WARM=used`: the phase a deferred one was handed to the makers
    /// in (`u8::MAX`: not handed).
    later_phase: AtomicU8,
    /// What the run-end line of pipelines made in play ([`play`]) has
    /// counted of it: [`play::COUNTED`], [`play::CLASSED`] bits.
    play_seen: AtomicU8,
    /// How its last making went ([`play::HOW_BLOB`], [`play::HOW_COMPILED`];
    /// 0: not known).
    how: AtomicU8,
    /// `LARP_PIPE_AHEAD` ([`ahead`]): started at the front of the makers'
    /// queue before a draw asked for it (and kept when made), when it was
    /// started (`now_us`; `u64::MAX` not), the waits it cost and by whom,
    /// and the threads waiting for it now.
    ahead: AtomicBool,
    ahead_at: AtomicU64,
    wait_us: AtomicU64,
    wait_by: AtomicU8,
    waiters: AtomicUsize,
    waiter_lane: AtomicBool,
}

// SAFETY: D3D12 objects are free-threaded; the graphics state (whose input
// elements point into its own names) is only read after creation.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

impl Pending {
    pub(crate) fn new(shaders: Vec<Arc<Shader>>, graphics: Option<Box<GraphicsState>>) -> Pending {
        let key = key_of(shaders.iter().map(|s| (s.stage, s.hash.as_str())), graphics.as_deref());
        Pending {
            shaders,
            graphics,
            queue_state: AtomicU8::new(NOT_QUEUED),
            made: OnceLock::new(),
            key,
            asked: AtomicU64::new(u64::MAX),
            warmed: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            base: None,
            wanted: AtomicBool::new(false),
            created_in_play: AtomicU64::new(u64::MAX),
            urgent_at: AtomicU64::new(u64::MAX),
            sibling: AtomicU8::new(u8::MAX),
            first_counted: AtomicBool::new(false),
            deferred: AtomicBool::new(false),
            later_phase: AtomicU8::new(u8::MAX),
            play_seen: AtomicU8::new(0),
            how: AtomicU8::new(0),
            ahead: AtomicBool::new(false),
            ahead_at: AtomicU64::new(u64::MAX),
            wait_us: AtomicU64::new(0),
            wait_by: AtomicU8::new(0),
            waiters: AtomicUsize::new(0),
            waiter_lane: AtomicBool::new(false),
        }
    }

    /// What the quad mask variant of `base`'s host pipeline is made from
    /// (`super::quad_pipeline`): the same shaders and graphics state, and a key
    /// of its own.
    pub(crate) fn quad_of(base: &Arc<Pending>) -> Pending {
        Pending {
            shaders: base.shaders.clone(),
            graphics: None,
            queue_state: AtomicU8::new(NOT_QUEUED),
            made: OnceLock::new(),
            key: quad_key(&base.key),
            asked: AtomicU64::new(u64::MAX),
            warmed: AtomicBool::new(false),
            #[cfg(feature = "diagnostics")]
            dropped: Mutex::new(None),
            base: Some(base.clone()),
            wanted: AtomicBool::new(false),
            created_in_play: AtomicU64::new(u64::MAX),
            urgent_at: AtomicU64::new(u64::MAX),
            sibling: AtomicU8::new(u8::MAX),
            first_counted: AtomicBool::new(false),
            deferred: AtomicBool::new(false),
            later_phase: AtomicU8::new(u8::MAX),
            play_seen: AtomicU8::new(0),
            how: AtomicU8::new(0),
            ahead: AtomicBool::new(false),
            ahead_at: AtomicU64::new(u64::MAX),
            wait_us: AtomicU64::new(0),
            wait_by: AtomicU8::new(0),
            waiters: AtomicUsize::new(0),
            waiter_lane: AtomicBool::new(false),
        }
    }

    /// What identifies it across runs ([`key_of`]).
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    /// Makes the host pipeline, and keeps it if it is a compute pipeline,
    /// if a draw has asked for it or if it cannot be made (which is kept
    /// as the answer); a graphics pipeline nothing has asked for is
    /// released, its blob on disk, and stands as not queued again. That
    /// choice is made under the queue's lock, where a first ask queues it
    /// ([`start`]): an ask before the choice is seen by it, and one after
    /// finds the pipeline not queued.
    fn make(&self) {
        if self.made.get().is_some() {
            return;
        }
        let host = || match &self.base {
            None => HostPipeline::new(&self.shaders, self.graphics.as_deref(), false),
            Some(base) => {
                let made = HostPipeline::new(&self.shaders, base.graphics.as_deref(), true);
                if let Some(p) = &made {
                    tracing::debug!(shaders = ?self.shaders, pixel_stage_added = p.quad_stage, "quad mask variant: made");
                    #[cfg(feature = "diagnostics")]
                    crate::draw::quad_variant_made(p.quad_stage);
                }
                made
            }
        };
        // A graphics pipeline nothing has asked for is made only for its
        // blob (released below), so not at all when its blob is there
        // already (`super::blobs::unless_on_disk`): at a start after the
        // first, the listed ones were all read and created from their blobs
        // and released again, 102,687 in 43 to 47 s of the menu's hold
        // (two runs: 17 GB of blobs read). A draw asking for it
        // since makes it now; one asking later finds it released.
        // A graphics pipeline draws asked for in earlier runs is made from
        // its blob and kept (`LARP_KEEP_DRAWN=1`, [`keep`]).
        let kept_for_list = !self.computes() && keep::kept_at_warm_pending(self);
        // Handed to the urgent threads in play (`LARP_FIRST_DRAW=verify`,
        // [`first`]): kept as a listed one is. `LARP_PIPE_AHEAD` ([`ahead`]):
        // started before a draw asked for it, so kept for the draw coming.
        let held = kept_for_list || self.wanted.load(Ordering::Relaxed) || self.ahead.load(Ordering::Relaxed);
        let warming = !self.computes() && !held && self.asked.load(Ordering::Relaxed) == u64::MAX;
        super::blobs::take_blob_bytes();
        let seen = super::blobs::peek_parts();
        let (mut made, passed) = super::blobs::with_pending_key(&self.key, || super::blobs::unless_on_disk(warming, host));
        if passed {
            let released = {
                let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
                let asked = self.asked.load(Ordering::Relaxed) != u64::MAX;
                if !asked {
                    self.warmed.store(true, Ordering::Relaxed);
                    self.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
                }
                !asked
            };
            if released {
                keep::released(&self.key);
                if first::on() {
                    first::warm_blob(&self.key, super::blobs::take_blob_bytes());
                }
                let (lock, done) = &DONE;
                let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
                done.notify_all();
                return;
            }
            made = host();
        }
        self.how.store(play::how(seen, super::blobs::peek_parts()), Ordering::Relaxed);
        if made.is_some() {
            play::classify(self);
        }
        let compute = made.is_some() && self.computes();
        let keep = made.is_none() || compute || {
            let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
            let asked = self.asked.load(Ordering::Relaxed) != u64::MAX;
            if !asked && !held {
                self.warmed.store(true, Ordering::Relaxed);
                self.queue_state.store(NOT_QUEUED, Ordering::Relaxed);
            }
            asked || held
        };
        if keep {
            let kept = if compute { &KEPT_COMPUTE } else { &KEPT_FOR_DRAWS };
            kept.fetch_add(u64::from(made.is_some()), Ordering::Relaxed);
            if kept_for_list && made.is_some() && self.asked.load(Ordering::Relaxed) == u64::MAX {
                keep::kept(super::blobs::take_blob_bytes());
            }
            if super::share::on() && let Some(pipeline) = made.as_mut() {
                super::share::kept(pipeline);
            }
            let _ = self.made.set(made);
        } else {
            RELEASED.fetch_add(1, Ordering::Relaxed);
            keep::released(&self.key);
            if first::on() {
                first::warm_blob(&self.key, super::blobs::take_blob_bytes());
            }
            drop(made);
        }
        if matches!(self.made.get(), Some(None)) {
            super::prepare::note_pipeline_failed(&self.key);
        }
        {
            let (lock, done) = &DONE;
            let _held = lock.lock().unwrap_or_else(|e| e.into_inner());
            done.notify_all();
        }
        #[cfg(feature = "diagnostics")]
        if let Some((count, first, last)) = self.dropped.lock().unwrap_or_else(|e| e.into_inner()).take() {
            tracing::debug!(
                count,
                first,
                last,
                shaders = %self.named(),
                "pipeline: made after draws or dispatches with it were dropped while it was being made"
            );
        }
    }

    /// Whether it is a compute pipeline.
    fn computes(&self) -> bool {
        matches!(self.shaders.as_slice(), [only] if only.stage == "compute")
    }

    /// Whether what a draw or dispatch with it would have written can be
    /// lost for good when it is dropped ([`wait_lasting`]): a dispatch's
    /// results are read by later passes and frames, and the title's
    /// decoration bake draws its characters' skin once, while it loads.
    fn lasting(&self) -> bool {
        self.computes()
            || self.shaders.iter().any(|s| crate::draw::BAKE_PIXEL_SHADERS.contains(&s.hash.as_str()))
    }

    /// Its shaders with the title's names for them, from their containers
    /// (diagnostics).
    #[cfg(feature = "diagnostics")]
    fn named(&self) -> String {
        let named: Vec<String> = self
            .shaders
            .iter()
            .map(|s| format!("{} {} {}", s.stage, s.hash, entry_name(&s.container.get(crate::memman::Kind::Container)).unwrap_or("?")))
            .collect();
        named.join(", ")
    }
}

/// What identifies a title pipeline across runs: its shaders, by stage and
/// container hash, and all its graphics state holds.
pub(crate) fn key_of<'a>(shaders: impl Iterator<Item = (&'a str, &'a str)>, graphics: Option<&GraphicsState>) -> String {
    let mut key = blake3::Hasher::new();
    for (stage, hash) in shaders {
        key.update(stage.as_bytes());
        key.update(hash.as_bytes());
    }
    key.update(graphics.map(|g| g.describe()).unwrap_or_default().as_bytes());
    key.finalize().to_hex()[..32].to_owned()
}

/// The title's name of a shader (`PS_<name>_<hash>_Wrapped`), as its
/// container holds it (diagnostics, and `LARP_FIRST_DRAW`'s lines).
fn entry_name(container: &[u8]) -> Option<&str> {
    const END: &[u8] = b"_Wrapped";
    let end = container.windows(END.len()).position(|w| w == END)? + END.len();
    let start = container[..end]
        .iter()
        .rposition(|b| !(b.is_ascii_alphanumeric() || *b == b'_'))
        .map_or(0, |i| i + 1);
    std::str::from_utf8(&container[start..end]).ok()
}

/// A draw or dispatch with `p` was dropped while it was being made
/// (diagnostics): its first such drop is said at once, with the shaders'
/// names; how many there were, and in which frames, when it is made. (The
/// frame lines' counts of drops by reason cover one second in five.)
#[cfg(feature = "diagnostics")]
pub(crate) fn note_dropped(p: &Pending) {
    let frame = crate::frame::current();
    let mut dropped = p.dropped.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((count, _, last)) = dropped.as_mut() {
        *count += 1;
        *last = frame;
        return;
    }
    *dropped = Some((1, frame, frame));
    drop(dropped);
    tracing::debug!(
        frame,
        lasting = p.lasting(),
        shaders = %p.named(),
        "pipeline: a draw or dispatch dropped while it is being made (the first with this pipeline)"
    );
}

/// Why a pipeline has no host pipeline (diagnostics): its shaders that do
/// not translate, else "refused" or "being made"; `None` if it has one.
#[cfg(feature = "diagnostics")]
pub(crate) fn missing(p: &Pending) -> Option<String> {
    match p.made.get() {
        Some(Some(_)) => None,
        None => Some("being made".into()),
        Some(None) => {
            let failed: Vec<String> = p
                .shaders
                .iter()
                .filter(|s| matches!(s.translated.get(), Some(None)))
                .map(|s| format!("{} {}", s.stage, s.hash))
                .collect();
            Some(if failed.is_empty() {
                format!("refused {:?}", p.shaders)
            } else {
                failed.join(" + ")
            })
        }
    }
}

/// Graphics pipelines kept for the draws that asked for them, compute
/// pipelines (all kept), and the graphics pipelines released as soon as
/// made because nothing had asked ([`Pending::make`]).
static KEPT_FOR_DRAWS: AtomicU64 = AtomicU64::new(0);
static KEPT_COMPUTE: AtomicU64 = AtomicU64::new(0);
static RELEASED: AtomicU64 = AtomicU64::new(0);

/// Signalled whenever a worker has made a pipeline.
static DONE: (Mutex<()>, Condvar) = (Mutex::new(()), Condvar::new());

/// Waiting allowed per title frame, over all threads.
const WAIT_BUDGET: Duration = Duration::from_millis(500);

/// Pipelines queued and not made yet.
static WAITING: AtomicU64 = AtomicU64::new(0);

/// Workers inside a pipeline's making now.
pub(crate) fn busy() -> u64 {
    BUSY.load(Ordering::Relaxed)
}

/// Pipelines queued and not made yet (for the frame line).
pub(crate) fn waiting() -> u64 {
    WAITING.load(Ordering::Relaxed)
}

/// The host pipeline if it is made (or is made within the frame's budget);
/// queues it on first use.
pub(crate) fn ready(p: &Arc<Pending>) -> Option<&HostPipeline> {
    let was_made = p.made.get().is_some();
    // `LARP_PIPE_AHEAD`'s census ([`ahead`]): the ask's time, only when a
    // switch is on and the pipeline was not made yet (thousands of draws a
    // frame take no clock otherwise).
    let began = (ahead::watching() && !was_made).then(Instant::now);
    if began.is_some() {
        // For the creation line: whether anyone was waiting for it then.
        p.waiters.fetch_add(1, Ordering::Relaxed);
        if crate::lane::is_lane_thread() {
            p.waiter_lane.store(true, Ordering::Relaxed);
        }
    }
    let host = if was_made || !warm::in_play() {
        ready_asked(p)
    } else {
        // Not made, in the world: counted for the run-end line ([`play`]).
        let began_play = began.unwrap_or_else(Instant::now);
        let host = ready_asked(p);
        play::note(p, began_play.elapsed(), host.is_none());
        host
    };
    if let Some(began) = began {
        p.waiters.fetch_sub(1, Ordering::Relaxed);
        ahead::asked(p, began, host.is_some(), crate::lane::is_lane_thread());
    }
    host
}

/// [`ready`] itself.
fn ready_asked(p: &Arc<Pending>) -> Option<&HostPipeline> {
    let frame = crate::frame::current();
    // `LARP_WARM`: a deferred one asked for before it was made.
    let early = warm::ask_began(p);
    if p.asked.load(Ordering::Relaxed) == u64::MAX
        && p.asked.compare_exchange(u64::MAX, frame, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        if !p.computes() {
            // The list of drawn pipelines (`LARP_KEEP_DRAWN`, [`keep`]).
            keep::first_draw(&p.key);
        }
        if let Some(base) = &p.base {
            // The next start makes the variant with its pipeline ([`listed`]).
            super::created::note_quad(&base.key);
        }
        // `LARP_FIRST_DRAW`: its sibling class and lead time.
        first::first_ask(p);
        // `LARP_PIPE_AHEAD`: it was started ahead and made before this ask.
        if p.made.get().is_some() {
            ahead::found_ready(p);
        }
    }
    first::drawing();
    if p.made.get().is_none() {
        if first::skips_draw(p) {
            p.wanted.store(true, Ordering::Relaxed);
            if !start_urgent(p, false) {
                start(p, REQUESTED);
            }
            if p.made.get().is_none() {
                first::skipped_draw();
                warm::ask_ended(early);
                return None;
            }
        }
        // `LARP_FIRST_DRAW=verify` in play: made by the urgent threads,
        // never on this thread ([`first`]).
        let urgent = first::urgent_in_play() && waits_for_all() && start_urgent(p, false);
        if !urgent {
            start(p, REQUESTED);
        }
        if waits_for_all() {
            wait_for(p, frame, urgent);
        } else {
            wait(p, frame);
            if p.made.get().is_none() && ahead::on() && crate::lane::is_lane_thread() {
                // A lane records this draw now: leaving it out is not
                // provably harmless, so the lane waits for the maker (its
                // making is off the lane, [`wait_for`]) and the wait is
                // counted. `LARP_PIPE_AHEAD` starts it earlier.
                wait_for(p, frame, false);
            } else if p.made.get().is_none() && p.lasting() && p.asked.load(Ordering::Relaxed) == frame {
                wait_lasting(p, frame);
            }
        }
    }
    warm::ask_ended(early);
    p.made.get()?.as_ref()
}

/// Whether the calling thread may make a pipeline itself: never a lane
/// (`LARP_PIPE_AHEAD`: a creation on a lane blocks it and the submit thread
/// waiting for its calls). The budgeted waits leave compute pipelines to the
/// makers besides (`wait`).
fn may_make_here(lane: bool) -> bool {
    !ahead::on() || may_make_here_with(lane, workers(), true)
}

/// [`may_make_here`] from whether a maker pool runs and whether
/// `LARP_PIPE_AHEAD` is on: with no pool, a lane is the only thread that can
/// make the pipeline its draw needs; with the switch off, as before.
fn may_make_here_with(lane: bool, workers: bool, ahead: bool) -> bool {
    !ahead || !lane || !workers
}

/// Whether a draw or dispatch whose pipeline is being made waits for it,
/// however long that takes: nothing is dropped for a pipeline that is
/// being made. On where the title's watchdog can be fed
/// ([`feed_watchdog_at`]: this build of the title); otherwise the frame's
/// budget ([`wait`]) and the waits past it ([`wait_lasting`]).
///
/// Two cold runs dropped the first frames of work the title
/// sets up once and then carries from frame to frame (hair strands, the
/// sky's and the lights' caches), and stayed wrong minutes after every
/// pipeline was made (hair broken, the scene darker); a warm run,
/// same build, dropped almost nothing and was right. A warm run's late
/// pipeline is rare (18 first drops in all of it) and costs one load or
/// compile (a tenth of a second mostly; graphics ones are made on the
/// waiting thread), so it is waited for too.
fn waits_for_all() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        let on = HEARTBEAT.load(Ordering::Relaxed) != 0;
        tracing::info!(
            on,
            "pipelines: draws and dispatches wait for every pipeline being made, however long (where the title's \
             watchdog is fed)"
        );
        on
    })
}

/// The title's watchdog heartbeat (0: not known for this build).
static HEARTBEAT: AtomicUsize = AtomicUsize::new(0);

/// The title's watchdog heartbeat is at `at` (`larp_loader::watchdog_heartbeat`).
pub(crate) fn feed_watchdog_at(at: usize) {
    HEARTBEAT.store(at, Ordering::Relaxed);
    feeder();
}

/// Whether the watchdog is fed for the whole run and not only while a title
/// thread waits for a pipeline: with GPU-based validation on
/// (`LARP_D3D12_GBV` with the debug layer; `crate::host`). Validation
/// patches every shader, a pipeline's first use then takes a third of a
/// second to a second with no title thread in [`wait_for`], and the
/// world's first frame outlasts the watchdog's 30 seconds (one run
/// was ended by the watchdog). A frame's time under validation
/// says nothing the watchdog should judge.
fn feeds_always() -> bool {
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        std::env::var_os("LARP_D3D12_DEBUG").is_some()
            && std::env::var_os("LARP_D3D12_GBV").is_some()
    })
}

/// Title threads waiting in [`wait_for`] now.
static IN_WAIT: AtomicU64 = AtomicU64::new(0);

/// A stretch of time in which title threads waited for pipelines
/// ([`wait_for`]), from the first wait to the last one's end with less
/// than a second between waits.
struct Episode {
    began: Instant,
    frame: u64,
    /// Library loads and compiles so far when it began, and those made by
    /// title threads ([`MADE_HERE`]).
    made: u64,
    here: u64,
    waits: u64,
    longest: Duration,
    /// When the last wait ended (`None` while one is under way).
    ended: Option<Instant>,
    /// When it was last said while under way ([`tell_episode`]).
    told: Option<Instant>,
}

static EPISODE: Mutex<Option<Episode>> = Mutex::new(None);

/// Library loads and compiles so far.
fn made_so_far() -> u64 {
    super::blobs::MADE.load(Ordering::Relaxed) + super::blobs::LOADED.load(Ordering::Relaxed)
}

/// Episodes under a second, and their milliseconds (said in the
/// "host pipelines: all made" line).
static SHORT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Waits for `p` until it is made: on this thread if no worker has taken
/// it, else until the worker is done. The watchdog is fed meanwhile
/// ([`feeder`]).
///
/// A compute pipeline is made here too, not put at the front of the queue
/// for a worker: in one cold run a thread that waited hid the title's next
/// dispatch, so one pipeline was made at a time (240 compute
/// pipelines, one or two in flight, 7 of the 8 workers idle). With every
/// pipeline queued at creation ([`created`]) the workers are all busy, and
/// a pipeline put at the front waited for one of them to come free; made
/// here, the title's next need is a compiler of its own beside the
/// workers. (The budgeted waits leave compute to the workers: a compile
/// can take many seconds, and those waits can end.)
///
/// `urgent`: it was handed to the urgent threads (`LARP_FIRST_DRAW=verify`,
/// [`first`]), and is waited for, never made here.
fn wait_for(p: &Arc<Pending>, frame: u64, urgent: bool) {
    crate::lane::before_block();
    let _zone = larp_tracy::zone!("pipeline: wait until made");
    feeder();
    if IN_WAIT.fetch_add(1, Ordering::Relaxed) == 0 {
        let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
        match episode.as_mut() {
            Some(e) => e.ended = None,
            None => {
                *episode = Some(Episode {
                    began: Instant::now(),
                    frame,
                    made: made_so_far(),
                    here: MADE_HERE.load(Ordering::Relaxed),
                    waits: 0,
                    longest: Duration::ZERO,
                    ended: None,
                    told: None,
                })
            }
        }
    }
    let started = Instant::now();
    // A lane never makes a pipeline: a creation on a lane blocks it (and the
    // submit thread waiting for its calls) for the whole driver compile.
    // `LARP_PIPE_AHEAD` ([`ahead`]) puts it at the front of the makers'
    // queue instead; a worker takes it.
    let here = !urgent && may_make_here(crate::lane::is_lane_thread()) && claim(p);
    if here {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineMake, frame);
        make_here(p);
    } else {
        let _noted = crate::stall::doing(crate::stall::Doing::PipelineWait, frame);
        let (lock, done) = &DONE;
        let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut said = Duration::from_secs(60);
        while p.made.get().is_none() {
            held = done.wait_timeout(held, Duration::from_secs(1)).unwrap_or_else(|e| e.into_inner()).0;
            if started.elapsed() >= said {
                said *= 2;
                tracing::warn!(
                    s = started.elapsed().as_secs(),
                    being_made = waiting(),
                    shaders = ?p.shaders,
                    "pipeline: a draw or dispatch is still waiting for it"
                );
            }
        }
    }
    let waited = started.elapsed();
    if urgent {
        first::urgent_waited(p, waited);
    } else if !here {
        first::worker_waited(waited);
    }
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(e) = episode.as_mut() {
        e.waits += 1;
        e.longest = e.longest.max(waited);
        if IN_WAIT.fetch_sub(1, Ordering::Relaxed) == 1 {
            e.ended = Some(Instant::now());
        }
    } else {
        IN_WAIT.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Ends the episode if no wait is under way and the last ended a second
/// ago or more: said in a line if it took a second or more.
fn end_episode() {
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_ref() else { return };
    let Some(ended) = e.ended else { return };
    if IN_WAIT.load(Ordering::Relaxed) != 0 || ended.elapsed() < Duration::from_secs(1) {
        return;
    }
    let took = ended.duration_since(e.began);
    if took >= Duration::from_secs(1) {
        tracing::debug!(
            frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
            first_frame = e.frame,
            s = format_args!("{:.1}", took.as_secs_f64()),
            pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
            waits = e.waits,
            longest_s = format_args!("{:.1}", e.longest.as_secs_f64()),
            still_being_made = waiting(),
            "pipelines: title threads waited for pipelines being made"
        );
    } else {
        SHORT[0].fetch_add(1, Ordering::Relaxed);
        SHORT[1].fetch_add(took.as_millis() as u64, Ordering::Relaxed);
    }
    *episode = None;
}

/// Says an episode under way every 30 s (its end is said by
/// [`end_episode`]; in one run it never ended, and no single wait reached
/// the minute that [`wait_for`] warns at): how long so far, the pipelines
/// made meanwhile (by anyone: loaded or compiled), and who is making what.
fn tell_episode() {
    const EVERY: Duration = Duration::from_secs(30);
    let mut episode = EPISODE.lock().unwrap_or_else(|e| e.into_inner());
    let Some(e) = episode.as_mut() else { return };
    if e.told.unwrap_or(e.began).elapsed() < EVERY {
        return;
    }
    e.told = Some(Instant::now());
    let workers = WORKERS.load(Ordering::Relaxed);
    let busy = BUSY.load(Ordering::Relaxed);
    tracing::debug!(
        s = e.began.elapsed().as_secs(),
        first_frame = e.frame,
        frames_begun_meanwhile = crate::frame::current().saturating_sub(e.frame),
        pipelines_made_meanwhile = made_so_far().saturating_sub(e.made),
        made_by_title_threads = MADE_HERE.load(Ordering::Relaxed).saturating_sub(e.here),
        waits_ended = e.waits,
        title_threads_waiting = IN_WAIT.load(Ordering::Relaxed),
        title_threads_making = HERE_NOW.load(Ordering::Relaxed),
        workers_making = busy,
        workers_idle = workers.saturating_sub(busy),
        being_made = waiting(),
        "pipelines: title threads are waiting for pipelines being made (every 30 s while it lasts)"
    );
}

/// Starts, once, the thread that feeds the title's watchdog twice a second
/// while pipelines are queued or being made ([`WAITING`]) or a title thread
/// waits for one, or all the time ([`feeds_always`]) (its heartbeat changes,
/// as when the title advances: the watchdog ends the title after 30 seconds
/// without a change), and ends the wait episodes ([`end_episode`]).
///
/// While the queue is not empty, and not only while a title thread waits
/// in here: at its start the title maps its memory pool for some hundred
/// frames' worth of time without ending a frame, in no call of ours, and
/// that stretch grows with what the workers compile beside it (2.3 s with
/// every pipeline loaded from its blob in one run; with the blobs refused
/// and compiled anew, 88 s in another, and three more were ended by
/// the watchdog 30 s into it with no wait of ours under way).
fn feeder() {
    static STARTED: std::sync::Once = std::sync::Once::new();
    STARTED.call_once(|| {
        let spawned = std::thread::Builder::new().name("larp-watchdog-feed".into()).spawn(|| {
            let mut fed = false;
            loop {
                std::thread::sleep(Duration::from_millis(500));
                let at = HEARTBEAT.load(Ordering::Relaxed);
                if at != 0
                    && (WAITING.load(Ordering::Relaxed) != 0
                        || IN_WAIT.load(Ordering::Relaxed) != 0
                        || AT_PHASES.load(Ordering::Relaxed)
                        || feeds_always())
                {
                    // SAFETY: the heartbeat of this build of the title
                    // (`larp_loader::watchdog_heartbeat`), an aligned
                    // 8-byte value in its mapped data; the title only
                    // stores times there and compares them.
                    unsafe { (*(at as *const AtomicU64)).fetch_add(1, Ordering::Relaxed) };
                    FEEDS.fetch_add(1, Ordering::Relaxed);
                    if !fed {
                        fed = true;
                        if feeds_always() {
                            tracing::info!("title's watchdog: fed for the whole run (GPU-based validation is on)");
                        } else {
                            tracing::info!("title's watchdog: fed while pipelines are being made");
                        }
                    }
                }
                end_episode();
                tell_episode();
            }
        });
        if let Err(e) = spawned {
            tracing::warn!(error = %e, "title's watchdog: no thread to feed it");
        }
    });
}

/// Times the watchdog was fed ([`feeder`]).
static FEEDS: AtomicU64 = AtomicU64::new(0);

/// The waits past the frame's budget ([`wait_lasting`]) go only to work
/// the title asks for once (as first made they did not):
///
/// - Only in the frame a pipeline is first asked for. A program the title
///   runs every frame asks again in the next one and loses one frame's
///   output; one it runs once has no next frame. At world entry in one cold run
///   753 pipelines' lasting work and 562 others
///   were dropped in one frame; "made after drops" showed most of them
///   running every frame (CS_ComputeImposterTransform: 16,294 dispatches
///   dropped over 54 frames), and 15 of the 17 waits were lost, at
///   4 s a frame, until the 60 s the run had were gone.
/// - The pipeline waited for goes to the front of the queue: it waited
///   behind the 1,145 asked for before it, which a 4 s wait cannot outlast.
/// - In place of 60 s per run: waits bank a quarter of the time that
///   passes, up to this, so later once-work (a character baked as it
///   streams in) still finds some, and frames are held for no more than a
///   quarter of any long stretch.
const LASTING_BANK: Duration = Duration::from_secs(8);

/// Puts `p`, asked for and not taken by a worker yet, at the front of the queue.
fn bump(p: &Arc<Pending>) {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if p.queue_state.load(Ordering::Relaxed) == REQUESTED {
        // The entry further back is passed over once a worker has taken it.
        queue.requested.push_front(p.clone());
    }
}

/// A draw or dispatch keeps what it would write when its pipeline is still
/// being made:
///
/// - A graphics pipeline no worker has taken yet is made by the title's
///   thread that waits for it, within the frame's wait ([`wait`]), not
///   behind the queued ones. In one run the workers were
///   at the compute programs a change had made new (1,757 queued), and the
///   decoration bake's first draw (`PS_BakeDecorations`) waited
///   its 500 ms for one of them to come free and was dropped: its pipeline
///   was made 0.8 s after its first bind, the driver's part in 11 ms.
///   Graphics pipelines took a driver at most 2.1 s in those runs
///   (90% under 0.45 s); compute pipelines up to 14 s (90% under 2.6 s),
///   and are left to the workers.
/// - A draw or dispatch whose loss lasts ([`Pending::lasting`]) waits on
///   past the frame's wait ([`wait_lasting`]).
///
/// Takes `p` from the queue for the calling thread to make, if it is queued
/// and no worker has taken it ([`Queue::pop`] passes it over then); whether
/// it did.
fn claim(p: &Pending) -> bool {
    let _queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let state = p.queue_state.load(Ordering::Relaxed);
    if state != QUEUED && state != REQUESTED {
        return false;
    }
    p.queue_state.store(MAKING, Ordering::Relaxed);
    true
}

/// Makes `p` on this thread ([`claim`]ed): counted as a worker counts it,
/// and the last one made says the queue ran out as a worker would (in one run
/// title threads made the last ones of world entry, and the "all
/// made" line after it never came).
fn make_here(p: &Pending) {
    HERE_NOW.fetch_add(1, Ordering::Relaxed);
    let warmed = p.warmed.load(Ordering::Relaxed);
    // `LARP_FIRST_DRAW`: what the others do, and this make's parts.
    let before = first::before(true);
    let had = p.made.get().is_some();
    let by = ahead::By::here();
    super::blobs::take_parts();
    let began = Instant::now();
    p.make();
    let took = began.elapsed();
    let parts = super::blobs::take_parts();
    if !had {
        ahead::made(p, by, took, parts);
    }
    if !p.computes() {
        // `LARP_KEEP_DRAWN`'s count of first-draw makes on title threads.
        keep::made_on_title(&p.key, warmed, took, super::blobs::take_blob_bytes());
    }
    first::made_on_title(p, warmed, took, parts, before);
    HERE_NOW.fetch_sub(1, Ordering::Relaxed);
    MADE_HERE.fetch_add(1, Ordering::Relaxed);
    finished();
}

/// Pipelines made by the title's threads that waited for them ([`claim`]).
static MADE_HERE: AtomicU64 = AtomicU64::new(0);
/// Title threads making a pipeline now ([`make_here`]), workers making one
/// now, and workers started ([`workers`]).
static HERE_NOW: AtomicU64 = AtomicU64::new(0);
static BUSY: AtomicU64 = AtomicU64::new(0);
static WORKERS: AtomicU64 = AtomicU64::new(0);

/// Pipelines being made now, by workers and by title threads.
pub(crate) fn making_now() -> u64 {
    BUSY.load(Ordering::Relaxed) + HERE_NOW.load(Ordering::Relaxed) + first::urgent_busy()
}

/// What all of a frame's waits past its budget may take ([`wait_lasting`]).
const LASTING_FRAME: Duration = Duration::from_secs(4);

/// Waits on for `p` after the frame's budget ([`wait`]) when what its draw
/// or dispatch writes would be lost for good: up to [`LASTING_FRAME`] for
/// all of a frame's such waits together, and what is banked
/// ([`LASTING_BANK`]), so no frame is held anywhere near the title's watchdog (about 30 s
/// without its main thread advancing, `larp-loader` `hooks`). A compute
/// pipeline is waited for, not made here: one can take a driver many
/// seconds, and a wait can end.
fn wait_lasting(p: &Arc<Pending>, frame: u64) {
    let _zone = larp_tracy::zone!("pipeline: wait past the frame's budget");
    /// The frame `frame_spent` is of; what was taken of it; what is
    /// banked ([`LASTING_BANK`]) and when that was last counted.
    struct Spent {
        frame: u64,
        frame_spent: Duration,
        bank: Option<(Duration, Instant)>,
    }
    static SPENT: Mutex<Spent> = Mutex::new(Spent {
        frame: u64::MAX,
        frame_spent: Duration::ZERO,
        bank: None,
    });
    let left = {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.frame != frame {
            (spent.frame, spent.frame_spent) = (frame, Duration::ZERO);
        }
        let now = Instant::now();
        let (banked, at) = spent.bank.unwrap_or((LASTING_BANK, now));
        let room = (banked + now.duration_since(at) / 4).min(LASTING_BANK);
        spent.bank = Some((room, now));
        let left = LASTING_FRAME.saturating_sub(spent.frame_spent).min(room);
        spent.frame_spent += left;
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = banked.saturating_sub(left);
        }
        left
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    if !p.computes() && may_make_here(crate::lane::is_lane_thread()) && claim(p) {
        make_here(p);
    } else {
        bump(p);
        until_made(p, left);
    }
    let waited = started.elapsed().min(left);
    {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.frame == frame {
            spent.frame_spent = spent.frame_spent.saturating_sub(left - waited);
        }
        if let Some((banked, _)) = spent.bank.as_mut() {
            *banked = (*banked + (left - waited)).min(LASTING_BANK);
        }
    }
    let kept = p.made.get().is_some();
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        tracing::debug!(
            frame,
            ms = waited.as_millis() as u64,
            kept,
            "pipeline: a draw or dispatch whose loss would last waited for it past the frame's budget (the first)"
        );
    });
    KEPT[usize::from(!kept)].fetch_add(1, Ordering::Relaxed);
    KEPT_MS.fetch_add(waited.as_millis() as u64, Ordering::Relaxed);
}

/// Waits past the frames' budgets ([`wait_lasting`]) that ended with the
/// pipeline made, and those that did not; and their milliseconds.
static KEPT: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];
static KEPT_MS: AtomicU64 = AtomicU64::new(0);

/// Waits until `p` is made or `left` has passed.
fn until_made(p: &Pending, left: Duration) {
    let started = Instant::now();
    let (lock, done) = &DONE;
    let mut held = lock.lock().unwrap_or_else(|e| e.into_inner());
    while p.made.get().is_none() {
        let rest = left.saturating_sub(started.elapsed());
        if rest.is_zero() {
            break;
        }
        held = done.wait_timeout(held, rest).unwrap_or_else(|e| e.into_inner()).0;
    }
}

/// The key of the quad mask variant of the pipeline with `key`.
fn quad_key(key: &str) -> String {
    blake3::hash(format!("{key} quad mask").as_bytes()).to_hex()[..32].to_owned()
}

fn register_drawn_shaders(list: &[super::created::Listed]) {
    for listed in list {
        let key = listed.key();
        if keep::on_list(&key) || keep::on_list(&quad_key(&key)) {
            keep::register_drawn_shaders(listed.shaders.iter().map(|(stage, hash)| (*stage, hash.as_str())));
        }
    }
}

/// Title pipelines by key: the title's creation of one the list named
/// gets the one queued or made already, and so does a second creation of
/// the same.
static SHARED: Mutex<Option<HashMap<String, Arc<Pending>>>> = Mutex::new(None);

/// The one pipeline with `p`'s key.
pub(crate) fn shared(p: Pending) -> Arc<Pending> {
    shared_new(p).0
}

/// [`shared`], and whether `p`'s key was new.
pub(crate) fn shared_new(p: Pending) -> (Arc<Pending>, bool) {
    let mut shared = SHARED.lock().unwrap_or_else(|e| e.into_inner());
    let shared = shared.get_or_insert_with(HashMap::new);
    if let Some(found) = shared.get(&p.key) {
        return (found.clone(), false);
    }
    let p = Arc::new(p);
    shared.insert(p.key.clone(), p.clone());
    (p, true)
}

/// Hands `p` to the workers unless it is queued or made, or one of its
/// shaders is skipped (`LARP_SKIP_PIPELINES`).
pub(crate) fn queue(p: &Arc<Pending>) {
    if STOP.load(Ordering::Relaxed) {
        return;
    }
    // One made and released already has its blob: its first draw makes it.
    if p.warmed.load(Ordering::Relaxed) {
        return;
    }
    // `LARP_WARM=used`: left out of the warm ([`warm`]).
    if warm::defers(p) {
        return;
    }
    if super::skipped_shader(&p.shaders).is_none() && !p.shaders.is_empty() {
        start(p, QUEUED);
    }
}

/// The order the warm's lists queue their pipelines in: by the pixel (or
/// compute) shader's hash, then the vertex (or mesh) shader's. Pipelines
/// that share a shader and differ only in their state are then made one
/// after another, where the driver's translation of that shader is reused
/// (the state siblings of `LARP_WARM=used`'s deferred list are the same
/// idea, but for the pipelines made first).
pub(crate) fn listed_sort_key(shaders: &[(&'static str, String)]) -> (String, String) {
    let find = |stages: &[&str]| {
        shaders
            .iter()
            .find(|(stage, _)| stages.contains(stage))
            .map(|(_, hash)| hash.clone())
            .unwrap_or_default()
    };
    (
        find(&["pixel", "compute"]),
        find(&["vertex", "mesh", "amplification"]),
    )
}

/// Sorts `list` by [`listed_sort_key`]; stable, so creations with the same
/// two shaders keep the order they were recorded in.
fn sort_listed(list: &mut [super::created::Listed]) {
    list.sort_by_cached_key(|listed| listed_sort_key(&listed.shaders));
}

/// Offline warm: queues every pipeline creation recorded by earlier runs
/// (the `pipelines` cache's created list) and waits for the workers, so the
/// next start's menu hold finds them made. Needs a host device, not a title.
/// Returns (queued, total, without a stored shader).
pub(crate) fn warm_listed() -> (u64, u64, u64) {
    if !crate::host::ensure() {
        tracing::warn!("warm: no host device; nothing queued");
        return (0, 0, 0);
    }
    let mut list = super::created::list();
    sort_listed(&mut list);
    register_drawn_shaders(&list);
    let containers = super::created::containers();
    let with_variant = super::created::quads();
    let target_sets: HashSet<String> = list.iter()
        .filter(|listed| with_variant.contains(&listed.key()))
        .filter_map(|listed| Some(listed.graphics()?.target_set()))
        .collect();
    let total = list.len() as u64;
    let began = Instant::now();
    // Pipelines made since the warm began: the progress lines' count, made
    // by the workers while the list is queued as well as after it.
    let base = FINISHED.load(Ordering::Relaxed);
    let made = || FINISHED.load(Ordering::Relaxed).saturating_sub(base).min(total);
    println!("warm: {total} pipeline creations recorded by earlier runs");
    let (mut queued, mut missing) = (0u64, 0u64);
    for listed in &list {
        let shaders: Option<Vec<_>> = listed
            .shaders
            .iter()
            .map(|(stage, hash)| containers.get(hash).map(|container| super::shader(stage, container)))
            .collect();
        let Some(shaders) = shaders else {
            missing += 1;
            continue;
        };
        let graphics = listed.graphics();
        let variant = draws_to_quad_set(graphics.as_ref().map(|g| g.target_set()).as_deref(), &target_sets);
        let p = shared(Pending::new(shaders, graphics));
        queue(&p);
        if variant {
            queue(&shared(Pending::quad_of(&p)));
        }
        queued += 1;
        if queued % 512 == 0 {
            println!(
                "warm progress: {}/{total} ({missing} without a stored shader; {queued} queued)",
                made()
            );
        }
    }
    println!(
        "warm progress: {}/{total} ({missing} without a stored shader; {queued} queued)",
        made()
    );
    println!("warm: waiting for the workers");
    // The title's watchdog is fed while the queue is not empty
    // ([`feeder`]); the phases flag keeps it fed here too, where there is
    // no title.
    feeder();
    AT_PHASES.store(true, Ordering::Relaxed);
    let mut said = Instant::now();
    while WAITING.load(Ordering::Relaxed) > 0 {
        std::thread::sleep(Duration::from_millis(100));
        if said.elapsed() >= Duration::from_secs(2) {
            said = Instant::now();
            println!("warm progress: {}/{total} ({missing} without a stored shader)", made());
        }
    }
    AT_PHASES.store(false, Ordering::Relaxed);
    let made = made();
    println!(
        "warm: {made} of {total} made in {:.1} s ({missing} without a stored shader)",
        began.elapsed().as_secs_f64()
    );
    // The blobs the workers wrote are still in the writer's queue: flush
    // them now, so a process that ends (or a title that starts) keeps them.
    super::save_pipeline_cache();
    (queued, total, missing)
}

/// At the title's creation of a pipeline: the one with its key, queued for
/// the workers. The first creation starts the listed ones ([`listed`]).
pub(crate) fn created(p: Pending) -> Arc<Pending> {    static LISTED: std::sync::Once = std::sync::Once::new();
    LISTED.call_once(listed);
    CREATED[usize::from(p.computes())].fetch_add(1, Ordering::Relaxed);
    let (p, new) = shared_new(p);
    first::created(&p, new);
    // `LARP_FIRST_DRAW=verify`: a creation in play goes to the urgent
    // threads at once and is kept when made ([`first`]).
    let urgent = first::urgent_in_play()
        && p.made.get().is_none()
        && !p.shaders.is_empty()
        && super::skipped_shader(&p.shaders).is_none()
        && {
            p.wanted.store(true, Ordering::Relaxed);
            let handed = start_urgent(&p, true);
            if !handed {
                p.wanted.store(false, Ordering::Relaxed);
            }
            handed
        };
    // `LARP_PIPE_AHEAD` ([`ahead`]): the earliest point the layer knows the
    // pipeline is needed. Its key joins the next start's warm list, and its
    // making starts at the front of the makers' queue (a warm-deferred one
    // too) and is kept when made. The urgent threads, when they have it,
    // already start it sooner.
    if ahead::on() && ahead::in_world() && !p.computes() {
        ahead::warm_added(keep::first_draw(&p.key));
    }
    if !urgent {
        ahead::start_at_creation(&p);
        queue(&p);
    }
    p
}

/// Puts `p` at the front of the makers' queue, whatever the warm deferred
/// (`LARP_PIPE_AHEAD`, [`ahead`]). Never makes it on the calling thread: a
/// lane that asked must not create. Queue changes and worker claims happen
/// under the same lock as [`start`]'s.
fn queue_front(p: &Arc<Pending>) {
    if !workers() {
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, REQUESTED) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        AVAILABLE.notify_one();
    }
}

/// Hands `p` to the urgent threads (`LARP_FIRST_DRAW=verify`, [`first`]):
/// ahead of everything, where the ordinary makers do not look
/// ([`Queue::pop_urgent`]). Whether they have it, or it is being made or
/// made; `false` if they could not be started.
fn start_urgent(p: &Arc<Pending>, at_creation: bool) -> bool {
    if !workers() || !first::urgent_threads() {
        return false;
    }
    if super::blobs::dir().is_some()
        && !p.warmed.load(Ordering::Relaxed)
        && !super::blobs::has_blob_for_key(&p.key)
    {
        let base = p.base.as_deref().unwrap_or(p);
        if let Some(name) = HostPipeline::blob_name_if_translated(&p.shaders, base.graphics.as_deref(), p.base.is_some()) {
            if super::blobs::has_blob_name(&name) {
                super::blobs::record_key(&p.key, &name);
            }
        }
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    let prev = p.queue_state.load(Ordering::Relaxed);
    if prev == MAKING || p.made.get().is_some() {
        return true;
    }
    if prev == NOT_QUEUED {
        PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
    }
    p.queue_state.store(REQUESTED, Ordering::Relaxed);
    first::handed(p, at_creation);
    queue.urgent.push_back(p.clone());
    URGENT.notify_one();
    true
}

/// Signalled when a pipeline is handed to the urgent threads.
static URGENT: Condvar = Condvar::new();

/// The next pipeline for an urgent thread ([`Queue::pop_urgent`]).
fn next_urgent() -> Arc<Pending> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if let Some(p) = queue.pop_urgent() {
            return p;
        }
        queue = URGENT.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// The target sets ([`GraphicsState::target_set`]) whose pipelines get a quad
/// mask variant: those some pipeline with a key in `with_variant` draws to.
/// `entries` are each pipeline's key and target set (`None` for a compute
/// pipeline). [`listed`] and the offline preparation both choose by this.
pub(crate) fn quad_target_sets(
    entries: impl IntoIterator<Item = (String, Option<String>)>,
    with_variant: &HashSet<String>,
) -> HashSet<String> {
    entries
        .into_iter()
        .filter(|(key, _)| with_variant.contains(key))
        .filter_map(|(_, set)| set)
        .collect()
}

/// Whether a pipeline drawing to `target_set` gets a quad mask variant.
pub(crate) fn draws_to_quad_set(target_set: Option<&str>, sets: &HashSet<String>) -> bool {
    target_set.is_some_and(|set| sets.contains(set))
}

/// Queues every pipeline the list of earlier runs names
/// (`super::created`), on a thread of its own, and starts the progress
/// ([`progress`]). The title creates its first pipelines in its first
/// seconds, before its menu; from then the workers have the whole set, the
/// second batch included, which the title itself creates only when its
/// world loads.
///
/// With each listed pipeline the quad mask variant ([`Pending::quad_of`])
/// if it draws to a target set a variant was drawn with. The title sets a
/// quad sample mask for the fading draws of its G-buffer draw lists, LOD
/// cross-fades and entity alpha, and one title pipeline serves its masked
/// and unmasked draws:
/// which pipelines fade is said only at the draw, but a creation
/// says what it draws to. In one run 382 of the 451 pipelines with a
/// variant drew to the two six-target sets, which 6,924 of the listed
/// creations do.
fn listed() {
    // The census's exit line, also without a pipeline cache folder.
    ahead::register();
    HOLD.store(true, Ordering::Relaxed);
    warm::began();
    let spawned = std::thread::Builder::new().name("larp-pipelines-listed".into()).spawn(|| {
        let began = Instant::now();
        let mut list = super::created::list();
        // State siblings together: the same pixel or compute shader, then
        // the same vertex or mesh shader, made one after another.
        sort_listed(&mut list);
        register_drawn_shaders(&list);
        warm::listed(list.len());
        let containers = super::created::containers();
        let with_variant = super::created::quads();
        let target_sets = quad_target_sets(
            list.iter().map(|listed| (listed.key(), listed.graphics().map(|g| g.target_set()))),
            &with_variant,
        );
        let [mut queued, mut variants, mut without_shader] = [0u64; 3];
        for listed in &list {
            let shaders: Option<Vec<Arc<Shader>>> = listed
                .shaders
                .iter()
                .map(|(stage, hash)| containers.get(hash).map(|container| super::shader(stage, container)))
                .collect();
            let Some(shaders) = shaders else {
                without_shader += 1;
                continue;
            };
            let graphics = listed.graphics();
            let variant = draws_to_quad_set(graphics.as_ref().map(|g| g.target_set()).as_deref(), &target_sets);
            let p = shared(Pending::new(shaders, graphics));
            queue(&p);
            // `LARP_FIRST_DRAW`'s shader sets of the listed and drawn.
            first::listed(&p);
            queued += 1;
            if variant {
                queue(&shared(Pending::quad_of(&p)));
                variants += 1;
            }
        }
        tracing::info!(
            listed = list.len(),
            queued,
            quad_mask_variants = variants,
            their_target_sets = target_sets.len(),
            without_a_stored_shader = without_shader,
            ms = began.elapsed().as_millis() as u64,
            "pipelines: those of the title's creations in earlier runs are queued"
        );
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread to queue the listed ones");
        LISTED_QUEUED.store(true, Ordering::Relaxed);
    }
    progress();
}

/// Whether [`listed`] has queued all it had.
static LISTED_QUEUED: AtomicBool = AtomicBool::new(false);

/// Whether the title is kept at its menu ([`holding_input`]).
static HOLD: AtomicBool = AtomicBool::new(false);

/// Whether the title gets no input yet: from its first creation of a
/// pipeline until the workers' queue has been empty for [`HOLD_EMPTY`]
/// with the listed pipelines queued. The title's menu shows and its world
/// does not start; the menu's own first batch is created within 4 s of
/// the first creation (58,003 graphics pipelines), far
/// faster than the workers make it, so a queue that long empty has no
/// more coming before a button is pressed. Held once: the pipelines the title creates
/// later (the second batch of a first run, with no list; tens in play)
/// are made beside the title.
pub fn holding_input() -> bool {
    HOLD.load(Ordering::Relaxed)
}

const HOLD_EMPTY: Duration = Duration::from_secs(3);

/// Whether the title stands in [`wait_until_all_made`] (its watchdog is
/// fed meanwhile, [`feeder`]).
static AT_PHASES: AtomicBool = AtomicBool::new(false);

/// Returns when no pipeline is queued or being made: called on the
/// title's thread where the title itself waits for all its pipeline jobs,
/// at the end of the routine that builds its render phases
/// (`frame_render_phases_create`).
/// That routine's constructors create the
/// title's second batch, some 23,500 pipelines, after the start is
/// pressed, and then wait with no limit for the console's compiles; here
/// a creation returns at once, so that wait is over at once and the world
/// started 23 s later with the batch still being made. In a run whose
/// list named the batch ([`listed`]) the queue is empty by then, and this
/// returns at once; in a first run the title stands on its loading screen
/// until the batch is made, the count at the top ([`progress`]).
pub fn wait_until_all_made() {
    let began = Instant::now();
    let waiting = WAITING.load(Ordering::Relaxed);
    feeder();
    AT_PHASES.store(true, Ordering::Relaxed);
    while WAITING.load(Ordering::Relaxed) > 0 {
        std::thread::sleep(Duration::from_millis(50));
    }
    AT_PHASES.store(false, Ordering::Relaxed);
    tracing::info!(
        queued_at_its_start = waiting,
        ms = began.elapsed().as_millis() as u64,
        "pipelines: the title's render phases are built, it was held until every queued pipeline was made"
    );
    // `LARP_FIRST_DRAW`: play begins here.
    first::phases_built();
}

/// Pipelines made of those ever queued (by workers and by title threads).
static FINISHED: AtomicU64 = AtomicU64::new(0);

/// One left the queue made.
fn finished() {
    FINISHED.fetch_add(1, Ordering::Relaxed);
    if WAITING.fetch_sub(1, Ordering::Relaxed) == 1 {
        say_drained();
    }
}

/// Pipelines finished by the workers, including cache loads and skips.
pub(crate) fn finished_count() -> u64 {
    FINISHED.load(Ordering::Relaxed)
}

/// Stop admitting pipeline work. Used by an offline preparation's Pause and
/// Cancel: in-flight driver compiles are allowed to return and flush.
pub(crate) fn stop_workers() {
    STOP.store(true, Ordering::Relaxed);
    AVAILABLE.notify_all();
    URGENT.notify_all();
}

static STOP: AtomicBool = AtomicBool::new(false);

/// Starts the thread that shows the queue's progress across the top of
/// the picture while pipelines are being made, a bar and "made / of" for
/// the batch since the queue was last empty (while the title is held, and
/// later for a batch of [`SHOWN_FROM`] or more), and that ends the hold.
fn progress() {
    /// A batch smaller than this after the hold is not shown: a handful
    /// made in play would flash the bar.
    const SHOWN_FROM: u64 = 10;
    let spawned = std::thread::Builder::new().name("larp-pipelines-progress".into()).spawn(|| {
        // What was finished when the batch began, and since when the queue is empty.
        let mut batch_from = FINISHED.load(Ordering::Relaxed);
        let mut empty_since: Option<Instant> = None;
        let mut shown: Option<(u64, u64)> = None;
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let waiting = WAITING.load(Ordering::Relaxed);
            let made = FINISHED.load(Ordering::Relaxed).saturating_sub(batch_from);
            let of = made + waiting;
            let hold = HOLD.load(Ordering::Relaxed);
            // `LARP_WARM=used`: the start's extra time for deferred ones
            // ([`warm::start_extra`]) keeps the hold while it lasts.
            let ready = waiting == 0 && empty_since.is_some_and(|since| since.elapsed() >= HOLD_EMPTY);
            let extra = hold && LISTED_QUEUED.load(Ordering::Relaxed) && warm::start_extra(ready, waiting);
            if waiting == 0 && !extra {
                let since = *empty_since.get_or_insert_with(Instant::now);
                if hold && LISTED_QUEUED.load(Ordering::Relaxed) && since.elapsed() >= HOLD_EMPTY {
                    HOLD.store(false, Ordering::Relaxed);
                    bulk::WARM_OVER.store(true, Ordering::Relaxed);
                    tracing::info!(made, "pipelines: every queued one is made, the title gets its input");
                    warm::warm_over(made);
                }
                if !HOLD.load(Ordering::Relaxed) {
                    batch_from = FINISHED.load(Ordering::Relaxed);
                    if shown.take().is_some() {
                        crate::overlay::hide_top();
                    }
                    continue;
                }
            } else {
                empty_since = None;
            }
            if (hold || of >= SHOWN_FROM) && shown != Some((made, of)) {
                shown = Some((made, of));
                crate::overlay::show_at_top(progress_panel(made, of));
            }
        }
    });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "pipelines: no thread for their progress, the title is not held at its menu");
        HOLD.store(false, Ordering::Relaxed);
    }
}

/// The progress panel: the count, and a bar under it.
fn progress_panel(made: u64, of: u64) -> crate::overlay::Panel {
    use crate::overlay::{Band, Panel, Row, Span, Tone};
    const COLUMNS: u16 = 40;
    let count = format!("{made} / {of}");
    let filled = if of == 0 { u16::MAX } else { (made * u64::from(u16::MAX) / of) as u16 };
    Panel {
        columns: COLUMNS,
        rows: vec![
            Row {
                band: Band::Plain,
                spans: vec![
                    Span { column: 0, text: "Compiling pipelines".into(), tone: Tone::Text },
                    Span { column: COLUMNS - count.len() as u16, text: count, tone: Tone::Value },
                ],
            },
            Row { band: Band::Meter { parts: vec![(filled, [120, 170, 255])], mark: None, thick: 4 }, spans: Vec::new() },
        ],
    }
}

/// Title pipelines created (with shaders): graphics and mesh, compute.
static CREATED: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Waits for `p` while frame `frame` has budget left ([`WAIT_BUDGET`]).
///
/// The frame's budget is one for all threads together: a thread that
/// waits takes what is left of it and gives back what it did not use.
/// Counted only when a wait had ended, the budget was one per thread: each
/// of the title's five recording threads began its first wait of a frame
/// with nothing counted yet and waited the whole half second, 2.5 s of
/// waiting in every frame in which pipelines were being made (several runs:
/// "2504 ms waiting for pipelines" in each such frame).
fn wait(p: &Pending, frame: u64) {
    let _zone = larp_tracy::zone!("pipeline: wait in the frame's budget");
    // The frame the budget belongs to, and what was waited of it (or is
    // taken by a thread waiting now).
    static SPENT: Mutex<(u64, Duration)> = Mutex::new((u64::MAX, Duration::ZERO));
    let left = {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        if spent.0 != frame {
            *spent = (frame, Duration::ZERO);
        }
        let left = WAIT_BUDGET.saturating_sub(spent.1);
        spent.1 += left;
        left
    };
    if left.is_zero() {
        return;
    }
    let started = Instant::now();
    // (A graphics pipeline takes a driver well under the budget mostly;
    // one made here can take longer, and the frame's budget is spent then.)
    // A lane never makes one ([`wait_for`]).
    if !p.computes() && may_make_here(crate::lane::is_lane_thread()) && claim(p) {
        make_here(p);
    } else {
        until_made(p, left);
    }
    let waited = started.elapsed().min(left);
    {
        let mut spent = SPENT.lock().unwrap_or_else(|e| e.into_inner());
        // A frame that began meanwhile has its own budget.
        if spent.0 == frame {
            spent.1 = spent.1.saturating_sub(left - waited);
        }
    }
    #[cfg(feature = "diagnostics")]
    crate::copystat::add(
        crate::copystat::C::PipelineWaitUs,
        started.elapsed().as_micros() as u64,
    );
}

/// Where a pipeline stands with the makers.
const NOT_QUEUED: u8 = 0;
/// Listed, or created by the title, and asked for by nothing yet.
const QUEUED: u8 = 1;
/// A draw or dispatch asks for it now ([`ready`]): ahead of the queued.
const REQUESTED: u8 = 2;
const MAKING: u8 = 3;

struct Queue {
    queued: VecDeque<Arc<Pending>>,
    requested: VecDeque<Arc<Pending>>,
    /// Handed to the urgent threads ([`start_urgent`]), in state
    /// [`REQUESTED`]; the ordinary makers do not look here.
    urgent: VecDeque<Arc<Pending>>,
}

impl Queue {
    const fn new() -> Self {
        Self {
            queued: VecDeque::new(),
            requested: VecDeque::new(),
            urgent: VecDeque::new(),
        }
    }

    /// An urgent thread's next: one handed to them, else one asked for;
    /// never one only queued.
    fn pop_urgent(&mut self) -> Option<Arc<Pending>> {
        let p = std::iter::from_fn(|| self.urgent.pop_front())
            .find(|p| p.queue_state.load(Ordering::Relaxed) == REQUESTED)
            .or_else(|| {
                std::iter::from_fn(|| self.requested.pop_front())
                    .find(|p| p.queue_state.load(Ordering::Relaxed) == REQUESTED)
            })?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }

    /// Queues a pipeline, or puts a queued one among those asked for.
    /// Returns whether it is new to the queue, or `None` if nothing changed.
    fn push(&mut self, p: &Arc<Pending>, priority: u8) -> Option<bool> {
        let prev = p.queue_state.load(Ordering::Relaxed);
        if prev >= priority {
            return None;
        }
        p.queue_state.store(priority, Ordering::Relaxed);
        if priority == REQUESTED {
            self.requested.push_back(p.clone());
        } else {
            self.queued.push_back(p.clone());
        }
        Some(prev == NOT_QUEUED)
    }

    fn pop(&mut self) -> Option<Arc<Pending>> {
        // A requested entry can have been claimed by a title thread ([`claim`]).
        let requested = std::iter::from_fn(|| self.requested.pop_front())
            .find(|p| p.queue_state.load(Ordering::Relaxed) == REQUESTED);
        // A queued entry can have been asked for since, and claimed.
        let p = requested.or_else(|| {
            std::iter::from_fn(|| self.queued.pop_front()).find(|p| p.queue_state.load(Ordering::Relaxed) == QUEUED)
        })?;
        p.queue_state.store(MAKING, Ordering::Relaxed);
        Some(p)
    }
}

static QUEUE: Mutex<Queue> = Mutex::new(Queue::new());
static AVAILABLE: Condvar = Condvar::new();

/// Queues `p`, or puts it ahead of the queued for a draw that asks. Queue
/// changes and worker claims happen under the same lock.
fn start(p: &Arc<Pending>, priority: u8) {
    // An ask looks under the lock ([`Queue::push`]): a worker may be about
    // to release the pipeline it is making ([`Pending::make`]).
    if priority != REQUESTED && p.queue_state.load(Ordering::Relaxed) >= priority {
        return;
    }
    if !workers() {
        // A lane never makes a pipeline (`LARP_PIPE_AHEAD`, [`ahead`]).
        if ahead::on() && crate::lane::is_lane_thread() {
            return;
        }
        if p.queue_state.swap(MAKING, Ordering::Relaxed) == NOT_QUEUED {
            let had = p.made.get().is_some();
            let by = ahead::By::Caller;
            super::blobs::take_parts();
            let began = Instant::now();
            p.make();
            let took = began.elapsed();
            if !had {
                ahead::made(p, by, took, super::blobs::take_parts());
            }
        }
        return;
    }
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(new) = queue.push(p, priority) {
        if new {
            PEAK.fetch_max(WAITING.fetch_add(1, Ordering::Relaxed) + 1, Ordering::Relaxed);
        }
        AVAILABLE.notify_one();
    }
}

fn next() -> Option<Arc<Pending>> {
    let mut queue = QUEUE.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if STOP.load(Ordering::Relaxed) {
            return None;
        }
        if let Some(p) = queue.pop() {
            return Some(p);
        }
        queue = AVAILABLE.wait(queue).unwrap_or_else(|e| e.into_inner());
    }
}

/// How many workers make pipelines: three quarters of the logical
/// processors, 2 to 24 (`LARP_PIPELINE_WORKERS`, set by `larp warm --jobs`,
/// overrides; 1 to 24). A worker is busy for the whole of a compile (the
/// driver's compiler runs on the calling thread), and the whole set is
/// made while the title stands at its menu ([`holding_input`]), where it
/// has little to do itself. On a 32-thread PC (16 cores) the
/// driver's compiles run side by side, at a cost each: the 176 compute
/// pipelines over 0.2 s that one run made one or two at a time took 344 s
/// there, 427 s with eight in flight (1.24 times as long each)
/// and 710 s with 24 (an offline warm of that time on an empty cache, our
/// translation on the same threads, 2.06 times): 8 / 1.24 = 6.5 and
/// 24 / 2.06 = 11.7 compiles' worth at once. Offline, 32 threads made the
/// 83,579 listed pipelines anew in 253 s.
fn worker_count() -> usize {
    let logical = std::thread::available_parallelism().map_or(4, |n| n.get());
    let workers = std::env::var("LARP_PIPELINE_WORKERS")
        .ok()
        .and_then(|v| v.trim().parse::<usize>().ok())
        .filter(|&n| n > 0)
        .map_or_else(|| (logical * 3 / 4).clamp(2, 24), |n| n.clamp(1, 24));
    tracing::info!(workers, "host pipeline workers: started");
    workers
}

/// Warmed graphics pipelines that draws ask for, kept (`LARP_KEEP_DRAWN`).
///
/// A graphics pipeline made at the menu with nothing asking for it is
/// released ([`Pending::make`]), and the first draw with it in a session
/// makes it again from its blob on the title thread that records the draw
/// (file read and hash, `super::blobs::read`, then the driver's create).
/// This keeps a list of the pipelines draws asked for, `drawn-pipelines.txt`
/// beside the lists of creations (written with them by the blob writer, and
/// at the end), and with `1` the warm at the next start makes the listed
/// ones from their blobs on the workers and keeps them.
///
/// - unset: nothing (today's behaviour).
/// - `report`: the list is kept and written, nothing else changes; the
///   first-draw makes on title threads are counted with their
///   milliseconds (of them those of pipelines released after the warm, and
///   those the list named), with an estimate of what keeping the listed
///   set would hold.
/// - `1`: as `report`, and the listed pipelines are kept at the warm; the
///   line says how many and the bytes of their blobs (what a pipeline kept
///   holds on the host's side is about its blob: 11.7 GB resident for
///   95,000 kept in one run, 17 GB of blobs for 102,687).
///
/// The list grows by what each run's draws ask for, up to [`MAX`]
/// pipelines (about 3.3 GB of blobs at 165 KB each, its upper bound).
pub(super) mod keep {
    use std::collections::HashSet;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
    use std::sync::{Mutex, OnceLock, RwLock};
    use std::time::Duration;

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Mode {
        Off,
        Report,
        Live,
    }

    fn mode() -> Mode {
        static MODE: OnceLock<Mode> = OnceLock::new();
        *MODE.get_or_init(|| {
            let mode = match std::env::var("LARP_KEEP_DRAWN").as_deref().map(str::trim) {
                Err(_) | Ok("") | Ok("0") => Mode::Off,
                Ok("report") => Mode::Report,
                Ok("1") => Mode::Live,
                Ok(other) => {
                    tracing::warn!("keep drawn pipelines: LARP_KEEP_DRAWN={other} is none of report and 1; off");
                    Mode::Off
                }
            };
            if mode != Mode::Off {
                tracing::info!(
                    mode = ?mode,
                    listed_from_earlier_runs = listed().len(),
                    "keep drawn pipelines (LARP_KEEP_DRAWN): {}",
                    if mode == Mode::Live {
                        "graphics pipelines draws asked for in earlier runs are made at the warm and kept"
                    } else {
                        "report only: the list of drawn pipelines is written and first-draw makes are counted"
                    }
                );
            }
            mode
        })
    }

    /// The most pipelines the list holds.
    pub(in crate::pipeline) const MAX: usize = 20_000;

    const FILE: &str = "drawn-pipelines.txt";
    /// The newer tree's drawn (hot) list, read beside ours when present
    /// (`victory-gpu` `prewarm::load_hot_keys`).
    const EARLY_FILE: &str = "early-pipelines.txt";

    /// The keys of a drawn list's text: one 32-hex key a line (anything
    /// else, a label or a count, is skipped).
    fn read_keys(path: &Path) -> HashSet<String> {
        std::fs::read_to_string(path)
            .map(|text| {
                text.lines()
                    .map(str::trim)
                    .filter(|k| k.len() == 32 && k.bytes().all(|b| b.is_ascii_hexdigit()))
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The title packs that may carry a drawn list: `LARP_TITLE_PACK`, the
    /// game directory's `title-pack`, then the launcher's packs
    /// (`%LOCALAPPDATA%\VIKitLauncher\packs\<hash>`, in name order).
    fn pack_dirs() -> Vec<PathBuf> {
        let mut packs = Vec::new();
        let asked = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        if let Some(pack) = asked("LARP_TITLE_PACK") {
            packs.push(pack);
        }
        if let Some(game) = asked("LARP_GAME_DIR") {
            packs.push(game.join("title-pack"));
        }
        if let Some(local) = asked("LOCALAPPDATA") {
            let root = local.join("VIKitLauncher").join("packs");
            if let Ok(entries) = std::fs::read_dir(&root) {
                let mut hashes: Vec<PathBuf> = entries
                    .filter_map(|entry| entry.ok())
                    .map(|entry| entry.path())
                    .filter(|path| path.is_dir())
                    .collect();
                hashes.sort();
                packs.extend(hashes);
            }
        }
        packs
    }

    /// A pack's drawn list seeds the cache's, when the cache has none (or an
    /// empty one): before the list is read, so this start's warm and keep
    /// go by it. A pack's list is copied whole (a reader skips anything
    /// that is not a key).
    fn seed(dir: &Path) {
        let cache = dir.join(FILE);
        if !read_keys(&cache).is_empty() {
            return;
        }
        for pack in pack_dirs() {
            let from = pack.join(FILE);
            let keys = read_keys(&from);
            if keys.is_empty() {
                continue;
            }
            let seeds = std::fs::read_to_string(&from).and_then(|text| {
                std::fs::create_dir_all(dir)?;
                // A temporary name renamed over it: a kill leaves no half
                // list that a later start would take as the drawn one.
                let tmp = cache.with_extension("tmp");
                std::fs::write(&tmp, text)?;
                std::fs::rename(&tmp, &cache)
            });
            match seeds {
                Ok(()) => println!(
                    "warm: seeded {FILE} from {} ({} keys)",
                    from.display(),
                    keys.len()
                ),
                Err(e) => tracing::warn!(
                    error = %e,
                    from = %from.display(),
                    to = %cache.display(),
                    "warm: a title pack's drawn list is not copied into the cache"
                ),
            }
            return;
        }
    }

    /// The list of earlier runs, read once: the cache's drawn list (seeded
    /// from a title pack if missing or empty), `early-pipelines.txt` in the
    /// cache, and the packs' `early-pipelines.txt` (the newer tree's drawn
    /// list).
    fn listed() -> &'static HashSet<String> {
        static LISTED: OnceLock<HashSet<String>> = OnceLock::new();
        LISTED.get_or_init(|| {
            let Some(dir) = super::super::blobs::dir() else { return HashSet::new() };
            seed(dir);
            let mut keys = read_keys(&dir.join(FILE));
            keys.extend(read_keys(&dir.join(EARLY_FILE)));
            for pack in pack_dirs() {
                keys.extend(read_keys(&pack.join(EARLY_FILE)));
            }
            keys
        })
    }

    pub(super) fn keep_siblings_for(value: Option<&str>) -> bool {
        value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on"))
    }

    pub(in crate::pipeline) fn keep_siblings() -> bool {
        static ENABLED: OnceLock<bool> = OnceLock::new();
        *ENABLED.get_or_init(|| {
            let on = keep_siblings_for(std::env::var("LARP_KEEP_SIBLINGS").ok().as_deref());
            if on {
                tracing::info!("keep drawn pipelines: shader-state siblings enabled");
            }
            on
        })
    }

    pub(in crate::pipeline) fn shader_sig<'a>(shaders: impl Iterator<Item = (&'a str, &'a str)>) -> u64 {
        let mut hash = 0xcbf29ce484222325u64;
        for (stage, shader) in shaders {
            for byte in stage.bytes().chain([0]).chain(shader.bytes()).chain([0]) {
                hash = (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3);
            }
        }
        hash
    }

    static DRAWN_SHADERS: OnceLock<RwLock<HashSet<u64>>> = OnceLock::new();

    fn drawn_shaders() -> &'static RwLock<HashSet<u64>> {
        DRAWN_SHADERS.get_or_init(|| RwLock::new(HashSet::new()))
    }

    pub(in crate::pipeline) fn register_drawn_shaders<'a>(shaders: impl Iterator<Item = (&'a str, &'a str)>) {
        drawn_shaders().write().unwrap_or_else(|e| e.into_inner()).insert(shader_sig(shaders));
    }

    pub(in crate::pipeline) fn is_drawn_sibling(p: &super::Pending) -> bool {
        let sig = shader_sig(p.shaders.iter().map(|s| (s.stage, s.hash.as_str())));
        let found = drawn_shaders().read().unwrap_or_else(|e| e.into_inner()).contains(&sig);
        found || p.base.as_ref().is_some_and(|base| on_list(&base.key) || is_drawn_sibling(base))
    }

    pub(in crate::pipeline) fn warm_and_keep(p: &super::Pending) -> bool {
        on_list(&p.key) || (keep_siblings() && is_drawn_sibling(p))
    }

    pub(in crate::pipeline) fn kept_at_warm_pending(p: &super::Pending) -> bool {
        mode() == Mode::Live && warm_and_keep(p)
    }

    /// Whether the list of earlier runs names `key`, whatever the mode
    /// (`LARP_FIRST_DRAW`'s sibling classes, `super::first`).
    pub(in crate::pipeline) fn on_list(key: &str) -> bool {
        listed().contains(key)
    }

    /// Whether the list is kept and written: this switch on, or `LARP_WARM`
    /// on (`super::warm`, whose used set it is), or `LARP_PIPE_AHEAD` on
    /// (`super::ahead`: the pipelines first created in play must be warmed
    /// by the next start).
    fn records() -> bool {
        mode() != Mode::Off || super::warm::records() || super::ahead::records()
    }

    /// How many pipelines the list of earlier runs names (`super::warm`).
    pub(in crate::pipeline) fn drawn_listed() -> usize {
        listed().len()
    }

    /// Whether the list names `key` (any mode but off).
    fn named(key: &str) -> bool {
        mode() != Mode::Off && listed().contains(key)
    }

    /// Keys first asked for by draws in this run that the list lacks.
    static NEW: Mutex<Vec<String>> = Mutex::new(Vec::new());

    /// A draw first asked for the graphics pipeline with `key` (or the
    /// title created it in play, `super::ahead`). Whether it was new to the
    /// list.
    pub(in crate::pipeline) fn first_draw(key: &str) -> bool {
        if !records() || listed().contains(key) {
            return false;
        }
        let mut new = NEW.lock().unwrap_or_else(|e| e.into_inner());
        if new.iter().any(|k| k == key) {
            return false;
        }
        new.push(key.to_owned());
        true
    }

    /// The text of the drawn list: the earlier runs' keys (sorted) and this
    /// run's new ones, up to `max`.
    pub(super) fn list_text(listed: &HashSet<String>, new: &[String], max: usize) -> String {
        let mut keys: Vec<&str> = listed.iter().map(String::as_str).collect();
        keys.sort_unstable();
        keys.extend(new.iter().map(String::as_str));
        keys.truncate(max);
        let mut text = keys.join("\n");
        text.push('\n');
        text
    }

    /// How many were new at the last save.
    static SAVED: AtomicU64 = AtomicU64::new(0);

    /// Whether draws asked for pipelines the list lacks since the last save.
    pub(in crate::pipeline) fn unsaved() -> bool {
        records() && NEW.lock().unwrap_or_else(|e| e.into_inner()).len() as u64 != SAVED.load(Relaxed)
    }

    /// Writes the list (the earlier runs' and this run's, up to [`MAX`])
    /// if this run added to it: to a temporary name, renamed over it. The
    /// blob writer's thread, at the saves of the creations' list, and the end.
    pub(in crate::pipeline) fn save() {
        if !records() {
            return;
        }
        let Some(dir) = super::super::blobs::dir() else { return };
        let new = NEW.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if new.len() as u64 == SAVED.load(Relaxed) {
            return;
        }
        let text = list_text(listed(), &new, MAX);
        let path = dir.join(FILE);
        let tmp = path.with_extension("tmp");
        match std::fs::write(&tmp, &text).and_then(|()| std::fs::rename(&tmp, &path)) {
            Ok(()) => {
                SAVED.store(new.len() as u64, Relaxed);
                tracing::debug!(
                    listed = text.lines().count(),
                    new_this_run = new.len(),
                    "keep drawn pipelines: the list of drawn pipelines is written"
                );
            }
            Err(e) => {
                let _ = std::fs::remove_file(&tmp);
                tracing::warn!(error = %e, "keep drawn pipelines: the list of drawn pipelines is not written");
            }
        }
    }

    /// A count, its milliseconds (in microseconds) and the longest.
    struct Timed([AtomicU64; 3]);

    impl Timed {
        const fn new() -> Timed {
            Timed([const { AtomicU64::new(0) }; 3])
        }

        fn add(&self, took: Duration) {
            let us = took.as_micros() as u64;
            self.0[0].fetch_add(1, Relaxed);
            self.0[1].fetch_add(us, Relaxed);
            self.0[2].fetch_max(us, Relaxed);
        }

        fn text(&self) -> String {
            let ms = |i: usize| self.0[i].load(Relaxed) as f64 / 1e3;
            format!("{} in {:.1} ms, longest {:.1} ms", self.0[0].load(Relaxed), ms(1), ms(2))
        }
    }

    /// Graphics pipelines made by the title thread whose draw asked
    /// ([`super::make_here`]): all, those released after the warm, and those
    /// the list named.
    static ON_TITLE: Timed = Timed::new();
    static ON_TITLE_WARMED: Timed = Timed::new();
    static ON_TITLE_LISTED: Timed = Timed::new();
    /// Pipelines the warm kept for the list, and their blobs' bytes.
    static KEPT: AtomicU64 = AtomicU64::new(0);
    static KEPT_BYTES: AtomicU64 = AtomicU64::new(0);
    /// Listed pipelines released after the warm (in `report`, all that the
    /// warm reached; in `1`, should be none).
    static LISTED_RELEASED: AtomicU64 = AtomicU64::new(0);
    /// Blob bytes of the pipelines made on title threads (for the estimate).
    static ON_TITLE_BYTES: AtomicU64 = AtomicU64::new(0);

    /// A graphics pipeline with `key` was made on the title thread whose
    /// draw asked, in `took`, with a blob of `bytes` (0 if none); `warmed`:
    /// it had been released after the warm.
    pub(in crate::pipeline) fn made_on_title(key: &str, warmed: bool, took: Duration, bytes: u64) {
        if mode() == Mode::Off {
            return;
        }
        ON_TITLE.add(took);
        ON_TITLE_BYTES.fetch_add(bytes, Relaxed);
        if warmed {
            ON_TITLE_WARMED.add(took);
        }
        if named(key) {
            ON_TITLE_LISTED.add(took);
        }
    }

    /// The warm kept a listed pipeline whose blob has `bytes`.
    pub(in crate::pipeline) fn kept(bytes: u64) {
        KEPT.fetch_add(1, Relaxed);
        KEPT_BYTES.fetch_add(bytes, Relaxed);
    }

    /// The warm released the pipeline with `key`.
    pub(in crate::pipeline) fn released(key: &str) {
        if named(key) {
            LISTED_RELEASED.fetch_add(1, Relaxed);
        }
    }

    /// The line, said with the blob counts (`at` a save, the end).
    pub(in crate::pipeline) fn say(at: &str) {
        let mode = mode();
        if mode == Mode::Off {
            return;
        }
        let n = ON_TITLE.0[0].load(Relaxed);
        let mean = if n == 0 { 0 } else { ON_TITLE_BYTES.load(Relaxed) / n };
        tracing::info!(
            at,
            mode = ?mode,
            listed_from_earlier_runs = listed().len(),
            new_drawn_this_run = NEW.lock().unwrap_or_else(|e| e.into_inner()).len(),
            first_draw_makes_on_title_threads = %ON_TITLE.text(),
            of_them_released_after_warm = %ON_TITLE_WARMED.text(),
            of_them_listed = %ON_TITLE_LISTED.text(),
            kept_at_warm = KEPT.load(Relaxed),
            kept_blob_mb = format_args!("{:.1}", KEPT_BYTES.load(Relaxed) as f64 / 1e6),
            listed_but_released = LISTED_RELEASED.load(Relaxed),
            estimate_listed_set_mb = format_args!("{:.0}", (listed().len() as u64 * mean) as f64 / 1e6),
            "keep drawn pipelines (LARP_KEEP_DRAWN): graphics pipelines made at a first draw on the title thread that \
             asked (all, those released after the warm, those the list named), those the warm kept for the list and \
             their blobs' MB (about what they hold resident), listed ones released, and the list times the mean blob \
             of first-draw makes"
        );
    }
}

/// Pipelines made ahead of their first draw (`LARP_PIPE_AHEAD`) and the
/// census of creations and waits in the world (`LARP_PIPE_STALLS`).
pub(super) mod ahead;

/// Pipelines made at a first draw (`LARP_FIRST_DRAW`: `report`, `verify`).
pub(super) mod first;

/// The pipelines a run makes at their first draw in the world, said in one
/// line at its end.
pub(crate) mod play;

/// What the warm at the menu makes (`LARP_WARM`: `report`, `used`, `used_only`).
pub(super) mod warm;

/// The layer's bulk workers in this crate (the pipeline makers, the blob
/// writer) kept off a hybrid host's fast cores, by `LARP_BULK_CORES`
/// (`off` unset; `report`, `1`, `after_warm`). The same rule as
/// `larp-hle`'s `placement::bulk_thread`, which binds the storage workers:
/// the fast cores are those of the highest efficiency class, the slow ones
/// all others within the process's processors; a host whose cores are all
/// of one class binds nothing. (This crate cannot call `larp-hle`, and the
/// callback a registration would need is outside this module.)
pub(super) mod bulk {
    use std::sync::Mutex;
    use std::sync::OnceLock;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Mode {
        Off,
        Report,
        On,
        AfterWarm,
    }

    fn mode() -> Mode {
        static MODE: OnceLock<Mode> = OnceLock::new();
        *MODE.get_or_init(|| match std::env::var("LARP_BULK_CORES").as_deref().map(str::trim) {
            Err(_) | Ok("") | Ok("0") => Mode::Off,
            Ok("report") => Mode::Report,
            Ok("1") => Mode::On,
            Ok("after_warm") => Mode::AfterWarm,
            Ok(other) => {
                tracing::warn!("bulk cores: LARP_BULK_CORES={other} is none of report, 1 and after_warm; off");
                Mode::Off
            }
        })
    }

    /// The warm at the menu is over (`super::progress` ends the hold).
    pub(in crate::pipeline) static WARM_OVER: AtomicBool = AtomicBool::new(false);

    /// The slow cores of a hybrid host within the process's processors, or
    /// `None` (not hybrid, more than one group, or nothing left).
    fn slow_cores() -> Option<usize> {
        static SLOW: OnceLock<Option<usize>> = OnceLock::new();
        *SLOW.get_or_init(|| {
            use windows_sys::Win32::System::SystemInformation::GetLogicalProcessorInformationEx;
            use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetProcessAffinityMask};
            let (mut allowed, mut system) = (0usize, 0usize);
            // SAFETY: out pointers for two masks.
            if unsafe { GetProcessAffinityMask(GetCurrentProcess(), &mut allowed, &mut system) } == 0 {
                return None;
            }
            // `RelationProcessorCore`.
            const CORE: i32 = 0;
            let mut len = 0u32;
            // SAFETY: asks the length only.
            unsafe { GetLogicalProcessorInformationEx(CORE, std::ptr::null_mut(), &mut len) };
            let mut words = vec![0u64; (len as usize).div_ceil(8)];
            // SAFETY: a buffer of `len` bytes, 8-aligned.
            if len == 0 || unsafe { GetLogicalProcessorInformationEx(CORE, words.as_mut_ptr().cast(), &mut len) } == 0 {
                return None;
            }
            let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_le_bytes()).take(len as usize).collect();
            let word = |at: usize, n: usize| bytes[at..at + n].iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b));
            // Each core's entry (`placement::classed_cores`): relationship
            // and size, flags at 8, efficiency class at 9, the group count
            // at 30, the group's mask at 32 and its number at 40.
            let mut cores: Vec<(u8, u64)> = Vec::new();
            let mut at = 0;
            while at + 8 <= bytes.len() {
                let size = word(at + 4, 4) as usize;
                if size < 48 || at + size > bytes.len() {
                    return None;
                }
                if word(at, 4) as i32 == CORE {
                    if word(at + 30, 2) != 1 || word(at + 40, 2) != 0 {
                        return None;
                    }
                    cores.push((bytes[at + 9], word(at + 32, 8)));
                }
                at += size;
            }
            let fastest = cores.iter().map(|c| c.0).max()?;
            if cores.iter().all(|c| c.0 == fastest) {
                return None;
            }
            let slow = cores.iter().filter(|c| c.0 != fastest).fold(0u64, |all, c| all | c.1) & allowed as u64;
            (slow != 0 && slow != allowed as u64).then_some(slow as usize)
        })
    }

    /// Says a pool's start once: its threads and the mask its workers bind
    /// to (or would, in `report`).
    pub(in crate::pipeline) fn pool(pool: &'static str, threads: usize) {
        let mode = mode();
        if mode == Mode::Off {
            return;
        }
        match slow_cores() {
            Some(mask) => tracing::info!(
                pool,
                threads,
                mode = ?mode,
                mask = format_args!("{mask:#x}"),
                "bulk cores (LARP_BULK_CORES): this pool's workers {} to the slow cores",
                if mode == Mode::Report { "would be bound (report: nothing bound)" } else { "are bound" }
            ),
            None => tracing::info!(
                pool,
                threads,
                mode = ?mode,
                "bulk cores (LARP_BULK_CORES): the host has no slow cores apart from its fast ones (not hybrid); \
                 nothing is bound"
            ),
        }
    }

    /// Binds the calling worker of `pool` to the slow cores by the mode:
    /// called as it starts and before each job (cheap once bound or when
    /// nothing is to be bound), so `after_warm` binds it at its first job
    /// after the warm. Says the first bind of each pool.
    pub(in crate::pipeline) fn thread(pool: &'static str) {
        thread_local! {
            static DONE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
        }
        if DONE.get() {
            return;
        }
        let mode = mode();
        let Some(mask) = slow_cores().filter(|_| matches!(mode, Mode::On | Mode::AfterWarm)) else {
            DONE.set(true);
            return;
        };
        if mode == Mode::AfterWarm && !WARM_OVER.load(Relaxed) {
            return;
        }
        DONE.set(true);
        static BOUND: AtomicU64 = AtomicU64::new(0);
        static REFUSED: AtomicU64 = AtomicU64::new(0);
        use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadAffinityMask};
        // SAFETY: the calling thread's own pseudo handle and a mask within
        // the process's.
        let before = unsafe { SetThreadAffinityMask(GetCurrentThread(), mask) };
        if before == 0 {
            if REFUSED.fetch_add(1, Relaxed) == 0 {
                tracing::warn!(
                    pool,
                    error = %std::io::Error::last_os_error(),
                    "bulk cores: the host refused to bind a worker; it runs on all of the process's processors"
                );
            }
            return;
        }
        let n = BOUND.fetch_add(1, Relaxed) + 1;
        static SAID: Mutex<Vec<&'static str>> = Mutex::new(Vec::new());
        let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
        if !said.contains(&pool) {
            said.push(pool);
            tracing::info!(
                pool,
                before = format_args!("{before:#x}"),
                now = format_args!("{mask:#x}"),
                bulk_threads_bound_so_far = n,
                "bulk cores: a worker of this pool is bound to the slow cores (the first of the pool)"
            );
        }
    }
}

/// Starts the workers ([`worker_count`]) on first use.
fn workers() -> bool {
    static RUNNING: OnceLock<bool> = OnceLock::new();
    *RUNNING.get_or_init(|| {
        let mut running = false;
        let workers = worker_count();
        bulk::pool("pipeline makers", workers);
        for i in 0..workers {
            let spawned = std::thread::Builder::new()
                .name(format!("larp-pipelines-{i}"))
                .spawn(|| {
                    // Below the title's own threads (loading, recording).
                    // SAFETY: a plain call on our own thread.
                    unsafe {
                        use windows::Win32::System::Threading::*;
                        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
                    }
                    bulk::thread("pipeline makers");
                    loop {
                        let asked = Instant::now();
                        let Some(p) = next() else { break };
                        bulk::thread("pipeline makers");
                        let began = Instant::now();
                        BUSY.fetch_add(1, Ordering::Relaxed);
                        let had = p.made.get().is_some();
                        super::blobs::take_parts();
                        p.make();
                        let parts = super::blobs::take_parts();
                        if !had {
                            ahead::made(&p, ahead::By::Worker, began.elapsed(), parts);
                        }
                        BUSY.fetch_sub(1, Ordering::Relaxed);
                        // `LARP_WARM=used`: a deferred one made later, by phase.
                        warm::made_by_worker(&p, began.elapsed());
                        let ns = |d: Duration| u64::try_from(d.as_nanos()).unwrap_or(u64::MAX);
                        WORKER_NS[0].fetch_add(ns(began - asked), Ordering::Relaxed);
                        WORKER_NS[1].fetch_add(ns(began.elapsed()), Ordering::Relaxed);
                        finished();
                    }
                });
            if let Err(e) = spawned {
                tracing::warn!(error = %e, "host pipeline workers: one not started");
            } else {
                WORKERS.fetch_add(1, Ordering::Relaxed);
                running = true;
            }
        }
        running
    })
}

/// The workers' time since the start, in ns: waiting for a pipeline to
/// make, and making them (of which the translations' and the host's are
/// `TRANSLATION_NS` and the blobs' counts). Read by [`say_drained`].
static WORKER_NS: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// The most pipelines waiting at once since the workers last ran out.
static PEAK: AtomicU64 = AtomicU64::new(0);

/// The workers ran out of work: the "host pipelines: all made" line, after
/// a batch of 10 or more.
fn say_drained() {
    use super::blobs::{LOADED, MADE};
    if PEAK.swap(0, Ordering::Relaxed) >= 10 {
        tracing::debug!(
            made = MADE.load(Ordering::Relaxed),
            loaded = LOADED.load(Ordering::Relaxed),
            made_by_title_threads = MADE_HERE.load(Ordering::Relaxed),
            kept_for_draws = KEPT_FOR_DRAWS.load(Ordering::Relaxed),
            kept_compute = KEPT_COMPUTE.load(Ordering::Relaxed),
            released_unasked = RELEASED.load(Ordering::Relaxed),
            not_made_blob_on_disk = super::blobs::PASSED_OVER.load(Ordering::Relaxed),
            lasting_waits_kept = KEPT[0].load(Ordering::Relaxed),
            lasting_waits_lost = KEPT[1].load(Ordering::Relaxed),
            lasting_wait_ms = KEPT_MS.load(Ordering::Relaxed),
            created_graphics = CREATED[0].load(Ordering::Relaxed),
            created_compute = CREATED[1].load(Ordering::Relaxed),
            short_wait_episodes = SHORT[0].load(Ordering::Relaxed),
            short_wait_episode_ms = SHORT[1].load(Ordering::Relaxed),
            watchdog_feeds = FEEDS.load(Ordering::Relaxed),
            resident_gb = format_args!("{:.1}", crate::host::private_resident() as f64 / 1e9),
            workers_waiting_s = WORKER_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            workers_making_s = WORKER_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            translating_s = super::TRANSLATION_NS[0].load(Ordering::Relaxed) / 1_000_000_000,
            waiting_for_translations_s =
                super::TRANSLATION_NS[1].load(Ordering::Relaxed) / 1_000_000_000,
            "host pipelines: all made"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::listed_sort_key;

    #[test]
    fn a_lane_never_makes_a_pipeline_itself() {
        assert!(!super::may_make_here_with(true, true, true));
        assert!(super::may_make_here_with(false, true, true));
        // With no maker pool, the lane is the only thread that can make it.
        assert!(super::may_make_here_with(true, false, true));
        // With the switch off, a lane makes it as before.
        assert!(super::may_make_here_with(true, true, false));
    }

    #[test]
    fn the_drawn_list_is_sorted_capped_and_keeps_the_new_keys() {
        use std::collections::HashSet;
        let listed: HashSet<String> = ["bb", "aa"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(super::keep::list_text(&listed, &["cc".to_owned()], 10), "aa\nbb\ncc\n");
        assert_eq!(super::keep::list_text(&listed, &["cc".to_owned()], 2), "aa\nbb\n");
        assert_eq!(super::keep::list_text(&HashSet::new(), &["cc".to_owned()], 10), "cc\n");
    }

    #[test]
    fn shader_siblings_include_quad_variants() {
        use super::{Pending, keep};
        use std::sync::Arc;

        let vs = super::super::shader("vertex", b"sibling test vertex");
        let ps = super::super::shader("pixel", b"sibling test pixel");
        let other = super::super::shader("pixel", b"sibling test other");
        keep::register_drawn_shaders([(vs.stage, vs.hash.as_str()), (ps.stage, ps.hash.as_str())].into_iter());
        let base = Arc::new(Pending::new(vec![vs.clone(), ps.clone()], None));
        let sibling = Pending::new(vec![vs.clone(), ps], Some(Box::new(Default::default())));
        let unrelated = Pending::new(vec![vs, other], None);
        let quad = Pending::quad_of(&base);
        assert!(super::HostPipeline::blob_name_if_translated(&base.shaders, None, false).is_none());
        assert!(keep::is_drawn_sibling(&base));
        assert!(keep::is_drawn_sibling(&sibling));
        assert!(keep::is_drawn_sibling(&quad));
        assert!(!keep::is_drawn_sibling(&unrelated));
        assert!(keep::keep_siblings_for(Some("on")));
        assert!(keep::keep_siblings_for(Some("1")));
        assert!(!keep::keep_siblings_for(Some("off")));
        assert!(!keep::keep_siblings_for(None));
        assert_ne!(keep::shader_sig([("vertex", "a")].into_iter()), keep::shader_sig([("pixel", "a")].into_iter()));
    }

    fn shader(stage: &'static str, hash: &str) -> (&'static str, String) {
        (stage, hash.to_owned())
    }

    #[test]
    fn listed_sort_key_is_pixel_then_vertex() {
        let same_pixel = vec![shader("vertex", "bb"), shader("pixel", "aa")];
        let other_vertex = vec![shader("pixel", "aa"), shader("vertex", "cc")];
        let other_pixel = vec![shader("vertex", "bb"), shader("pixel", "ab")];
        let compute = vec![shader("compute", "dd")];

        assert_eq!(
            listed_sort_key(&same_pixel),
            ("aa".to_owned(), "bb".to_owned())
        );
        // The pixel shader comes first: a shared vertex shader does not
        // put another pixel's pipeline among its siblings.
        assert!(listed_sort_key(&same_pixel) < listed_sort_key(&other_pixel));
        // Then the vertex shader, so state siblings of one pixel shader
        // are adjacent.
        assert!(listed_sort_key(&same_pixel) < listed_sort_key(&other_vertex));
        // A compute pipeline has no vertex shader; its own hash is first.
        assert_eq!(
            listed_sort_key(&compute),
            ("dd".to_owned(), String::new())
        );
        assert_eq!(listed_sort_key(&same_pixel), listed_sort_key(&same_pixel));
    }
}
