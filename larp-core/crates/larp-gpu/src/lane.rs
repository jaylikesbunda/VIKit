//! List calls run behind the title's threads (`LARP_LANES=1..=4` or `step`;
//! unset: 2 lanes on a machine with 8 or more logical processors, else off;
//! `LARP_LANES=0` or `off` turns them off).
//!
//! Ported from Velox (`crates/velox-gpu/src/lane.rs`, GPL-3.0-or-later,
//! commits `21616a1`, `fe7c473`, `430ecc1`), adapted for `larp-core`.
//!
//! With lanes enabled a title command list gets a vtable of thunks. Each thunk
//! copies what its call reads at the call site (pointed-to arguments into an
//! [`Arena`], a filled transient table's descriptor records, target/depth view
//! records, and calling-thread notes like `tablefill::noted` / `rootsize`),
//! then queues the call onto a lane thread. The lane thread executes the real
//! list method in the title's exact call order while the title thread returns
//! immediately to game recording work.
//!
//! Calls outside a title render phase (when the front end installs the render
//! phase hook via [`phases_told`] / [`records_phase`]) and with no queued work
//! pending run inline on the calling thread. Submissions (`queue::execute`),
//! RT build/trace hooks (`list::with_recording`, `list::rt_boundary`,
//! `list::rt_trace_cut`), upscaler passes (`dlss`, `fsr`), cross-thread list
//! handovers, and list releases call [`settle`] first.
//!
//! `LARP_LANES=step` runs calls on a lane thread one at a time, waiting after
//! every call to separate hand-over/snapshot bugs from ordering bugs.

use std::cell::{Cell, UnsafeCell};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use windows::Win32::System::Threading::{
    GetCurrentThread, GetThreadPriority, SetThreadPriority, THREAD_PRIORITY, WaitOnAddress,
    WakeByAddressAll,
};

use crate::object::This;

/// Whether list calls are run behind the title's threads.
pub fn on() -> bool {
    mode().0 != 0
}

/// The lanes a title thread has at most (0: lanes are off), and whether
/// every call is waited for. `LARP_LANES=1` to `4`, or `step` (one lane,
/// each call waited for). Unset, the default is 2 lanes on a machine with 8
/// or more logical processors (the best measured setting, on 6 cores / 12
/// threads: the lane threads need cores the title's own threads leave free)
/// and off below that; `0` or `off` is off. Read once.
fn mode() -> (usize, bool) {
    static MODE: OnceLock<(usize, bool)> = OnceLock::new();
    *MODE.get_or_init(|| match std::env::var("LARP_LANES").as_deref() {
        Ok("step") => {
            tracing::warn!("LARP_LANES=step: list calls are run on lane threads, each waited for");
            (1, true)
        }
        Ok(n) => match n.trim().parse::<usize>() {
            Ok(n @ 1..=MOST) => {
                tracing::warn!(
                    "LARP_LANES: list calls are run behind the title's threads, {n} lanes a thread at most"
                );
                (n, false)
            }
            _ => (0, false),
        },
        Err(std::env::VarError::NotPresent) => {
            let cpus = std::thread::available_parallelism().map_or(0, usize::from);
            if cpus >= DEFAULT_MIN_CPUS {
                tracing::info!("LARP_LANES unset: {DEFAULT_LANES} lanes ({cpus} logical processors); LARP_LANES=0 turns them off");
                (DEFAULT_LANES, false)
            } else {
                (0, false)
            }
        }
        _ => (0, false),
    })
}

/// The most lanes of one title thread.
const MOST: usize = 4;

/// Lanes a title thread has when `LARP_LANES` is unset, on a machine with at
/// least [`DEFAULT_MIN_CPUS`] logical processors.
const DEFAULT_LANES: usize = 2;
const DEFAULT_MIN_CPUS: usize = 8;

/// How a queued call is run.
#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub(crate) enum Run {
    /// `f(this, a[0], .., a[6])`: a method whose arguments are integers and
    /// pointers (a method that takes fewer ignores the rest).
    Plain,
    /// `f(this, a[0] as f32 bits, a[1] as f32 bits)`.
    Floats,
    /// The depth clear: `f(this, a[0], a[1], a[2] as f32 bits, a[3], a[4], a[5])`.
    ClearDepth,
    /// `a[0]` is a `Box<Box<dyn FnOnce() + Send>>`, run and dropped.
    Boxed,
}

/// A queued call.
#[derive(Clone, Copy)]
#[repr(C)]
pub(crate) struct Call {
    run: Run,
    f: *const (),
    this: This,
    a: [u64; 7],
    /// The side of the list it is a call of: its count of calls run.
    side: *const Side,
}

/// Calls a lane holds at most: a title thread that gets further ahead waits.
const SLOTS: usize = 1 << 15;

#[repr(align(64))]
struct Padded<T>(T);

/// A queue of one title thread's calls and the thread that runs it.
pub(crate) struct Lane {
    /// The title thread it is a lane of ([`Set::id`]).
    set: usize,
    ring: Box<[UnsafeCell<Call>]>,
    /// Calls queued so far: written by the title's thread.
    tail: Padded<AtomicUsize>,
    /// Calls run so far: written by the lane's thread.
    head: Padded<AtomicUsize>,
    /// The lane's thread found nothing and is about to park, or parked.
    asleep: Padded<AtomicBool>,
    thread: OnceLock<std::thread::Thread>,
    /// The thread's handle, kept for [`Lane::lift`], and the priority it
    /// runs at when nobody waits for it.
    handle: OnceLock<(usize, i32)>,
    /// Threads waiting for calls of this lane right now ([`Lane::lift`]).
    waiters: std::sync::Mutex<u32>,
    /// The most calls the ring held at a queueing since the last line (the
    /// queueing thread writes it, the report takes it).
    high: AtomicUsize,
    /// The lane's number, from 0 ([`ALL`]).
    number: usize,
}

// SAFETY: one thread writes the ring's slots from `tail` on and another reads
// those before `tail`; the rest are atomics.
unsafe impl Sync for Lane {}
unsafe impl Send for Lane {}

static LANES: AtomicUsize = AtomicUsize::new(0);
/// Lanes by number, for the report (the first [`ALL_MOST`]).
const ALL_MOST: usize = 64;
static ALL: [AtomicPtr<Lane>; ALL_MOST] = [const { AtomicPtr::new(std::ptr::null_mut()) }; ALL_MOST];
static SETS: AtomicUsize = AtomicUsize::new(1);

/// A title thread's lanes.
struct Set {
    /// The thread's number among those that record (from 1).
    id: usize,
    lanes: [Cell<*const Lane>; MOST],
    made: Cell<usize>,
}

thread_local! {
    static MINE: Cell<*const Set> = const { Cell::new(std::ptr::null()) };
    /// This is a lane's thread.
    static RUNS: Cell<bool> = const { Cell::new(false) };
    /// The thread is recording a render phase of the title's ([`records_phase`]).
    static PHASE: Cell<bool> = const { Cell::new(false) };
}

/// The front end tells render phases ([`phases_told`]).
static TOLD: AtomicBool = AtomicBool::new(false);

/// The front end has placed its detour of the title's call of a render
/// phase and will say [`records_phase`] around each: from now on only the
/// calls made in a phase are queued (and those behind them).
pub fn phases_told() {
    TOLD.store(true, Ordering::Relaxed);
    if on() {
        tracing::info!(
            "lanes: the front end tells the title's render phases: only the list calls of a phase are run behind its thread"
        );
    }
}

/// The calling thread begins to record a render phase of the title's
/// (`yes`) or has ended one; what was said before is returned, for the
/// caller to put back.
pub fn records_phase(yes: bool) -> bool {
    PHASE.replace(yes)
}

/// Whether a call of the list made now is queued: in a render phase, or
/// behind calls of the list that have not run yet (which it must not
/// overtake). Otherwise the list is the calling thread's alone and the
/// method runs here.
#[inline]
pub(crate) fn queues(side: &Side) -> bool {
    if side.ran.0.load(Ordering::Acquire) != side.queued.0.load(Ordering::Relaxed) {
        return true;
    }
    PHASE.get() || !TOLD.load(Ordering::Relaxed)
}

/// The calling thread's lanes, the first made at its first call. Lanes are
/// never ended: a title thread that records once records every frame.
#[inline]
fn mine() -> &'static Set {
    let at = MINE.get();
    if !at.is_null() {
        // SAFETY: leaked below.
        return unsafe { &*at };
    }
    let set: &'static Set = Box::leak(Box::new(Set {
        id: SETS.fetch_add(1, Ordering::Relaxed),
        lanes: [const { Cell::new(std::ptr::null()) }; MOST],
        made: Cell::new(0),
    }));
    MINE.set(set);
    set
}

