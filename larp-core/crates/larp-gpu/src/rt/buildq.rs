//! `LARP_RT_BUILD_QUEUE=report|compute` (6 Dec 2026): the layer's host
//! ray-tracing structure builds off the title's queue.
//!
//! Unset (off): nothing here runs; the builds are recorded into the title's
//! list at its build, rehydrate and copy calls, as before.
//!
//! `report`: the builds stay where they are; counted a frame by kind (full
//! builds of bottom levels, refits, rehydrates, top levels) and by whether
//! `compute` would move them (a call is moved whole when every structure of
//! it is a bottom level whose compacted size the title does not ask for);
//! and the room there is to overlap them: the recording time from a build
//! call to the first trace after it (a bind of a program that reads host
//! structures, or a top-level build or structure copy on the title's queue),
//! split by whether that trace is in the same title list. Their card time is
//! `LARP_CARD_TIMES=1`'s zone "layer: ray-tracing structure builds".
//!
//! `compute` (needs the flights, i.e. `LARP_GPU_TIMING` unset; else it is
//! `report`): a moved call's builds (with their decodes and position copies)
//! are recorded into a compute list of the layer's own ([`Pending`]) and run
//! on a compute queue of its own ([`Queue`], not the host's compute queue
//! that `LARP_COMPUTE_QUEUE` makes compute-type; the two switches are
//! independent, and with both on the card has three queues). Order, so that
//! nothing reads or writes the structures out of the order the title's list
//! gave:
//! - the title's list is cut at the call (`crate::list::rt_boundary`): its
//!   host list so far is a part of its own; the compute queue waits for the
//!   title queue's fence signalled behind that part (everything the title
//!   recorded before the call has run, with the sends and copies ahead of
//!   its submission) and then runs the builds;
//! - at the first trace after it in any list (a bind of a program that
//!   reads host structures, `crate::list::with_state`; a top-level build,
//!   a build whose compacted size is asked, a structure copy, all of which
//!   stay on the title's queue) the title list is cut again, and the part
//!   after the cut waits on the queue for the compute queue's fence at the
//!   newest launch (`ID3D12CommandQueue::Wait`). The trace sees this
//!   frame's structures; nothing is a frame late.
//! - the builds take the layer's own scratch (the title's scratch is
//!   transient memory the work between the cut and the trace may reuse).
//!
//! The overlap is what the title queue runs between the build call and the
//! first trace (and nothing else). Must be zero: a part waiting for builds
//! of its own list that were not launched before it ([`TRACE_EARLY`]), a
//! trace that could not be cut ([`TRACE_UNCUT`]), a moved call that runs on a
//! list or queue that is not compute-type ([`WRONG_QUEUE`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

use crate::host::HostList;

pub(crate) const OFF: u8 = 0;
pub(crate) const REPORT: u8 = 1;
pub(crate) const COMPUTE: u8 = 2;

/// The switch, read once.
pub(crate) fn mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let text = std::env::var("LARP_RT_BUILD_QUEUE").unwrap_or_default();
        let mode = match text.trim() {
            "" | "0" | "off" => OFF,
            "report" => REPORT,
            "compute" | "1" if crate::host::late() => COMPUTE,
            "compute" | "1" => {
                tracing::warn!(
                    "LARP_RT_BUILD_QUEUE=compute needs the submissions sent ahead (LARP_GPU_TIMING unset); report only"
                );
                REPORT
            }
            other => {
                tracing::warn!("LARP_RT_BUILD_QUEUE={other} is not report or compute; off");
                OFF
            }
        };
        if mode != OFF {
            tracing::info!(
                mode = if mode == COMPUTE { "compute" } else { "report" },
                "LARP_RT_BUILD_QUEUE: host ray-tracing structure builds {}",
                if mode == COMPUTE { "of bottom levels on a compute queue of the layer's own" } else { "counted" }
            );
        }
        mode
    })
}

// ---- counts ----

