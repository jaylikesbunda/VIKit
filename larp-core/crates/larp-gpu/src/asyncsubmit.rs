//! `LARP_ASYNC_SUBMIT`: a submission, and the queue signals and waits the
//! title makes after it, run on one ordered thread instead of the title's.
//!
//! With lanes on, a submission used to [`crate::lane::settle`] its lists on
//! the title's thread: the thread waited until the lanes had run every call
//! queued behind it, then took the host sides and ran them. Here the title
//! thread hands each list to its own lane as one more call (which runs after
//! the calls before it, in order), and returns. The lane's last call takes
//! the host side ([`crate::list::detach_parts`]) and gives it to a group; the
//! ordered thread runs the group's submission, and the queue's signal and
//! wait calls, in the sequence the title made them.
//!
//! What has to stay synchronous: a call whose result the title uses before
//! it returns (the ray-tracing hooks, the upscaler passes), a list handed to
//! another thread, and a list's release. Those still settle and are counted
//! ([`Path`]). A fence the title queries (`GetCompletedValue`,
//! `SetEventOnCompletion`) flushes the ordered thread only to what could
//! have moved it ([`flush_for_fence`]). A direct fence signal is immediate,
//! with the fence's value kept monotonic. A present is queued behind the
//! frame's submissions, at most one frame ahead.
//!
//! `LARP_ASYNC_SUBMIT=verify` behaves like `=1` and adds a line every five
//! seconds: submissions, hooks and passes queued against those still
//! settled, the title's wait before and after, fence flushes, and an order
//! check of the sequence numbers run against the order the title made them.

use std::cell::Cell;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use crate::object::This;

/// How the switch was set. Read once.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    On,
    Verify,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        match std::env::var("LARP_ASYNC_SUBMIT").as_deref().map(str::trim) {
            Ok("verify") => {
                tracing::warn!("LARP_ASYNC_SUBMIT=verify: submissions run on an ordered thread, with a five-second line");
                Mode::Verify
            }
            Ok(v) if v.eq_ignore_ascii_case("1") || v.eq_ignore_ascii_case("on") => {
                tracing::warn!("LARP_ASYNC_SUBMIT: submissions run on an ordered thread behind the lanes");
                Mode::On
            }
            Ok(v) if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") => Mode::Off,
            _ => Mode::Off,
        }
    })
}

/// Whether the switch is on (and the ordered thread could be made).
pub(crate) fn enabled() -> bool {
    mode() != Mode::Off && thread_ok()
}

/// Whether the verify line is on.
pub(crate) fn verify() -> bool {
    mode() == Mode::Verify
}

/// What a call that used to settle does now (the routing the tests pin).
#[cfg(test)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Path {
    /// Runs on the ordered thread; the title returns at once.
    Queue,
    /// Still waits on the title's thread (a result is needed, a handover,
    /// a release).
    Settle,
}

/// [`Path`] for a settle reason, with the switch at `on` (the pure form,
/// for the tests).
#[cfg(test)]
fn path_with(on: bool, why: crate::lane::Why) -> Path {
    match why {
        crate::lane::Why::Submit if on => Path::Queue,
        _ => Path::Settle,
    }
}

/// Whether the calling thread is the ordered thread (its own fence and queue
/// calls run directly, not through another sequence).
pub(crate) fn in_executor() -> bool {
    EXECUTOR.get()
}

thread_local! {
    static EXECUTOR: Cell<bool> = const { Cell::new(false) };
}

/// The ordered line of work: a sequence number per job, and the fence signals
/// it will make (so a query knows how far to flush).
struct State<J> {
    queue: VecDeque<(u64, J)>,
    next: u64,
    /// One past the last sequence number run.
    done: u64,
    /// Signals not run yet: fence address, value, sequence number.
    pending: Vec<(usize, u64, u64)>,
    /// The present not run yet, if one is queued or executing. At most one
    /// is allowed: the next title present waits for it first.
    present: Option<u64>,
    /// Times a job ran out of its sequence (must stay 0).
    violations: u64,
}

impl<J> State<J> {
    const fn new() -> Self {
        Self {
            queue: VecDeque::new(),
            next: 0,
            done: 0,
            pending: Vec::new(),
            present: None,
            violations: 0,
        }
    }