/// Calls a lane may have waiting before its thread is given another lane
/// (while it has fewer than `LARP_LANES`): a thread that records little
/// keeps one.
const ENOUGH: usize = 32;

impl Set {
    /// The lane for a recording that begins: the one with the fewest calls
    /// waiting, a new one if that has [`ENOUGH`] and the thread may have
    /// more.
    fn pick(&self) -> *mut Lane {
        let made = self.made.get();
        let (mut best, mut least) = (std::ptr::null::<Lane>(), usize::MAX);
        for lane in &self.lanes[..made] {
            // SAFETY: lanes are leaked.
            let l = unsafe { &*lane.get() };
            let waiting = l.tail.0.load(Ordering::Relaxed).wrapping_sub(l.head.0.load(Ordering::Relaxed));
            if waiting < least {
                (best, least) = (lane.get(), waiting);
            }
        }
        if (best.is_null() || least >= ENOUGH) && made < mode().0.clamp(1, MOST) {
            let lane = make(self.id);
            self.lanes[made].set(lane);
            self.made.set(made + 1);
            return std::ptr::from_ref(lane).cast_mut();
        }
        best.cast_mut()
    }
}

#[cold]
fn make(set: usize) -> &'static Lane {
    make_at(set, None)
}

/// A lane for the title thread `set`, its thread at `priority` (`None`: as
/// `LARP_LANE_PRIORITY` says, else the maker's own).
#[cold]
fn make_at(set: usize, priority: Option<i32>) -> &'static Lane {
    let empty = Call {
        run: Run::Plain,
        f: std::ptr::null(),
        this: std::ptr::null(),
        a: [0; 7],
        side: std::ptr::null(),
    };
    let lane: &'static Lane = Box::leak(Box::new(Lane {
        set,
        ring: (0..SLOTS).map(|_| UnsafeCell::new(empty)).collect(),
        tail: Padded(AtomicUsize::new(0)),
        head: Padded(AtomicUsize::new(0)),
        asleep: Padded(AtomicBool::new(false)),
        thread: OnceLock::new(),
        handle: OnceLock::new(),
        waiters: std::sync::Mutex::new(0),
        high: AtomicUsize::new(0),
        number: LANES.fetch_add(1, Ordering::Relaxed),
    }));
    let n = lane.number;
    if let Some(slot) = ALL.get(n) {
        slot.store(std::ptr::from_ref(lane).cast_mut(), Ordering::Release);
    }
    // SAFETY: a plain query of the calling thread.
    let inherited = unsafe { GetThreadPriority(GetCurrentThread()) };
    let priority = priority.unwrap_or_else(|| {
        match std::env::var("LARP_LANE_PRIORITY")
            .ok()
            .and_then(|v| v.trim().parse::<i32>().ok())
        {
            Some(asked @ -2..=2) => asked,
            _ => inherited,
        }
    });
    let spawned = std::thread::Builder::new()
        .name(format!("larp-lane-{n}"))
        .stack_size(8 << 20)
        .spawn(move || {
            // SAFETY: sets the calling thread's own priority; a refusal leaves it normal.
            let _ = unsafe { SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY(priority)) };
            work(lane)
        });
    match spawned {
        Ok(handle) => {
            let _ = lane.thread.set(handle.thread().clone());
            use std::os::windows::io::AsRawHandle;
            let _ = lane.handle.set((handle.as_raw_handle() as usize, priority));
            // Lanes are never ended: the handle is kept for the process's life.
            std::mem::forget(handle);
        }
        Err(e) => crate::host::fail(format_args!("lanes: no thread for a lane: {e}")),
    }
    tracing::debug!(lane = n, thread = set, "lanes: a lane is made for a title thread that records lists");
    lane
}

/// What a list keeps for its lane (`crate::list` `List::lane`).
pub(crate) struct Side {
    /// Calls queued for the list, by the title's thread.
    queued: Padded<AtomicU64>,
    /// Calls of the list run, by the lane's thread.
    ran: Padded<AtomicU64>,
    /// The count of calls run that a thread waits for ([`settle`]; the
    /// least, if several wait; `u64::MAX` for nobody; set by `register`): the
    /// lane's thread wakes the waiters when it gets there, not at every call
    /// before, and clears it only if no waiter replaced it meanwhile.
    wanted: AtomicU64,
    /// Waits for the list that ended by the backstop with its calls run (tests).
    #[cfg(test)]
    lost: AtomicU64,
    /// The lane its calls are queued on (null: none yet).
    lane: AtomicPtr<Lane>,
    /// Memory for what the calls of the recording point at. The title's
    /// thread's alone, until it is handed over at the next reset.
    arena: UnsafeCell<Arena>,
}

// SAFETY: `arena` is touched by the one thread recording the list (D3D12's
// rule for a list), the rest are atomics.
unsafe impl Sync for Side {}
unsafe impl Send for Side {}

impl Default for Side {
    fn default() -> Self {
        Self {
            queued: Padded(AtomicU64::new(0)),
            ran: Padded(AtomicU64::new(0)),
            wanted: AtomicU64::new(u64::MAX),
            #[cfg(test)]
            lost: AtomicU64::new(0),
            lane: AtomicPtr::new(std::ptr::null_mut()),
            arena: UnsafeCell::new(Arena::default()),
        }
    }
}

const CHUNK: usize = 64 << 10;

/// Arena chunks since the last line: made new, taken from the spare pool,
/// and freed (past the pool's bound).
static CHUNKS: [AtomicU64; 3] = [const { AtomicU64::new(0) }; 3];

static SPARE: std::sync::Mutex<Vec<Box<[u8]>>> = std::sync::Mutex::new(Vec::new());
/// Chunks kept for the next recordings (64 MiB max).
const SPARE_MOST: usize = 1024;

/// A recording's memory: chunks filled one after the other, and blocks of
/// their own for what is larger than a chunk.
#[derive(Default)]
pub(crate) struct Arena {
    chunks: Vec<Box<[u8]>>,
    /// Bytes used of the last chunk.
    used: usize,
    large: Vec<Box<[u8]>>,
}

impl Arena {
    /// `len` bytes on 16, zeroed or of an earlier recording.
    fn take(&mut self, len: usize) -> *mut u8 {
        let len = len.next_multiple_of(16).max(16);
        if len > CHUNK / 4 {
            self.large.push(vec![0u8; len + 16].into_boxed_slice());
            let block = self.large.last_mut().map_or(std::ptr::null_mut(), |b| b.as_mut_ptr());
            // SAFETY: the offset is below 16 and the block has 16 bytes to spare.
            return unsafe { block.add(block.align_offset(16)) };
        }
        if self.chunks.is_empty() || self.used + len > CHUNK {
            let spare = SPARE.lock().unwrap_or_else(|e| e.into_inner()).pop();
            CHUNKS[usize::from(spare.is_some())].fetch_add(1, Ordering::Relaxed);
            self.chunks.push(spare.unwrap_or_else(|| vec![0u8; CHUNK + 16].into_boxed_slice()));
            let start = self.chunks.last().map_or(0, |c| c.as_ptr().align_offset(16));
            self.used = start;
        }
        let chunk = self.chunks.last_mut().map_or(std::ptr::null_mut(), |c| c.as_mut_ptr());
        // SAFETY: `used + len` is within the chunk (checked above; a new chunk
        // has `CHUNK + 16` bytes and starts at most 15 in).
        let at = unsafe { chunk.add(self.used) };
        self.used += len;
        at
    }
}

impl Drop for Arena {
    fn drop(&mut self) {
        if self.chunks.is_empty() {
            return;
        }
        let mut spare = SPARE.lock().unwrap_or_else(|e| e.into_inner());
        while spare.len() < SPARE_MOST
            && let Some(chunk) = self.chunks.pop()
        {
            spare.push(chunk);
        }
        // What is left does not fit the spare pool and is freed with the arena.
        CHUNKS[2].fetch_add(self.chunks.len() as u64, Ordering::Relaxed);
    }
}

impl Side {
    /// `len` bytes of the recording's memory, on 16, for the caller to
    /// write.
    ///
    /// # Safety
    /// The caller is the thread recording the list.
    pub(crate) unsafe fn room(&self, len: usize) -> *mut u8 {
        // SAFETY: the recording thread's alone (the type's note).
        unsafe { (*self.arena.get()).take(len) }
    }

    /// A copy of `len` bytes at `from` in the recording's memory (null for
    /// null or nothing). The title's recording thread only.
    ///
    /// # Safety
    /// `from` is readable for `len` bytes, and the caller is the thread
    /// recording the list.
    pub(crate) unsafe fn copy(&self, from: *const u8, len: usize) -> *mut u8 {
        if from.is_null() || len == 0 {
            return std::ptr::null_mut();
        }
        // SAFETY: the recording thread's alone (the type's note).
        let at = unsafe { (*self.arena.get()).take(len) };
        // SAFETY: `at` has `len` bytes of ours; `from` is the caller's word.
        unsafe { std::ptr::copy_nonoverlapping(from, at, len) };
        at
    }