const N_BUILDS: usize = 0;
const N_REFITS: usize = 1;
const N_REHYDRATES: usize = 2;
const N_TOPS: usize = 3;
const N_CALLS: usize = 4;
const N_CALLS_MOVABLE: usize = 5;
const N_JOBS_MOVABLE: usize = 6;
const N_CALLS_TOPS: usize = 7;
const N_CALLS_POSTS: usize = 8;
/// Windows from a build call to the first trace after it: in the same title list, in
/// another; their microseconds of recording time.
const N_WIN_SAME: usize = 9;
const N_WIN_SAME_US: usize = 10;
const N_WIN_OTHER: usize = 11;
const N_WIN_OTHER_US: usize = 12;
/// `compute`: calls moved, structures in them, launches, their builds, the cuts made at a
/// build, at a trace, the waits placed, the calls that stayed for want of a list.
const N_MOVED: usize = 13;
const N_MOVED_JOBS: usize = 14;
const N_LAUNCHES: usize = 15;
const N_CUT_BUILD: usize = 16;
const N_CUT_TRACE: usize = 17;
const N_WAITS: usize = 18;
const N_STAYED: usize = 19;
/// Microseconds from a moved call's recording to its launch (how far ahead of the
/// submission's send the builds were recorded).
const N_LAUNCH_US: usize = 20;
/// Card time of the launches read back (`LARP_CARD_TIMES` on): microseconds, launches.
const N_CARD_US: usize = 21;
const N_CARD_READ: usize = 22;
/// Must be zero.
pub(crate) const TRACE_EARLY: usize = 23;
pub(crate) const TRACE_UNCUT: usize = 24;
pub(crate) const WRONG_QUEUE: usize = 25;
/// A submission waited for at once that carried a launch or a wait (not reached: the mode
/// needs submissions sent ahead).
const N_SYNC: usize = 26;
static N: [AtomicU64; 27] = [const { AtomicU64::new(0) }; 27];

fn add(at: usize, n: u64) {
    N[at].fetch_add(n, Ordering::Relaxed);
}

/// A must-be-zero met.
pub(crate) fn guard(at: usize) {
    add(at, 1);
}

/// Whether a call's `jobs` may go to the compute queue: every one a bottom level, none with
/// a compacted size asked (those answer the title through steps of the title's list).
pub(super) fn movable(jobs: &[super::Job]) -> bool {
    jobs.iter().all(|j| !j.top && j.posts.is_empty())
}

/// A call of `jobs` is recorded (`rehydrate`: a rehydrate call): counted by kind.
pub(super) fn counted(list: usize, jobs: &[super::Job], rehydrate: bool, movable: bool) {
    add(N_CALLS, 1);
    for j in jobs {
        let at = match (rehydrate, j.top, j.flags & 0x20 != 0) {
            (true, ..) => N_REHYDRATES,
            (_, true, _) => N_TOPS,
            (_, _, true) => N_REFITS,
            _ => N_BUILDS,
        };
        add(at, 1);
    }
    if movable {
        add(N_CALLS_MOVABLE, 1);
        add(N_JOBS_MOVABLE, jobs.len() as u64);
    } else if jobs.iter().any(|j| j.top) {
        add(N_CALLS_TOPS, 1);
    } else {
        add(N_CALLS_POSTS, 1);
    }
    if mode() != OFF && movable {
        let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
        open.entry(list).or_insert_with(std::time::Instant::now);
        OPEN_ANY.store(true, Ordering::Release);
    }
}

/// Title lists with a build call recorded and no trace seen since, and when the first such
/// call was recorded ([`counted`], [`trace_seen`]).
static OPEN: Mutex<std::collections::BTreeMap<usize, std::time::Instant>> = Mutex::new(std::collections::BTreeMap::new());
static OPEN_ANY: AtomicBool = AtomicBool::new(false);

/// A trace was recorded into title list `list`: the windows open close.
pub(crate) fn trace_seen(list: usize) {
    if !OPEN_ANY.load(Ordering::Acquire) {
        return;
    }
    let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
    for (l, at) in std::mem::take(&mut *open) {
        let us = at.elapsed().as_micros() as u64;
        if l == list {
            add(N_WIN_SAME, 1);
            add(N_WIN_SAME_US, us);
        } else {
            add(N_WIN_OTHER, 1);
            add(N_WIN_OTHER_US, us);
        }
    }
    OPEN_ANY.store(false, Ordering::Release);
}

/// Whether `crate::list::with_state` looks at the pipeline bound for a trace: always with
/// `compute` (a list recorded before the first moved call may be submitted after it);
/// `report` while a window is open.
#[inline]
pub(crate) fn watching() -> bool {
    match mode() {
        OFF => false,
        COMPUTE => true,
        _ => OPEN_ANY.load(Ordering::Relaxed),
    }
}