    fn push(&mut self, job: J) -> u64 {
        let seq = self.next;
        self.next += 1;
        self.queue.push_back((seq, job));
        seq
    }

    fn note_signal(&mut self, fence: usize, value: u64, seq: u64) {
        self.pending.push((fence, value, seq));
    }

    fn take(&mut self) -> Option<(u64, J)> {
        self.queue.pop_front()
    }

    fn done(&mut self, seq: u64) {
        if seq != self.done {
            self.violations += 1;
        }
        self.done = seq + 1;
        self.pending.retain(|&(_, _, at)| at > seq);
        if self.present == Some(seq) {
            self.present = None;
        }
    }

    /// The sequence number to wait for so that every pending signal of
    /// `fence` that could reach `value` (any signal on it, if `None`) has
    /// run: the earliest such signal.
    fn target(&self, fence: usize, value: Option<u64>, current: u64) -> Option<u64> {
        let matching = self
            .pending
            .iter()
            .filter(|&&(f, v, _)| f == fence && v > current && value.is_none_or(|want| v >= want))
            .map(|&(_, _, seq)| seq);
        match value {
            // A query for a value: the earliest signal that reaches it.
            Some(_) => matching.min(),
            // A query for the value as it is: everything signalled before now.
            None => matching.max(),
        }
    }
}

/// One thing the ordered thread runs.
enum Job {
    /// A submission whose lists' host sides are being taken on their lanes.
    Submit {
        queue: crate::queue::QueueRef,
        kind: u32,
        group: Arc<Group>,
    },
    /// A queue signal, after what the title made before it.
    Signal {
        queue: crate::queue::QueueRef,
        fence: crate::fence::FenceRef,
        value: u64,
    },
    /// A queue wait, after what the title made before it.
    Wait {
        queue: crate::queue::QueueRef,
        fence: crate::fence::FenceRef,
        value: u64,
    },
    /// The frame's present, after the submissions the title made before it.
    Present(crate::queue::PresentInput),
}

static LOCK: Mutex<State<Job>> = Mutex::new(State::new());
static MOVED: Condvar = Condvar::new();

fn lock() -> std::sync::MutexGuard<'static, State<Job>> {
    LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

/// Starts the ordered thread once. Whether it is there (false: the switch
/// falls back to the old path).
fn thread_ok() -> bool {
    static OK: OnceLock<bool> = OnceLock::new();
    *OK.get_or_init(|| {
        match std::thread::Builder::new()
            .name("larp-async-submit".into())
            .stack_size(1 << 20)
            .spawn(executor)
        {
            Ok(_) => {
                if verify() {
                    spawn_verify();
                }
                tracing::debug!("async submit: the ordered thread is made");
                true
            }
            Err(e) => {
                tracing::error!(error = %e, "async submit: no thread for the ordered submissions; the title's thread runs them");
                false
            }
        }
    })
}

fn executor() {
    loop {
        let (seq, job) = {
            let mut state = lock();
            loop {
                if let Some(found) = state.take() {
                    break found;
                }
                state = MOVED.wait(state).unwrap_or_else(|e| e.into_inner());
            }
        };
        let began = std::time::Instant::now();
        EXECUTOR.with(|at| at.set(true));
        let waited = run(job);
        EXECUTOR.with(|at| at.set(false));
        let taken = began.elapsed().as_nanos() as u64;
        EXEC_NS.fetch_add(taken.saturating_sub(waited), Ordering::Relaxed);
        EXEC_WAIT_NS.fetch_add(waited, Ordering::Relaxed);
        lock().done(seq);
        MOVED.notify_all();
    }
}

/// Runs `job`; returns how much of its time was spent waiting for lane
/// capture rather than doing ordered work.
fn run(job: Job) -> u64 {
    match job {
        Job::Submit { queue, kind, group } => {
            let began = std::time::Instant::now();
            let parts = group.wait();
            let waited = began.elapsed().as_nanos() as u64;
            crate::queue::run_captured_submission(&queue, kind, combine(parts));
            waited
        }
        Job::Signal { queue, fence, value } => {
            crate::queue::run_signal_body(queue.get(), fence.as_this(), value);
            0
        }
        Job::Wait { queue, fence, value } => {
            crate::queue::run_wait_body(queue.get(), fence.as_this(), value);
            0
        }
        Job::Present(input) => {
            crate::queue::run_present(input);
            0
        }
    }
}