    /// `count` items of `T` at `from`, copied ([`Side::copy`]).
    ///
    /// # Safety
    /// As [`Side::copy`], for `count` items.
    pub(crate) unsafe fn items<T: Copy>(&self, from: *const T, count: u32) -> *mut T {
        // SAFETY: the caller's.
        unsafe { self.copy(from.cast(), count as usize * size_of::<T>()).cast() }
    }

    /// The recording's memory so far, for the lane to drop once it has run
    /// what points into it: taken at a reset, the next recording starts
    /// with none.
    ///
    /// # Safety
    /// The caller is the thread recording the list.
    pub(crate) unsafe fn hand_over(&self) -> Arena {
        // SAFETY: the recording thread's alone.
        unsafe { std::mem::take(&mut *self.arena.get()) }
    }
}

/// Calls queued before checking whether a sleeping lane needs waking
/// (power of two). Short tails are woken by [`flush`] on list `Close`,
/// [`queue_boxed`], [`full`], and [`wait_for`]. `LARP_LANE_WAKE_BATCH=0`
/// restores per-call `SeqCst` tail stores and asleep checks.
const WAKE_BATCH: usize = 32;

fn wake_batch() -> bool {
    static BATCH: OnceLock<bool> = OnceLock::new();
    *BATCH.get_or_init(|| {
        let on = !std::env::var_os("LARP_LANE_WAKE_BATCH").is_some_and(|v| v == "0");
        if !on {
            tracing::warn!("LARP_LANE_WAKE_BATCH=0: per-call SeqCst tail store and unbatched wake checks");
        }
        on
    })
}

/// Wakes `lane` at most once per sleep episode (Dekker pair with `work`'s
/// `asleep.store(true, SeqCst)` + `tail.load(Acquire)`).
#[inline]
fn maybe_wake(lane: &Lane) {
    std::sync::atomic::fence(Ordering::SeqCst);
    if lane.asleep.0.load(Ordering::Relaxed) && lane.asleep.0.swap(false, Ordering::AcqRel) {
        wake(lane);
    }
}

/// Ensures the lane currently holding `side` is awake so a short tail batch
/// (< [`WAKE_BATCH`] calls) does not wait for the lane's park timeout.
#[inline]
pub(crate) fn flush(side: &Side) {
    let lane = side.lane.load(Ordering::Relaxed);
    if !lane.is_null() {
        // SAFETY: lanes are leaked.
        maybe_wake(unsafe { &*lane });
    }
}

/// Queues a call of the list `this`, whose side is `side`, on the calling
/// thread's lane: `f` with `a`, run as `run` says. The side outlives the
/// call's run (a list's release waits for the lane).
#[inline]
pub(crate) fn queue(side: &Side, run: Run, f: *const (), this: This, a: [u64; 7]) {
    let call = Call { run, f, this, a, side };
    let set = mine();
    let mut lane_at = side.lane.load(Ordering::Relaxed);
    // SAFETY: lanes are leaked.
    if lane_at.is_null() || unsafe { (*lane_at).set } != set.id {
        // Another thread recorded it last: what that left is run first.
        settle(side, Why::Taken);
        lane_at = set.pick();
        side.lane.store(lane_at, Ordering::Relaxed);
    }
    // SAFETY: as above.
    let lane = unsafe { &*lane_at };
    let tail = lane.tail.0.load(Ordering::Relaxed);
    let depth = tail.wrapping_sub(lane.head.0.load(Ordering::Acquire));
    if depth >= SLOTS {
        full(lane, tail);
    }
    // The ring's high-water mark: a load and a compare on the queueing
    // thread's own line; a store only at a new mark.
    if depth >= lane.high.load(Ordering::Relaxed) {
        lane.high.store(depth + 1, Ordering::Relaxed);
    }
    // SAFETY: the slot at `tail` is the queueing thread's until `tail` moves.
    unsafe { lane.ring[tail & (SLOTS - 1)].get().write(call) };
    side.queued.0.store(side.queued.0.load(Ordering::Relaxed) + 1, Ordering::Release);
    let next = tail.wrapping_add(1);
    if wake_batch() {
        lane.tail.0.store(next, Ordering::Release);
        if (next & (WAKE_BATCH - 1)) == 0 {
            maybe_wake(lane);
        }
    } else {
        lane.tail.0.store(next, Ordering::SeqCst);
        if lane.asleep.0.load(Ordering::SeqCst) {
            wake(lane);
        }
    }
    if mode().1 {
        settle(side, Why::Step);
    }
}

/// A recording of the list begins (its reset): with nothing of the list
/// left to run, it may go to any of the calling thread's lanes, and is
/// given the least loaded ([`Set::pick`]). With calls of it still waiting
/// it stays where they are, behind them.
pub(crate) fn begin(side: &Side) {
    if side.ran.0.load(Ordering::Acquire) == side.queued.0.load(Ordering::Relaxed) {
        side.lane.store(mine().pick(), Ordering::Relaxed);
    }
}

/// Queues `f` to run on the list's lane, in the calls' order.
pub(crate) fn queue_boxed(side: &Side, this: This, f: Box<dyn FnOnce() + Send>) {
    let boxed = Box::into_raw(Box::new(f));
    queue(side, Run::Boxed, std::ptr::null(), this, [boxed as u64, 0, 0, 0, 0, 0, 0]);
    if wake_batch() {
        flush(side);
    }
}

#[cold]
fn wake(lane: &Lane) {
    if let Some(thread) = lane.thread.get() {
        thread.unpark();
    }
}

/// Times a title thread found its lane's ring full, and the microseconds it
/// then waited, since the last line.
static FULL_ENTRIES: AtomicU64 = AtomicU64::new(0);
static FULL_US: AtomicU64 = AtomicU64::new(0);

/// `LARP_LANE_FULL_WAIT=spin`: a thread that finds the ring full yields in a
/// loop, as before (for an A/B run). Read once.
fn full_spin_only() -> bool {
    static SPIN: OnceLock<bool> = OnceLock::new();
    *SPIN.get_or_init(|| {
        let spin = std::env::var("LARP_LANE_FULL_WAIT").is_ok_and(|v| v.trim().eq_ignore_ascii_case("spin"));
        if spin {
            tracing::warn!("LARP_LANE_FULL_WAIT=spin: a title thread with a full ring yields in a loop until a slot is free");
        }
        spin
    })
}

/// Slots a waiting thread wants free before it goes on (a thread that goes
/// on at one slot is back here at its next call).
const ROOM: usize = SLOTS / 64;

/// Looks of a thread that found the ring full before it yields, and yields before it sleeps.
const FULL_LOOKS: u32 = 200;
const FULL_YIELDS: u32 = 4;

#[cold]
fn full(lane: &Lane, tail: usize) {
    static SAID: AtomicBool = AtomicBool::new(false);
    if !SAID.swap(true, Ordering::Relaxed) {
        tracing::warn!("lanes: a title thread is {SLOTS} calls ahead of its lane and waits (said once)");
    }
    let began = std::time::Instant::now();
    FULL_ENTRIES.fetch_add(1, Ordering::Relaxed);
    let held = || tail.wrapping_sub(lane.head.0.load(Ordering::Acquire));
    if full_spin_only() {
        while held() >= SLOTS {
            maybe_wake(lane);
            std::thread::yield_now();
        }
    } else {
        // The lane's thread is what this waits for: it runs at the lift's
        // priority while we do (never lowered), it is woken if it sleeps,
        // we look a little, give up the core a few times, then sleep on
        // the head's address (the lane's thread does not wake it: the
        // timeout is the wake, 1 ms, and a changed head ends the wait at once).
        let _lifted = lift().map(|to| {
            lane.lift(to, true);
            Lifted(lane, to)
        });
        maybe_wake(lane);
        let mut looks = 0u32;
        while held() >= SLOTS - ROOM {
            if looks < FULL_LOOKS {
                looks += 1;
                std::hint::spin_loop();
                continue;
            }
            maybe_wake(lane);
            if looks < FULL_LOOKS + FULL_YIELDS {
                looks += 1;
                std::thread::yield_now();
                continue;
            }
            let seen = lane.head.0.load(Ordering::Acquire);
            // SAFETY: sleeps while the eight bytes of the head are `seen`, at most 1 ms.
            let _ = unsafe { WaitOnAddress(lane.head.0.as_ptr().cast(), (&raw const seen).cast(), 8, Some(1)) };
        }
    }
    FULL_US.fetch_add(began.elapsed().as_micros() as u64, Ordering::Relaxed);
}