/// Whether a trace recorded into `host` (the title list `list`'s current host list) needs a
/// cut with a wait: `compute`, and no wait stands before `host` yet (a wait with nothing
/// launched yet is not placed). Counts the window ([`trace_seen`]) in either mode.
pub(crate) fn trace_needs_cut(list: usize, host: &HostList) -> bool {
    trace_seen(list);
    mode() == COMPUTE && !host.rt_waits_before()
}

/// A reader of host structures recorded by the layer into the title list `list` at a title
/// call (a top-level build, a build asked for its compacted size, a structure copy): as a
/// trace ([`trace_needs_cut`]), cut there with a wait (`crate::list::rt_trace_cut`).
pub(super) fn reader(list: usize) {
    if mode() == OFF {
        return;
    }
    crate::list::settle(list as crate::object::This, crate::lane::Why::Hook);
    let Some(host) = crate::list::host_list(list as crate::object::This) else { return };
    if trace_needs_cut(list, host) && !crate::list::rt_trace_cut(list as crate::object::This) {
        guard(TRACE_UNCUT);
    }
}

// ---- the queue ----

/// The layer's compute queue for structure builds, its fence (the value of each launch, in
/// launch order), and the card-time stamps.
struct Queue {
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    /// The newest value signalled (under the lock: launches are made one at a time).
    value: Mutex<u64>,
    /// Highest build fence value each consuming queue (by raw COM pointer) has already
    /// queued a `Wait` for (or observed completed), so repeated trace boundaries with no
    /// intervening build launch skip redundant `ID3D12CommandQueue::Wait` calls.
    waited: Mutex<std::collections::HashMap<usize, u64>>,
    stamps: Option<Stamps>,
}

// SAFETY: D3D12 objects are free-threaded; the stamps' mapping is only read.
unsafe impl Send for Queue {}
// SAFETY: as above.
unsafe impl Sync for Queue {}

/// Two timestamps per launch, in a ring of [`RING`] launches, resolved into a read-back
/// buffer by the launch's own list.
struct Stamps {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    at: *const u64,
    next: AtomicU64,
    frequency: u64,
}

const RING: u32 = 256;

static QUEUE: OnceLock<Option<Queue>> = OnceLock::new();

pub(crate) fn wait_for_feed(target: &ID3D12CommandQueue) -> windows::core::Result<()> {
    let Some(queue) = QUEUE.get().and_then(Option::as_ref) else { return Ok(()) };
    let value = *queue.value.lock().unwrap_or_else(|e| e.into_inner());
    if value != 0 && unsafe { queue.fence.GetCompletedValue() } < value {
        unsafe { target.Wait(&queue.fence, value)? };
    }
    Ok(())
}

fn queue() -> Option<&'static Queue> {
    QUEUE
        .get_or_init(|| {
            let host = crate::host::host()?;
            // SAFETY: plain object creation.
            let made = unsafe {
                host.device
                    .CreateCommandQueue::<ID3D12CommandQueue>(&D3D12_COMMAND_QUEUE_DESC {
                        Type: D3D12_COMMAND_LIST_TYPE_COMPUTE,
                        ..Default::default()
                    })
                    .and_then(|q| host.device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE).map(|f| (q, f)))
            };
            match made {
                Ok((queue, fence)) => {
                    crate::host::name(&queue, || "host ray tracing: structure builds (compute)".into());
                    let stamps = crate::cardzones::times().then(|| stamps(&queue)).flatten();
                    tracing::info!(
                        stamps = stamps.is_some(),
                        "LARP_RT_BUILD_QUEUE=compute: the layer's compute queue for structure builds is made"
                    );
                    Some(Queue {
                        queue,
                        fence,
                        value: Mutex::new(0),
                        waited: Mutex::new(std::collections::HashMap::new()),
                        stamps,
                    })
                }
                Err(e) => {
                    tracing::warn!(error = %e, "LARP_RT_BUILD_QUEUE=compute: no compute queue; the builds stay");
                    None
                }
            }
        })
        .as_ref()
}