/// The host sides of a submission, taken one list at a time on its lane and
/// put back together in the title's list order.
struct Group {
    left: AtomicUsize,
    parts: Mutex<Vec<Option<SendParts>>>,
    ready: Mutex<bool>,
    woken: Condvar,
}

/// Captured parts handed from a lane to the ordered thread.
struct SendParts(crate::list::Parts);

// SAFETY: as `Idle` in `crate::list`: the host lists are D3D12 objects (free
// threaded), and the lane that took them out of the title's list does not
// touch them again; only the ordered thread does.
unsafe impl Send for SendParts {}

impl Group {
    fn new(count: usize) -> Self {
        Self {
            left: AtomicUsize::new(count),
            parts: Mutex::new((0..count).map(|_| None).collect()),
            ready: Mutex::new(false),
            woken: Condvar::new(),
        }
    }

    fn arrive(&self, at: usize, parts: crate::list::Parts) {
        {
            let mut slots = self.parts.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(slot) = slots.get_mut(at) {
                *slot = Some(SendParts(parts));
            }
        }
        if self.left.fetch_sub(1, Ordering::AcqRel) == 1 {
            let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
            *ready = true;
            self.woken.notify_all();
        }
    }

    fn wait(&self) -> Vec<crate::list::Parts> {
        let mut ready = self.ready.lock().unwrap_or_else(|e| e.into_inner());
        while !*ready {
            ready = self.woken.wait(ready).unwrap_or_else(|e| e.into_inner());
        }
        drop(ready);
        let mut slots = self.parts.lock().unwrap_or_else(|e| e.into_inner());
        slots
            .drain(..)
            .map(|slot| slot.map(|parts| parts.0).unwrap_or_default())
            .collect()
    }
}

/// One list's parts, in list order, as one submission's parts: a part with
/// waits starts a new entry, one without joins the entry before it (the rule
/// of [`crate::list::detach_parts`], across lists).
fn combine<W, P>(per_list: Vec<Vec<(Vec<W>, Vec<P>, Vec<usize>)>>) -> Vec<(Vec<W>, Vec<P>, Vec<usize>)> {
    let mut out: Vec<(Vec<W>, Vec<P>, Vec<usize>)> = Vec::new();
    for parts in per_list {
        for (waits, taken, order) in parts {
            match out.last_mut() {
                Some(last) if waits.is_empty() => {
                    let base = last.1.len();
                    last.1.extend(taken);
                    last.2.extend(order.into_iter().map(|at| at + base));
                }
                _ => out.push((waits, taken, order)),
            }
        }
    }
    out
}

/// Queues a job, and for a signal notes the fence and value it will set
/// under the same lock (a query between the two would miss it).
fn enqueue(job: Job, signal: Option<(usize, u64)>) -> u64 {
    let mut state = lock();
    let seq = state.push(job);
    if let Some((fence, value)) = signal {
        state.note_signal(fence, value, seq);
    }
    MOVED.notify_one();
    seq
}

/// With the switch on, takes the submission of `lists` off the title's
/// thread: each list is captured on its lane after its calls, and the
/// ordered thread runs the submission. False: the caller runs it as before.
pub(crate) fn submit(lists: &[This], queue: This, kind: u32) -> bool {
    if !enabled() || !crate::lane::on() || lists.is_empty() || crate::host::host().is_none() {
        return false;
    }
    // Only lists that have a lane, each once: a list named twice (or one
    // recorded outside a lane) keeps the old path.
    let mut seen: Vec<usize> = Vec::with_capacity(lists.len());
    for &list in lists {
        if list.is_null() || crate::list::lane_side(list).is_none() || seen.contains(&(list as usize)) {
            return false;
        }
        seen.push(list as usize);
    }
    let group = Arc::new(Group::new(lists.len()));
    for &list in lists {
        crate::list::async_begin(list);
    }
    let began = std::time::Instant::now();
    enqueue(
        Job::Submit {
            queue: crate::queue::QueueRef::retain(queue),
            kind,
            group: group.clone(),
        },
        None,
    );
    QUEUED_SUBMITS.fetch_add(1, Ordering::Relaxed);
    for (at, &list) in lists.iter().enumerate() {
        // SAFETY: checked above; the list is alive until its release, which
        // settles its lane (and the capture is a call of that lane).
        let side = match crate::list::lane_side(list) {
            Some(side) => side,
            None => continue,
        };
        let group = group.clone();
        let this = list as usize;
        crate::lane::queue_boxed(
            side,
            list,
            Box::new(move || {
                let began = std::time::Instant::now();
                let parts = crate::list::detach_parts(&[this as This]);
                crate::list::async_end(this as This);
                CAPTURE_NS.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
                group.arrive(at, parts);
            }),
        );
    }
    ENQUEUE_NS.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    true
}