/// Who waits for a list's calls ([`settle`]), for the report ([`line`]).
#[derive(Clone, Copy, Debug)]
pub(crate) enum Why {
    /// `ExecuteCommandLists`, for each list it is given.
    Submit,
    /// A hook of the title's thread that records into the list itself
    /// (`crate::list::with_recording`, `rt_boundary`, `rt_trace_cut`).
    Hook,
    /// An upscaler's pass recorded in place of the title's.
    Upscaler,
    /// A thread calling a list another thread's lane still has calls of.
    Taken,
    /// The list's release.
    Release,
    /// `LARP_LANES=step`.
    Step,
}

const WHYS: [&str; 6] = [
    "submissions",
    "hooks that record",
    "upscaler passes",
    "lists taken over",
    "releases",
    "steps",
];

/// The reasons of [`Why`], for the verify line.
pub(crate) const WHY_NAMES: [&str; 6] = WHYS;

/// Per [`Why`], since the process started: waits that found calls still to
/// run, their microseconds, the longest (the verify line's, which zeroes
/// them; the frame line's [`WAITED`] is separate).
static SETTLED_TOTAL: [[AtomicU64; 3]; 6] = [const { [const { AtomicU64::new(0) }; 3] }; 6];

/// [`SETTLED_TOTAL`] since it was last read, and zeroed.
pub(crate) fn settled_totals() -> [[u64; 3]; 6] {
    SETTLED_TOTAL.each_ref().map(|waited| [0, 1, 2].map(|i| waited[i].swap(0, Ordering::Relaxed)))
}

/// Per [`Why`], since the last report: waits that found calls still to run,
/// their microseconds, the longest.
static WAITED: [[AtomicU64; 3]; 6] = [const { [const { AtomicU64::new(0) }; 3] }; 6];

/// For the frame-rate line, with lanes on: who waited for lists' calls,
/// per frame, and the longest wait of each.
pub(crate) fn line(frames: f64) {
    if !on() {
        return;
    }
    let mut text = String::new();
    for (why, waited) in WHYS.iter().zip(&WAITED) {
        let [n, us, most] = [0, 1, 2].map(|i| waited[i].swap(0, Ordering::Relaxed));
        if n != 0 {
            use std::fmt::Write;
            let _ = write!(
                text,
                " {why}: {:.1} waits a frame, {:.2} ms a frame, {:.2} ms the longest;",
                n as f64 / frames,
                us as f64 / 1000.0 / frames,
                most as f64 / 1000.0
            );
        }
    }
    let lost = TIMED_OUT[0].swap(0, Ordering::Relaxed);
    let slow = TIMED_OUT[1].swap(0, Ordering::Relaxed);
    tracing::info!(
        "lanes: waits for lists' calls to have run, since the last line:{} ({} hit the 2 ms backstop: {lost} with the calls already run, {slow} with calls still to run)",
        if text.is_empty() { " none" } else { &text },
        lost + slow
    );
    counters_line();
}

/// Calls queued (all lanes' tails) at the last present, and per present
/// since the last line: the sum, the presents, the most.
static TAILS_AT: AtomicU64 = AtomicU64::new(0);
static FRAME_CALLS: AtomicU64 = AtomicU64::new(0);
static FRAME_N: AtomicU64 = AtomicU64::new(0);
static FRAME_MOST: AtomicU64 = AtomicU64::new(0);

/// At each present (`host` meter): the calls queued on all lanes since the
/// last, for the line's mean and most a frame. A few relaxed loads.
pub(crate) fn frame_tick() {
    if !on() {
        return;
    }
    crate::asyncsubmit::frame();
    let mut sum = 0u64;
    for slot in &ALL {
        let lane = slot.load(Ordering::Acquire);
        if lane.is_null() {
            break;
        }
        // SAFETY: lanes are leaked.
        sum = sum.wrapping_add(unsafe { (*lane).tail.0.load(Ordering::Relaxed) } as u64);
    }
    let before = TAILS_AT.swap(sum, Ordering::Relaxed);
    if before == 0 {
        return;
    }
    let calls = sum.wrapping_sub(before);
    FRAME_CALLS.fetch_add(calls, Ordering::Relaxed);
    FRAME_N.fetch_add(1, Ordering::Relaxed);
    FRAME_MOST.fetch_max(calls, Ordering::Relaxed);
}

/// The lanes' counters since the last line: calls queued a frame, times a
/// thread found its ring full and how long it waited, each ring's
/// high-water mark, each lane's priority as made and now, and the arena's
/// chunks.
fn counters_line() {
    use std::fmt::Write;
    let (calls, n, most) = (
        FRAME_CALLS.swap(0, Ordering::Relaxed),
        FRAME_N.swap(0, Ordering::Relaxed),
        FRAME_MOST.swap(0, Ordering::Relaxed),
    );
    let (full_n, full_us) = (FULL_ENTRIES.swap(0, Ordering::Relaxed), FULL_US.swap(0, Ordering::Relaxed));
    let mut rings = String::new();
    for slot in &ALL {
        let lane = slot.load(Ordering::Acquire);
        if lane.is_null() {
            break;
        }
        // SAFETY: lanes are leaked.
        let lane = unsafe { &*lane };
        let high = lane.high.swap(0, Ordering::Relaxed);
        let (own, now) = lane.handle.get().map_or((None, None), |&(handle, own)| {
            // SAFETY: the handle of a lane's thread, which is never closed.
            let now = unsafe { GetThreadPriority(windows::Win32::Foundation::HANDLE(handle as *mut core::ffi::c_void)) };
            (Some(own), Some(now))
        });
        let _ = write!(
            rings,
            " lane {} (thread {}) {:.1}% full at most, priority made {} now {};",
            lane.number,
            lane.set,
            100.0 * high as f64 / SLOTS as f64,
            own.map_or("?".to_owned(), |p| p.to_string()),
            now.map_or("?".to_owned(), |p| p.to_string()),
        );
    }
    let [fresh, reused, freed] = CHUNKS.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    tracing::info!(
        "lanes: calls queued a frame {:.0} on average, {most} the most; ring full (a thread waited for room) {full_n} times, {:.2} ms in all; rings:{}; arena chunks: {fresh} new, {reused} reused, {freed} freed",
        calls as f64 / n.max(1) as f64,
        full_us as f64 / 1000.0,
        if rings.is_empty() { " none" } else { &rings },
    );
}

/// Whether the calling thread is a lane's (running list calls).
pub(crate) fn on_lane() -> bool {
    RUNS.get()
}

/// Waits until every call queued for the list has run. For a thread that is
/// about to touch what the list's methods touch (its host list, its draw
/// state), or to hand the list on.
pub(crate) fn settle(side: &Side, why: Why) {
    let want = side.queued.0.load(Ordering::Acquire);
    if side.ran.0.load(Ordering::Acquire) >= want {
        return;
    }
    if RUNS.get() {
        // A lane's thread waits for no lane: its own would never move.
        return;
    }
    let began = std::time::Instant::now();
    wait_for(side, want);
    let us = began.elapsed().as_micros() as u64;
    let waited = &WAITED[why as usize];
    waited[0].fetch_add(1, Ordering::Relaxed);
    waited[1].fetch_add(us, Ordering::Relaxed);
    waited[2].fetch_max(us, Ordering::Relaxed);
    let total = &SETTLED_TOTAL[why as usize];
    total[0].fetch_add(1, Ordering::Relaxed);
    total[1].fetch_add(us, Ordering::Relaxed);
    total[2].fetch_max(us, Ordering::Relaxed);
}

/// While a thread waits for a lane's calls to have run ([`settle`]), the
/// lane's thread runs at thread priority 2 (above normal / job threads)
/// and returns to its own priority when the last waiter completes.
/// `LARP_LANE_LIFT=<n>` selects another priority (1 or 15), 0 disables lift.
fn lift() -> Option<i32> {
    static LIFT: OnceLock<Option<i32>> = OnceLock::new();
    *LIFT.get_or_init(|| {
        match std::env::var("LARP_LANE_LIFT")
            .ok()
            .and_then(|v| v.trim().parse::<i32>().ok())
        {
            Some(0) => {
                tracing::warn!("LARP_LANE_LIFT=0: a lane a thread waits for stays at its own priority");
                None
            }
            Some(n @ (1 | 15)) => {
                tracing::warn!(
                    "LARP_LANE_LIFT: a lane a thread waits for runs at thread priority {n} until the wait is over"
                );
                Some(n)
            }
            _ => Some(2),
        }
    })
}