fn stamps(queue: &ID3D12CommandQueue) -> Option<Stamps> {
    let device = &crate::host::host()?.device;
    let count = 2 * RING;
    let mut heap: Option<ID3D12QueryHeap> = None;
    let mut back: Option<ID3D12Resource> = None;
    let readback = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_READBACK, ..Default::default() };
    let desc = D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
        Width: u64::from(count) * 8,
        Height: 1,
        DepthOrArraySize: 1,
        MipLevels: 1,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
        ..Default::default()
    };
    let mut at = std::ptr::null_mut();
    // SAFETY: plain object creation and a query of our queue; a read-back buffer may stay
    // mapped.
    let frequency = unsafe {
        device
            .CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 }, &mut heap)
            .ok()?;
        device
            .CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)
            .ok()?;
        back.as_ref()?.Map(0, None, Some(&mut at)).ok()?;
        queue.GetTimestampFrequency().ok()?
    };
    crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &readback, back.as_ref()?);
    Some(Stamps { heap: heap?, back: back?, at: at.cast_const().cast(), next: AtomicU64::new(0), frequency })
}

// ---- moved calls ----

/// The compute list of moved build calls recorded at one place of a title list, launched
/// when the title's queue reaches that place ([`boundary`]).
pub(crate) struct Pending {
    /// Open while calls record into it; taken at the launch.
    list: Mutex<Option<HostList>>,
    launched: AtomicBool,
    /// Its stamps' place in the ring, if stamped.
    stamp: Option<u32>,
    recorded: std::time::Instant,
}

// SAFETY: the host list is touched under the lock only; D3D12 objects are free-threaded.
unsafe impl Send for Pending {}
// SAFETY: as above.
unsafe impl Sync for Pending {}

/// What stands before a host list of a title list ([`crate::host::HostList`]'s): compute
/// lists to launch once the title's queue has run everything before it, then (`wait`) a wait
/// for the compute queue's newest launch. `own`: the moved calls of the same title list
/// recorded before the wait (each must be launched by then).
#[derive(Default, Clone)]
pub(crate) struct Boundary {
    pub(crate) launches: Vec<Arc<Pending>>,
    pub(crate) wait: bool,
    pub(crate) own: Vec<Arc<Pending>>,
}

impl Boundary {
    pub(crate) fn is_empty(&self) -> bool {
        self.launches.is_empty() && !self.wait
    }

    pub(crate) fn clear(&mut self) {
        self.launches.clear();
        self.wait = false;
        self.own.clear();
    }
}

/// Host lists of launches that have run, given back and kept for the next ([`take_list`]).
static IDLE: Mutex<Vec<IdleList>> = Mutex::new(Vec::new());
struct IdleList(HostList);
// SAFETY: an idle list is touched by nobody until it is taken out again.
unsafe impl Send for IdleList {}
const IDLE_MOST: usize = 32;

/// Launches whose card work may still run: the fence value, the host list, its stamps' place.
static RUNNING: Mutex<VecDeque<(u64, IdleList, Option<u32>)>> = Mutex::new(VecDeque::new());

/// A compute host list open for recording on this thread's allocators.
fn take_list() -> Option<HostList> {
    let idle = IDLE.lock().unwrap_or_else(|e| e.into_inner()).pop();
    match idle {
        Some(IdleList(list)) => {
            list.open();
            Some(list)
        }
        None => crate::host::host()?.new_list_of(crate::allocators::COMPUTE).ok(),
    }
}

/// The pending compute list at the boundary before `after` that calls may still record into
/// (not launched), or a new one put there. `None` without the queue or a list.
pub(super) fn pending_at(after: &HostList) -> Option<Arc<Pending>> {
    let q = queue()?;
    if let Some(p) = after.rt_last_launch().filter(|p| !p.launched.load(Ordering::Acquire)) {
        return Some(p);
    }
    let list = take_list()?;
    // SAFETY: a plain query of a list of ours.
    if unsafe { list.list.GetType() } != D3D12_COMMAND_LIST_TYPE_COMPUTE {
        guard(WRONG_QUEUE);
        return None;
    }
    let stamp = q.stamps.as_ref().map(|s| {
        let at = (s.next.fetch_add(1, Ordering::Relaxed) % u64::from(RING)) as u32;
        // SAFETY: an open list and our heap.
        unsafe { list.list.EndQuery(&s.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * at) };
        at
    });
    let p = Arc::new(Pending {
        list: Mutex::new(Some(list)),
        launched: AtomicBool::new(false),
        stamp,
        recorded: std::time::Instant::now(),
    });
    after.rt_launch_before(p.clone());
    add(N_CUT_BUILD, 1);
    Some(p)
}