/// With the switch on, queues a queue signal behind what the title made
/// before it. False: the caller runs it as before.
pub(crate) fn queue_signal(queue: This, fence: This, value: u64) -> bool {
    if !enabled() {
        return false;
    }
    enqueue(
        Job::Signal {
            queue: crate::queue::QueueRef::retain(queue),
            fence: crate::fence::FenceRef::retain(fence),
            value,
        },
        Some((fence as usize, value)),
    );
    QUEUED_SIGNALS.fetch_add(1, Ordering::Relaxed);
    true
}

/// With the switch on, queues a queue wait behind what the title made before
/// it. False: the caller runs it as before.
pub(crate) fn queue_wait(queue: This, fence: This, value: u64) -> bool {
    if !enabled() {
        return false;
    }
    enqueue(
        Job::Wait {
            queue: crate::queue::QueueRef::retain(queue),
            fence: crate::fence::FenceRef::retain(fence),
            value,
        },
        None,
    );
    QUEUED_WAITS.fetch_add(1, Ordering::Relaxed);
    true
}

/// Queues the frame's present behind everything the title made before it.
/// At most one present may be outstanding: if the last one is still queued
/// or executing, the ordered thread is a whole frame behind and this call
/// waits for it. Returns false with the switch off (the caller presents at
/// once).
pub(crate) fn present(input: crate::queue::PresentInput) -> Result<(), crate::queue::PresentInput> {
    if !enabled() {
        return Err(input);
    }
    let began = std::time::Instant::now();
    let mut state = lock();
    let behind = state.present.is_some();
    PRESENT_DEPTH.fetch_add(u64::from(behind), Ordering::Relaxed);
    PRESENT_DEPTH_N.fetch_add(1, Ordering::Relaxed);
    if let Some(seq) = state.present {
        PRESENT_WAITS.fetch_add(1, Ordering::Relaxed);
        while state.done <= seq {
            state = MOVED.wait(state).unwrap_or_else(|e| e.into_inner());
        }
        PRESENT_WAIT_NS.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
    }
    let seq = state.push(Job::Present(input));
    state.present = Some(seq);
    MOVED.notify_one();
    Ok(())
}

/// Waits until every pending signal of `fence` that could reach `value`
/// (any, if `None`) has run. A query of the title's calls this first, so it
/// sees no value before the work before it.
pub(crate) fn flush_for_fence(fence: This, value: Option<u64>) {
    if !enabled() || in_executor() || crate::lane::on_lane() {
        return;
    }
    let began = std::time::Instant::now();
    let current = crate::fence::value(fence);
    if value.is_some_and(|want| current >= want) {
        return;
    }
    let target = lock().target(fence as usize, value, current);
    let Some(target) = target else { return };
    let mut state = lock();
    while state.done <= target {
        state = MOVED.wait(state).unwrap_or_else(|e| e.into_inner());
    }
    FENCE_FLUSHES.fetch_add(1, Ordering::Relaxed);
    FENCE_FLUSH_NS.fetch_add(began.elapsed().as_nanos() as u64, Ordering::Relaxed);
}

// Counters of the verify line (all relaxed; zeroed by it).