impl Lane {
    /// A thread begins (`up`) or ends a wait for calls of this lane. A lift
    /// only raises: a lane that already runs at `to` or above (made at 15, or
    /// above the lift) is left as it is, and so is its priority when the
    /// last wait ends. The waiters are counted all the same.
    fn lift(&self, to: i32, up: bool) {
        let Some(&(handle, own)) = self.handle.get() else { return };
        let mut waiters = self.waiters.lock().unwrap_or_else(|e| e.into_inner());
        let before = *waiters;
        *waiters = if up { before + 1 } else { before.saturating_sub(1) };
        if to > own && (before == 0) == up && (*waiters == 0) != up {
            // SAFETY: the handle of a lane's thread, which is never closed.
            let _ = unsafe {
                SetThreadPriority(
                    windows::Win32::Foundation::HANDLE(handle as *mut core::ffi::c_void),
                    THREAD_PRIORITY(if up { to } else { own }),
                )
            };
        }
    }
}

/// Ends a lift when the wait it was made for is over.
struct Lifted(*const Lane, i32);

impl Drop for Lifted {
    fn drop(&mut self) {
        // SAFETY: lanes are leaked.
        unsafe { (*self.0).lift(self.1, false) };
    }
}

/// Tells the lane's thread that a waiter sleeps for the count `want`
/// (`Side::wanted`, the least of them).
///
/// A satisfied entry (`cur <= ran`) is one the runner is about to wake and
/// clear (`publish`): a waiter that left its own want under it would lose it
/// to the clear, then sleep with no one to wake it (the runner clears
/// `wanted` once it has woken the waiters of the entry, and publishes again
/// only past the next want it sees). So the waiter takes the satisfied
/// entry's place, and wakes its owners itself, which the runner's wake may
/// have been too early for. Otherwise the least want stands.
fn register(side: &Side, want: u64) {
    loop {
        let cur = side.wanted.load(Ordering::SeqCst);
        let ran = side.ran.0.load(Ordering::SeqCst);
        if cur <= ran {
            if side.wanted.compare_exchange(cur, want, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                // SAFETY: wakes the threads waiting on the count's address.
                unsafe { WakeByAddressAll(side.ran.0.as_ptr().cast()) };
                return;
            }
        } else if want < cur {
            if side.wanted.compare_exchange(cur, want, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
                return;
            }
        } else {
            // A lesser want stands: its wake finds this waiter, which then
            // tells its own.
            return;
        }
    }
}