/// Runs `f` on the open compute list of `p` (`None` once launched).
pub(super) fn with_list<R>(p: &Pending, f: impl FnOnce(&HostList) -> R) -> Option<R> {
    let list = p.list.lock().unwrap_or_else(|e| e.into_inner());
    list.as_ref().map(f)
}

/// A call of `jobs` structures was moved.
pub(super) fn moved(jobs: u64) {
    add(N_MOVED, 1);
    add(N_MOVED_JOBS, jobs);
}

/// A movable call stayed on the title's queue (no cut, no list or no queue).
pub(super) fn stayed() {
    add(N_STAYED, 1);
}

/// A trace cut was made with a wait (`crate::list::rt_trace_cut`).
pub(crate) fn trace_cut() {
    add(N_CUT_TRACE, 1);
}

/// At a boundary of a submission to a host queue (`queue`, whose fence `fence` was signalled
/// `mark` behind everything sent to it before the boundary): the launches, then the wait.
pub(crate) fn boundary(queue: &ID3D12CommandQueue, fence: &ID3D12Fence, mark: Option<u64>, b: &Boundary) {
    let Some(q) = self::queue() else {
        if !b.launches.is_empty() {
            guard(WRONG_QUEUE);
        }
        return;
    };
    for p in &b.launches {
        launch(q, p, fence, mark);
    }
    if b.wait {
        if b.own.iter().any(|p| !p.launched.load(Ordering::Acquire)) {
            guard(TRACE_EARLY);
        }
        let value = *q.value.lock().unwrap_or_else(|e| e.into_inner());
        if value > 0 {
            let queue_key = queue.as_raw() as usize;
            let mut waited = q.waited.lock().unwrap_or_else(|e| e.into_inner());
            let prev = waited.entry(queue_key).or_insert(0);
            if value > *prev {
                *prev = value;
                // SAFETY: plain fence query; if the build queue already finished `value`,
                // no cross-queue GPU wait is needed.
                if unsafe { q.fence.GetCompletedValue() } < value {
                    // SAFETY: our queue and fence; the value is signalled on the compute queue by a
                    // launch already sent.
                    match unsafe { queue.Wait(&q.fence, value) } {
                        Ok(()) => add(N_WAITS, 1),
                        Err(e) => {
                            guard(TRACE_EARLY);
                            tracing::warn!(error = %e, "LARP_RT_BUILD_QUEUE: a wait for the structure builds was not placed");
                        }
                    }
                }
            }
        }
    }
    retire(q);
}

fn launch(q: &Queue, p: &Pending, fence: &ID3D12Fence, mark: Option<u64>) {
    if p.launched.swap(true, Ordering::AcqRel) {
        return;
    }
    let Some(list) = p.list.lock().unwrap_or_else(|e| e.into_inner()).take() else { return };
    if let (Some(s), Some(at)) = (&q.stamps, p.stamp) {
        // SAFETY: an open list, our heap and read-back buffer.
        unsafe {
            list.list.EndQuery(&s.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * at + 1);
            list.list.ResolveQueryData(&s.heap, D3D12_QUERY_TYPE_TIMESTAMP, 2 * at, 2, &s.back, u64::from(at) * 16);
        }
    }
    list.close();
    // SAFETY: a plain query of a closed list of ours.
    if unsafe { list.list.GetType() } != D3D12_COMMAND_LIST_TYPE_COMPUTE {
        guard(WRONG_QUEUE);
    }
    let mut value = q.value.lock().unwrap_or_else(|e| e.into_inner());
    // SAFETY: our queue; the other queue's fence at a value signalled behind the work the
    // builds follow; a closed compute list.
    let sent = (|| -> windows::core::Result<()> {
        unsafe {
            if let Some(m) = mark {
                q.queue.Wait(fence, m)?;
            }
            q.queue.ExecuteCommandLists(&[Some(list.list.cast::<ID3D12CommandList>()?)]);
            q.queue.Signal(&q.fence, *value + 1)
        }
    })();
    if let Err(e) = sent {
        crate::host::fail(format_args!("LARP_RT_BUILD_QUEUE: the structure builds could not be sent ({e})"));
    }
    *value += 1;
    add(N_LAUNCHES, 1);
    add(N_LAUNCH_US, p.recorded.elapsed().as_micros() as u64);
    RUNNING.lock().unwrap_or_else(|e| e.into_inner()).push_back((*value, IdleList(list), p.stamp));
}