static QUEUED_SUBMITS: AtomicU64 = AtomicU64::new(0);
static QUEUED_SIGNALS: AtomicU64 = AtomicU64::new(0);
static QUEUED_WAITS: AtomicU64 = AtomicU64::new(0);
static CAPTURE_NS: AtomicU64 = AtomicU64::new(0);
static ENQUEUE_NS: AtomicU64 = AtomicU64::new(0);
static EXEC_NS: AtomicU64 = AtomicU64::new(0);
static EXEC_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static PRESENT_WAITS: AtomicU64 = AtomicU64::new(0);
static PRESENT_WAIT_NS: AtomicU64 = AtomicU64::new(0);
static PRESENT_DEPTH: AtomicU64 = AtomicU64::new(0);
static PRESENT_DEPTH_N: AtomicU64 = AtomicU64::new(0);
static FLUSHES: AtomicU64 = AtomicU64::new(0);
static FLUSH_NS: AtomicU64 = AtomicU64::new(0);
static FENCE_FLUSHES: AtomicU64 = AtomicU64::new(0);
static FENCE_FLUSH_NS: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);

/// A frame went by (the present's meter), for the verify line's per-frame
/// figures.
pub(crate) fn frame() {
    FRAMES.fetch_add(1, Ordering::Relaxed);
}

fn spawn_verify() {
    let spawned = std::thread::Builder::new()
        .name("larp-async-submit-verify".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            verify_line();
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "async submit: no thread for the verify line");
    }
}