fn wait_for(side: &Side, want: u64) {
    // Wake a sleeping lane immediately so short (< WAKE_BATCH) tails don't
    // spin before waking it.
    if wake_batch() {
        flush(side);
    }
    let mut spins = 0u32;
    let mut lifted: Option<Lifted> = None;
    loop {
        if side.ran.0.load(Ordering::Acquire) >= want {
            return;
        }
        spins += 1;
        if spins < 2000 {
            std::hint::spin_loop();
            continue;
        }
        let lane = side.lane.load(Ordering::Relaxed);
        if !lane.is_null() {
            // SAFETY: lanes are leaked.
            let lane = unsafe { &*lane };
            if lifted.is_none()
                && let Some(to) = lift()
            {
                lane.lift(to, true);
                lifted = Some(Lifted(lane, to));
            }
            if wake_batch() {
                maybe_wake(lane);
            } else if lane.asleep.0.load(Ordering::SeqCst) {
                wake(lane);
            }
        }
        register(side, want);
        let seen = side.ran.0.load(Ordering::SeqCst);
        if seen < want {
            // SAFETY: sleeps while the eight bytes of the count are `seen`,
            // until the lane's thread wakes the count's waiters.
            if unsafe { WaitOnAddress(side.ran.0.as_ptr().cast(), (&raw const seen).cast(), 8, Some(2)) }.is_err() {
                // A wake that never came (the calls were run when the wait ended)
                // or calls that were still to run.
                let run = side.ran.0.load(Ordering::Acquire) >= want;
                TIMED_OUT[usize::from(!run)].fetch_add(1, Ordering::Relaxed);
                #[cfg(test)]
                if run {
                    side.lost.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

/// Rounds a lane's thread looks again for calls before it parks: 16 (~0.15 us)
/// so idle lanes yield cores immediately on 6C/12T hosts. `LARP_LANE_LOOKS=<n>`
/// overrides the spin count.
const LOOKS: u32 = 16;

fn looks() -> u32 {
    static LOOKS_SET: OnceLock<u32> = OnceLock::new();
    *LOOKS_SET.get_or_init(|| {
        match std::env::var("LARP_LANE_LOOKS")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
        {
            Some(n) => {
                tracing::warn!("LARP_LANE_LOOKS={n}: a lane's thread looks that often for calls before it parks");
                n
            }
            None => LOOKS,
        }
    })
}

fn work(lane: &'static Lane) {
    RUNS.set(true);
    let mut head = 0usize;
    loop {
        let mut tail = lane.tail.0.load(Ordering::Acquire);
        if head == tail {
            let (mut looks, most) = (0, looks());
            while looks < most && head == tail {
                std::hint::spin_loop();
                tail = lane.tail.0.load(Ordering::Acquire);
                looks += 1;
            }
            if head == tail {
                lane.asleep.0.store(true, Ordering::SeqCst);
                if lane.tail.0.load(Ordering::Acquire) == head {
                    std::thread::park_timeout(std::time::Duration::from_millis(1));
                }
                lane.asleep.0.store(false, Ordering::Relaxed);
                continue;
            }
        }
        while head != tail {
            // SAFETY: slots before `tail` were written and are not written
            // again until `head` has passed them.
            let call = unsafe { lane.ring[head & (SLOTS - 1)].get().read() };
            // A burst of one list's calls publishes its count at the end only
            // when the next call is the same list's (so it stands until then).
            let next = head.wrapping_add(1);
            let same = next != tail
                // SAFETY: slots before `tail` were written, the next one is unrun.
                && unsafe { (*lane.ring[next & (SLOTS - 1)].get()).side } == call.side;
            run(&call, same);
            head = next;
            lane.head.0.store(head, Ordering::Release);
        }
    }
}

type Plain = extern "system" fn(This, u64, u64, u64, u64, u64, u64, u64);
type Floats = extern "system" fn(This, f32, f32);
type ClearDepth = extern "system" fn(This, u64, u32, f32, u8, u32, u64);

fn run(call: &Call, next_same: bool) {
    let a = call.a;
    match call.run {
        Run::Plain => {
            // SAFETY: `f` is a list method or one of `crate::list`'s runners,
            // all `extern "system"` with integer and pointer arguments after
            // the list; on Win64 ABI a callee that takes fewer ignores the rest.
            let f = unsafe { std::mem::transmute::<*const (), Plain>(call.f) };
            f(call.this, a[0], a[1], a[2], a[3], a[4], a[5], a[6]);
        }
        Run::Floats => {
            // SAFETY: queued so by the thunk of a method of this shape.
            let f = unsafe { std::mem::transmute::<*const (), Floats>(call.f) };
            f(call.this, f32::from_bits(a[0] as u32), f32::from_bits(a[1] as u32));
        }
        Run::ClearDepth => {
            // SAFETY: queued so by the depth clear's thunk.
            let f = unsafe { std::mem::transmute::<*const (), ClearDepth>(call.f) };
            f(
                call.this,
                a[0],
                a[1] as u32,
                f32::from_bits(a[2] as u32),
                a[3] as u8,
                a[4] as u32,
                a[5],
            );
        }
        Run::Boxed => {
            // SAFETY: made by `queue_boxed`, run once.
            let f = unsafe { Box::from_raw(a[0] as *mut Box<dyn FnOnce() + Send>) };
            f();
        }
    }
    // SAFETY: the side of the call's list, which stands until its calls have
    // run (`queue`'s note).
    let side = unsafe { &*call.side };
    let ran = side.ran.0.load(Ordering::Relaxed) + 1;
    // A locked exchange, not a store: it orders the load of `wanted` below after the
    // count is visible, so the check there is exact for a waiter that has told its
    // want (the Dekker pair with `register`; a plain store may sit in the store
    // buffer past the load, and a waiter that registers in that gap sleeps while
    // the burst's end is yet to publish).
    side.ran.0.swap(ran, Ordering::SeqCst);
    if !next_same {
        // The last call of a run of one list's calls (side change or ring
        // drained): the count is published now, as the list may go on.
        PEND.set((std::ptr::null(), 0));
        publish(side, ran);
        return;
    }
    // Same list next, so `side` stands (that call is unrun). A waiter that has
    // already told its target is woken now (the exchange above was the fence).
    let n = PEND.get().1 + 1;
    if n >= BURST || ran >= side.wanted.load(Ordering::SeqCst) {
        PEND.set((std::ptr::null(), 0));
        publish(side, ran);
    } else {
        PEND.set((side, n));
    }
}

/// Calls of one list a lane's thread runs at most before it publishes the
/// count they reach.
const BURST: u32 = 16;

thread_local! {
    /// The list and calls of it run since the lane's thread last published
    /// its count (null: nothing unpublished).
    static PEND: Cell<(*const Side, u32)> = const { Cell::new((std::ptr::null(), 0)) };
}

/// Waits that hit the 2 ms backstop: [0] with the calls run by then (a wake
/// that was lost; must stay 0), [1] with calls still to run (a call that took
/// that long).
static TIMED_OUT: [AtomicU64; 2] = [AtomicU64::new(0), AtomicU64::new(0)];

/// Lane waits that ended by the backstop timeout rather than a wake: those
/// whose calls had run, those whose calls had not.
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn timed_out_waits() -> (u64, u64) {
    (TIMED_OUT[0].load(Ordering::Relaxed), TIMED_OUT[1].load(Ordering::Relaxed))
}

/// Publishes the count `ran` of `side`: wakes the waiters of it that wait for
/// that or less.
///
/// Why a burst is sound (Dekker). A waiter W does `wanted.fetch_min` (SeqCst),
/// then `ran.load` (SeqCst), and sleeps only if `ran < want`. The runner R does
/// `ran.store` (Release) for each call of a burst, then here `fence(SeqCst)`,
/// then `wanted.load`. The fence and W's SeqCst operations are in one total
/// order. If W's `fetch_min` precedes R's fence, R's load sees `wanted` and
/// wakes W (the wake is not lost: the kernel compares the value as it waits).
/// Otherwise R's fence precedes W's `fetch_min`, so R's stores (before the
/// fence) are seen by W's `ran.load`: it sees `ran >= want` and does not sleep.
/// Calls between the store and the fence are at most `BURST - 1`, and none can
/// block without first calling [`before_block`], so a target in the middle of
/// a burst is published after a bounded run of non-blocking calls. The 2 ms
/// timeout of the wait stays as a backstop.
#[inline]
fn publish(side: &Side, ran: u64) {
    std::sync::atomic::fence(Ordering::SeqCst);
    let wanted = side.wanted.load(Ordering::Relaxed);
    if ran >= wanted {
        // SAFETY: wakes the threads waiting on the count's address.
        unsafe { WakeByAddressAll(side.ran.0.as_ptr().cast()) };
        // Cleared only if it still reads as seen: a waiter that took the
        // satisfied entry's place meanwhile (`register`) keeps its want.
        let _ = side.wanted.compare_exchange(wanted, u64::MAX, Ordering::SeqCst, Ordering::SeqCst);
    }
}

/// Whether the calling thread is a lane's (`LARP_LANES`): the thread that
/// runs a title list's calls behind its own. A creation there blocks the
/// lane and every thread waiting for it (`pipeline::make::ahead`).
#[inline]
pub(crate) fn is_lane_thread() -> bool {
    RUNS.with(|runs| runs.get())
}

/// Called before anything that may block, on any thread: a lane's thread
/// publishes what it has run so far, so no waiter depends on it behind the
/// block. Cheap and a no-op elsewhere.
#[inline]
pub(crate) fn before_block() {
    let (side, _) = PEND.get();
    if !side.is_null() {
        PEND.set((std::ptr::null(), 0));
        // SAFETY: a pending list has a call unrun (see `run`), the one now running.
        let side = unsafe { &*side };
        publish(side, side.ran.0.load(Ordering::Relaxed));
    }
}

/// Offline (`perdrawbench`): what handing calls to a lane costs on the
/// publishing thread, in nanoseconds a call, `batch` calls a published tail.
/// A test lane runs them; nothing else is recorded. `batch` 1 goes through
/// [`queue`] itself; larger batches write the ring and publish the tail once
/// a batch, as a batched hand-off would.
#[cfg(test)]
pub(crate) fn bench_publish(hz: f64, batch: usize) -> (f64, f64, f64) {
    use std::sync::atomic::Ordering::{Acquire, Relaxed, Release};
    fn tsc() -> u64 {
        // SAFETY: reads the counter, no memory.
        unsafe { core::arch::x86_64::_rdtsc() }
    }
    extern "system" fn nothing(_: This, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64, _: u64) {}
    assert!(batch >= 1);
    const PER_ROUND: usize = 16384;
    const ROUNDS: usize = 12;
    let side = Side::default();
    let list = 0xC000 as This;
    // Makes the lane and its thread.
    queue(&side, Run::Plain, nothing as *const (), list, [0; 7]);
    settle(&side, Why::Submit);
    // SAFETY: the lane is leaked and was made above.
    let lane = unsafe { &*side.lane.load(Relaxed) };
    let mut per = Vec::with_capacity(ROUNDS);
    let mut sent = 0u64;
    for _ in 0..ROUNDS {
        let n = batch * (PER_ROUND / batch);
        let t0 = tsc();
        if batch == 1 {
            for _ in 0..n {
                queue(&side, Run::Plain, nothing as *const (), list, [0; 7]);
            }
        } else {
            let base = lane.tail.0.load(Relaxed);
            for k in 0..n {
                let at = base + k;
                while at.wrapping_sub(lane.head.0.load(Acquire)) >= SLOTS {
                    std::hint::spin_loop();
                }
                let call = Call { run: Run::Plain, f: nothing as *const (), this: list, a: [0; 7], side: &side };
                // SAFETY: the slot at `at` is this thread's until the tail moves.
                unsafe { lane.ring[at & (SLOTS - 1)].get().write(call) };
                if (k + 1) % batch == 0 || k + 1 == n {
                    lane.tail.0.store(at + 1, Release);
                    if ((at + 1) & (WAKE_BATCH - 1)) == 0 {
                        maybe_wake(lane);
                    }
                }
            }
        }
        per.push((tsc() - t0) as f64 * 1e9 / hz / n as f64);
        sent += n as u64;
        side.queued.0.store(sent, Release);
        settle(&side, Why::Submit);
    }
    per.sort_by(|a, b| a.partial_cmp(b).expect("no NaN"));
    (per[per.len() / 2], per[(per.len() * 95 / 100).min(per.len() - 1)], per.iter().sum::<f64>() / per.len() as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_arena_gives_aligned_room_and_starts_a_chunk_when_one_is_full() {
        let mut arena = Arena::default();
        let first = arena.take(24);
        assert_eq!(first as usize % 16, 0);
        let second = arena.take(1);
        assert_eq!(second as usize, first as usize + 32);
        let mut last = second;
        for _ in 0..(CHUNK / 4096 + 1) {
            last = arena.take(4096);
            assert_eq!(last as usize % 16, 0);
        }
        assert_eq!(arena.chunks.len(), 2);
        let large = arena.take(CHUNK);
        assert_eq!(large as usize % 16, 0);
        assert_eq!(arena.large.len(), 1);
        let _ = last;
    }

    static SEEN: std::sync::Mutex<Vec<(usize, u64, std::thread::ThreadId)>> = std::sync::Mutex::new(Vec::new());

    extern "system" fn note(this: This, a0: u64) {
        SEEN.lock().unwrap().push((this as usize, a0, std::thread::current().id()));
    }

    extern "system" fn note_floats(this: This, a: f32, b: f32) {
        SEEN.lock().unwrap().push((this as usize, u64::from((a + b).to_bits()), std::thread::current().id()));
    }

    fn seen_of(list: usize) -> Vec<(u64, std::thread::ThreadId)> {
        SEEN.lock()
            .unwrap()
            .iter()
            .filter(|s| s.0 == list)
            .map(|s| (s.1, s.2))
            .collect()
    }

    #[test]
    fn a_lane_is_lifted_while_any_thread_waits_for_it_and_put_back_with_the_last() {
        let lane = make(usize::MAX);
        let &(handle, own) = lane.handle.get().expect("a lane has its thread's handle");
        let handle = windows::Win32::Foundation::HANDLE(handle as *mut core::ffi::c_void);
        // SAFETY: the handle of the lane's thread, never closed.
        let now = || unsafe { GetThreadPriority(handle) };
        let began = std::time::Instant::now();
        while now() != own && began.elapsed().as_secs() < 5 {
            std::thread::yield_now();
        }
        let to = if own == 2 { 1 } else { 2 };
        lane.lift(to, true);
        assert_eq!(now(), to);
        lane.lift(to, true);
        lane.lift(to, false);
        assert_eq!(now(), to, "a second waiter is still there");
        lane.lift(to, false);
        assert_eq!(now(), own);
        lane.lift(to, false);
        assert_eq!(now(), own);
        // A lift only raises: a lane made below it goes up and comes back, a
        // lane made at 15 stays at 15 through the wait and after.
        for made in [-1, 15] {
            let lane = make_at(usize::MAX, Some(made));
            let &(handle, own) = lane.handle.get().expect("a lane has its thread's handle");
            assert_eq!(own, made);
            let handle = windows::Win32::Foundation::HANDLE(handle as *mut core::ffi::c_void);
            // SAFETY: the handle of the lane's thread, never closed.
            let now = || unsafe { GetThreadPriority(handle) };
            let began = std::time::Instant::now();
            while now() != made && began.elapsed().as_secs() < 5 {
                std::thread::yield_now();
            }
            assert_eq!(now(), made);
            lane.lift(2, true);
            assert_eq!(now(), made.max(2), "lifted from {made}");
            lane.lift(2, true);
            lane.lift(2, false);
            assert_eq!(now(), made.max(2), "a second waiter is still there");
            lane.lift(2, false);
            assert_eq!(now(), made, "put back to {made}");
        }
    }

    #[test]
    fn a_producer_that_fills_the_ring_of_a_slow_lane_waits_and_finishes() {
        let side = Side::default();
        let list = 0xB000 as This;
        let entries = FULL_ENTRIES.load(Ordering::Relaxed);
        let before = std::time::Instant::now();
        // Each call takes about 2 us: the ring (SLOTS calls) takes the lane over 60 ms to
        // empty, the producer queues it in a few ms and finds it full.
        let n = SLOTS as u64 + SLOTS as u64 / 2;
        for _ in 0..n {
            queue(&side, Run::Plain, burn as *const (), list, [2000, 0, 0, 0, 0, 0, 0]);
        }
        settle(&side, Why::Submit);
        assert_eq!(side.ran.0.load(Ordering::Acquire), n);
        assert!(before.elapsed().as_millis() < 20_000);
        assert!(FULL_ENTRIES.load(Ordering::Relaxed) > entries, "the producer found the ring full and counted it");
        assert!(FULL_US.load(Ordering::Relaxed) > 0);
    }

    #[test]
    fn calls_run_in_their_order_on_the_lane_s_thread() {
        let side = Side::default();
        let list = 0x1000 as This;
        for i in 0..5000u64 {
            queue(&side, Run::Plain, note as *const (), list, [i, 0, 0, 0, 0, 0, 0]);
        }
        settle(&side, Why::Submit);
        let seen = seen_of(list as usize);
        assert_eq!(seen.len(), 5000);
        assert!(seen.iter().enumerate().all(|(i, s)| s.0 == i as u64));
        assert!(seen.iter().all(|s| s.1 != std::thread::current().id()));
        assert!(seen.iter().all(|s| s.1 == seen[0].1));
    }

    #[test]
    fn floats_and_boxed_calls_run_too() {
        let side = Side::default();
        let list = 0x2000 as This;
        let a = [u64::from(1.5f32.to_bits()), u64::from(2.25f32.to_bits()), 0, 0, 0, 0, 0];
        queue(&side, Run::Floats, note_floats as *const (), list, a);
        let ran = std::sync::Arc::new(AtomicU64::new(0));
        let told = ran.clone();
        queue_boxed(
            &side,
            list,
            Box::new(move || {
                told.fetch_add(1, Ordering::SeqCst);
            }),
        );
        settle(&side, Why::Submit);
        assert_eq!(seen_of(list as usize).first().map(|s| s.0), Some(u64::from(3.75f32.to_bits())));
        assert_eq!(ran.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_second_thread_s_calls_of_a_list_run_behind_the_first_s() {
        let side = std::sync::Arc::new(Side::default());
        let list = 0x3000usize;
        let first = side.clone();
        std::thread::spawn(move || {
            for i in 0..2000u64 {
                queue(&first, Run::Plain, note as *const (), list as This, [i, 0, 0, 0, 0, 0, 0]);
            }
        })
        .join()
        .unwrap();
        for i in 2000..4000u64 {
            queue(&side, Run::Plain, note as *const (), list as This, [i, 0, 0, 0, 0, 0, 0]);
        }
        settle(&side, Why::Submit);
        let seen = seen_of(list);
        assert_eq!(seen.len(), 4000);
        assert!(seen.iter().enumerate().all(|(i, s)| s.0 == i as u64));
        assert_ne!(seen[0].1, seen[3999].1);
    }

    #[test]
    fn a_thread_further_ahead_than_the_lane_holds_waits_and_loses_nothing() {
        let side = Side::default();
        let list = 0x4000 as This;
        let n = SLOTS as u64 * 2 + 17;
        for i in 0..n {
            queue(&side, Run::Plain, note as *const (), list, [i, 0, 0, 0, 0, 0, 0]);
        }
        settle(&side, Why::Submit);
        let seen = seen_of(list as usize);
        assert_eq!(seen.len() as u64, n);
        assert!(seen.iter().enumerate().all(|(i, s)| s.0 == i as u64));
    }

    #[test]
    fn short_tail_batch_wakes_sleeping_lane_immediately_on_flush_and_settle() {
        let side = Side::default();
        let list = 0x5000 as This;
        queue(&side, Run::Plain, note as *const (), list, [0, 0, 0, 0, 0, 0, 0]);
        flush(&side);
        settle(&side, Why::Submit);
        std::thread::sleep(std::time::Duration::from_millis(2));
        for i in 1..5u64 {
            queue(&side, Run::Plain, note as *const (), list, [i, 0, 0, 0, 0, 0, 0]);
        }
        flush(&side);
        settle(&side, Why::Submit);
        let seen = seen_of(list as usize);
        assert_eq!(seen.len(), 5);
        assert!(seen.iter().enumerate().all(|(i, s)| s.0 == i as u64));
    }

    /// A small xorshift for the stress test.
    fn next(x: &mut u64) -> u64 {
        *x ^= *x << 13;
        *x ^= *x >> 7;
        *x ^= *x << 17;
        *x
    }

    #[test]
    fn many_threads_queueing_and_waiting_across_lists_lose_no_wake() {
        let done = std::sync::Arc::new(AtomicU64::new(0));
        let lost = std::sync::Arc::new(AtomicU64::new(0));
        let threads: Vec<_> = (0..4u64)
            .map(|t| {
                let (done, lost) = (done.clone(), lost.clone());
                std::thread::spawn(move || {
                    let sides: Vec<std::sync::Arc<Side>> = (0..3).map(|_| std::sync::Arc::new(Side::default())).collect();
                    // A second waiter on each of the lists: another thread that settles
                    // for what has been queued so far (as a submission does).
                    let stop = std::sync::Arc::new(AtomicBool::new(false));
                    let helpers: Vec<_> = sides
                        .iter()
                        .map(|side| {
                            let (side, stop) = (side.clone(), stop.clone());
                            std::thread::spawn(move || {
                                while !stop.load(Ordering::Relaxed) {
                                    let want = side.queued.0.load(Ordering::Acquire);
                                    wait_for(&side, want);
                                    std::thread::sleep(std::time::Duration::from_micros(100));
                                }
                            })
                        })
                        .collect();
                    let mut x = 0x9E37_79B9_7F4A_7C15u64 ^ (t + 1);
                    let mut count = 0u64;
                    for _ in 0..2000 {
                        for _ in 0..(1 + next(&mut x) % 24) {
                            let side = &sides[(next(&mut x) % 3) as usize];
                            let spin = if next(&mut x) % 8 == 0 { next(&mut x) % 400 } else { 0 };
                            let done = done.clone();
                            count += 1;
                            queue_boxed(
                                side,
                                0x7000 as This,
                                Box::new(move || {
                                    let at = std::time::Instant::now();
                                    while at.elapsed() < std::time::Duration::from_micros(spin) {
                                        std::hint::spin_loop();
                                    }
                                    done.fetch_add(1, Ordering::Relaxed);
                                }),
                            );
                            if next(&mut x) % 6 == 0 {
                                settle(&sides[(next(&mut x) % 3) as usize], Why::Submit);
                            }
                        }
                        settle(&sides[(next(&mut x) % 3) as usize], Why::Submit);
                    }
                    for s in &sides {
                        settle(s, Why::Submit);
                    }
                    stop.store(true, Ordering::Relaxed);
                    for h in helpers {
                        h.join().unwrap();
                    }
                    lost.fetch_add(sides.iter().map(|s| s.lost.load(Ordering::Relaxed)).sum::<u64>(), Ordering::Relaxed);
                    count
                })
            })
            .collect();
        let total: u64 = threads.into_iter().map(|t| t.join().unwrap()).sum();
        assert_eq!(done.load(Ordering::Relaxed), total, "every call ran");
        // (A lane's thread descheduled for the 2 ms of a wait, with the suite's other tests
        // running, ends a wait that way as well: a few are allowed. A wake lost in the
        // protocol shows as many.)
        assert!(lost.load(Ordering::Relaxed) <= 3, "waits ended by their timeout with their calls long run: {}", lost.load(Ordering::Relaxed));
    }

    #[test]
    fn a_waiter_whose_target_is_mid_burst_is_woken_when_the_runner_is_about_to_block() {
        let side = std::sync::Arc::new(Side::default());
        let waiter_done = std::sync::Arc::new(AtomicBool::new(false));
        let (s1, d1, d2) = (side.clone(), waiter_done.clone(), waiter_done.clone());
        // The first call holds the lane until the waiter has told its target (3).
        let held = side.clone();
        queue_boxed(
            &side,
            0x8000 as This,
            Box::new(move || {
                let at = std::time::Instant::now();
                while held.wanted.load(Ordering::SeqCst) == u64::MAX && at.elapsed().as_secs() < 5 {
                    std::hint::spin_loop();
                }
                std::thread::sleep(std::time::Duration::from_millis(1)); // the waiter is asleep by now
            }),
        );
        for _ in 0..2 {
            queue_boxed(&side, 0x8000 as This, Box::new(|| {}));
        }
        // The next call blocks until the waiter is out: it publishes first.
        queue_boxed(
            &side,
            0x8000 as This,
            Box::new(move || {
                before_block();
                let at = std::time::Instant::now();
                while !d2.load(Ordering::SeqCst) && at.elapsed().as_millis() < 1500 {
                    std::hint::spin_loop();
                }
            }),
        );
        queue_boxed(&side, 0x8000 as This, Box::new(|| {}));
        let waiter = std::thread::spawn(move || {
            wait_for(&s1, 3);
            d1.store(true, Ordering::SeqCst);
        });
        let at = std::time::Instant::now();
        waiter.join().unwrap();
        assert!(waiter_done.load(Ordering::SeqCst));
        assert!(at.elapsed().as_millis() < 1000, "the waiter waited for the blocked runner");
        settle(&side, Why::Submit);
        assert_eq!(side.lost.load(Ordering::Relaxed), 0);
    }


    #[test]
    fn a_waiter_takes_the_place_of_a_satisfied_want_and_is_not_lost_to_its_clear() {
        let side = Side::default();
        side.ran.0.store(5, Ordering::SeqCst);
        // Nobody: the want is told.
        register(&side, 8);
        assert_eq!(side.wanted.load(Ordering::SeqCst), 8);
        // A lesser want that is yet to be met stands (its wake finds the waiter); a lesser one told replaces.
        register(&side, 9);
        assert_eq!(side.wanted.load(Ordering::SeqCst), 8);
        register(&side, 7);
        assert_eq!(side.wanted.load(Ordering::SeqCst), 7);
        // A want already met (the runner is about to wake and clear it) is replaced.
        side.ran.0.store(7, Ordering::SeqCst);
        register(&side, 12);
        assert_eq!(side.wanted.load(Ordering::SeqCst), 12);
        // The runner clears what it saw, not what replaced it.
        publish(&side, 7);
        assert_eq!(side.wanted.load(Ordering::SeqCst), 12, "7 < 12: nothing to wake, nothing cleared");
        side.ran.0.store(12, Ordering::SeqCst);
        publish(&side, 12);
        assert_eq!(side.wanted.load(Ordering::SeqCst), u64::MAX);
    }

    #[test]
    fn two_waiters_for_different_counts_of_one_list_are_both_woken() {
        let mut lost = 0;
        for _ in 0..50 {
            let side = std::sync::Arc::new(Side::default());
            let waiters: Vec<_> = [3u64, 5]
                .into_iter()
                .map(|want| {
                    let side = side.clone();
                    std::thread::spawn(move || wait_for(&side, want))
                })
                .collect();
            // The runner, by hand: one call at a time, publishing each.
            for n in 1..=5u64 {
                std::thread::sleep(std::time::Duration::from_micros(300));
                side.ran.0.store(n, Ordering::Release);
                publish(&side, n);
            }
            let at = std::time::Instant::now();
            for w in waiters {
                w.join().unwrap();
            }
            assert!(at.elapsed().as_millis() < 1000);
            lost += side.lost.load(Ordering::Relaxed);
        }
        // (Descheduling of the test's own threads for 2 ms may cost a few.)
        assert!(lost <= 2, "waiters slept to the backstop with their count run: {lost} of 50");
    }

    #[test]
    fn a_copy_of_nothing_is_null() {
        let side = Side::default();
        // SAFETY: null and empty are told before anything is read.
        assert!(unsafe { side.copy(std::ptr::null(), 8) }.is_null());
        let bytes = [1u8, 2, 3];
        // SAFETY: as above.
        assert!(unsafe { side.copy(bytes.as_ptr(), 0) }.is_null());
        // SAFETY: three readable bytes, one thread.
        let copy = unsafe { side.copy(bytes.as_ptr(), 3) };
        // SAFETY: the copy has three bytes.
        assert_eq!(unsafe { std::slice::from_raw_parts(copy, 3) }, &bytes);
    }

    extern "system" fn nothing(_this: This, _a: u64) {}

    extern "system" fn burn(_this: This, ns: u64) {
        let at = std::time::Instant::now();
        while at.elapsed() < std::time::Duration::from_nanos(ns) {
            std::hint::spin_loop();
        }
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn QueryThreadCycleTime(thread: *mut std::ffi::c_void, cycles: *mut u64) -> i32;
    }

    fn thread_cycles(thread: *mut std::ffi::c_void) -> u64 {
        let mut cycles = 0u64;
        // SAFETY: a thread handle or pseudo-handle with query rights.
        if unsafe { QueryThreadCycleTime(thread, &mut cycles) } == 0 { 0 } else { cycles }
    }

    /// The TSC rate (cycles a second), measured on this thread by running:
    /// a sleeping thread executes no cycles.
    fn tsc_hz() -> f64 {
        // SAFETY: reads the time stamp counter.
        let tsc = || unsafe { core::arch::x86_64::_rdtsc() };
        let at = std::time::Instant::now();
        let cycles = tsc();
        while at.elapsed() < std::time::Duration::from_millis(100) {
            std::hint::spin_loop();
        }
        (tsc() - cycles) as f64 / at.elapsed().as_secs_f64()
    }

    /// An offline benchmark of what the wait protocol burns while there is
    /// nothing to run, run by hand:
    /// `cargo test -p larp-gpu --lib --release bench_lane_wait_cpu -- --ignored --nocapture`.
    /// It reads the lane thread's cycles (QueryThreadCycleTime) over fixed
    /// idle gaps, then a waiter's cycles while a call of a chosen length
    /// runs, and prints the CPU-to-wall ratio of each. It touches no device.
    #[test]
    #[ignore = "a benchmark, run by hand"]
    fn bench_lane_wait_cpu() {
        let hz = tsc_hz();
        let side = Side::default();
        let list = 0xA000 as This;
        // Makes the lane and its thread.
        queue(&side, Run::Plain, nothing as *const (), list, [0, 0, 0, 0, 0, 0, 0]);
        settle(&side, Why::Submit);
        // SAFETY: the lane is leaked and was made above.
        let lane = unsafe { &*side.lane.load(Ordering::Relaxed) };
        let (handle, _) = *lane.handle.get().expect("the lane's thread handle");
        println!("lane wait cpu: tsc {:.3} GHz", hz / 1e9);
        for gap_us in [20u64, 200, 2000] {
            std::thread::sleep(std::time::Duration::from_millis(5));
            let c0 = thread_cycles(handle as *mut std::ffi::c_void);
            let at = std::time::Instant::now();
            while at.elapsed() < std::time::Duration::from_micros(gap_us) {
                std::hint::spin_loop();
            }
            let wall = at.elapsed().as_secs_f64();
            let c1 = thread_cycles(handle as *mut std::ffi::c_void);
            let cpu = c1.saturating_sub(c0) as f64 / hz;
            println!(
                "lane idle {gap_us:>5} us: lane thread {:.3} ms cpu / {:.3} ms wall = {:.2}%",
                cpu * 1e3,
                wall * 1e3,
                100.0 * cpu / wall
            );
        }
        for gap_us in [20u64, 200, 2000] {
            // SAFETY: the pseudo-handle of this thread.
            let me = unsafe { windows::Win32::System::Threading::GetCurrentThread() }.0;
            let c0 = thread_cycles(me);
            let at = std::time::Instant::now();
            queue(&side, Run::Plain, burn as *const (), list, [gap_us * 1000, 0, 0, 0, 0, 0, 0]);
            settle(&side, Why::Submit);
            let wall = at.elapsed().as_secs_f64();
            let c1 = thread_cycles(me);
            let cpu = c1.saturating_sub(c0) as f64 / hz;
            println!(
                "waiter on a {gap_us:>5} us call: {:.3} ms cpu / {:.3} ms wall = {:.2}%",
                cpu * 1e3,
                wall * 1e3,
                100.0 * cpu / wall
            );
        }
    }
}