/// Gives back the host lists of launches the card has run (their stamps read).
fn retire(q: &Queue) {
    // SAFETY: a plain query.
    let done = unsafe { q.fence.GetCompletedValue() };
    let ran: Vec<(u64, IdleList, Option<u32>)> = {
        let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
        let n = running.iter().take_while(|r| r.0 <= done).count();
        running.drain(..n).collect()
    };
    for (_, IdleList(list), stamp) in ran {
        if let (Some(s), Some(at)) = (&q.stamps, stamp) {
            // SAFETY: the mapping of the read-back buffer, written by a list that has run.
            let [a, b] = unsafe { std::ptr::read_volatile(s.at.add(2 * at as usize).cast::<[u64; 2]>()) };
            if b > a && s.frequency > 0 {
                add(N_CARD_US, (b - a) * 1_000_000 / s.frequency);
                add(N_CARD_READ, 1);
            }
        }
        list.release();
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        if idle.len() < IDLE_MOST {
            idle.push(IdleList(list));
        }
    }
}

/// A submission waited for at once carried launches or waits: the launches go once its lists
/// are sent (behind `value` of `fence`); its waits were not placed (counted).
pub(crate) fn sync_sent(fence: &ID3D12Fence, value: u64, boundaries: &[(usize, Boundary)]) {
    add(N_SYNC, 1);
    let Some(q) = queue() else { return };
    for (_, b) in boundaries {
        for p in &b.launches {
            launch(q, p, fence, Some(value));
        }
        if b.wait {
            guard(TRACE_EARLY);
        }
    }
}

/// The line, per frame (every build; only with the switch set).
pub(crate) fn log(frames: f64) {
    let n = N.each_ref().map(|c| c.swap(0, Ordering::Relaxed));
    if mode() == OFF {
        return;
    }
    if let Some(q) = QUEUE.get().and_then(Option::as_ref) {
        retire(q);
    }
    let f = |i: usize| n[i] as f64 / frames.max(1.0);
    let ms = |us: usize, k: usize| if n[k] > 0 { n[us] as f64 / 1000.0 / n[k] as f64 } else { 0.0 };
    tracing::info!(
        "LARP_RT_BUILD_QUEUE={} per frame: structures built {:.1} (bottom full builds {:.1}, refits {:.1}, rehydrates \
         {:.1}, top levels {:.1}) in {:.1} calls; movable to a compute queue {:.1} calls ({:.1} structures), staying: \
         with a top level {:.1}, with a compacted size asked {:.1}; room to overlap (recording time from a build call to \
         the first trace after it): same title list {:.1} windows, {:.3} ms each; another list {:.1}, {:.3} ms each; \
         moved {:.1} calls ({:.1} structures), launches {:.1} ({:.3} ms from recording to launch each), cuts at builds \
         {:.1}, at traces {:.1}, waits placed {:.1}, movable calls that stayed {:.1}; card time of launches {:.3} ms each \
         ({} read; LARP_CARD_TIMES on); synchronous submissions with launches {}; must be 0: traces before their \
         builds' fence {}, traces not cut {}, builds on a list or queue not compute-type {}",
        if mode() == COMPUTE { "compute" } else { "report" },
        f(N_BUILDS) + f(N_REFITS) + f(N_REHYDRATES) + f(N_TOPS),
        f(N_BUILDS),
        f(N_REFITS),
        f(N_REHYDRATES),
        f(N_TOPS),
        f(N_CALLS),
        f(N_CALLS_MOVABLE),
        f(N_JOBS_MOVABLE),
        f(N_CALLS_TOPS),
        f(N_CALLS_POSTS),
        f(N_WIN_SAME),
        ms(N_WIN_SAME_US, N_WIN_SAME),
        f(N_WIN_OTHER),
        ms(N_WIN_OTHER_US, N_WIN_OTHER),
        f(N_MOVED),
        f(N_MOVED_JOBS),
        f(N_LAUNCHES),
        ms(N_LAUNCH_US, N_LAUNCHES),
        f(N_CUT_BUILD),
        f(N_CUT_TRACE),
        f(N_WAITS),
        f(N_STAYED),
        ms(N_CARD_US, N_CARD_READ),
        n[N_CARD_READ],
        n[N_SYNC],
        n[TRACE_EARLY],
        n[TRACE_UNCUT],
        n[WRONG_QUEUE],
    );
}