fn verify_line() {
    use std::fmt::Write;
    let frames = FRAMES.swap(0, Ordering::Relaxed).max(1) as f64;
    let (submitted, signals, waits) = (
        QUEUED_SUBMITS.swap(0, Ordering::Relaxed),
        QUEUED_SIGNALS.swap(0, Ordering::Relaxed),
        QUEUED_WAITS.swap(0, Ordering::Relaxed),
    );
    let (capture, exec, exec_wait) = (
        CAPTURE_NS.swap(0, Ordering::Relaxed) as f64 / 1e6,
        EXEC_NS.swap(0, Ordering::Relaxed) as f64 / 1e6,
        EXEC_WAIT_NS.swap(0, Ordering::Relaxed) as f64 / 1e6,
    );
    let (present_waits, present_wait_ms) = (
        PRESENT_WAITS.swap(0, Ordering::Relaxed),
        PRESENT_WAIT_NS.swap(0, Ordering::Relaxed) as f64 / 1e6,
    );
    let depth_n = PRESENT_DEPTH_N.swap(0, Ordering::Relaxed);
    let depth_sum = PRESENT_DEPTH.swap(0, Ordering::Relaxed);
    let present_depth = if depth_n == 0 { 0.0 } else { depth_sum as f64 / depth_n as f64 };
    let enqueue = ENQUEUE_NS.swap(0, Ordering::Relaxed) as f64 / 1e6;
    let (flushes, flush_ms) = (
        FLUSHES.swap(0, Ordering::Relaxed),
        FLUSH_NS.swap(0, Ordering::Relaxed) as f64 / 1e6,
    );
    let (fence_flushes, fence_flush_ms) = (
        FENCE_FLUSHES.swap(0, Ordering::Relaxed),
        FENCE_FLUSH_NS.swap(0, Ordering::Relaxed) as f64 / 1e6,
    );
    let violations = {
        let state = lock();
        state.violations
    };
    let settled = crate::lane::settled_totals();
    let mut by_why = String::new();
    for (waited, name) in settled.iter().zip(crate::lane::WHY_NAMES) {
        let [n, us, most] = *waited;
        if n == 0 {
            continue;
        }
        let _ = write!(
            by_why,
            " {name}: {n} settled, {:.2} ms, {:.2} ms the longest;",
            us as f64 / 1000.0,
            most as f64 / 1000.0
        );
    }
    let settled_ms: f64 = settled.iter().map(|w| w[1] as f64 / 1000.0).sum();
    tracing::info!(
        "async submit verify: submissions queued {submitted}; queue signals queued {signals}; queue waits queued {waits}; \
         title thread before {:.2} ms a frame (settled), after {:.2} ms a frame (enqueue); \
         lane capture {:.2} ms a frame; execution {:.2} ms a frame plus {:.2} ms waiting for capture; present waits {present_waits} ({present_wait_ms:.2} ms, {:.2} ms a frame); queue depth {present_depth:.2} frames; \
         fence-query flushes {fence_flushes} ({fence_flush_ms:.2} ms); \
         other flushes {flushes} ({flush_ms:.2} ms); order violations {violations}; \
         settled by reason:{by_why}",
        settled_ms / frames,
        enqueue / frames,
        capture / frames,
        exec / frames,
        exec_wait / frames,
        present_wait_ms / frames,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jobs_run_in_the_order_they_were_made() {
        let mut state: State<&'static str> = State::new();
        // Two "lanes" queue their calls; the sequence is the title's order.
        state.push("lane a: draw");
        state.push("lane b: dispatch");
        state.push("lane a: barrier");
        let mut ran = Vec::new();
        while let Some((seq, job)) = state.take() {
            ran.push(job);
            state.done(seq);
        }
        assert_eq!(ran, ["lane a: draw", "lane b: dispatch", "lane a: barrier"]);
        assert_eq!(state.violations, 0);
    }

    #[test]
    fn a_fence_signal_runs_after_its_work() {
        let mut state: State<&'static str> = State::new();
        let work = state.push("execute lists");
        let signal = state.push("signal fence");
        state.note_signal(0xF0, 7, signal);
        // A query for 7 waits for the signal, not for the work alone.
        assert_eq!(state.target(0xF0, Some(7), 0), Some(signal));
        let (seq, _) = state.take().unwrap();
        assert_eq!(seq, work);
        state.done(seq);
        // The signal has not run: the query still waits.
        assert_eq!(state.target(0xF0, Some(7), 0), Some(signal));
        let (seq, _) = state.take().unwrap();
        assert_eq!(seq, signal);
        state.done(seq);
        // Run: nothing left to wait for.
        assert_eq!(state.target(0xF0, Some(7), 0), None);
        assert_eq!(state.violations, 0);
    }

    #[test]
    fn a_query_flushes_to_the_earliest_signal_that_reaches_it() {
        let mut state: State<u32> = State::new();
        state.push(1);
        let five = state.push(5);
        state.note_signal(0xAA, 5, five);
        state.push(2);
        let seven = state.push(7);
        state.note_signal(0xAA, 7, seven);
        state.push(3);
        // 4 is reached by the 5 signal; 6 by the 7; 4 on another fence by none.
        assert_eq!(state.target(0xAA, Some(4), 0), Some(five));
        assert_eq!(state.target(0xAA, Some(6), 0), Some(seven));
        assert_eq!(state.target(0xAA, Some(8), 0), None);
        assert_eq!(state.target(0xBB, Some(1), 0), None);
        // A query of the fence's value as it is (no value) waits for every
        // pending signal, the latest here.
        assert_eq!(state.target(0xAA, None, 0), Some(seven));
    }

    #[test]
    fn a_submission_queues_but_a_hook_or_a_release_settles() {
        use crate::lane::Why;
        for (why, expected) in [
            (Why::Submit, Path::Queue),
            (Why::Hook, Path::Settle),
            (Why::Upscaler, Path::Settle),
            (Why::Taken, Path::Settle),
            (Why::Release, Path::Settle),
            (Why::Step, Path::Settle),
        ] {
            assert_eq!(path_with(true, why), expected, "{why:?} with the switch on");
            // Off: everything waits, as today.
            assert_eq!(path_with(false, why), Path::Settle, "{why:?} with the switch off");
        }
    }

    #[test]
    fn a_part_with_waits_starts_a_new_entry_and_others_join_the_one_before() {
        // Two lists: the first records a, then waits, then b; the second
        // records c and d. Across lists the second's calls join the entry
        // after the first's wait, in list order.
        let first = vec![
            (Vec::new(), vec!["a"], vec![0]),
            (vec![42], vec!["b"], vec![0]),
        ];
        let second = vec![(Vec::new(), vec!["c", "d"], vec![0, 1])];
        let out = combine(vec![first, second]);
        assert_eq!(out.len(), 2);
        assert_eq!(out[0].1, ["a"]);
        assert_eq!(out[1].0, [42]);
        assert_eq!(out[1].1, ["b", "c", "d"]);
        // The order is remapped into the joined entry, not clobbered.
        assert_eq!(out[1].2, [0, 1, 2]);
    }

    #[test]
    fn an_out_of_order_completion_is_counted() {
        let mut state: State<u8> = State::new();
        let a = state.push(1);
        let b = state.push(2);
        state.take();
        // b completes before a: a violation (the executor cannot do this).
        state.done(b);
        assert_eq!(state.violations, 1);
        // The done mark follows what completed.
        state.done(a);
        assert_eq!(state.violations, 2);
    }
}
