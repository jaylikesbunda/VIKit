//! Command allocators and command lists.
//!
//! The title's inlined code writes packets into a list only while its put
//! pointer is below a limit, and calls the list's method otherwise. Our
//! lists keep the pointer and every limit at zero, so every command reaches
//! the table as a call.
//!
//! Each list records onto a host command list as its methods are called
//! (decision 0007); draw state lives in `crate::draw`. Methods not
//! written yet log once with their caller, so a run lists what to do next.
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::mem::offset_of;

use crate::object::{
    self, ALLOCATOR, E_INVALIDARG, HRESULT, Iid, LIST, Object, S_OK, Table, This, guid,
};
use crate::queue::Written;
use crate::resource::PAGEABLE_IIDS;

const ALLOCATOR_IIDS: [Iid; 4] = [
    guid(
        0x6102dee4,
        0xaf59,
        0x4b09,
        [0xb9, 0x99, 0xb4, 0x4d, 0x73, 0xf0, 0x9b, 0x24],
    ),
    PAGEABLE_IIDS[0],
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

/// The list interfaces up to `ID3D12GraphicsCommandList6` (the table has
/// all their slots): those whose ids are the same as on PC, the console's
/// own List5 and List6 (the title asks for List6), then the
/// device child's.
const LIST_IIDS: [Iid; 10] = [
    guid(
        0x7116d91c,
        0xe7e4,
        0x47ce,
        [0xb8, 0xc6, 0xec, 0x81, 0x68, 0xf4, 0x37, 0xe5],
    ),
    guid(
        0x5b160d0f,
        0xac1b,
        0x4185,
        [0x8b, 0xa8, 0xb3, 0xae, 0x42, 0xa5, 0xa4, 0x55],
    ),
    guid(
        0x553103fb,
        0x1fe7,
        0x4557,
        [0xbb, 0x38, 0x94, 0x6d, 0x7d, 0x0e, 0x7c, 0xa7],
    ),
    guid(
        0x38c3e585,
        0xff17,
        0x412c,
        [0x91, 0x50, 0x4f, 0xc6, 0xf9, 0xd7, 0x2a, 0x28],
    ),
    guid(
        0x6fda83a7,
        0xb84c,
        0x4e38,
        [0x9a, 0xc8, 0xc7, 0xbd, 0x22, 0x01, 0x6b, 0x3d],
    ),
    guid(
        0x8754318e,
        0xd3a9,
        0x4541,
        [0x98, 0xcf, 0x64, 0x5b, 0x50, 0xdc, 0x48, 0x74],
    ),
    guid(
        0x55050859,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    guid(
        0xc3827890,
        0x4024,
        0x474c,
        [0x98, 0xcf, 0x64, 0x5b, 0x51, 0xdc, 0x48, 0x74],
    ),
    PAGEABLE_IIDS[1],
    PAGEABLE_IIDS[2],
];

#[repr(C)]
struct Allocator {
    object: Object,
    kind: u32,
}

/// The layout the title's inlined code reads.
#[repr(C)]
struct List {
    object: Object,
    kind: u32,
    /// The put pointer, then the plain, draw, API and unbiased API limits:
    /// all zero, so every inline check fails.
    put: [u64; 5],
    reserved: [u32; 64],
    /// State the inline code keeps for building packets; unused by us.
    graphics_root_headers: [u32; 128],
    compute_root_headers: [u32; 128],
    pipeline_shadow: [u32; 8],
    /// Newer titles' lists are larger: the title's state flush
    /// (title+0x32786) copies a pipeline's 32 bytes to +0x544..+0x564 and
    /// tests +0x548, so its layout runs past 0x560. Its size is unknown;
    /// this keeps our fields clear of whatever the title writes there.
    newer: [u32; 256],
    /// Ours, after the console layout: memory handed out by
    /// [`allocate_upload`], kept until the list is reset; the host list the
    /// calls record into (decision 0007), and the draw state the title set.
    uploads: std::sync::Mutex<Vec<Vec<u8>>>,
    has_uploads: std::sync::atomic::AtomicBool,
    host: Option<crate::host::HostList>,
    state: std::sync::Mutex<crate::draw::State>,
    /// The parts of the recording before `host`, in order, each closed: the
    /// list is cut at its waits for memory values ([`cut`]).
    earlier: Vec<Part>,
    /// The waits recorded before the first work of `host`: the queue stands
    /// at them before it runs `host`.
    gate: Vec<ValueWait>,
    /// A submission took the host side since the title last reset the
    /// list; then whether what it took did work besides the title's
    /// pipeline syncs (`crate::host::HostList::untouched`).
    taken: std::sync::atomic::AtomicBool,
    worked: std::sync::atomic::AtomicBool,
    /// The title's waits for earlier work (pipeline sync 0x420) recorded
    /// since its last reset ([`sync_wait`]).
    syncs: std::sync::atomic::AtomicU32,
    shading_rate: Option<ShadingRate>,
    /// With `crate::lane` on: the list's calls queued and run, and the
    /// memory of what they point at. While calls are queued, every field
    /// from `host` on is owned by the lane thread until [`settle`];
    /// `uploads` stays on the title's thread.
    lane: crate::lane::Side,
    /// Submissions that will take this list's host side on its lane
    /// (`LARP_ASYNC_SUBMIT`): while one is still to run, a reset leaves the
    /// upload memory to it instead of clearing it here.
    async_pending: std::sync::atomic::AtomicUsize,
}

/// The lane's side of the title's list `this` (`crate::lane`), if non-null.
#[inline]
pub(crate) fn lane_side<'a>(this: This) -> Option<&'a crate::lane::Side> {
    if this.is_null() {
        return None;
    }
    // SAFETY: a list of ours, kept alive until release (which settles first).
    Some(unsafe { &(*this.cast::<List>()).lane })
}

/// Waits until every call the title made of list `this` has run
/// (`crate::lane::settle`; a no-op with lanes off).
#[inline]
pub(crate) fn settle(this: This, why: crate::lane::Why) {
    if crate::lane::on()
        && let Some(side) = lane_side(this)
    {
        crate::lane::settle(side, why);
    }
}

/// A submission will take list `this`'s host side on its lane
/// (`LARP_ASYNC_SUBMIT`): a reset before that leaves the upload memory to it
/// ([`drop_uploads`]).
pub(crate) fn async_begin(this: This) {
    if this.is_null() {
        return;
    }
    // SAFETY: one of our lists (the caller checked its lane side).
    let list = unsafe { &*this.cast::<List>() };
    list.async_pending.fetch_add(1, std::sync::atomic::Ordering::AcqRel);
}

/// That submission's capture has run: the list's reset may clear what is
/// left of its upload memory.
pub(crate) fn async_end(this: This) {
    if this.is_null() {
        return;
    }
    // SAFETY: as [`async_begin`].
    let list = unsafe { &*this.cast::<List>() };
    list.async_pending.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
}

/// One part of a title list cut at its waits: the waits the queue stands
/// at, then the host list that runs once they are met.
struct Part {
    waits: Vec<ValueWait>,
    host: crate::host::HostList,
}
const _: () = assert!(offset_of!(List, put) == 0x18);
const _: () = assert!(offset_of!(List, pipeline_shadow) + 32 == 0x560);

/// Runs `f` with the host list and draw state of a title list, if there
/// is a host GPU.
pub(crate) fn with_state(this: This, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    with_state_as(this, true, true, f);
}

/// [`with_state`] for a compute dispatch: the barriers the list holds
/// (`crate::barrierhold`) are not recorded first; the dispatch records them
/// itself where it touches them (`crate::draw::State::dispatch`).
pub(crate) fn with_state_lazy(this: This, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    with_state_as(this, true, false, f);
}

/// [`with_state`]; `settle`: a state a submission detached is cleared first
/// ([`crate::draw::State::settle_detached`]). The list's reset passes false:
/// it clears the state itself, once.
fn with_state_as(this: This, settle: bool, flush: bool, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    let Some(mut list) = host_list_raw(this) else { return };
    if flush {
        list.flush_held(crate::barrierhold::Flush::Other);
    }
    let _split = crate::reflex::split::rec(this.cast(), crate::reflex::split::Kind::State); // `LARP_SUBMIT_SPLIT`
    #[cfg(feature = "diagnostics")]
    let started = std::time::Instant::now();
    // SAFETY: the title passes one of our lists.
    let state = unsafe { &(*this.cast::<List>()).state };
    let mut guard = match state.try_lock() {
        Ok(g) => g,
        Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            crate::lane::before_block(); // about to block: a lane publishes what it ran
            state.lock().unwrap_or_else(|e| e.into_inner())
        }
    };
    if settle {
        guard.settle_detached();
    }
    // `LARP_RT_BUILD_QUEUE` (`crate::rt::buildq`): the program set reads host structures
    // the compute queue may build: the list is cut here, the part after behind a wait.
    if crate::rt::buildq::watching()
        && guard.traces_structures()
        && crate::rt::buildq::trace_needs_cut(this as usize, list)
    {
        drop(guard);
        if !rt_trace_cut(this) {
            crate::rt::buildq::guard(crate::rt::buildq::TRACE_UNCUT);
        }
        let Some(after) = host_list(this) else { return };
        list = after;
        if flush {
            list.flush_held(crate::barrierhold::Flush::Other);
        }
        crate::lane::before_block(); // the lock may block: a lane publishes what it ran
        guard = state.lock().unwrap_or_else(|e| e.into_inner());
        if settle {
            guard.settle_detached();
        }
    }
    f(list, &mut guard);
    drop(guard);
    #[cfg(feature = "diagnostics")]
    crate::copystat::recorded(started);
}

/// [`with_state`] for a hook on the title's thread that records into the
/// title's list `this` directly (an upscaler's pass): settles queued lane
/// calls first.
#[inline]
pub(crate) fn with_state_settled(this: This, f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State)) {
    settle(this, crate::lane::Why::Upscaler);
    // The vendor passes recorded here are shading work of no known stage.
    with_state(this, |list, state| {
        f(list, state);
        list.note_stage(crate::barriers::STAGE_ALL);
    });
}

/// `LARP_RT_BUILD_QUEUE=compute` (`crate::rt::buildq`): the title list `this` is cut where it
/// records now, as at a bottom-of-pipe write ([`end_at_write`], with no write): its host list
/// so far becomes a part of its own, and the title's calls record into a new one from here,
/// which takes what the title set so far. Nothing is cut where nothing was recorded since the
/// list's last part (or its reset). Then `f` gets the host list before the place (the part
/// just ended, or the last earlier part; `after` itself if there is none), for what goes with
/// the submission of what precedes the place, and the host list after it, whose boundary
/// (`crate::host::HostList::rt_launch_before`) the caller marks. `None` if `this` is not one
/// of our lists with a host list, or no new host list could be had.
pub(crate) fn rt_boundary<R>(
    this: This,
    f: impl FnOnce(&crate::host::HostList, &crate::host::HostList) -> R,
) -> Option<R> {
    if !ours(this) {
        return None;
    }
    settle(this, crate::lane::Why::Hook);
    // SAFETY: one of our lists, by its table; a list is recorded by one thread at a time and
    // is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    if !split_here(list) {
        return None;
    }
    let after = list.host.as_ref()?;
    let before = list.earlier.last().map_or(after, |p| &p.host);
    before.flush_held(crate::barrierhold::Flush::Other);
    after.flush_held(crate::barrierhold::Flush::Other);
    let done = f(before, after);
    // What the caller records for the cut (submission-side work of the builds) is of no
    // one stage.
    before.note_stage(crate::barriers::STAGE_ALL);
    after.note_stage(crate::barriers::STAGE_ALL);
    Some(done)
}

/// `LARP_RT_BUILD_QUEUE=compute`: a trace is recorded into title list `this` next: the list is
/// cut here ([`rt_boundary`]'s cut) and a wait for the compute queue's builds stands before
/// the host list after the place, with the moved calls of this list before it (each must be
/// launched by then). Whether the wait stands.
pub(crate) fn rt_trace_cut(this: This) -> bool {
    if !ours(this) {
        return false;
    }
    settle(this, crate::lane::Why::Hook);
    // SAFETY: as in [`rt_boundary`].
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    if !split_here(list) {
        return false;
    }
    let own: Vec<std::sync::Arc<crate::rt::buildq::Pending>> = list
        .earlier
        .iter()
        .map(|p| &p.host)
        .chain(list.host.as_ref())
        .flat_map(crate::host::HostList::rt_launches)
        .collect();
    let Some(after) = list.host.as_ref() else { return false };
    after.flush_held(crate::barrierhold::Flush::Other);
    after.rt_wait_before(own);
    after.note_stage(crate::barriers::STAGE_ALL);
    crate::rt::buildq::trace_cut();
    true
}

/// Whether `this` is one of our lists (its function table is ours).
fn ours(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: the title passes a command list, ours or not: an object whose first field is
    // its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    table == LIST_FUNCTIONS.0.as_ptr().cast()
        || table == NEWER_LIST_FUNCTIONS.0.as_ptr().cast()
        || table == LANE_LIST_FUNCTIONS.0.as_ptr().cast()
        || table == LANE_NEWER_LIST_FUNCTIONS.0.as_ptr().cast()
}

/// [`rt_boundary`]'s cut of `list` where it records now: true if the current host list is
/// untouched (nothing to cut) or was cut; false without a new host list.
fn split_here(list: &mut List) -> bool {
    let Some(current) = list.host.as_ref() else {
        return false;
    };
    if current.untouched() {
        return true;
    }
    let Some(fresh) = fresh_list(current.alloc_kind()) else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("command lists: no host list for a cut at ray-tracing structure builds (said once)"));
        return false;
    };
    fresh.gate.set_bound(list.kind == 2);
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.close();
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
        replay_shading_rate(host, list.shading_rate);
        crate::query::take_over(host, open);
    }
    true
}

/// `LARP_COMPUTE_LIST_GATE` (`crate::computegate`): a command of `class`
/// that must draw (a draw, a clear, a resolve, an occlusion query, the
/// depth-plane pass, a vendor evaluate) is about to be recorded into title
/// list `this`. Whether it may be recorded: a compute-type host list under
/// the gate takes none, so the title list continues on a direct part first
/// ([`continue_direct`]), and stays on direct parts to its end. False where
/// no direct part could be had: counted (must be zero) and the command is
/// left out, as the close of a compute-type list holding it would fail.
/// Off, on direct lists and in report mode: true (classified by `takes`).
#[track_caller]
pub(crate) fn go_direct(this: This, class: crate::computegate::Class) -> bool {
    if !crate::computegate::watching() || !ours(this) {
        return true;
    }
    let Some(current) = host_list(this) else {
        return true;
    };
    debug_assert!(class.must_draw());
    if current.takes(class) {
        return true;
    }
    if continue_direct(this) {
        true
    } else {
        crate::computegate::not_continued();
        false
    }
}

/// Title list `this` is continued on a direct host list from here (as at
/// a cut, [`split_here`], with no wait between): the compute-type part so
/// far is closed and kept, the new part takes what the title set so far
/// (a replay, legal on a direct list) and its open queries. A submission
/// sends the direct part to the graphics queue in its place, between fence
/// waits (`crate::host` `execute_split`). False without a new host list.
fn continue_direct(this: This) -> bool {
    // SAFETY: one of our lists ([`go_direct`]); a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return false;
    };
    let Some(fresh) = fresh_list(crate::allocators::DIRECT) else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("compute list gate: no direct host list to continue a compute list on (said once; counted)"));
        return false;
    };
    fresh.gate.set_bound(list.kind == 2);
    let open = crate::query::hand_over(current);
    current.close();
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    if let Some(host) = list.host.as_ref() {
        list.state.lock().unwrap_or_else(|e| e.into_inner()).replay(host);
        replay_shading_rate(host, list.shading_rate);
        crate::query::take_over(host, open);
    }
    crate::computegate::continued();
    true
}

/// The submission of `lists` has run: each gives its descriptor tables'
/// slots back ([`crate::draw::State::tables_done`]). A list cut at waits
/// keeps them: its state goes with its last part.
pub(crate) fn tables_done(lists: &[This]) {
    for &this in lists {
        if this.is_null() {
            continue;
        }
        // SAFETY: the title passes our lists.
        let list = unsafe { &*this.cast::<List>() };
        if !waits_in(list) {
            list.state.lock().unwrap_or_else(|e| e.into_inner()).tables_done();
        }
    }
}

/// The host lists a title list was recorded into, as the addresses the
/// host knows them by: its earlier parts, then the one it records in.
#[cfg(feature = "diagnostics")]
pub(crate) fn host_parts(this: This) -> Vec<usize> {
    use windows::core::Interface;
    if this.is_null() {
        return Vec::new();
    }
    // SAFETY: the title passes one of our lists, closed: nothing records
    // into it.
    let list = unsafe { &*this.cast::<List>() };
    (list.earlier.iter().map(|p| &p.host).chain(list.host.as_ref()))
        .map(|h| h.list.as_raw() as usize)
        .collect()
}

/// The host list behind a title list, if there is a host GPU.
pub(crate) fn host_list<'a>(this: This) -> Option<&'a crate::host::HostList> {
    let list = host_list_raw(this)?;
    // Whatever the caller records goes after the barriers the list holds.
    list.flush_held(crate::barrierhold::Flush::Other);
    Some(list)
}

/// [`host_list`] without recording the held barriers.
fn host_list_raw<'a>(this: This) -> Option<&'a crate::host::HostList> {
    if this.is_null() {
        return None;
    }
    // SAFETY: the title passes one of our lists.
    unsafe { (*this.cast::<List>()).host.as_ref() }
}

/// All the host lists a closed title list was recorded into, in order: its
/// earlier parts (cut at its value writes and waits), then its current
/// one. For a submission that runs them at once, which takes only lists
/// without waits.
pub(crate) fn host_lists_of<'a>(this: This) -> Vec<&'a crate::host::HostList> {
    if this.is_null() {
        return Vec::new();
    }
    // SAFETY: the title passes one of our lists, closed: nothing records
    // into it.
    let list = unsafe { &*this.cast::<List>() };
    list.earlier.iter().map(|p| &p.host).chain(list.host.as_ref()).collect()
}

/// Runs `f` on the host list and draw state of the title's list `this`, if it is one of
/// ours (its function table is ours) and has a host list: for work of the layer's that a
/// hooked call of the title records in the middle of the list (`crate::rt`).
pub(crate) fn with_recording<R>(
    this: This,
    f: impl FnOnce(&crate::host::HostList, &mut crate::draw::State) -> R,
) -> Option<R> {
    if this.is_null() {
        return None;
    }
    if !ours(this) {
        return None;
    }
    // The hook records now, on the title's thread: what the title recorded
    // before it has run first.
    settle(this, crate::lane::Why::Hook);
    // SAFETY: one of our lists, by its table.
    let list = unsafe { &*this.cast::<List>() };
    let host = list.host.as_ref()?;
    host.flush_held(crate::barrierhold::Flush::Other);
    let _split = crate::reflex::split::rec(this.cast(), crate::reflex::split::Kind::Rt); // `LARP_SUBMIT_SPLIT`
    crate::lane::before_block(); // the lock may block: a lane publishes what it ran
    let mut state = list.state.lock().unwrap_or_else(|e| e.into_inner());
    state.settle_detached();
    let done = f(host, &mut state);
    // Builds and traces: shading work of no one stage.
    host.note_stage(crate::barriers::STAGE_ALL);
    Some(done)
}

/// The host side of a submitted list, taken from it: a queue that waits
/// for a fence runs it later, and the title may reset the list meanwhile.
/// With it go the upload memory and the dynamic descriptor slots its
/// commands name, kept until it has run.
pub(crate) struct Detached {
    host: crate::host::HostList,
    _uploads: Vec<Vec<u8>>,
    /// Compact retained lifetimes from the recording's draw state (`dynamic`,
    /// `held`, `live`; <= 64 bytes), keeping `draw::State` resident on `List`
    /// (ported from Velox Wave 6B.2 `fad3878`, GPL-3.0-or-later).
    _state: Option<crate::draw::RetainedState>,
}

impl Detached {
    pub(crate) fn host(&self) -> &crate::host::HostList {
        &self.host
    }
}

/// A host list that has run and waits to be used again, and the bytes of
/// upload memory it keeps.
struct Idle(crate::host::HostList, u64);

// SAFETY: D3D12 objects are free-threaded, and an idle list is touched by
// nobody until it is taken out again.
unsafe impl Send for Idle {}

/// Host lists that have run, given back (`crate::host::HostList::release`:
/// closed, holding no allocator): the host side of a list a queue held, or
/// of a part of a list cut at a wait, is taken from the title's list at its
/// submission, and the title's list needs another. Each was made new and
/// thrown away after its run: a hundred a frame in gameplay, each two
/// command allocators and two lists, and for four in ten a budget and an
/// argument buffer (one run: "104 host lists made 21.2 ms" a frame, and the
/// graphics kernel's time to free them).
static IDLE: std::sync::Mutex<(Vec<Idle>, u64)> = std::sync::Mutex::new((Vec::new(), 0));

/// The most host lists kept idle, and the most upload memory they may keep
/// between them (a list keeps no scratch chunks over a reset). The count is
/// above what a frame's flights hold at once, not a budget: a list dropped
/// here is made again at the next need, with its prelude's list and its
/// budget and argument buffers, and on Microsoft's runtime each
/// of those is an allocation of the graphics kernel's own, mapped into the
/// card's address space and unmapped again (one run, native Windows, at
/// 128: 45 host lists made a frame, 250 allocations a second, the card
/// running packets 8% of the time; under vkd3d-proton they are pieces of
/// larger allocations and 7 lists a frame were made).
const IDLE_MOST: (usize, u64) = (384, 128 << 20);

/// A host list that has run and was given back ([`IDLE`]), if one is kept,
/// on an allocator of `kind` (`crate::allocators`).
fn idle_list(kind: usize) -> Option<crate::host::HostList> {
    let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
    let at = idle.0.iter().rposition(|Idle(list, _)| list.alloc_kind() == kind)?;
    let Idle(list, bytes) = idle.0.swap_remove(at);
    idle.1 -= bytes;
    Some(list)
}

/// A host list open for recording on one of this thread's allocators (for
/// the part after a cut): one that has run, or a new one.
fn fresh_list(kind: usize) -> Option<crate::host::HostList> {
    match idle_list(kind) {
        Some(list) => {
            crate::renderfast::list_taken(true); // `LARP_OPT_LIST_REUSE` (counts)
            list.open();
            Some(list)
        }
        None => {
            crate::renderfast::list_taken(false);
            crate::host::host().and_then(|h| {
                let mut list = h.new_list_of(kind).ok()?;
                list.mark_title();
                Some(list)
            })
        }
    }
}

/// A closed host list on no allocator, for a title list whose host side a
/// submission takes: the title's next call on its list is a reset, which
/// opens it on the thread that records ([`reset`]). One that has run, or a
/// new one.
fn spare_list(kind: usize) -> Option<crate::host::HostList> {
    make_spare(kind, idle_list(kind))
}

/// `idle` (taken from [`IDLE`]) as a spare list of `kind`, or a new closed
/// one if there was none.
fn make_spare(kind: usize, idle: Option<crate::host::HostList>) -> Option<crate::host::HostList> {
    crate::renderfast::list_taken(idle.is_some()); // `LARP_OPT_LIST_REUSE` (counts)
    idle.or_else(|| crate::host::host().and_then(|h| {
        let mut list = h.new_closed_list_of(kind).ok()?;
        list.mark_title();
        Some(list)
    }))
}

/// Takes from `items` (an idle pool with the bytes it keeps in `bytes`) one
/// entry for each of `kinds`, in order: the last one of that kind, as
/// [`idle_list`] picks, its bytes taken off the count. `None` for a kind
/// the pool has none of. (A batch of [`idle_list`] calls under one lock.)
fn pop_batch<E>(
    items: &mut Vec<E>,
    bytes: &mut u64,
    kinds: &[usize],
    kind_of: impl Fn(&E) -> usize,
    bytes_of: impl Fn(&E) -> u64,
) -> Vec<Option<E>> {
    kinds
        .iter()
        .map(|&kind| {
            let at = items.iter().rposition(|e| kind_of(e) == kind)?;
            let e = items.swap_remove(at);
            *bytes -= bytes_of(&e);
            Some(e)
        })
        .collect()
}

/// The allocator kinds of the lists a submission takes, one for each list
/// that is not null and not named before, in the order they are taken in.
fn spare_kinds(lists: &[This]) -> Vec<usize> {
    let mut seen: Vec<This> = Vec::with_capacity(lists.len());
    let mut kinds = Vec::with_capacity(lists.len());
    for &this in lists {
        if this.is_null() || seen.contains(&this) {
            continue;
        }
        seen.push(this);
        kinds.push(crate::queues::title_allocator_kind(title_kind(this)));
    }
    kinds
}

/// The idle host lists a submission needs for its title lists, taken under
/// one lock of [`IDLE`] instead of one for each list; the lists it finds no
/// idle one for are made by [`Spares::spare`] outside the lock. What is not
/// used is given back when it is dropped.
struct Spares(std::vec::IntoIter<Option<Idle>>);

impl Spares {
    fn take(lists: &[This]) -> Self {
        let kinds = spare_kinds(lists);
        let taken = if kinds.is_empty() {
            Vec::new()
        } else {
            let mut guard = IDLE.lock().unwrap_or_else(|e| e.into_inner());
            let idle = &mut *guard;
            pop_batch(&mut idle.0, &mut idle.1, &kinds, |Idle(list, _)| list.alloc_kind(), |Idle(_, bytes)| *bytes)
        };
        Self(taken.into_iter())
    }

    /// The spare for the next list, of allocator kind `kind`.
    fn spare(&mut self, kind: usize) -> Option<crate::host::HostList> {
        let idle = match self.0.next() {
            Some(Some(Idle(list, _))) if list.alloc_kind() == kind => Some(list),
            // (A list named twice after one that had no host list to take:
            // the places are off; the list goes back, this one asks again.)
            Some(Some(back)) => {
                give_idle(vec![back]);
                idle_list(kind)
            }
            Some(None) => None,
            None => idle_list(kind),
        };
        make_spare(kind, idle)
    }
}

impl Drop for Spares {
    fn drop(&mut self) {
        let back: Vec<Idle> = self.0.by_ref().flatten().collect();
        give_idle(back);
    }
}

/// Idle host lists taken and not used, put back ([`IDLE`]); one over the
/// caps is let go outside the lock.
fn give_idle(lists: Vec<Idle>) {
    if lists.is_empty() {
        return;
    }
    let mut over = Vec::new();
    {
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        for Idle(list, bytes) in lists {
            if idle.0.len() < IDLE_MOST.0 && idle.1 + bytes <= IDLE_MOST.1 {
                idle.0.push(Idle(list, bytes));
                idle.1 += bytes;
            } else {
                over.push(list);
            }
        }
    }
    drop(over);
}

/// The host sides of lists whose submission has run (submissions are
/// waited for; `ran` names the ones it ran, by their place in `lists`):
/// what they held is let go, as before, and the host lists are given back
/// (their allocators with them) and kept for [`fresh_list`] and
/// [`spare_list`].
pub(crate) fn recycle(lists: Vec<Detached>, ran: &[usize]) {
    // `LARP_OPT_LIST_REUSE` (port; off: the loop below as it was).
    let reuse = crate::renderfast::list_reuse_mode();
    if reuse == 2 {
        recycle_batched(lists, ran);
        return;
    }
    let count = lists.len();
    // (`report`: pool-lock takes made, and what one take per pool needs.)
    let (mut takes, mut idled) = (0u64, false);
    for (i, Detached { host, _uploads, _state }) in lists.into_iter().enumerate() {
        // Release the recording's retained dynamic slots, held resources, and
        // live serial without bouncing `draw::State` through a global pool.
        drop(_state);
        drop(_uploads);
        if !ran.contains(&i) {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsNotRun, 1);
            continue;
        }
        takes += 1;
        if IDLE.lock().unwrap_or_else(|e| e.into_inner()).0.len() >= IDLE_MOST.0 {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
            continue;
        }
        takes += 1;
        idled = true;
        // As the title's reset does: what the list kept for its commands
        // goes; and its allocators' leases.
        host.release();
        let bytes = host.scratch_kept();
        let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
        if idle.0.len() < IDLE_MOST.0 && idle.1 + bytes <= IDLE_MOST.1 {
            idle.0.push(Idle(host, bytes));
            idle.1 += bytes;
        } else {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
        }
    }
    if reuse == 1 {
        crate::renderfast::list_recycled(count, takes, u64::from(ran.iter().any(|&i| i < count)) + u64::from(idled));
    }
}

/// `LARP_OPT_LIST_REUSE=1` (ported from a newer build of this layer,
/// GPL-3.0-or-later): [`recycle`] with each pool lock taken once for all
/// the lists (the idle count read once, then the states and the lists
/// given back in one take each). Caps as before; a list over the cap is
/// let go as before.
fn recycle_batched(lists: Vec<Detached>, ran: &[usize]) {
    crate::allocators::batch_free(|| recycle_batched_inner(lists, ran));
}

fn recycle_batched_inner(lists: Vec<Detached>, ran: &[usize]) {
    let count = lists.len();
    let mut ran_mask = vec![false; count];
    for &i in ran {
        if let Some(ran) = ran_mask.get_mut(i) { *ran = true; }
    }
    let mut to_idle = Vec::with_capacity(count);
    let mut takes = 0u64;
    let mut projected = if ran.iter().any(|&i| i < count) {
        takes += 1;
        IDLE.lock().unwrap_or_else(|e| e.into_inner()).0.len()
    } else {
        0
    };
    for (i, Detached { host, _uploads, _state }) in lists.into_iter().enumerate() {
        drop(_state);
        drop(_uploads);
        if !ran_mask[i] {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsNotRun, 1);
            continue;
        }
        if projected >= IDLE_MOST.0 {
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::HostListsOver, 1);
            continue;
        }
        // As the title's reset does: what the list kept for its commands
        // goes; and its allocators' leases.
        host.release();
        let bytes = host.scratch_kept();
        to_idle.push((host, bytes));
        projected += 1;
    }
    if !to_idle.is_empty() {
        takes += 1;
        let mut over = Vec::new();
        {
            let mut idle = IDLE.lock().unwrap_or_else(|e| e.into_inner());
            for (host, bytes) in to_idle {
                if idle.0.len() < IDLE_MOST.0 && idle.1 + bytes <= IDLE_MOST.1 {
                    idle.0.push(Idle(host, bytes));
                    idle.1 += bytes;
                } else {
                    #[cfg(feature = "diagnostics")]
                    crate::copystat::add(crate::copystat::C::HostListsOver, 1);
                    over.push(host);
                }
            }
        }
        // Lists over the cap are let go outside the lock.
        drop(over);
    }
    crate::renderfast::list_recycled(count, takes, takes);
}

/// A wait for a memory value recorded into list `this`: the list is cut
/// there (`crate::queue`). On the console the queue runs the
/// list up to the wait, stands there until the value is in memory, and
/// runs on; the list's bottom-of-pipe writes before the wait are done by
/// then, and other queues may be waiting for exactly those. So the
/// recording is cut here: the host list so far is closed and kept as a
/// part of its own ([`Part`]), the title's calls record into a new host
/// list from here on, and the wait stands before that one. A submission
/// then gives the queue the parts in order ([`detach_parts`]).
///
/// A wait before any work (the first call after a reset, or a wait right
/// after another) cuts nothing: it joins the waits before the current
/// host list.
///
/// The host list after a wait begins with no barrier: what another queue
/// wrote before the value, ordered on the console by the signal and the
/// wait alone, ran in an earlier `ExecuteCommandLists` call, whose
/// completion orders it (`crate::barriers`, the module header).
///
/// A bottom-of-pipe value write that a queue may wait for ends its host
/// list too ([`end_at_write`]), so that a waiter goes behind what was
/// recorded before the write and nothing after it.
fn cut(this: This, wait: ValueWait) {
    waited_at(&wait);
    if this.is_null() {
        return;
    }
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if current.untouched() {
        list.gate.push(wait);
        return;
    }
    crate::computegate::cut(false, list.kind == 2);
    let Some(fresh) = fresh_list(current.alloc_kind()) else {
        // shortcut: without a new host list the wait stands before the part
        // it was recorded in.
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| tracing::warn!("command lists: no host list for the part after a wait; the wait moves to the part's start (said once)"));
        list.gate.push(wait);
        return;
    };
    fresh.gate.set_bound(list.kind == 2);
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.close();
    static CUTS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if CUTS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(parts = list.earlier.len() + 2, "command lists: a list is cut at a wait for a memory value");
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::replace(&mut list.gate, vec![wait]);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
        replay_shading_rate(host, list.shading_rate);
        crate::query::take_over(host, open);
    }
}

/// The memory value waits have named, as the 8-byte words they read: a
/// bottom-of-pipe value write into one of them ends its host list
/// ([`end_at_write`]). The title waits for values in slots it keeps for
/// the purpose and writes them every frame (its cross-queue fences), so a
/// slot is named by the first frame's waits; a write into a slot no wait
/// has named yet counts when its flight has run, later than its place,
/// never earlier.
static WAITED: std::sync::Mutex<Option<std::collections::HashSet<u64>>> = std::sync::Mutex::new(None);

/// Notes the memory `wait` reads ([`WAITED`]).
fn waited_at(wait: &ValueWait) {
    let (address, bytes) = wait.place();
    if address == 0 {
        return;
    }
    let mut waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let words = waited.get_or_insert_with(Default::default);
    for word in (address as u64 & !7..address as u64 + bytes as u64).step_by(8) {
        words.insert(word);
    }
}

/// Whether a value wait has named any of the `bytes` at `address`
/// ([`WAITED`]).
fn waited(address: u64, bytes: usize) -> bool {
    let waited = WAITED.lock().unwrap_or_else(|e| e.into_inner());
    let Some(words) = waited.as_ref() else {
        return false;
    };
    (address & !7..address + bytes as u64).step_by(8).any(|word| words.contains(&word))
}

/// A bottom-of-pipe value write into memory a value wait has named
/// ([`WAITED`]), recorded into list `this`: on the console it is made when
/// the work recorded before it in the queue has run, and a queue waiting
/// for it goes on from there, while the work recorded after it runs on.
/// So the host list so far takes the write as its last thing, is closed
/// and kept as a part of its own ([`Part`], with no wait before the part
/// after it), and the title's calls record into a new host list from here
/// on, which takes what the title set so far, as at a wait ([`cut`]). The
/// submission sends the lists in groups, a fence signal behind each list
/// that ends at such a write (`crate::host::Host::submit`), and a queue
/// waiting for the value goes behind that signal.
///
/// With nothing recorded since a part that ended at a write, and no wait
/// between, the write joins that part: nothing lies between the two
/// places. Without a new host list the write stays in the host list it was
/// recorded in and counts when that one has run (said once, counted).
fn end_at_write(this: This, address: u64, what: Written, bytes: usize) {
    use crate::queues::{WRITE_ENDED, WRITE_JOINED, WRITE_NO_LIST, write};
    // SAFETY: the title passes one of our lists; a list is recorded by one
    // thread at a time and is not submitted while it records.
    let list = unsafe { &mut *this.cast_mut().cast::<List>() };
    let Some(current) = list.host.as_ref() else {
        return;
    };
    if list.gate.is_empty()
        && current.untouched()
        && let Some(last) = list.earlier.last()
        && last.host.ends_at_write()
    {
        defer_write_on(&last.host, address, what, bytes);
        write(WRITE_JOINED);
        return;
    }
    defer_write_on(current, address, what, bytes);
    crate::computegate::cut(true, list.kind == 2);
    let Some(fresh) = fresh_list(current.alloc_kind()) else {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(
                "command lists: no host list for the part after a bottom-of-pipe write; it counts when its list has run \
                 (said once)"
            )
        });
        write(WRITE_NO_LIST);
        return;
    };
    fresh.gate.set_bound(list.kind == 2);
    // The title's queries open here go on in the next part.
    let open = crate::query::hand_over(current);
    current.end_at_write();
    current.close();
    static ENDS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if ENDS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 4 {
        tracing::debug!(
            parts = list.earlier.len() + 2,
            address = format_args!("{address:#x}"),
            "command lists: a host list ends at a bottom-of-pipe write a queue may wait for"
        );
    }
    if let Some(done) = list.host.replace(fresh) {
        let waits = std::mem::take(&mut list.gate);
        list.earlier.push(Part { waits, host: done });
    }
    // What the title set so far, on the new host list.
    if let Some(host) = list.host.as_ref() {
        list.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .replay(host);
        replay_shading_rate(host, list.shading_rate);
        crate::query::take_over(host, open);
    }
    write(WRITE_ENDED);
}

/// Whether title list `list` recorded a wait for a memory value: then a
/// submission gives it to its queue part by part ([`detach_parts`]).
fn waits_in(list: &List) -> bool {
    !list.gate.is_empty() || list.earlier.iter().any(|p| !p.waits.is_empty())
}

/// Whether list `this` recorded a wait for a memory value (with waits cut
/// into lists).
pub(crate) fn cut_list(this: This) -> bool {
    if this.is_null() {
        return false;
    }
    // SAFETY: one of our lists, closed and submitted: nothing records
    // into it.
    waits_in(unsafe { &*this.cast::<List>() })
}

/// What a queue is given for submitted lists that were cut at their waits:
/// the waits it stands at, the host lists it runs once they are met, and
/// the order those run in.
pub(crate) type Parts = Vec<(Vec<ValueWait>, Vec<Detached>, Vec<usize>)>;

/// Takes the host sides of the submitted `lists`, part by part ([`cut`]),
/// and leaves each list a closed host list for its next reset, as
/// [`detach`] does. What comes back is in the order the queue runs it: a
/// new entry starts at every part that has waits; host lists without
/// waits join the entry before them. The list's upload memory and draw
/// state (its dynamic descriptor slots) go with its last part, which runs
/// last.
/// shortcut: a list the submission names a second time runs again only if
/// it has no wait and its host lists are in the entry being filled;
/// otherwise the second naming is dropped (logged once).
pub(crate) fn detach_parts(lists: &[This]) -> Parts {
    let mut parts: Parts = vec![(Vec::new(), Vec::new(), Vec::new())];
    // One take of the idle lists for the whole submission ([`Spares`]).
    let mut spares = Spares::take(lists);
    // The lists taken: where its host lists are (entry, places), or none
    // for a list with a wait.
    let mut seen: Vec<(This, Option<(usize, Vec<usize>)>)> = Vec::new();
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some((_, at)) = seen.iter().find(|(t, _)| *t == this) {
            match at {
                Some((entry, places)) if entry + 1 == parts.len() => parts[*entry].2.extend_from_slice(places),
                _ => {
                    static ONCE: std::sync::Once = std::sync::Once::new();
                    ONCE.call_once(|| {
                        tracing::warn!(
                            "command lists: a list named twice by a submission that waits for memory values runs once \
                             (said once)"
                        )
                    });
                }
            }
            continue;
        }
        let Some(fresh) = spares.spare(crate::queues::title_allocator_kind(title_kind(this))) else {
            continue;
        };
        fresh.gate.set_bound(title_kind(this) == 2);
        // SAFETY: one of our lists, closed and submitted: nothing records
        // into it until the title resets it.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        let Some(host) = list.host.replace(fresh) else {
            continue;
        };
        taking(list, list.earlier.first().map_or(&host, |part| &part.host));
        let earlier = std::mem::take(&mut list.earlier);
        let gate = std::mem::take(&mut list.gate);
        let uploads = std::mem::take(&mut *list.uploads.lock().unwrap_or_else(|e| e.into_inner()));
        let state = list.state.lock().unwrap_or_else(|e| e.into_inner()).detach();
        let single = gate.is_empty() && earlier.iter().all(|part| part.waits.is_empty());
        let mut pieces: Vec<(Vec<ValueWait>, Detached)> = earlier
            .into_iter()
            .map(|part| {
                (
                    part.waits,
                    Detached {
                        host: part.host,
                        _uploads: Vec::new(),
                        _state: None,
                    },
                )
            })
            .collect();
        pieces.push((
            gate,
            Detached {
                host,
                _uploads: uploads,
                _state: Some(state),
            },
        ));
        let mut places = Vec::new();
        for (waits, detached) in pieces {
            if !waits.is_empty() {
                parts.push((waits, Vec::new(), Vec::new()));
            }
            let entry = parts.len() - 1;
            let (_, taken, order) = &mut parts[entry];
            let place = taken.len();
            order.push(place);
            taken.push(detached);
            places.push(place);
        }
        seen.push((this, single.then(|| (parts.len() - 1, places))));
    }
    // (The first entry is empty if the first list begins with a wait.)
    parts.retain(|(_, taken, _)| !taken.is_empty());
    parts
}

/// A submission takes `host`, the first host list of title list `list`:
/// it is told what the title's list holds that the host lists do not show
/// ([`crate::host::Repeat`]). A list submitted again with no reset since
/// (the title's setup lists, recorded once) has a host side given back by
/// then, holding nothing (it is not run): what its first submission ran is
/// not run again, but its pipeline syncs are ([`crate::host::Host`]'s
/// submission).
fn taking(list: &List, host: &crate::host::HostList) {
    use std::sync::atomic::Ordering::Relaxed;
    let again = list.taken.swap(true, Relaxed);
    if !again {
        list.worked.store(!host.untouched(), Relaxed);
    }
    host.mark(crate::host::Repeat {
        syncs: list.syncs.load(Relaxed) > 0,
        again,
        worked: again && list.worked.load(Relaxed),
    });
}

/// Takes the host sides of submitted lists without waits for memory values
/// (each once, however often the submission names it) and leaves each list
/// a closed host list for its next reset ([`spare_list`]): what was taken,
/// and which of them run in what order. A list cut at its bottom-of-pipe
/// writes ([`end_at_write`]) gives its parts in order, its upload memory and
/// draw state going with the last.
pub(crate) fn detach(lists: &[This]) -> (Vec<Detached>, Vec<usize>) {
    let _phase = crate::submitzones::enter(crate::submitzones::Place::Detach); // `LARP_SUBMIT_PHASES`
    let mut taken: Vec<Detached> = Vec::new();
    // One take of the idle lists for the whole submission ([`Spares`]).
    let mut spares = Spares::take(lists);
    // The lists taken, with the places of their host lists in `taken`.
    let mut seen: Vec<(This, Vec<usize>)> = Vec::new();
    let mut order = Vec::new();
    for &this in lists {
        if this.is_null() {
            continue;
        }
        if let Some((_, places)) = seen.iter().find(|(t, _)| *t == this) {
            order.extend_from_slice(places);
            continue;
        }
        let Some(fresh) = spares.spare(crate::queues::title_allocator_kind(title_kind(this))) else {
            continue;
        };
        fresh.gate.set_bound(title_kind(this) == 2);
        // SAFETY: one of our lists, closed and submitted: nothing records
        // into it until the title resets it.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        let Some(host) = list.host.replace(fresh) else {
            continue;
        };
        taking(list, list.earlier.first().map_or(&host, |part| &part.host));
        let earlier = std::mem::take(&mut list.earlier);
        let uploads = std::mem::take(&mut *list.uploads.lock().unwrap_or_else(|e| e.into_inner()));
        let state = list.state.lock().unwrap_or_else(|e| e.into_inner()).detach();
        let mut places = Vec::with_capacity(earlier.len() + 1);
        for part in earlier {
            places.push(taken.len());
            taken.push(Detached {
                host: part.host,
                _uploads: Vec::new(),
                _state: None,
            });
        }
        places.push(taken.len());
        taken.push(Detached {
            host,
            _uploads: uploads,
            _state: Some(state),
        });
        order.extend_from_slice(&places);
        seen.push((this, places));
    }
    (taken, order)
}

pub(crate) extern "system" fn create_allocator(
    _: This,
    kind: u32,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    let allocator = Box::new(Allocator {
        object: Object::new(&ALLOCATOR_FUNCTIONS),
        kind,
    });
    object::hand_out(ALLOCATOR, allocator, iid, &ALLOCATOR_IIDS, out)
}

/// Lists start open, as in D3D12.
pub(crate) extern "system" fn create_list(
    _: This,
    _nodes: u32,
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    new_list(kind, allocator, pipeline, iid, out)
}

/// The console's list creation: type, flags, node mask and barrier batch
/// size in a description.
#[repr(C)]
#[derive(Debug)]
pub(crate) struct ListDesc {
    kind: u32,
    flags: u32,
    nodes: u32,
    barrier_batch: u32,
}

pub(crate) extern "system" fn create_list_x(
    _: This,
    desc: *const ListDesc,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    // SAFETY: the title passes a description (null is tolerated).
    let Some(desc) = (unsafe { desc.as_ref() }) else {
        return E_INVALIDARG;
    };
    tracing::debug!(?desc, "command lists: console command list made");
    new_list(desc.kind, allocator, pipeline, iid, out)
}

/// `pipeline` is the list's initial pipeline (null: none), bound until the
/// title sets another, as after a reset.
fn new_list(
    kind: u32,
    allocator: This,
    pipeline: This,
    iid: *const Iid,
    out: *mut This,
) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    tracing::debug!(kind, "command lists: made");
    let lanes = crate::lane::on();
    let list = Box::new(List {
        object: match (crate::device::newer(), lanes) {
            (true, false) => Object::new(&NEWER_LIST_FUNCTIONS),
            (false, false) => Object::new(&LIST_FUNCTIONS),
            (true, true) => Object::new(&LANE_NEWER_LIST_FUNCTIONS),
            (false, true) => Object::new(&LANE_LIST_FUNCTIONS),
        },
        kind,
        put: [0; 5],
        reserved: [0; 64],
        graphics_root_headers: [0; 128],
        compute_root_headers: [0; 128],
        pipeline_shadow: [0; 8],
        newer: [0; 256],
        uploads: Default::default(),
        has_uploads: std::sync::atomic::AtomicBool::new(false),
        host: crate::host::host().and_then(|h| match h.new_list_of(crate::queues::title_allocator_kind(kind)) {
            Ok(mut list) => {
                list.mark_title();
                Some(list)
            }
            Err(e) => {
                tracing::warn!(error = %e, "command lists: no host command list");
                None
            }
        }),
        state: {
            let mut state = crate::draw::State::default();
            state.set_pipeline(pipeline);
            std::sync::Mutex::new(state)
        },
        earlier: Vec::new(),
        gate: Vec::new(),
        taken: std::sync::atomic::AtomicBool::new(false),
        worked: std::sync::atomic::AtomicBool::new(false),
        syncs: std::sync::atomic::AtomicU32::new(0),
        shading_rate: None,
        lane: Default::default(),
        async_pending: std::sync::atomic::AtomicUsize::new(0),
    });
    if let Some(host) = &list.host {
        host.gate.set_bound(kind == 2);
    }
    object::hand_out(LIST, list, iid, &LIST_IIDS, out)
}

extern "system" fn allocator_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    let found = object::is(iid, &ALLOCATOR_IIDS).then_some(this);
    object::answer(ALLOCATOR, iid, found, out)
}
extern "system" fn allocator_release(this: This) -> u32 {
    object::release_boxed::<Allocator>(this)
}
/// Nothing is recorded, so there is nothing to free.
extern "system" fn allocator_reset(_: This) -> HRESULT {
    S_OK
}

extern "system" fn list_query(this: This, iid: *const Iid, out: *mut This) -> HRESULT {
    object::answer(LIST, iid, object::is(iid, &LIST_IIDS).then_some(this), out)
}
extern "system" fn list_release(this: This) -> u32 {
    object::release_boxed::<List>(this)
}
extern "system" fn list_type(this: This) -> u32 {
    // SAFETY: `this` is one of our lists.
    unsafe { (*this.cast::<List>()).kind }
}
extern "system" fn close(this: This) -> HRESULT {
    let _zone = larp_tracy::zone!("list: close");
    let _split = crate::reflex::split::rec(this.cast(), crate::reflex::split::Kind::Close); // `LARP_SUBMIT_SPLIT`
    if let Some(host) = host_list(this) {
        host.close();
    }
    S_OK
}
extern "system" fn reset(this: This, allocator: This, pipeline: This) -> HRESULT {
    if allocator.is_null() {
        return E_INVALIDARG;
    }
    larp_tracy::title_thread_name("title: records lists");
    drop_uploads(this);
    reset_rest(this, allocator, pipeline);
    S_OK
}

/// A reset's first part: clears upload memory of an unsubmitted recording
/// (`allocate_upload`). Stays on the title's thread even with lanes on so
/// subsequent `allocate_upload` calls do not race with a queued reset.
fn drop_uploads(this: This) {
    if this.is_null() {
        return;
    }
    // SAFETY: one of our lists.
    let list = unsafe { &*this.cast::<List>() };
    // A submission's capture on the lane may still take them: it runs
    // before this list's queued reset, and carries them with the commands.
    if list.async_pending.load(std::sync::atomic::Ordering::Acquire) != 0 {
        return;
    }
    if list.has_uploads.swap(false, std::sync::atomic::Ordering::AcqRel) {
        list.uploads.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// A reset's second part, everything besides upload memory: runs on the lane
/// when lanes are active.
extern "system" fn reset_rest(this: This, _allocator: This, pipeline: This) {
    if this.is_null() {
        return;
    }
    let _zone = larp_tracy::zone!("list: reset");
    let _split = crate::reflex::split::rec(this.cast(), crate::reflex::split::Kind::Reset); // `LARP_SUBMIT_SPLIT`
    // The parts of a recording that was cut and never submitted go with it
    // (a submission takes the parts it runs).
    {
        // SAFETY: the title passes one of our lists, and neither records
        // into it nor submits it during its reset.
        let list = unsafe { &mut *this.cast_mut().cast::<List>() };
        list.earlier.clear();
        list.gate.clear();
        // `LARP_COMPUTE_LIST_GATE`: a recording continued on a direct part
        // ([`go_direct`]) and never submitted starts again on a list of
        // its own type.
        let want = crate::queues::title_allocator_kind(list.kind);
        if list.host.as_ref().is_some_and(|h| h.alloc_kind() != want)
            && let Some(spare) = spare_list(want)
        {
            spare.gate.set_bound(list.kind == 2);
            // (Closed and on no allocator: the reset below opens it. The
            // direct part was never submitted and is let go as it is.)
            drop(list.host.replace(spare));
        }
        list.taken.store(false, std::sync::atomic::Ordering::Relaxed);
        list.worked.store(false, std::sync::atomic::Ordering::Relaxed);
        list.syncs.store(0, std::sync::atomic::Ordering::Relaxed);
        list.shading_rate = None;
    }
    with_state_as(this, false, false, |host, state| {
        host.reset();
        crate::cardzones::own(host, crate::cardzones::START);
        state.reset(pipeline);
    });
}

/// A resource barrier as titles pass it: type, flags, then a resource and
/// either a subresource and two states (transition) or a second resource
/// (aliasing). The same layout as the host's.
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct Barrier {
    kind: u32,
    flags: u32,
    first: This,
    second: u64,
    last: u64,
}

/// The barrier on host resources, or `None` if it names a resource the host
/// GPU does not have (buffers so far), or is a transition of a texture:
/// recorded here as the texture barrier it stands for
/// (`crate::barriers::title_transition`).
fn host_barrier(list: &crate::host::HostList, b: &Barrier) -> Option<Barrier> {
    use windows::core::Interface;
    // A title texture's host texture is named by enhanced barriers alone
    // (`crate::barriers`): a legacy barrier that names one names no
    // resource on the host, which is every resource. A texture of the
    // layer's own (an object at a loaded handle) is named as it is.
    let host = |r: This| -> Option<This> {
        let (copy, _) = crate::resource::host_side(r)?;
        Some(if copy.rest().is_some() { copy.texture.as_raw().cast_const().cast() } else { std::ptr::null() })
    };
    match b.kind {
        0 => {
            // A split barrier's first half: its second half transitions.
            const BEGIN_ONLY: u32 = 1;
            if b.flags & BEGIN_ONLY != 0 {
                return None;
            }
            if crate::resource::host_side(b.first).is_some() {
                let (subresource, before) = (b.second as u32, (b.second >> 32) as u32);
                crate::barriers::title_transition(list, b.first as usize, subresource, before, b.last as u32);
            }
            None
        }
        1 => Some(Barrier {
            first: if b.first.is_null() {
                b.first
            } else {
                host(b.first)?
            },
            second: if b.second == 0 {
                0
            } else {
                host(b.second as This)? as u64
            },
            ..*b
        }),
        2 => Some(Barrier {
            first: if b.first.is_null() {
                b.first
            } else {
                // A depth texture's unordered access is its colour twin's
                // (the host gives the depth texture none): the barrier is
                // on the texture shaders write, one of the layer's own.
                match crate::resource::twin_resource(b.first) {
                    Some(twin) => twin.as_raw().cast_const().cast(),
                    None => host(b.first)?,
                }
            },
            ..*b
        }),
        _ => None,
    }
}

/// An unordered access barrier on every resource: earlier shader writes
/// finish before later work reads or writes.
const UAV_BARRIER: Barrier = Barrier {
    kind: 2,
    flags: 0,
    first: std::ptr::null(),
    second: 0,
    last: 0,
};

/// Returns the console's barrier "actions" (none).
extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
    let _zone = larp_tracy::zone_fine!("list: barrier");
    let _split = crate::reflex::split::rec(this.cast(), crate::reflex::split::Kind::Barrier); // `LARP_SUBMIT_SPLIT`
    if let Some(list) = host_list(this)
        && !barriers.is_null()
    {
        // SAFETY: the title passes `count` barriers.
        let barriers = unsafe { std::slice::from_raw_parts(barriers, count as usize) };
        let mut list = list;
        let mut host: Vec<Barrier> = Vec::with_capacity(barriers.len());
        for b in barriers {
            let mut made = host_barrier(list, b);
            // `LARP_COMPUTE_LIST_GATE`: a transition with a depth-plane pass
            // the compute-type list does not take (nothing recorded): again
            // on a direct part.
            if crate::computegate::watching() && crate::computegate::take_ask() {
                let Some((after, again)) = plane_part(this, |l| host_barrier(l, b)) else { return 0 };
                (list, made) = (after, again);
            }
            host.extend(made);
        }
        // Buffers have host copies, not resources the barrier can name:
        // a barrier on one waits for every shader write before it.
        if barriers.iter().any(|b| {
            b.kind != 1 && !b.first.is_null() && crate::resource::buffer_bytes(b.first).is_some()
        }) {
            host.push(UAV_BARRIER);
            #[cfg(feature = "diagnostics")]
            crate::copystat::add(crate::copystat::C::WaitsForBuffers, 1);
        }
        if !host.is_empty() {
            list.noted_barrier();
            #[cfg(feature = "diagnostics")]
            crate::barriers::other_barrier(list);
            use windows::Win32::Graphics::Direct3D12::D3D12_RESOURCE_BARRIER;
            const _: () = assert!(size_of::<Barrier>() == size_of::<D3D12_RESOURCE_BARRIER>());
            // SAFETY: the same layout; borrowed resource pointers, never
            // released through this slice.
            let host = unsafe {
                std::slice::from_raw_parts(
                    host.as_ptr().cast::<D3D12_RESOURCE_BARRIER>(),
                    host.len(),
                )
            };
            // SAFETY: an open list and live resources.
            unsafe { list.list.ResourceBarrier(host) };
        }
    }
    0
}

/// `LARP_COMPUTE_LIST_GATE`: a title barrier call found a depth-plane pass
/// a compute-type list does not take and recorded nothing: the title list
/// `this` goes on on a direct part ([`continue_direct`]), whose host list
/// is returned for the call to be made again. Without one the caller makes
/// it again where it is, the pass left out (counted).
fn plane_part<'a, R>(this: This, again: impl FnOnce(&'a crate::host::HostList) -> R) -> Option<(&'a crate::host::HostList, R)> {
    if continue_direct(this) {
        let list = host_list(this)?;
        return Some((list, again(list)));
    }
    // (Counted by the call made again, which has no direct part to ask for.)
    let list = host_list(this)?;
    Some((list, crate::computegate::without_direct(|| again(list))))
}

/// A command of the title's about to be recorded into the list uses
/// title texture `resource` in a way that needs legacy state `state`
/// (`crate::host::HostList::uses`): nothing for a resource with no host
/// texture.
#[cfg_attr(feature = "diagnostics", track_caller)]
pub(crate) fn uses(list: &crate::host::HostList, resource: This, state: u32) {
    if let Some((copy, _)) = crate::resource::host_side(resource) {
        list.uses(resource, &copy, state);
    }
}

const COPY_DEST: u32 = 0x400;
const COPY_SOURCE: u32 = 0x800;

/// `len` bytes at `offset` of a title buffer, if they are inside it.
fn buffer_range(buffer: This, offset: u64, len: u64) -> Option<*mut u8> {
    let (data, size) = crate::resource::buffer_bytes(buffer)?;
    let end = offset.checked_add(len)?;
    if end > size {
        // (Said for the first few only: a title that does it does it every frame.)
        static SAID: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        if SAID.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 16 {
            tracing::warn!(offset, len, size, "copies: a range reaches outside its buffer (the first 16 are said)");
        }
        return None;
    }
    // SAFETY: inside the buffer, checked above.
    Some(unsafe { data.add(offset as usize) })
}

/// A GPU copy of the title's, `len` bytes from title address `src` to
/// `dst`, of which a side is memory the GPU owns
/// (`crate::regions::owned`), or whose source lies in a buffer object of
/// `crate::bufobj`'s class: recorded where the list stands, on the card,
/// from the source's host copy into the destination's. A side the GPU does
/// not own is handled as a shader's read or write of its copy: the source
/// brought up to date from title memory before the lists, the destination
/// declared written and put back into title memory after the submission. A
/// buffer object's copy holds the object's bytes as they were at the
/// recording (its first use uploads them; `tex_cmd_copy`'s staging buffer
/// is released right after the copy is recorded). False otherwise: the copy
/// is done in title memory at submission, as before.
fn copy_owned(list: &crate::host::HostList, dst: u64, src: u64, len: u64) -> bool {
    let n = len as usize;
    // A buffer object of the class as the destination leaves it first: the
    // copy then finds its mirrored copy.
    crate::bufobj::destination(dst as usize, n);
    // The fed heap (`crate::heapfeed`) as either side: its card buffer holds
    // what the card wrote there, and a copy into it made in title memory
    // would not reach it.
    // A piece (`crate::pieces`) as either side: its bytes are on the card
    // only.
    let owned_side = crate::regions::owned(dst as usize, n)
        || crate::regions::owned(src as usize, n)
        || crate::heapfeed::holds(dst, len)
        || crate::heapfeed::holds(src, len)
        || crate::pieces::holds(dst, len)
        || crate::pieces::holds(src, len);
    if len == 0 || !(owned_side || crate::bufobj::in_one(src as usize, n)) {
        // Partly over a taken buffer (`crate::wcheap`): made in title
        // memory, whose bytes there are not the GPU's (counted).
        if len > 0 && (crate::regions::touches_taken(dst as usize, n) || crate::regions::touches_taken(src as usize, n)) {
            crate::regions::refused(crate::regions::Refused::CopyPart, dst as usize, n);
        }
        return false;
    }
    let (Some(from), Some(to), Some(host)) =
        (crate::shadow::find(src, len), crate::shadow::find(dst, len), crate::host::host())
    else {
        // Only a buffer object's source: done in title memory, which holds
        // its bytes.
        if !owned_side {
            return false;
        }
        crate::regions::refused(crate::regions::Refused::Copy, dst as usize, n);
        return true;
    };
    if from.left(src) < len || to.left(dst) < len {
        if !owned_side {
            return false;
        }
        crate::regions::refused(crate::regions::Refused::Copy, dst as usize, n);
        return true;
    }
    from.refresh(list, src, len, crate::askwhy::Ask::sized(crate::askwhy::Who::CopySource, len));
    to.refresh(list, dst, len, crate::askwhy::Ask::sized(crate::askwhy::Who::CopyDest, len));
    to.gpu_writes(list, dst, len);
    let (at, into) = (from.offset(src), to.offset(dst));
    #[cfg(feature = "diagnostics")]
    if owned_side {
        crate::regions::on_card(dst as usize, src as usize, n);
        list.note_op(|| format!("title copy {src:#x} -> {dst:#x} ({len:#x} bytes) on the card, memory the GPU owns"));
    } else {
        list.note_op(|| format!("title copy {src:#x} -> {dst:#x} ({len:#x} bytes) on the card, from a buffer object's copy"));
    }
    crate::barriers::layerbarriers::copy_before(list, &from.buffer, at, Some(&to.buffer));
    // SAFETY: an open list; the ranges lie in the live buffers (checked
    // above), which the list keeps.
    unsafe {
        if std::sync::Arc::ptr_eq(&from, &to) {
            // One buffer: through one of the list's own.
            use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE};
            let Some(through) = host.uav_buffer(crate::hostmem::Pool::Bind, len) else {
                crate::regions::refused(crate::regions::Refused::Copy, dst as usize, n);
                return true;
            };
            list.list.CopyBufferRegion(&through, 0, &from.buffer, at, len);
            let _t = crate::hostcalls::issue(crate::hostcalls::Call::Barrier);
            list.list.ResourceBarrier(&[crate::host::transition(
                &through,
                D3D12_RESOURCE_STATE_COPY_DEST,
                D3D12_RESOURCE_STATE_COPY_SOURCE,
            )]);
            crate::barriers::layerbarriers::copy_between(list, &through, &from.buffer);
            list.list.CopyBufferRegion(&to.buffer, into, &through, 0, len);
            list.keep(&through);
        } else {
            list.list.CopyBufferRegion(&to.buffer, into, &from.buffer, at, len);
        }
        crate::busacct::card_copy(len); // `LARP_BUS_ACCOUNT`
    }
    crate::barriers::layerbarriers::copy_after(list, &to.buffer, into);
    true
}

/// Buffer to buffer: both are host memory, copied at submission (on the
/// card where a side is memory the GPU owns, [`copy_owned`]).
extern "system" fn copy_buffer_region(
    this: This,
    dst: This,
    dst_offset: u64,
    src: This,
    src_offset: u64,
    len: u64,
) {
    let _zone = larp_tracy::zone_fine!("list: copy buffer region");
    if let Some(list) = host_list(this)
        && let Some(to) = buffer_range(dst, dst_offset, len)
        && let Some(from) = buffer_range(src, src_offset, len)
        && !crate::rt::size_copied(list, to as usize, from as usize, len)
        && !copy_owned(list, to as u64, from as u64, len)
    {
        list.defer_copy(to, from, len as usize, crate::host::StepFrom::CopyRegion);
    }
}

/// Whether one of two resources is a target in a stand-in format and the
/// other is not ([`crate::resource::target_format`]): their texels differ
/// in size, so the host cannot copy between them (logged once).
fn unlike(dst: This, src: This) -> bool {
    let unlike = crate::resource::stands_in(dst) != crate::resource::stands_in(src);
    if unlike {
        static ONCE: std::sync::Once = std::sync::Once::new();
        ONCE.call_once(|| {
            tracing::warn!(?dst, ?src, "copies: a copy between a stand-in target and title-format texels skipped (said once)")
        });
    }
    unlike
}

extern "system" fn copy_resource(this: This, dst: This, src: This) {
    let _zone = larp_tracy::zone_fine!("list: copy resource");
    let Some(list) = host_list(this) else {
        return;
    };
    if let (Some(to), Some(from)) = (
        crate::resource::host_resource(dst),
        crate::resource::host_resource(src),
    ) {
        if unlike(dst, src) {
            return;
        }
        // A source the title fills holds what its statements put there
        // (diagnostics: a use before any, counted).
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(from) {
            crate::texture::used(src);
        }
        uses(list, dst, COPY_DEST);
        uses(list, src, COPY_SOURCE);
        crate::texture::host_written(dst);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("copy resource {src:?} to {dst:?}"));
        // SAFETY: an open list and live textures.
        unsafe { list.list.CopyResource(to, from) };
    } else if let (Some((to, a)), Some((from, b))) = (
        crate::resource::buffer_bytes(dst),
        crate::resource::buffer_bytes(src),
    ) && !copy_owned(list, to as u64, from as u64, a.min(b))
    {
        list.defer_copy(to, from, a.min(b) as usize, crate::host::StepFrom::CopyResource);
    }
}

extern "system" fn copy_resource_x(this: This, dst: This, src: This, _flags: u32) {
    copy_resource(this, dst, src);
}

/// A copy location as titles pass it, laid out as the host's: a resource,
/// then a subresource index (type 0) or a placed footprint (type 1).
#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct CopyLocation {
    resource: This,
    kind: u32,
    footprint: crate::resource::PlacedFootprint,
}

/// Texture to texture on the GPU; buffer to texture through an upload
/// buffer filled at submission. Texture to buffer (read back) is not done
/// yet.
extern "system" fn copy_texture_region(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
) {
    let _zone = larp_tracy::zone_fine!("list: copy texture region");
    use windows::Win32::Graphics::Direct3D12::{D3D12_BOX, D3D12_TEXTURE_COPY_LOCATION};
    use windows::core::Interface;
    const FOOTPRINT: u32 = 1;
    // SAFETY: the title passes both locations (null is tolerated).
    let (Some(list), Some(&dst), Some(&src)) = (host_list(this), unsafe { dst.as_ref() }, unsafe {
        src.as_ref()
    }) else {
        return;
    };
    let Some(to) = crate::resource::host_resource(dst.resource) else {
        // Texture to buffer: a read back. The list copies the texels
        // into a host buffer of ours; once it has run they go to the
        // title's buffer (`HostList::defer_read_back`).
        // The title reads two tiny float targets back every frame (5x1
        // and 1x1 RGBA32F, 80 and 16 bytes: one run), and read a buffer
        // nobody wrote.
        static COUNT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        let made = read_back(list, dst, x, y, z, src, source_box);
        if n <= 16 || n.is_multiple_of(4096) || made.is_err() {
            static REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
            if made.is_err() && REFUSED.fetch_add(1, std::sync::atomic::Ordering::Relaxed) >= 16 {
                return;
            }
            let source = crate::resource::host_resource(src.resource).map(|r| {
                // SAFETY: a live resource.
                let d = unsafe { r.GetDesc() };
                format!("{}x{} f{} mips {}", d.Width, d.Height, d.Format.0, d.MipLevels)
            });
            tracing::debug!(
                copies = n,
                made = ?made,
                source = ?source,
                source_kind = src.kind,
                destination_kind = dst.kind,
                destination_offset = dst.footprint.offset,
                destination_bytes = ?dst.footprint.bytes(),
                "copies: a texture to buffer copy (a read back)"
            );
        }
        return;
    };
    if unlike(dst.resource, src.resource) {
        return;
    }
    let mut from = src;
    let _upload; // keeps the source alive while this call records it
    #[cfg(feature = "diagnostics")]
    let mut read = None;
    if src.kind == FOOTPRINT {
        let (Some(host), Some(bytes)) = (crate::host::host(), src.footprint.bytes()) else {
            return;
        };
        let Some(data) = buffer_range(src.resource, src.footprint.offset, bytes) else {
            return;
        };
        // Memory the GPU owns: from its host copy, on the card.
        let (buffer, offset) = if crate::regions::owned(data as usize, bytes as usize) {
            let Some(placed) = owned_footprint_source(list, host, data as u64, bytes) else {
                return;
            };
            placed
        } else {
            let Some((buffer, staging)) = list.upload(host, bytes) else {
                return;
            };
            // The list owns this mapped D3D12 upload buffer. Wine can report
            // its address as MEM_FREE, so use the host-upload path.
            list.defer_fill(staging, data, bytes as usize, crate::host::StepFrom::FillFootprint);
            (buffer, 0)
        };
        from.resource = buffer.as_raw().cast_const().cast();
        from.footprint.offset = offset;
        #[cfg(feature = "diagnostics")]
        {
            // SAFETY: a live buffer.
            read = Some((unsafe { buffer.GetGPUVirtualAddress() } + offset, bytes));
        }
        _upload = buffer;
    } else {
        let Some(texture) = crate::resource::host_resource(src.resource) else {
            return;
        };
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(texture) {
            crate::texture::used(src.resource);
        }
        uses(list, src.resource, COPY_SOURCE);
        from.resource = texture.as_raw().cast_const().cast();
    }
    uses(list, dst.resource, COPY_DEST);
    crate::texture::host_written(dst.resource);
    let mut to_location = dst;
    to_location.resource = to.as_raw().cast_const().cast();
    let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
    #[cfg(feature = "diagnostics")]
    {
        let text = || {
            // SAFETY: a live texture; the box is the title's or null.
            let (d, b) = unsafe { (to.GetDesc(), host_box.map(|b| *b)) };
            format!(
                "copy to {:?} {}x{} f{} sub/kind {} at {x},{y},{z} from {:?} kind {} footprint {:?} box {b:?}",
                dst.resource,
                d.Width,
                d.Height,
                d.Format.0,
                dst.kind,
                src.resource,
                src.kind,
                (src.kind == FOOTPRINT).then_some(src.footprint)
            )
        };
        match read {
            Some(range) => list.note_read(text, range),
            None => list.note_op(text),
        }
    }
    const _: () = assert!(size_of::<CopyLocation>() == size_of::<D3D12_TEXTURE_COPY_LOCATION>());
    // SAFETY: an open list; both locations in the host's layout, naming
    // live resources; the box is the title's (same layout).
    unsafe {
        list.list.CopyTextureRegion(
            (&raw const to_location).cast(),
            x,
            y,
            z,
            (&raw const from).cast(),
            host_box,
        )
    };
}

/// The buffer and offset a buffer-to-texture copy reads `bytes` of title
/// memory at `data` from, memory the GPU owns: its host copy, where the
/// offset suits a placed footprint (512 bytes); else a buffer of the list's
/// own the bytes are first copied into on the card. `None` (said once) if
/// there is no host copy.
fn owned_footprint_source(
    list: &crate::host::HostList,
    host: &crate::host::Host,
    data: u64,
    bytes: u64,
) -> Option<(windows::Win32::Graphics::Direct3D12::ID3D12Resource, u64)> {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_RESOURCE_STATE_COPY_DEST, D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT,
    };
    let Some(shadow) = crate::shadow::find(data, bytes).filter(|s| s.left(data) >= bytes) else {
        crate::regions::refused(crate::regions::Refused::Copy, data as usize, bytes as usize);
        return None;
    };
    shadow.refresh(list, data, bytes, crate::askwhy::Ask::sized(crate::askwhy::Who::CopySource, bytes));
    #[cfg(feature = "diagnostics")]
    crate::regions::on_card(0, data as usize, bytes as usize);
    let at = shadow.offset(data);
    crate::barriers::layerbarriers::copy_before(list, &shadow.buffer, at, None);
    if at.is_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT)) {
        return Some((shadow.buffer.clone(), at));
    }
    let Some(through) = host.uav_buffer(crate::hostmem::Pool::Bind, bytes) else {
        crate::regions::refused(crate::regions::Refused::Copy, data as usize, bytes as usize);
        return None;
    };
    // SAFETY: an open list; the range lies in the live copy (checked
    // above); `through` is fresh, so in the common state until this copy.
    unsafe {
        list.list.CopyBufferRegion(&through, 0, &shadow.buffer, at, bytes);
        let _t = crate::hostcalls::issue(crate::hostcalls::Call::Barrier);
        list.list.ResourceBarrier(&[crate::host::transition(
            &through,
            D3D12_RESOURCE_STATE_COPY_DEST,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
    }
    list.keep(&through);
    Some((through, 0))
}

/// Records a texture to buffer copy (a read back) of [`copy_texture_region`]
/// into `list`, or says why not.
#[allow(clippy::too_many_arguments)] // the method's own arguments
fn read_back(
    list: &crate::host::HostList,
    dst: CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: CopyLocation,
    source_box: *const [u32; 6],
) -> Result<(), &'static str> {
    use windows::Win32::Graphics::Direct3D12::D3D12_BOX;
    use windows::core::Interface;
    const FOOTPRINT: u32 = 1;
    if dst.kind != FOOTPRINT || src.kind == FOOTPRINT {
        return Err("not a texture subresource into a placed footprint");
    }
    if (x, y, z) != (0, 0, 0) {
        return Err("a destination corner other than the footprint's");
    }
    let host = crate::host::host().ok_or("no host")?;
    let (footprint, [size, row, rows, pitch]) = dst.footprint.host_rows().ok_or("an unknown format")?;
    // The title's buffer holds every row at its own pitch.
    let bytes = pitch * (rows - 1) + row;
    let data = buffer_range(dst.resource, dst.footprint.offset, bytes).ok_or("a destination outside its buffer")?;
    // A buffer object of `crate::bufobj`'s class there leaves it: the texels
    // go to title memory.
    crate::bufobj::destination(data as usize, bytes as usize);
    let texture = crate::resource::host_resource(src.resource).ok_or("no host texture")?;
    // Memory the GPU owns: straight into its host copy, on the card, where
    // the title's rows are pitched as the host's and the offset suits a
    // placed footprint; else not made (said once).
    let owned = if crate::regions::owned(data as usize, bytes as usize) {
        use windows::Win32::Graphics::Direct3D12::D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT;
        let mut title = dst.footprint;
        title.offset = 0;
        let copy = crate::shadow::find(data as u64, bytes).filter(|s| s.left(data as u64) >= bytes);
        let Some(copy) = copy.filter(|c| {
            title == footprint && c.offset(data as u64).is_multiple_of(u64::from(D3D12_TEXTURE_DATA_PLACEMENT_ALIGNMENT))
        }) else {
            crate::regions::refused(crate::regions::Refused::ReadBack, data as usize, bytes as usize);
            return Err("into memory the GPU owns, with rows or an offset the host cannot copy to");
        };
        copy.refresh(list, data as u64, bytes, crate::askwhy::Ask::sized(crate::askwhy::Who::CopyDest, bytes as u64));
        copy.gpu_writes(list, data as u64, bytes);
        #[cfg(feature = "diagnostics")]
        crate::regions::on_card(data as usize, 0, bytes as usize);
        title.offset = copy.offset(data as u64);
        Some((copy.buffer.clone(), title))
    } else {
        None
    };
    if let Some((buffer, placed)) = owned {
        #[cfg(feature = "diagnostics")]
        if crate::texture::title_written(texture) {
            crate::texture::used(src.resource);
        }
        uses(list, src.resource, COPY_SOURCE);
        let mut from = src;
        from.resource = texture.as_raw().cast_const().cast();
        let mut to = dst;
        to.resource = buffer.as_raw().cast_const().cast();
        to.footprint = placed;
        let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
        crate::barriers::layerbarriers::copy_before_dest(list, &buffer, placed.offset);
        // SAFETY: an open list; both locations in the host's layout, naming
        // a live texture and the live host copy, which the list keeps; the
        // footprint lies in the copy (checked above); the box is the
        // title's.
        unsafe {
            list.list
                .CopyTextureRegion((&raw const to).cast(), 0, 0, 0, (&raw const from).cast(), host_box)
        };
        crate::barriers::layerbarriers::copy_after(list, &buffer, placed.offset);
        return Ok(());
    }
    let buffer = host.read_back_buffer(crate::hostmem::Pool::ReadBack, size).ok_or("no read-back buffer")?;
    #[cfg(feature = "diagnostics")]
    if crate::texture::title_written(texture) {
        crate::texture::used(src.resource);
    }
    uses(list, src.resource, COPY_SOURCE);
    let mut from = src;
    from.resource = texture.as_raw().cast_const().cast();
    let mut to = dst;
    to.resource = buffer.as_raw().cast_const().cast();
    to.footprint = footprint;
    let host_box = (!source_box.is_null()).then(|| source_box.cast::<D3D12_BOX>());
    #[cfg(feature = "diagnostics")]
    list.note_op(|| {
        format!(
            "read back of {:?} sub {} into buffer {:?}+{:#x}: {rows} rows of {row} bytes",
            src.resource, src.footprint.offset as u32, dst.resource, dst.footprint.offset
        )
    });
    // SAFETY: an open list; both locations in the host's layout (asserted
    // in `copy_texture_region`), naming a live texture and our buffer, which
    // the list keeps until it is reset; the box is the title's.
    unsafe {
        list.list
            .CopyTextureRegion((&raw const to).cast(), 0, 0, 0, (&raw const from).cast(), host_box)
    };
    list.defer_read_back(buffer, data, [row as usize, rows as usize, pitch as usize]);
    Ok(())
}

/// The title's copy of a readback item's level, where it states it
/// (`gctx_copy_from_texture_memory_q`, `crate::copyback::buffers`
/// `item_copy`): subresource `subresource` of title texture `resource` into
/// the item's block `buffer` at `footprint`, recorded in title list `this`
/// where it stands, as a read back of [`copy_texture_region`]'s.
/// False if there is no list or host copy.
pub(crate) fn copy_into_block(
    this: This,
    resource: This,
    subresource: u32,
    buffer: &windows::Win32::Graphics::Direct3D12::ID3D12Resource,
    footprint: windows::Win32::Graphics::Direct3D12::D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
) -> bool {
    use windows::Win32::Graphics::Direct3D12::*;
    let (Some(list), Some(texture)) = (host_list(this), crate::resource::host_resource(resource)) else {
        return false;
    };
    #[cfg(feature = "diagnostics")]
    if crate::texture::title_written(texture) {
        crate::texture::used(resource);
    }
    uses(list, resource, COPY_SOURCE);
    #[cfg(feature = "diagnostics")]
    list.note_op(|| format!("copy of {resource:?} sub {subresource} into a readback item's block"));
    // SAFETY: an open list; a live texture and our buffer, which the list
    // keeps until it is reset; the footprint lies in the buffer.
    unsafe {
        let to = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(buffer),
            Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: footprint },
        };
        let from = D3D12_TEXTURE_COPY_LOCATION {
            pResource: std::mem::transmute_copy(texture),
            Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
            Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: subresource },
        };
        list.list.CopyTextureRegion(&to, 0, 0, 0, &from, None);
    }
    list.keep(buffer);
    true
}

#[allow(clippy::too_many_arguments)] // the method's own arguments
extern "system" fn copy_texture_region_x(
    this: This,
    dst: *const CopyLocation,
    x: u32,
    y: u32,
    z: u32,
    src: *const CopyLocation,
    source_box: *const [u32; 6],
    _flags: u32,
) {
    copy_texture_region(this, dst, x, y, z, src, source_box);
}

extern "system" fn resolve(
    this: This,
    dst: This,
    dst_sub: u32,
    src: This,
    src_sub: u32,
    format: u32,
) {
    let _zone = larp_tracy::zone_fine!("list: resolve");
    if !go_direct(this, crate::computegate::Class::Resolve) {
        return;
    }
    if let Some(list) = host_list(this)
        && let (Some(to), Some(from)) = (
            crate::resource::host_resource(dst),
            crate::resource::host_resource(src),
        )
    {
        use windows::Win32::Foundation::RECT;
        use windows::Win32::Graphics::Direct3D12::{
            D3D12_RESOLVE_MODE_AVERAGE, ID3D12GraphicsCommandList1,
        };
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT;
        use windows::core::Interface;
        const RESOLVE_DEST: u32 = 0x1000;
        const RESOLVE_SOURCE: u32 = 0x2000;
        if unlike(dst, src) {
            return;
        }
        uses(list, dst, RESOLVE_DEST);
        uses(list, src, RESOLVE_SOURCE);
        crate::texture::host_written(dst);
        #[cfg(feature = "diagnostics")]
        list.note_op(|| format!("resolve {src:?} to {dst:?} format {format}"));
        // SAFETY: an open list and live textures; the region is inside both.
        unsafe {
            let (a, b) = (to.GetDesc(), from.GetDesc());
            let format = if crate::resource::stands_in(dst) { a.Format } else { DXGI_FORMAT(format as i32) };
            if (a.Width, a.Height) == (b.Width, b.Height) {
                list.list
                    .ResolveSubresource(to, dst_sub, from, src_sub, format);
            } else {
                // The console clips a larger source to the destination.
                let rect = RECT {
                    left: 0,
                    top: 0,
                    right: a.Width.min(b.Width) as i32,
                    bottom: a.Height.min(b.Height) as i32,
                };
                if crate::draw::fast_stage_on() {
                    list.list7.ResolveSubresourceRegion(
                        to,
                        dst_sub,
                        0,
                        0,
                        from,
                        src_sub,
                        Some(&rect),
                        format,
                        D3D12_RESOLVE_MODE_AVERAGE,
                    );
                } else if let Ok(list1) = list.list.cast::<ID3D12GraphicsCommandList1>() {
                    list1.ResolveSubresourceRegion(
                        to,
                        dst_sub,
                        0,
                        0,
                        from,
                        src_sub,
                        Some(&rect),
                        format,
                        D3D12_RESOLVE_MODE_AVERAGE,
                    );
                }
            }
        }
    }
}

#[repr(C)]
pub(crate) struct Rect {
    left: i32,
    top: i32,
    right: i32,
    bottom: i32,
}

extern "system" fn clear_rtv(
    this: This,
    handle: u64,
    color: *const [f32; 4],
    count: u32,
    rects: *const Rect,
) {
    let _zone = larp_tracy::zone_fine!("list: clear");
    if !go_direct(this, crate::computegate::Class::Clear) {
        return;
    }
    let (Some(list), Some(record)) = (host_list(this), crate::descriptor::rtv_record(handle))
    else {
        return;
    };
    let (Some(texture), Some(host)) = (
        crate::resource::host_resource(record.resource),
        crate::host::host(),
    ) else {
        return;
    };
    // SAFETY: the title passes four floats (null is tolerated).
    let Some(color) = (unsafe { color.as_ref() }) else {
        return;
    };
    let rects = (count > 0 && !rects.is_null()).then(|| {
        // SAFETY: the title passes `count` rectangles, laid out as the host's.
        unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
    });
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        format!(
            "clear colour of {:#x} {}x{} f{} to {color:?}, {count} rectangles",
            record.resource as usize, d.Width, d.Height, d.Format.0
        )
    });
    #[cfg(feature = "diagnostics")]
    crate::passrec::clear(list, record.resource as usize, || format!("colour to {color:?}, {count} rectangles"));
    const RENDER_TARGET: u32 = 0x4;
    let rtv = host.rtv(0, Some(texture), record.desc().as_ref());
    // SAFETY: an open list, a fresh view of a live texture.
    unsafe {
        uses(list, record.resource, RENDER_TARGET);
        list.list.ClearRenderTargetView(rtv, color, rects);
    }
}

/// `ClearDepthStencilView(handle, flags, depth, stencil, count, rects)`;
/// flags: 1 depth, 2 stencil.
extern "system" fn clear_dsv(
    this: This,
    handle: u64,
    flags: u32,
    depth: f32,
    stencil: u8,
    count: u32,
    rects: *const Rect,
) {
    let _zone = larp_tracy::zone_fine!("list: clear");
    use windows::Win32::Graphics::Direct3D12::D3D12_CLEAR_FLAGS;
    if !go_direct(this, crate::computegate::Class::Clear) {
        return;
    }
    let (Some(list), Some(record)) = (host_list(this), crate::descriptor::dsv_record(handle))
    else {
        return;
    };
    let (Some(texture), Some(host)) = (
        crate::resource::host_resource(record.resource),
        crate::host::host(),
    ) else {
        return;
    };
    let rects = (count > 0 && !rects.is_null()).then(|| {
        // SAFETY: the title passes `count` rectangles, laid out as the host's.
        unsafe { std::slice::from_raw_parts(rects.cast(), count as usize) }
    });
    #[cfg(feature = "diagnostics")]
    crate::capture::op(std::ptr::from_ref(list) as usize, || {
        // SAFETY: a live resource.
        let d = unsafe { texture.GetDesc() };
        format!(
            "clear depth of {:#x} {}x{} f{} flags {flags:#x} to {depth} stencil {stencil}, {count} rectangles",
            record.resource as usize, d.Width, d.Height, d.Format.0
        )
    });
    #[cfg(feature = "diagnostics")]
    crate::passrec::clear(list, record.resource as usize, || {
        format!("depth flags {flags:#x} to {depth} stencil {stencil}, {count} rectangles")
    });
    const DEPTH_WRITE: u32 = 0x10;
    uses(list, record.resource, DEPTH_WRITE);
    if crate::resource::depth_and_unordered(record.resource) {
        crate::resource::DEPTH_UNORDERED[2].fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    let dsv = host.dsv(texture, record.depth_desc().as_ref());
    // SAFETY: an open list, a fresh view of a live texture.
    unsafe {
        list.list
            .ClearDepthStencilView(dsv, D3D12_CLEAR_FLAGS(flags as i32 & 3), depth, stencil, rects)
    };
}

/// `CopyMemoryToMemoryX(destination, source, size, flags)`: GPU addresses
/// are title memory, copied at submission like buffer copies (if mapped).
extern "system" fn copy_memory(this: This, dst: u64, src: u64, len: u64, _flags: u32) {
    let _zone = larp_tracy::zone_fine!("list: copy memory");
    if let Some(list) = host_list(this)
        && dst != 0
        && src != 0
        && !copy_owned(list, dst, src, len)
    {
        let len = len as usize;
        list.defer(move || {
            if crate::texture::committed(src as *const u8, len)
                && crate::texture::committed(dst as *const u8, len)
            {
                // SAFETY: both ranges are committed title memory.
                unsafe { std::ptr::copy(src as *const u8, dst as *mut u8, len) };
            }
        });
    }
}

/// `DriverHintX(feature, value)`: no hints for the host.
extern "system" fn driver_hint(_: This, _feature: u64, _value: u64) -> u64 {
    0
}

/// `DispatchX` calls since the last report line, by the value of their
/// flags.
#[cfg(feature = "diagnostics")]
static DISPATCH_X: std::sync::Mutex<std::collections::BTreeMap<u32, u64>> =
    std::sync::Mutex::new(std::collections::BTreeMap::new());

/// Of the `DispatchX` calls with [`USE_THREAD_DIMENSIONS`] that reached the
/// host since the last report line: the threads they asked for and the
/// groups dispatched for them.
#[cfg(feature = "diagnostics")]
static DISPATCH_X_RUN: [std::sync::atomic::AtomicU64; 2] = [const { std::sync::atomic::AtomicU64::new(0) }; 2];

/// A `DispatchX` call with [`USE_THREAD_DIMENSIONS`] goes to the host: the
/// threads it asked for and the groups dispatched for it.
#[cfg(feature = "diagnostics")]
pub(crate) fn note_dispatch_x(threads: u64, groups: u64) {
    DISPATCH_X_RUN[0].fetch_add(threads, std::sync::atomic::Ordering::Relaxed);
    DISPATCH_X_RUN[1].fetch_add(groups, std::sync::atomic::Ordering::Relaxed);
}

/// The report's line of `DispatchX` calls by flags.
#[cfg(feature = "diagnostics")]
pub(crate) fn dispatch_x_line(frames: f64) {
    let by = std::mem::take(&mut *DISPATCH_X.lock().unwrap_or_else(|e| e.into_inner()));
    let by: Vec<String> = by.iter().map(|(flags, n)| format!("{flags:#x}: {:.1}", *n as f64 / frames)).collect();
    let [threads, groups] =
        [0, 1].map(|k| DISPATCH_X_RUN[k].swap(0, std::sync::atomic::Ordering::Relaxed) as f64 / frames);
    tracing::debug!(
        "  DispatchX calls per frame by their flags: [{}]; those with bit 5 (x y z count threads) that ran asked for \
         {threads:.1} threads and {groups:.1} groups were dispatched (each count divided by the program's group size, \
         rounded up)",
        by.join(", ")
    );
}

/// `COMPUTE_DISPATCH_INITIATOR.USE_THREAD_DIMENSIONS` in `DispatchX`'s
/// flags: x, y and z count threads, not thread groups; such a dispatch
/// runs the groups that hold the threads it counts.
const USE_THREAD_DIMENSIONS: u32 = 1 << 5;

/// `DispatchX(x, y, z, flags)`: a dispatch with the hardware's
/// `COMPUTE_DISPATCH_INITIATOR` bits in `flags` (the ray-tracing builder
/// dispatches this way). Of them [`USE_THREAD_DIMENSIONS`] is followed;
/// bit 15, waves of 32 lanes, is the program's own.
extern "system" fn dispatch_x(this: This, x: u32, y: u32, z: u32, flags: u32) {
    let _zone = larp_tracy::zone_fine!("list: dispatch");
    #[cfg(feature = "diagnostics")]
    {
        *DISPATCH_X.lock().unwrap_or_else(|e| e.into_inner()).entry(flags).or_default() += 1;
    }
    state::dispatch_x(this, x, y, z, flags & USE_THREAD_DIMENSIONS != 0);
}

/// `BeginQuery(heap, type, index)`: an occlusion query runs on the host
/// (`crate::query`).
extern "system" fn begin_query(this: This, heap: This, kind: u32, index: u32) {
    if occlusion(kind) && !go_direct(this, crate::computegate::Class::OcclusionQuery) {
        return;
    }
    if let Some(host) = host_list(this) {
        crate::query::begin(host, heap, kind, index);
    }
}

/// `EndQuery(heap, type, index)`, likewise.
extern "system" fn end_query(this: This, heap: This, kind: u32, index: u32) {
    if occlusion(kind) && !go_direct(this, crate::computegate::Class::OcclusionQuery) {
        return;
    }
    if let Some(host) = host_list(this) {
        crate::query::end(host, heap, kind, index);
    }
}

/// An occlusion query's type (occlusion or binary occlusion): graphics-only.
fn occlusion(kind: u32) -> bool {
    kind == crate::query::OCCLUSION || kind == crate::query::BINARY_OCCLUSION
}

/// `ResolveQueryData(heap, type, first, count, buffer, offset)`: writes
/// each query's result into the buffer once the list has run. Occlusion
/// counts (0) of an occlusion heap are the answers the host counted
/// (`crate::query`), each as it is when this list has run: the lists that
/// counted them ran before it. Otherwise timestamps (type 2) are the GPU
/// clock then; occlusion counts of a heap the layer does not answer say a
/// million samples passed and binary occlusion (1) visible, so nothing is
/// culled by a query.
/// shortcut: timestamps, binary occlusion and pipeline statistics are not
/// run on the host GPU; their results are plausible values, not measured
/// ones (time spans come out as the submission's length). The title
/// resolves none of them.
extern "system" fn resolve_queries(
    this: This,
    heap: This,
    kind: u32,
    first: u32,
    count: u32,
    buffer: This,
    offset: u64,
) {
    let _zone = larp_tracy::zone_fine!("list: resolve queries");
    use crate::query::{BINARY_OCCLUSION as BINARY, OCCLUSION, PIPELINE_STATISTICS, TIMESTAMP};
    let Some((data, size)) = crate::resource::buffer_bytes(buffer) else {
        return;
    };
    if let Some((answers, at)) = crate::query::resolved(heap, kind, first, count) {
        if offset + at.len() as u64 * 8 > size {
            return;
        }
        if let Some(list) = host_list(this) {
            list.queries().hold(answers);
        }
        for (i, &from) in at.iter().enumerate() {
            // SAFETY: inside the buffer, checked above.
            let to = unsafe { data.add((offset + i as u64 * 8) as usize) };
            defer_write(this, to as u64, Written::Answer(from), 8);
        }
        return;
    }
    let (what, bytes) = match kind {
        OCCLUSION => (Written::Value(1 << 20), 8),
        BINARY => (Written::Value(1), 8),
        TIMESTAMP => (Written::GpuTimestamp, 8),
        PIPELINE_STATISTICS => (Written::Value(0), 88),
        _ => (Written::Value(0), 16),
    };
    if offset + u64::from(count) * bytes > size {
        return;
    }
    for i in 0..u64::from(count) {
        // Wider results are written as 8-byte pieces.
        for piece in 0..bytes / 8 {
            // SAFETY: inside the buffer, checked above.
            let at = unsafe { data.add((offset + i * bytes + piece * 8) as usize) };
            let what = if piece == 0 { what } else { Written::Value(0) };
            defer_write(this, at as u64, what, 8);
        }
    }
}

/// IUnknown 3, object 4, device child 1, allocator 2.
static ALLOCATOR_FUNCTIONS: Table<24> = {
    let mut f = object::d3d12_object(object::missing_table::<ALLOCATOR, 24>());
    f[0] = allocator_query as *const ();
    f[2] = allocator_release as *const ();
    f[7] = object::parent_device as *const (); // 0x38
    f[8] = allocator_reset as *const (); // 0x40
    f[9] = object::ignore as *const (); // 0x48 allocation callback
    Table(f)
};

extern "system" fn set_pipeline(this: This, pipeline: This) {
    let _zone = larp_tracy::zone_fine!("list: set pipeline");
    crate::pipeline::bound(pipeline);
    with_state_lazy(this, |_, state| state.set_pipeline(pipeline));
}

/// Pipeline syncs `(flags, control, address, size)`: the cache
/// write-back or invalidate (vt+0x418 on newer lists) and the wait for
/// earlier work (vt+0x420) of the title's setup lists, and one cache action
/// a list after a texture is created.
/// The title orders no shader write before a read with a sync (it
/// uses barriers). The cache action records nothing (the host's barriers
/// make memory visible).
extern "system" fn sync_cache(this: This, flags: u32, control: u32, _address: u64, _size: u64) {
    #[cfg(feature = "diagnostics")]
    if let Some(list) = host_list(this) {
        crate::barriers::sync_seen(list, true, flags, control, "nothing recorded");
    }
    let _ = (this, flags, control);
}

/// The wait for earlier work of the pipeline syncs ([`sync_cache`]): a
/// global barrier ALL / COMMON to ALL / COMMON (`crate::barriers::sync_wait`).
extern "system" fn sync_wait(this: This, flags: u32, control: u32, _address: u64, _size: u64) {
    if !this.is_null() {
        // SAFETY: the title passes one of our lists.
        unsafe { &*this.cast::<List>() }.syncs.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
    if let Some(list) = host_list(this) {
        #[cfg(feature = "diagnostics")]
        crate::barriers::sync_seen(list, false, flags, control, "a pipeline-scoped or full global barrier by LARP_SCOPED_SYNC");
        crate::barriers::sync_wait(list, flags, control);
        #[cfg(feature = "diagnostics")]
        crate::barriers::title_ordered_indirect(list);
    }
    let _ = (this, flags, control);
}

/// Reset with console flags `(allocator, pipeline, flags)`; the flags only
/// tune the console's command memory.
extern "system" fn reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
    reset(this, allocator, pipeline)
}

/// Newer lists' 0x4a0 `(size, alignment) -> pointer`: memory the list
/// owns until it is reset, which the CPU writes and the GPU reads at the
/// same address; null on failure. The title's BVH builder puts
/// its instance descriptions and its per-geometry records there and binds
/// them as root views (and wrote through our old `E_NOTIMPL` as a
/// pointer). The block is ours, from our heap: the list's state is told
/// its range, and a root view bound inside it takes the block's bytes
/// (`crate::draw::State::upload_block`).
extern "system" fn allocate_upload(this: This, size: u32, alignment: u32) -> *mut u8 {
    let _zone = larp_tracy::zone_fine!("list: allocate upload");
    // (both 32 bits wide: the upper halves of their registers are not the title's)
    let (size, align) = (u64::from(size), (alignment as usize).max(16));
    let Some(len) = usize::try_from(size).ok().and_then(|s| s.checked_add(align)) else {
        return std::ptr::null_mut();
    };
    if this.is_null() || !align.is_power_of_two() {
        return std::ptr::null_mut();
    }
    let mut block = vec![0u8; len];
    let start = block.as_mut_ptr();
    // SAFETY: the offset is below `align`, so `size` bytes fit after it.
    let at = unsafe { start.add(start.align_offset(align)) };
    // SAFETY: the title passes one of our lists.
    let list = unsafe { &*this.cast::<List>() };
    // Moving the vector keeps its heap block where it is.
    list.uploads.lock().unwrap_or_else(|e| e.into_inner()).push(block);
    list.has_uploads.store(true, std::sync::atomic::Ordering::Release);
    if in_lanes(this) {
        // The block is the title's at once; the state is told in the calls' order.
        thunks::upload_block(this, at as u64, size);
    } else {
        with_state_lazy(this, |_, s| s.upload_block(at as u64, size));
    }
    at
}

/// Draw state the host has no use for (root signatures: ours come with
/// the pipeline; depth order and shading rate hints): any arguments,
/// nothing returned.
extern "system" fn ignored_state(_: This) {}

static VRS_CALLS: [std::sync::atomic::AtomicU64; 2] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 2];
static VRS_RATES: [std::sync::atomic::AtomicU64; 8] =
    [const { std::sync::atomic::AtomicU64::new(0) }; 8];

fn parse_vrs_env(value: Option<&str>) -> bool {
    !value.is_some_and(|v| v.trim() == "0" || v.trim().eq_ignore_ascii_case("off"))
}

fn vrs_enabled() -> bool {
    static ENABLED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *ENABLED.get_or_init(|| parse_vrs_env(std::env::var("LARP_VRS").ok().as_deref()))
}

fn rate_index(rate: u32) -> usize {
    match rate {
        0 => 0, 1 => 1, 4 => 2, 5 => 3, 6 => 4, 9 => 5, 10 => 6, _ => 7,
    }
}

fn valid_rate(rate: u32, additional: bool) -> Option<u32> {
    match rate {
        0 | 1 | 4 | 5 => Some(rate),
        6 | 9 | 10 => Some(if additional { rate } else { 5 }),
        _ => None,
    }
}

fn valid_combiners(combiners: [u32; 2], tier: u32) -> Option<[u32; 2]> {
    if combiners.iter().all(|&c| c <= 4 && (tier >= 2 || c == 0)) {
        Some(combiners)
    } else {
        None
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ShadingRate {
    rate: u32,
    combiners: Option<[u32; 2]>,
}

fn default_shading_rate(state: Option<ShadingRate>) -> bool {
    state.is_none_or(|s| s.rate == 0 && matches!(s.combiners, None | Some([0, 0])))
}

fn replay_shading_rate(list: &crate::host::HostList, state: Option<ShadingRate>) {
    use windows::Win32::Graphics::Direct3D12::{
        D3D12_SHADING_RATE, D3D12_SHADING_RATE_COMBINER, ID3D12GraphicsCommandList5,
    };
    use windows::core::Interface;

    let Some(state) = state.filter(|_| !list.compute_typed()) else { return };
    let values = state.combiners
        .map(|v| [D3D12_SHADING_RATE_COMBINER(v[0] as i32), D3D12_SHADING_RATE_COMBINER(v[1] as i32)]);
    if let Ok(list5) = list.list.cast::<ID3D12GraphicsCommandList5>() {
        // SAFETY: this is an open direct list and the arguments were validated.
        unsafe {
            list5.RSSetShadingRate(D3D12_SHADING_RATE(state.rate as i32), values.as_ref().map(|v| v.as_ptr()))
        };
    }
}

fn report_vrs_calls() {
    use std::sync::atomic::Ordering::Relaxed;
    tracing::info!(
        shading_rate = VRS_CALLS[0].load(Relaxed),
        shading_rate_image = VRS_CALLS[1].load(Relaxed),
        rate_1x1 = VRS_RATES[0].load(Relaxed),
        rate_1x2 = VRS_RATES[1].load(Relaxed),
        rate_2x1 = VRS_RATES[2].load(Relaxed),
        rate_2x2 = VRS_RATES[3].load(Relaxed),
        rate_2x4 = VRS_RATES[4].load(Relaxed),
        rate_4x2 = VRS_RATES[5].load(Relaxed),
        rate_4x4 = VRS_RATES[6].load(Relaxed),
        rate_other = VRS_RATES[7].load(Relaxed),
        "variable shading rate calls"
    );
}

fn count_vrs_call(kind: usize) {
    use std::sync::atomic::Ordering::Relaxed;
    static REPORT: std::sync::Once = std::sync::Once::new();
    REPORT.call_once(|| {
        if let Some(host) = crate::host::host() {
            host.vrs_tier();
        }
        crate::stall::on_exit(report_vrs_calls);
        if let Err(e) = std::thread::Builder::new().name("larp-vrs-report".into()).spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(5));
            report_vrs_calls();
        }) {
            tracing::warn!(error = %e, "variable shading rate: no periodic report thread");
        }
    });
    VRS_CALLS[kind].fetch_add(1, Relaxed);
}

extern "system" fn set_shading_rate(this: This, rate: u32, combiners: *const u32) {
    use std::sync::atomic::Ordering::Relaxed;

    count_vrs_call(0);
    VRS_RATES[rate_index(rate)].fetch_add(1, Relaxed);
    if !vrs_enabled() {
        return;
    }
    let Some(host) = crate::host::host() else { return };
    let (tier, additional) = host.vrs_caps();
    let Some(rate) = valid_rate(rate, additional).filter(|_| tier >= 1) else { return };
    // SAFETY: the title passes one of our lists, recorded by one thread at a time.
    let Some(list) = (unsafe { this.cast_mut().cast::<List>().as_mut() }) else { return };
    let Some(host_list) = list.host.as_ref().filter(|l| !l.compute_typed()) else { return };
    let values = if combiners.is_null() {
        None
    } else {
        // SAFETY: the title passes a pair of combiners for this call.
        let values = unsafe { [combiners.read_unaligned(), combiners.add(1).read_unaligned()] };
        valid_combiners(values, tier)
    };
    let new = Some(ShadingRate { rate, combiners: values });
    if default_shading_rate(new) && default_shading_rate(list.shading_rate) {
        return;
    }
    list.shading_rate = new;
    replay_shading_rate(host_list, list.shading_rate);
}

extern "system" fn ignored_shading_rate_image(_: This) {
    count_vrs_call(1);
}

#[cfg(test)]
mod spare_tests {
    use super::{pop_batch, spare_kinds};

    /// (kind, bytes, tag)
    type E = (usize, u64, u32);

    fn pop(items: &mut Vec<E>, bytes: &mut u64, kinds: &[usize]) -> Vec<Option<E>> {
        pop_batch(items, bytes, kinds, |e| e.0, |e| e.1)
    }

    #[test]
    fn a_batch_takes_what_one_take_each_would_and_keeps_the_bytes() {
        let make = || (vec![(0, 10, 1), (1, 20, 2), (0, 30, 3), (1, 40, 4)], 100u64);
        let kinds = [1, 0, 0, 0, 1, 1];
        let (mut batch, mut batch_bytes) = make();
        let got = pop(&mut batch, &mut batch_bytes, &kinds);
        // One at a time, as `idle_list` does.
        let (mut one, mut one_bytes) = make();
        let alone: Vec<Option<E>> = kinds.iter().map(|k| pop(&mut one, &mut one_bytes, &[*k]).remove(0)).collect();
        assert_eq!(got, alone);
        assert_eq!((batch, batch_bytes), (one, one_bytes));
        // Of a kind with none left: nothing. The last of a kind first.
        assert_eq!(got[0], Some((1, 40, 4)));
        assert_eq!(got[1], Some((0, 30, 3)));
        assert_eq!(got[3], None);
        assert_eq!(got[5], None);
        assert_eq!(batch_bytes, 0);
    }

    #[test]
    fn a_batch_of_no_lists_takes_nothing() {
        let mut items: Vec<E> = vec![(0, 5, 1)];
        let mut bytes = 5;
        assert!(pop(&mut items, &mut bytes, &[]).is_empty());
        assert_eq!((items.len(), bytes), (1, 5));
        assert!(spare_kinds(&[]).is_empty());
        assert!(spare_kinds(&[std::ptr::null_mut()]).is_empty());
    }
}

#[cfg(test)]
mod vrs_tests {
    use super::{default_shading_rate, parse_vrs_env, rate_index, valid_combiners, valid_rate, ShadingRate};

    #[test]
    fn default_rate_requires_passthrough_combiners() {
        assert!(default_shading_rate(None));
        assert!(default_shading_rate(Some(ShadingRate { rate: 0, combiners: None })));
        assert!(default_shading_rate(Some(ShadingRate { rate: 0, combiners: Some([0, 0]) })));
        assert!(!default_shading_rate(Some(ShadingRate { rate: 0, combiners: Some([1, 0]) })));
        assert!(!default_shading_rate(Some(ShadingRate { rate: 5, combiners: None })));
    }

    #[test]
    fn vrs_switch() {
        assert!(parse_vrs_env(None));
        assert!(parse_vrs_env(Some("1")));
        assert!(!parse_vrs_env(Some("0")));
        assert!(!parse_vrs_env(Some(" OFF ")));
    }

    #[test]
    fn rates_and_combiners() {
        for (i, rate) in [0, 1, 4, 5, 6, 9, 10].into_iter().enumerate() {
            assert_eq!(rate_index(rate), i);
            assert_eq!(valid_rate(rate, true), Some(rate));
            assert_eq!(valid_rate(rate, false), Some(if rate > 5 { 5 } else { rate }));
        }
        assert_eq!(rate_index(2), 7);
        assert_eq!(valid_rate(2, true), None);
        assert_eq!(valid_combiners([0, 0], 1), Some([0, 0]));
        assert_eq!(valid_combiners([0, 1], 1), None);
        assert_eq!(valid_combiners([3, 4], 2), Some([3, 4]));
        assert_eq!(valid_combiners([5, 0], 2), None);
    }
}

/// The title's draw state (decision 0007, step 3), kept for its draws or
/// set on the host list at once. Without a host GPU these do nothing.
mod state {
    use super::{This, with_state, with_state_lazy};
    use crate::draw::{IndexView, VertexView};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

    /// `count` items at `items`, or none.
    fn items<'a, T>(items: *const T, count: u32) -> &'a [T] {
        if items.is_null() || count == 0 {
            return &[];
        }
        // SAFETY: the title passes `count` items.
        unsafe { std::slice::from_raw_parts(items, count as usize) }
    }

    pub(super) extern "system" fn topology(this: This, topology: u32) {
        with_state(this, |list, s| s.set_topology(list, topology));
    }
    pub(super) extern "system" fn viewports(
        this: This,
        count: u32,
        viewports: *const D3D12_VIEWPORT,
    ) {
        // (Through the draw state, which keeps them for the host list
        // that continues this one after a cut: `State::replay`.)
        with_state(this, |list, s| s.set_viewports(list, items(viewports, count)));
    }
    pub(super) extern "system" fn scissors(this: This, count: u32, rects: *const RECT) {
        with_state(this, |list, s| s.set_scissors(list, items(rects, count)));
    }
    pub(super) extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
        with_state(this, |list, s| {
            // SAFETY: the title passes four floats or null.
            s.set_blend_factor(list, unsafe { factor.as_ref() })
        });
    }
    pub(super) extern "system" fn stencil_ref(this: This, reference: u32) {
        with_state(this, |list, s| s.set_stencil_ref(list, reference));
    }
    pub(super) extern "system" fn depth_bounds(this: This, min: f32, max: f32) {
        with_state(this, |list, s| s.set_depth_bounds(list, min, max));
    }
    pub(super) extern "system" fn quad_mask(this: This, mask: u64) {
        with_state_lazy(this, |_, s| s.set_quad_mask(mask));
    }
    pub(super) extern "system" fn heaps(this: This, count: u32, heaps: *const This) {
        with_state_lazy(this, |_, s| s.set_heaps(items(heaps, count)));
    }
    pub(super) extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
        let _zone = larp_tracy::zone_fine!("list: table");
        with_state_lazy(this, |_, s| s.set_table(true, slot, handle));
    }
    pub(super) extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
        let _zone = larp_tracy::zone_fine!("list: table");
        with_state_lazy(this, |_, s| s.set_table(false, slot, handle));
    }
    pub(super) extern "system" fn compute_constant(this: This, slot: u32, value: u32, offset: u32) {
        with_state_lazy(this, |_, s| s.set_constants(true, slot, &[value], offset));
    }
    pub(super) extern "system" fn graphics_constant(
        this: This,
        slot: u32,
        value: u32,
        offset: u32,
    ) {
        with_state_lazy(this, |_, s| s.set_constants(false, slot, &[value], offset));
    }
    pub(super) extern "system" fn compute_constants(
        this: This,
        slot: u32,
        count: u32,
        values: *const u32,
        offset: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: constants");
        with_state_lazy(this, |_, s| {
            s.set_constants(true, slot, items(values, count), offset)
        });
    }
    pub(super) extern "system" fn graphics_constants(
        this: This,
        slot: u32,
        count: u32,
        values: *const u32,
        offset: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: constants");
        with_state_lazy(this, |_, s| {
            s.set_constants(false, slot, items(values, count), offset)
        });
    }
    /// Root constant buffer, shader resource and unordered access views.
    pub(super) extern "system" fn compute_view(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        #[cfg(feature = "diagnostics")]
        crate::writers::view(true, slot, address, false);
        with_state_lazy(this, |_, s| s.set_view(true, slot, address, 0));
    }
    pub(super) extern "system" fn graphics_view(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        #[cfg(feature = "diagnostics")]
        crate::writers::view(false, slot, address, false);
        with_state_lazy(this, |_, s| s.set_view(false, slot, address, 0));
    }
    /// The size the engine's setter stored for a root view bound now on
    /// this thread (`crate::rootsize::bound`; 0: none, and always 0 on a
    /// build without the hooks): it goes with the view to the draws that
    /// use it. Diagnostics: the bind is counted, and with
    /// `LARP_WRITERS=1` its binder noted, apart if the hooks are in and
    /// gave no size.
    pub(super) fn root_size(compute: bool, uav: bool, slot: u32, address: u64) -> u64 {
        let size = crate::rootsize::bound(compute, uav, slot, address);
        #[cfg(feature = "diagnostics")]
        {
            let sizeless = crate::rootsize::is_hooked() && address != 0 && size.is_none();
            crate::writers::view(compute, slot, address, sizeless);
        }
        size.unwrap_or(0)
    }
    /// Root shader resource and unordered access views have entries of
    /// their own: bound as the views above, with the size the engine has
    /// for a shader resource view (`crate::rootsize`).
    pub(super) extern "system" fn compute_srv(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(true, false, slot, address);
        with_state_lazy(this, |_, s| s.set_view(true, slot, address, size));
    }
    pub(super) extern "system" fn graphics_srv(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(false, false, slot, address);
        with_state_lazy(this, |_, s| s.set_view(false, slot, address, size));
    }
    pub(super) extern "system" fn compute_uav(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(true, true, slot, address);
        with_state_lazy(this, |_, s| s.set_view(true, slot, address, size));
    }
    pub(super) extern "system" fn graphics_uav(this: This, slot: u32, address: u64) {
        let _zone = larp_tracy::zone_fine!("list: root view");
        let size = root_size(false, true, slot, address);
        with_state_lazy(this, |_, s| s.set_view(false, slot, address, size));
    }
    pub(super) extern "system" fn index_buffer(this: This, view: *const IndexView) {
        let _zone = larp_tracy::zone_fine!("list: index buffer");
        // SAFETY: the title passes a view or null.
        with_state_lazy(this, |_, s| s.set_index_buffer(unsafe { view.as_ref() }));
    }
    pub(super) extern "system" fn vertex_buffers(
        this: This,
        start: u32,
        count: u32,
        views: *const VertexView,
    ) {
        let _zone = larp_tracy::zone_fine!("list: vertex buffers");
        with_state_lazy(this, |_, s| {
            if views.is_null() {
                s.clear_vertex_buffers(start, count);
            } else {
                s.set_vertex_buffers(start, items(views, count));
            }
        });
    }
    /// `(count, handles, one range, depth)`: with one range, the handles
    /// follow the first at the render target view size (128 bytes).
    pub(super) extern "system" fn targets(
        this: This,
        count: u32,
        handles: *const u64,
        one_range: i32,
        depth: *const u64,
    ) {
        let _zone = larp_tracy::zone_fine!("list: targets");
        // A copy of the handles, on the stack up to the eight targets a
        // list sets at most.
        let mut fixed = [0u64; 8];
        let more: Vec<u64>;
        let handles: &[u64] = if one_range != 0 && !handles.is_null() {
            // SAFETY: the title passes the first handle.
            let first = unsafe { *handles };
            match fixed.get_mut(..count as usize) {
                Some(fixed) => {
                    for (i, h) in fixed.iter_mut().enumerate() {
                        *h = first + 128 * i as u64;
                    }
                    fixed
                }
                None => {
                    more = (0..u64::from(count)).map(|i| first + 128 * i).collect();
                    &more
                }
            }
        } else {
            let given = items(handles, count);
            match fixed.get_mut(..given.len()) {
                Some(fixed) => {
                    fixed.copy_from_slice(given);
                    fixed
                }
                None => {
                    more = given.to_vec();
                    &more
                }
            }
        };
        // SAFETY: the title passes a handle or null.
        let depth = unsafe { depth.as_ref() }.copied().unwrap_or(0);
        with_state(this, |list, s| s.set_targets(list, &handles, depth));
    }
    pub(super) extern "system" fn draw(
        this: This,
        vertices: u32,
        instances: u32,
        first: u32,
        first_instance: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: draw");
        super::count_draw();
        if !super::draw_on_compute(this) {
            return;
        }
        with_state(this, |list, s| {
            s.draw(list, vertices, instances, first, first_instance)
        });
    }
    pub(super) extern "system" fn dispatch(this: This, x: u32, y: u32, z: u32) {
        let _zone = larp_tracy::zone_fine!("list: dispatch");
        super::count_dispatch();
        crate::queues::title_dispatch(super::title_kind(this));
        with_state_lazy(this, |list, s| s.dispatch(list, x, y, z, false));
    }
    /// `DispatchX`; `threads`: x, y and z count threads.
    pub(super) fn dispatch_x(this: This, x: u32, y: u32, z: u32, threads: bool) {
        super::count_dispatch();
        crate::queues::title_dispatch(super::title_kind(this));
        with_state_lazy(this, |list, s| s.dispatch(list, x, y, z, threads));
    }
    /// `DispatchMesh(x, y, z)` (the PC method of List6); the title's mesh
    /// programs take `x` groups only.
    pub(super) extern "system" fn dispatch_mesh(this: This, x: u32, y: u32, z: u32) {
        let _zone = larp_tracy::zone_fine!("list: mesh dispatch");
        super::count_draw();
        if !super::draw_on_compute(this) {
            return;
        }
        if y * z != 1 {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!(x, y, z, "mesh dispatches: one with y or z groups; only x is run (said once)"));
        }
        with_state(this, |list, s| s.dispatch_mesh(list, x));
    }
    /// `DispatchMeshX(x, flags, indirect arguments, payload)`.
    /// shortcut: dispatches whose group count is in GPU memory (indirect)
    /// are dropped; make them ExecuteIndirect when the title uses them.
    pub(super) extern "system" fn dispatch_mesh_x(
        this: This,
        x: u32,
        _flags: u64,
        indirect: u64,
        _payload: u64,
    ) {
        let _zone = larp_tracy::zone_fine!("list: mesh dispatch");
        super::count_draw();
        if !super::draw_on_compute(this) {
            return;
        }
        if indirect != 0 {
            static ONCE: std::sync::Once = std::sync::Once::new();
            ONCE.call_once(|| tracing::warn!("mesh dispatches: an indirect one dropped (said once)"));
            return;
        }
        with_state(this, |list, s| s.dispatch_mesh(list, x));
    }
    pub(super) extern "system" fn draw_indexed(
        this: This,
        indices: u32,
        instances: u32,
        first: u32,
        base: i32,
        first_instance: u32,
    ) {
        let _zone = larp_tracy::zone_fine!("list: draw");
        super::count_draw();
        if !super::draw_on_compute(this) {
            return;
        }
        with_state(this, |list, s| {
            s.draw_indexed(list, indices, instances, first, base, first_instance)
        });
    }
}

/// The kind of title list `this` (`D3D12_COMMAND_LIST_TYPE`; 0 for none).
fn title_kind(this: This) -> u32 {
    // SAFETY: the title passes one of our lists.
    unsafe { this.cast::<List>().as_ref() }.map_or(0, |l| l.kind)
}

/// `LARP_COMPUTE_QUEUE=compute`: a draw on a compute list (its host list
/// is a compute list, which takes none) is counted (must be zero). With
/// `LARP_COMPUTE_LIST_GATE` on the list is continued on a direct part first
/// ([`go_direct`]); false: the draw is not to be recorded.
#[track_caller]
fn draw_on_compute(this: This) -> bool {
    let go = go_direct(this, crate::computegate::Class::Draw);
    if go && crate::queues::compute_queue() && host_list(this).is_some_and(crate::host::HostList::compute_typed) {
        crate::queues::guard(crate::queues::DRAW_ON_COMPUTE);
    }
    go
}

fn count_draw() {
    DRAWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::framewaits::happened(crate::framewaits::Then::Draw);
    crate::reflex::split::drawn(); // `LARP_SUBMIT_SPLIT`
}

/// `ExecuteIndirect(signature, max count, arguments, offset, count buffer,
/// offset)`. The title's signatures (title+0x2479466)
/// hold one argument each: draw (stride 16), indexed draw (20), dispatch
/// (12), mesh dispatch (12), and the console's single-pass dispatch, type
/// 105 (stride 12: the three group counts; its flags live in the
/// signature, the title passes none), run as a plain dispatch. They run
/// through the host's indirect execution (`State::execute_indirect`).
/// shortcut: signatures that change root arguments are dropped (logged
/// once per signature).
extern "system" fn execute_indirect(
    this: This,
    signature: This,
    max: u32,
    arguments: This,
    offset: u64,
    count: This,
    count_offset: u64,
) {
    let _zone = larp_tracy::zone_fine!("list: ExecuteIndirect");
    count_draw();
    let Some((stride, args)) = crate::signature::layout(signature) else {
        return;
    };
    let address = crate::resource::buffer_bytes(arguments).map(|(p, _)| p as u64 + offset);
    let counter = crate::resource::buffer_bytes(count).map(|(p, _)| p as u64 + count_offset);
    let mut ran = false;
    if let ([[kind, ..]], Some(address)) = (args, address)
        && (count.is_null() || counter.is_some())
    {
        const DISPATCH: u32 = 2;
        const DISPATCH_SINGLE: u32 = 105;
        let kind = if *kind == DISPATCH_SINGLE { DISPATCH } else { *kind };
        if kind != DISPATCH && !go_direct(this, crate::computegate::Class::Draw) {
            return;
        }
        with_state(this, |list, s| {
            ran = s.execute_indirect(list, (kind, stride, max), address, counter);
            if kind != DISPATCH {
                s.queried(list, ran);
            }
        });
    } else {
        #[cfg(feature = "diagnostics")]
        crate::pipeline::note_why(format!(
            "indirect signature {args:?}: arguments in a buffer {}, count in a buffer {}",
            address.is_some(),
            count.is_null() || counter.is_some()
        ));
    }
    if ran {
        return;
    }
    INDIRECT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    static SEEN: std::sync::Mutex<Vec<usize>> = std::sync::Mutex::new(Vec::new());
    let mut seen = SEEN.lock().unwrap_or_else(|e| e.into_inner());
    if !seen.contains(&(signature as usize)) {
        seen.push(signature as usize);
        tracing::warn!(
            stride,
            ?args,
            max,
            address = ?address.map(|a| format!("{a:#x}")),
            counted = !count.is_null(),
            "indirect execution: dropped (said once per signature)"
        );
    }
}

/// Indirect executions dropped since the last call.
pub(crate) fn take_indirect() -> u64 {
    INDIRECT.swap(0, std::sync::atomic::Ordering::Relaxed)
}
static INDIRECT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
fn count_dispatch() {
    DISPATCHES.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    crate::reflex::split::drawn(); // `LARP_SUBMIT_SPLIT`
}
static DRAWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
static DISPATCHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Draws (any kind, mesh and indirect included) and compute dispatches
/// recorded since the last call.
pub(crate) fn take_counts() -> (u64, u64) {
    use std::sync::atomic::Ordering::Relaxed;
    (DRAWS.swap(0, Relaxed), DISPATCHES.swap(0, Relaxed))
}

/// A GPU wait for a memory value: the list's commands after it run when
/// the 32 or 64 bits at `address` compare as asked with `reference`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ValueWait {
    address: u64,
    comparison: u32,
    reference: u64,
    wide: bool,
}

impl ValueWait {
    /// Whether the memory holds what is waited for now.
    /// shortcut: the comparison codes are taken to be the comparison
    /// functions' (1 never .. 8 always, value against reference); one not
    /// known counts as met, and so does memory that is not mapped.
    ///
    /// The value is read through the kernel, which reports memory that is
    /// not there instead of faulting (as the copies of title memory are
    /// read, `crate::host::copy_mapped`). Asking Windows first whether the
    /// memory is committed (`VirtualQuery`) walks the page tables to the
    /// end of the region: the title keeps these values in a 1.1 GB
    /// allocation (0xd00000000), where one question took about 8 ms, and a
    /// queue asks at every submission and every signal, for each queue that
    /// stands at a wait (the title has five queues). That was
    /// 1.0-2.2 s of every cutscene frame on the thread that submits (several
    /// runs: "between its submissions ... kernel"; 47 of 110 looks at
    /// that thread in one run found it in this question).
    pub(crate) fn met(&self) -> bool {
        #[cfg(feature = "diagnostics")]
        let started = std::time::Instant::now();
        let met = self.holds();
        #[cfg(feature = "diagnostics")]
        {
            use crate::copystat::{C, add};
            add(C::WaitChecks, 1);
            add(C::WaitCheckNs, started.elapsed().as_nanos() as u64);
        }
        met
    }

    fn holds(&self) -> bool {
        let bytes = if self.wide { 8 } else { 4 };
        if self.address == 0 {
            return true;
        }
        // The low `bytes` bytes; the rest stays zero.
        let mut raw = [0u8; 8];
        if !crate::host::read_into(self.address as *const u8, &mut raw[..bytes]) {
            return true;
        }
        self.holds_for(u64::from_le_bytes(raw))
    }

    /// The value at the address now (its low half for a 32-bit wait), if
    /// the memory is there: for the stall report.
    pub(crate) fn now(&self) -> Option<u64> {
        let bytes = if self.wide { 8 } else { 4 };
        let mut raw = [0u8; 8];
        (self.address != 0 && crate::host::read_into(self.address as *const u8, &mut raw[..bytes]))
            .then(|| u64::from_le_bytes(raw))
    }

    /// Where the value waited for is: address and bytes.
    pub(crate) fn place(&self) -> (usize, usize) {
        (self.address as usize, if self.wide { 8 } else { 4 })
    }

    /// Whether the wait is met with `value` at its address (its low half
    /// for a 32-bit wait).
    pub(crate) fn holds_for(&self, value: u64) -> bool {
        let (value, reference) = if self.wide {
            (value, self.reference)
        } else {
            (value & 0xFFFF_FFFF, self.reference & 0xFFFF_FFFF)
        };
        match self.comparison {
            1 => false,
            2 => value < reference,
            3 => value == reference,
            4 => value <= reference,
            5 => value > reference,
            6 => value != reference,
            7 => value >= reference,
            _ => true,
        }
    }
}

fn wait_for(this: This, address: u64, comparison: u32, reference: u64, wide: bool) {
    let _zone = larp_tracy::zone_fine!("list: wait for a memory value");
    let wait = ValueWait {
        address,
        comparison,
        reference,
        wide,
    };
    static SEEN: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    if SEEN.fetch_add(1, std::sync::atomic::Ordering::Relaxed) < 12 {
        tracing::debug!(
            address = format_args!("{address:#x}"),
            comparison,
            reference,
            wide,
            met = wait.met(),
            "command lists: a list waits for a memory value"
        );
    }
    #[cfg(feature = "diagnostics")]
    if let Some(host) = host_list(this) {
        crate::capture::op(std::ptr::from_ref(host) as usize, || {
            format!(
                "WAIT VALUE at {address:#x} comparison {comparison} reference {reference:#x} wide {wide} met {}",
                wait.met()
            )
        });
    }
    // The list is cut here, and the wait stands before what follows.
    cut(this, wait);
}
extern "system" fn wait_value(this: This, address: u64, comparison: u32, reference: u64) {
    wait_for(this, address, comparison, reference, false);
}
extern "system" fn wait_value64(this: This, address: u64, comparison: u32, reference: u64) {
    wait_for(this, address, comparison, reference, true);
}

/// The enhanced barriers `(group count, groups)`: the title's barrier
/// groups, PC `D3D12_BARRIER_GROUP`s of buffer and texture barriers,
/// passed to the host: the buffer barriers as global barriers with their
/// syncs and accesses, the texture barriers on the textures' host copies,
/// which are in the layouts the title states (`crate::barriers`).
extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
    let _zone = larp_tracy::zone_fine!("list: barrier groups");
    // Diagnostics: counted.
    #[cfg(feature = "diagnostics")]
    if count > 0 {
        crate::copystat::add(crate::copystat::C::WaitsForGroups, 1);
    }
    if count > 0
        && let Some(mut list) = host_list(this)
    {
        let mut _orders = crate::barriers::title_groups(list, count, groups);
        // `LARP_COMPUTE_LIST_GATE`: the call holds a depth-plane pass the
        // compute-type list does not take; nothing was recorded.
        if crate::computegate::watching() && crate::computegate::take_ask() {
            let Some((after, orders)) = plane_part(this, |l| crate::barriers::title_groups(l, count, groups)) else {
                return;
            };
            (list, _orders) = (after, orders);
        }
        #[cfg(feature = "diagnostics")]
        if _orders {
            crate::barriers::title_ordered_indirect(list);
        }
        #[cfg(not(feature = "diagnostics"))]
        let _ = list;
    }
}

/// The bottom-of-pipe value writes `(address, value, flush, flags)`, 32 and
/// 64 bits: made when the work recorded before them has run. Flag 1 writes
/// the GPU timestamp instead (64-bit form), flag 2 the system timestamp.
///
/// A value write into memory a value wait has named ends its host list
/// there ([`end_at_write`]): a queue waiting for it goes on when the work
/// recorded before it has run. Every write is stored in title memory when
/// its flight has run, later than its place and never earlier; for the
/// others that is all there is, which none of their readers can tell: no
/// queue waits for them, and the title's CPU reads them without a fence
/// (the clocks a few frames later for its frame statistics, the
/// watchdog's location markers at a crash).
extern "system" fn write32(this: This, address: u64, value: u32, _flush: u32, _flags: u32) {
    crate::queues::write(crate::queues::WRITE_VALUE32);
    value_written(this, address, u64::from(value));
    write_value(this, address, Written::Value(u64::from(value)), 4);
}
extern "system" fn write64(this: This, address: u64, value: u64, _flush: u32, flags: u32) {
    const GPU_TIMESTAMP: u32 = 1;
    const SYSTEM_TIMESTAMP: u32 = 2;
    let what = match flags {
        GPU_TIMESTAMP => Written::GpuTimestamp,
        SYSTEM_TIMESTAMP => Written::SystemTimestamp,
        _ => Written::Value(value),
    };
    crate::queues::write(match what {
        Written::GpuTimestamp => crate::queues::WRITE_GPU_CLOCK,
        Written::SystemTimestamp => crate::queues::WRITE_SYSTEM_CLOCK,
        _ => crate::queues::WRITE_VALUE64,
    });
    if let Written::Value(value) = what {
        value_written(this, address, value);
        write_value(this, address, what, 8);
    } else {
        defer_write(this, address, what, 8);
    }
}

/// A bottom-of-pipe value write: at its place if a value wait has named
/// its memory ([`end_at_write`]), else when its flight has run. Only where
/// submissions are sent ahead (`crate::host::late`): a submission that
/// runs at once has nothing in the air for a queue to wait behind.
fn write_value(this: This, address: u64, what: Written, bytes: usize) {
    if address != 0 && crate::host::late() && host_list(this).is_some() && waited(address, bytes) {
        crate::queues::write(crate::queues::WRITE_WAITED);
        end_at_write(this, address, what, bytes);
        return;
    }
    defer_write(this, address, what, bytes);
}

/// The title wrote a value at the bottom of the pipe (not a timestamp, not
/// a query result): listed (diagnostics).
fn value_written(this: This, address: u64, value: u64) {
    let _zone = larp_tracy::zone_fine!("list: write a value");
    if address == 0 || this.is_null() {
        return;
    }
    #[cfg(not(feature = "diagnostics"))]
    let _ = value;
    #[cfg(feature = "diagnostics")]
    if let Some(host) = host_list(this) {
        crate::capture::op(std::ptr::from_ref(host) as usize, || {
            format!("WRITE VALUE at {address:#x} value {value:#x}")
        });
    }
}

fn defer_write(this: This, address: u64, what: Written, bytes: usize) {
    if address == 0 {
        return;
    }
    if let Some(list) = host_list(this) {
        defer_write_on(list, address, what, bytes);
        return;
    }
    let _ = this;
    // Without a host GPU nothing runs later: write now.
    what.write(address as *mut u8, bytes);
}

/// [`defer_write`] into host list `list`.
fn defer_write_on(list: &crate::host::HostList, address: u64, what: Written, bytes: usize) {
    // At a piece's address (`crate::pieces`): not memory; refused (counted).
    if crate::pieces::holds(address, bytes as u64) {
        crate::pieces::refused(crate::pieces::Refused::ListWrite, address, bytes as u64);
        return;
    }
    // Into a buffer object of `crate::bufobj`'s class: it leaves the
    // class (the write lands in title memory).
    crate::bufobj::destination(address as usize, bytes);
    // Into memory the GPU owns: its host copy does not see it (said
    // once, counted).
    if crate::regions::touches_owned(address as usize, bytes) {
        crate::regions::refused(crate::regions::Refused::Write, address as usize, bytes);
    }
    list.defer_write(address as *mut u8, what, bytes);
}

/// The list methods by their slot in older titles' lists (the 2020-era
/// layout): IUnknown 3, object 4, device child 1, list 1, graphics list 96
/// (59 as on PC, then console ones), then versions 1-6 (6 + 1 + 1 + 11 + 3
/// + 13): 140 slots.
const METHODS: [(usize, *const ()); 53] = [
    (0, list_query as *const ()),
    (2, list_release as *const ()),
    (7, object::parent_device as *const ()),      // 0x38
    (8, list_type as *const ()),                  // 0x40
    (9, close as *const ()),                      // 0x48
    (10, reset as *const ()),                     // 0x50
    (12, state::draw as *const ()),               // 0x60 instanced
    (13, state::draw_indexed as *const ()),       // 0x68 indexed
    (14, state::dispatch as *const ()),           // 0x70
    (15, copy_buffer_region as *const ()),        // 0x78
    (16, copy_texture_region as *const ()),       // 0x80
    (17, copy_resource as *const ()),             // 0x88
    (19, resolve as *const ()),                   // 0x98
    (20, state::topology as *const ()),           // 0xa0
    (21, state::viewports as *const ()),          // 0xa8
    (22, state::scissors as *const ()),           // 0xb0
    (23, state::blend_factor as *const ()),       // 0xb8
    (24, state::stencil_ref as *const ()),        // 0xc0
    (25, set_pipeline as *const ()),              // 0xc8
    (26, barrier as *const ()),                   // 0xd0
    (32, state::heaps as *const ()),              // 0x100
    (33, ignored_state as *const ()),             // 0x108 compute root signature
    (34, ignored_state as *const ()),             // 0x110 graphics root signature
    (35, state::compute_table as *const ()),      // 0x118
    (36, state::graphics_table as *const ()),     // 0x120
    (37, state::compute_constant as *const ()),   // 0x128
    (38, state::graphics_constant as *const ()),  // 0x130
    (39, state::compute_constants as *const ()),  // 0x138
    (40, state::graphics_constants as *const ()), // 0x140
    (41, state::compute_view as *const ()),       // 0x148 CBV
    (42, state::graphics_view as *const ()),      // 0x150 CBV
    (43, state::compute_srv as *const ()),        // 0x158 SRV
    (44, state::graphics_srv as *const ()),       // 0x160 SRV
    (45, state::compute_uav as *const ()),        // 0x168 UAV
    (46, state::graphics_uav as *const ()),       // 0x170 UAV
    (47, state::index_buffer as *const ()),       // 0x178
    (48, state::vertex_buffers as *const ()),     // 0x180
    (50, state::targets as *const ()),            // 0x190
    (51, clear_dsv as *const ()),                 // 0x198
    (52, clear_rtv as *const ()),                 // 0x1a0
    (59, execute_indirect as *const ()),          // 0x1d8 indirect
    (60, copy_memory as *const ()),               // 0x1e0
    (68, state::depth_bounds as *const ()),       // 0x220 depth bounds
    (69, write32 as *const ()),                   // 0x228
    (70, write64 as *const ()),                   // 0x230
    (71, wait_value as *const ()),                // 0x238, 32 bits
    (72, wait_value64 as *const ()),              // 0x240, 64 bits
    (73, ignored_state as *const ()),             // 0x248 pixel shader depth order
    (83, copy_texture_region_x as *const ()),     // 0x298
    (84, copy_resource_x as *const ()),           // 0x2a0
    (124, set_shading_rate as *const ()),         // 0x3e0 shading rate
    (126, ignored_shading_rate_image as *const ()), // 0x3f0 shading rate image
    (127, state::dispatch_mesh as *const ()),     // 0x3f8 mesh dispatch
];
/// The rest of [`METHODS`], kept apart only to stay readable.
const MORE_METHODS: [(usize, *const ()); 9] = [
    (28, begin_query as *const ()),            // 0xe0 BeginQuery
    (29, end_query as *const ()),              // 0xe8 EndQuery
    (30, resolve_queries as *const ()),        // 0xf0
    (78, dispatch_x as *const ()),             // 0x270
    (98, state::dispatch_mesh_x as *const ()), // 0x310
    (99, driver_hint as *const ()),            // 0x318
    // Pipeline syncs, 0x408 and 0x410 (0x418 and 0x420 on newer lists):
    // a cache action, a wait for earlier work.
    (129, sync_cache as *const ()),
    (130, sync_wait as *const ()),
    (137, reset_x as *const ()), // 0x448
];

/// Newer titles' lists have two more methods in the console part of the
/// base list, after the clears (0x198/0x1a0 as before) and before
/// ExecuteIndirect, which moved from 0x1d8 to 0x1e8: every slot from 0x1d8
/// on is two later (taken here as starting exactly at 0x1d8). Inferred from
/// The title's call shapes: ExecuteIndirect 0x1e8, bottom-of-pipe
/// writes 0x238/0x240, waits 0x248/0x250, depth bounds 0x230, shading rate
/// 0x3f0/0x400, syncs 0x418/0x420, ResetX 0x458 (asserts on failure).
const fn newer_slot(slot: usize) -> usize {
    if slot >= 59 { slot + 2 } else { slot }
}

/// Methods only newer titles' lists have. 0x490: the enhanced barrier
/// `(group count, groups)`, with 16-byte groups `(type, count, barriers)`
/// and 40-byte buffer barriers (title+0x95e0 builds them). 0x470 `(u64)`:
/// the quad sample mask, sixteen bits of sample enables for each pixel of a
/// 2 x 2 quad, in place of the pipeline's sample mask until the next
/// pipeline set; the title sends it from its state flush before a draw, and
/// fades entities and cross-fades levels of detail with it.
/// Kept by the draw state
/// (`crate::draw::State::set_quad_mask`), which draws with a pipeline's
/// variant that kills the pixels it leaves out.
const NEWER_METHODS: [(usize, *const ()); 3] = [
    (142, state::quad_mask as *const ()),
    (146, barrier_groups as *const ()),
    (148, allocate_upload as *const ()),
];

const fn list_table(newer: bool) -> [*const (); 160] {
    let mut f = object::d3d12_object(object::missing_table::<LIST, 160>());
    let mut i = 0;
    while i < METHODS.len() + MORE_METHODS.len() {
        let (slot, method) = if i < METHODS.len() {
            METHODS[i]
        } else {
            MORE_METHODS[i - METHODS.len()]
        };
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    let mut i = 0;
    while newer && i < NEWER_METHODS.len() {
        f[NEWER_METHODS[i].0] = NEWER_METHODS[i].1;
        i += 1;
    }
    f
}

/// Every slot up to the limit exists and logs, for the methods newer
/// titles add.
static LIST_FUNCTIONS: Table<160> = Table(list_table(false));
static NEWER_LIST_FUNCTIONS: Table<160> = Table(list_table(true));

/// Whether the title's list `this` has the lanes' vtable ([`thunks`]): its
/// methods run behind the title's threads.
#[inline]
fn in_lanes(this: This) -> bool {
    if this.is_null() || !crate::lane::on() {
        return false;
    }
    // SAFETY: an object of ours, whose first field is its function table.
    let table = unsafe { this.cast::<*const ()>().read() };
    table == LANE_LIST_FUNCTIONS.0.as_ptr().cast() || table == LANE_NEWER_LIST_FUNCTIONS.0.as_ptr().cast()
}

/// The list methods with `crate::lane` on (ported from Velox `list.rs`,
/// GPL-3.0-or-later): each thunk snapshots what its call reads at the call
/// site and queues the real method on the calling thread's lane. Calls outside
/// a title render phase on a list with no queued work run inline as normal.
mod thunks {
    use super::{
        Barrier, CopyLocation, E_INVALIDARG, HRESULT, LIST_FUNCTIONS, NEWER_LIST_FUNCTIONS, Rect, S_OK, This,
        lane_side, with_state_lazy,
    };
    use crate::draw::{IndexView, VertexView};
    use crate::lane::{Run, Side, queue, queue_boxed, queues};
    use windows::Win32::Foundation::RECT;
    use windows::Win32::Graphics::Direct3D12::D3D12_VIEWPORT;

    /// A method called with integers and pointers alone ([`Run::Plain`]).
    type Plain = extern "system" fn(This, u64, u64, u64, u64, u64, u64, u64);

    #[inline]
    fn plain_on(side: &Side, this: This, f: *const (), a: [u64; 7]) {
        queue(side, Run::Plain, f, this, a);
    }

    pub(super) extern "system" fn plain<const S: usize>(
        this: This,
        a0: u64,
        a1: u64,
        a2: u64,
        a3: u64,
        a4: u64,
        a5: u64,
        a6: u64,
    ) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            // SAFETY: the method itself, with what the title passed it.
            let f = unsafe { std::mem::transmute::<*const (), Plain>(LIST_FUNCTIONS.0[S]) };
            return f(this, a0, a1, a2, a3, a4, a5, a6);
        }
        plain_on(side, this, LIST_FUNCTIONS.0[S], [a0, a1, a2, a3, a4, a5, a6]);
    }

    pub(super) extern "system" fn plain_newer<const S: usize>(
        this: This,
        a0: u64,
        a1: u64,
        a2: u64,
        a3: u64,
        a4: u64,
        a5: u64,
        a6: u64,
    ) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            // SAFETY: the method itself, with what the title passed it.
            let f = unsafe { std::mem::transmute::<*const (), Plain>(NEWER_LIST_FUNCTIONS.0[S]) };
            return f(this, a0, a1, a2, a3, a4, a5, a6);
        }
        plain_on(side, this, NEWER_LIST_FUNCTIONS.0[S], [a0, a1, a2, a3, a4, a5, a6]);
    }

    /// The list's release waits for what is queued: the last release frees
    /// the list that queued calls reference.
    pub(super) extern "system" fn release(this: This) -> u32 {
        super::settle(this, crate::lane::Why::Release);
        super::list_release(this)
    }

    pub(super) extern "system" fn close(this: This) -> HRESULT {
        let Some(side) = lane_side(this) else { return S_OK };
        if !queues(side) {
            return super::close(this);
        }
        plain_on(side, this, super::close as *const (), [0; 7]);
        crate::lane::flush(side);
        S_OK
    }

    /// Upload memory is cleared on the title thread (`drop_uploads`); the rest
    /// of the reset is queued, followed by dropping the previous recording's
    /// arena once the reset has run.
    pub(super) extern "system" fn reset(this: This, allocator: This, pipeline: This) -> HRESULT {
        if allocator.is_null() {
            return E_INVALIDARG;
        }
        let Some(side) = lane_side(this) else { return S_OK };
        if !queues(side) {
            // SAFETY: the title resets a list on the thread that records it.
            drop(unsafe { side.hand_over() });
            return super::reset(this, allocator, pipeline);
        }
        crate::lane::begin(side);
        super::drop_uploads(this);
        // SAFETY: the title resets a list on the thread that records it.
        let before = unsafe { side.hand_over() };
        plain_on(side, this, super::reset_rest as *const (), [allocator as u64, pipeline as u64, 0, 0, 0, 0, 0]);
        queue_boxed(side, this, Box::new(move || drop(before)));
        S_OK
    }

    pub(super) extern "system" fn reset_x(this: This, allocator: This, pipeline: This, _flags: u32) -> HRESULT {
        reset(this, allocator, pipeline)
    }

    pub(super) fn upload_block(this: This, at: u64, size: u64) {
        extern "system" fn behind(this: This, at: u64, size: u64) {
            with_state_lazy(this, |_, s| s.upload_block(at, size));
        }
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return behind(this, at, size);
        }
        plain_on(side, this, behind as *const (), [at, size, 0, 0, 0, 0, 0]);
    }

    pub(super) extern "system" fn viewports(this: This, count: u32, viewports: *const D3D12_VIEWPORT) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::viewports(this, count, viewports);
        }
        // SAFETY: the title passes `count` viewports on its recording thread.
        let copy = unsafe { side.items(viewports, count) };
        plain_on(side, this, super::state::viewports as *const (), [u64::from(count), copy as u64, 0, 0, 0, 0, 0]);
    }

    pub(super) extern "system" fn scissors(this: This, count: u32, rects: *const RECT) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::scissors(this, count, rects);
        }
        // SAFETY: the title passes `count` rectangles on its recording thread.
        let copy = unsafe { side.items(rects, count) };
        plain_on(side, this, super::state::scissors as *const (), [u64::from(count), copy as u64, 0, 0, 0, 0, 0]);
    }

    pub(super) extern "system" fn blend_factor(this: This, factor: *const [f32; 4]) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::blend_factor(this, factor);
        }
        // SAFETY: four floats or null, on the recording thread.
        let copy = unsafe { side.items(factor, 1) };
        plain_on(side, this, super::state::blend_factor as *const (), [copy as u64, 0, 0, 0, 0, 0, 0]);
    }

    pub(super) extern "system" fn depth_bounds(this: This, min: f32, max: f32) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::depth_bounds(this, min, max);
        }
        let a = [u64::from(min.to_bits()), u64::from(max.to_bits()), 0, 0, 0, 0, 0];
        queue(side, Run::Floats, super::state::depth_bounds as *const (), this, a);
    }

    pub(super) extern "system" fn set_shading_rate(this: This, rate: u32, combiners: *const u32) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::set_shading_rate(this, rate, combiners);
        }
        // SAFETY: pair of combiner u32s or null, on the recording thread.
        let copy = unsafe { side.items(combiners, 2) };
        plain_on(side, this, super::set_shading_rate as *const (), [u64::from(rate), copy as u64, 0, 0, 0, 0, 0]);
    }

    pub(super) extern "system" fn heaps(this: This, count: u32, heaps: *const This) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::heaps(this, count, heaps);
        }
        // SAFETY: the title passes `count` heaps on its recording thread.
        let copy = unsafe { side.items(heaps, count) };
        plain_on(side, this, super::state::heaps as *const (), [u64::from(count), copy as u64, 0, 0, 0, 0, 0]);
    }

    /// A table bind: for a transient table just filled by the calling thread,
    /// takes the thread-local fill note here and snapshots its 32-byte records
    /// into the recording arena before the title can reuse its transient page.
    fn table(this: This, compute: bool, slot: u32, handle: u64) {
        extern "system" fn behind(this: This, compute: u64, slot: u64, handle: u64, layout: u64, records: u64) {
            with_state_lazy(this, |_, s| s.set_table_noted(compute != 0, slot as u32, handle, Some(layout), records));
        }
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return if compute {
                super::state::compute_table(this, slot, handle)
            } else {
                super::state::graphics_table(this, slot, handle)
            };
        }
        match crate::tablefill::noted(handle) {
            Some(layout) => {
                let bytes = crate::tablefill::slots_of(layout) as usize * 32;
                // SAFETY: the title's fill wrote every slot of `layout` just now.
                let records = unsafe { side.copy(handle as *const u8, bytes) };
                let a = [u64::from(compute), u64::from(slot), handle, layout, records as u64, 0, 0];
                plain_on(side, this, behind as *const (), a);
            }
            None => {
                let f = if compute {
                    super::state::compute_table as *const ()
                } else {
                    super::state::graphics_table as *const ()
                };
                plain_on(side, this, f, [u64::from(slot), handle, 0, 0, 0, 0, 0]);
            }
        }
    }

    pub(super) extern "system" fn compute_table(this: This, slot: u32, handle: u64) {
        table(this, true, slot, handle);
    }

    pub(super) extern "system" fn graphics_table(this: This, slot: u32, handle: u64) {
        table(this, false, slot, handle);
    }

    fn constants(this: This, f: *const (), slot: u32, count: u32, values: *const u32, offset: u32) {
        let Some(side) = lane_side(this) else { return };
        // SAFETY: the title passes `count` values on its recording thread.
        let copy = unsafe { side.items(values, count) };
        plain_on(side, this, f, [u64::from(slot), u64::from(count), copy as u64, u64::from(offset), 0, 0, 0]);
    }

    pub(super) extern "system" fn compute_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
        if lane_side(this).is_some_and(|side| !queues(side)) {
            return super::state::compute_constants(this, slot, count, values, offset);
        }
        constants(this, super::state::compute_constants as *const (), slot, count, values, offset);
    }

    pub(super) extern "system" fn graphics_constants(this: This, slot: u32, count: u32, values: *const u32, offset: u32) {
        if lane_side(this).is_some_and(|side| !queues(side)) {
            return super::state::graphics_constants(this, slot, count, values, offset);
        }
        constants(this, super::state::graphics_constants as *const (), slot, count, values, offset);
    }

    fn root_view(this: This, compute: bool, uav: bool, slot: u32, address: u64) {
        extern "system" fn behind(this: This, compute: u64, slot: u64, address: u64, size: u64) {
            with_state_lazy(this, |_, s| s.set_view(compute != 0, slot as u32, address, size));
        }
        let Some(side) = lane_side(this) else { return };
        let size = super::state::root_size(compute, uav, slot, address);
        if !queues(side) {
            return behind(this, u64::from(compute), u64::from(slot), address, size);
        }
        plain_on(side, this, behind as *const (), [u64::from(compute), u64::from(slot), address, size, 0, 0, 0]);
    }

    pub(super) extern "system" fn compute_srv(this: This, slot: u32, address: u64) {
        root_view(this, true, false, slot, address);
    }

    pub(super) extern "system" fn graphics_srv(this: This, slot: u32, address: u64) {
        root_view(this, false, false, slot, address);
    }

    pub(super) extern "system" fn compute_uav(this: This, slot: u32, address: u64) {
        root_view(this, true, true, slot, address);
    }

    pub(super) extern "system" fn graphics_uav(this: This, slot: u32, address: u64) {
        root_view(this, false, true, slot, address);
    }

    pub(super) extern "system" fn index_buffer(this: This, view: *const IndexView) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::index_buffer(this, view);
        }
        // SAFETY: one view or null, on the recording thread.
        let copy = unsafe { side.copy(view.cast(), size_of::<IndexView>()) };
        plain_on(side, this, super::state::index_buffer as *const (), [copy as u64, 0, 0, 0, 0, 0, 0]);
    }

    pub(super) extern "system" fn vertex_buffers(this: This, start: u32, count: u32, views: *const VertexView) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::vertex_buffers(this, start, count, views);
        }
        // SAFETY: `count` views or null, on the recording thread.
        let copy = unsafe { side.copy(views.cast(), count as usize * size_of::<VertexView>()) };
        let a = [u64::from(start), u64::from(count), copy as u64, 0, 0, 0, 0];
        plain_on(side, this, super::state::vertex_buffers as *const (), a);
    }

    /// Snapshot of an RTV/DSV descriptor record at `handle` before the title
    /// can overwrite the slot after the call returns.
    fn record(side: &Side, handle: u64) -> u64 {
        if handle == 0 {
            return 0;
        }
        // SAFETY: a view slot in one of our RTV/DSV heaps, on the recording thread.
        unsafe { side.copy(handle as *const u8, size_of::<crate::descriptor::RtvRecord>()) as u64 }
    }

    pub(super) extern "system" fn targets(this: This, count: u32, handles: *const u64, one_range: i32, depth: *const u64) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::state::targets(this, count, handles, one_range, depth);
        }
        let n = if handles.is_null() { 0 } else { count as usize };
        // SAFETY: room for `n` handles, written below; the recording thread.
        let copies = if n == 0 { std::ptr::null_mut() } else { unsafe { side.room(n * 8) }.cast::<u64>() };
        for i in 0..n {
            // SAFETY: with one_range, views follow at the heap's 128-byte stride; else `count` handles.
            let handle = unsafe { if one_range != 0 { handles.read() + 128 * i as u64 } else { handles.add(i).read() } };
            // SAFETY: `copies` has `n` slots.
            unsafe { copies.add(i).write(record(side, handle)) };
        }
        let depth = if depth.is_null() {
            std::ptr::null_mut()
        } else {
            // SAFETY: the title passes one handle.
            let copy = record(side, unsafe { depth.read() });
            // SAFETY: eight bytes of ours.
            unsafe { side.copy((&raw const copy).cast(), 8) }
        };
        let a = [n as u64, copies as u64, 0, depth as u64, 0, 0, 0];
        plain_on(side, this, super::state::targets as *const (), a);
    }

    pub(super) extern "system" fn clear_rtv(this: This, handle: u64, color: *const [f32; 4], count: u32, rects: *const Rect) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::clear_rtv(this, handle, color, count, rects);
        }
        // SAFETY: four floats or null, `count` rectangles or null; the recording thread.
        let (color, rects) = unsafe { (side.items(color, 1), side.copy(rects.cast(), count as usize * size_of::<Rect>())) };
        let a = [record(side, handle), color as u64, u64::from(count), rects as u64, 0, 0, 0];
        plain_on(side, this, super::clear_rtv as *const (), a);
    }

    pub(super) extern "system" fn clear_dsv(
        this: This,
        handle: u64,
        flags: u32,
        depth: f32,
        stencil: u8,
        count: u32,
        rects: *const Rect,
    ) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::clear_dsv(this, handle, flags, depth, stencil, count, rects);
        }
        // SAFETY: `count` rectangles or null; the recording thread.
        let rects = unsafe { side.copy(rects.cast(), count as usize * size_of::<Rect>()) };
        let a = [
            record(side, handle),
            u64::from(flags),
            u64::from(depth.to_bits()),
            u64::from(stencil),
            u64::from(count),
            rects as u64,
            0,
        ];
        queue(side, Run::ClearDepth, super::clear_dsv as *const (), this, a);
    }

    pub(super) extern "system" fn barrier(this: This, count: u32, barriers: *const Barrier) -> u32 {
        let Some(side) = lane_side(this) else { return 0 };
        if !queues(side) {
            return super::barrier(this, count, barriers);
        }
        // SAFETY: the title passes `count` barriers on its recording thread.
        let copy = unsafe { side.items(barriers, count) };
        plain_on(side, this, super::barrier as *const (), [u64::from(count), copy as u64, 0, 0, 0, 0, 0]);
        0
    }

    pub(super) extern "system" fn barrier_groups(this: This, count: u32, groups: *const u8) {
        let Some(side) = lane_side(this) else { return };
        if !queues(side) {
            return super::barrier_groups(this, count, groups);
        }
        if count == 0 || groups.is_null() {
            return;
        }
        // SAFETY: the title passes `count` groups; the recording thread.
        let copy = unsafe { side.copy(groups, count as usize * 16) };
        for g in 0..count as usize {
            // SAFETY: group `g` of the copy; its barriers are `num` of its type's stride.
            unsafe {
                let at = copy.add(g * 16);
                let kind = at.cast::<u32>().read_unaligned();
                let num = at.add(4).cast::<u32>().read_unaligned() as usize;
                let barriers = at.add(8).cast::<*const u8>().read_unaligned();
                let stride = match kind {
                    0 => 16,
                    1 => 64,
                    2 => 40,
                    _ => continue,
                };
                at.add(8).cast::<*const u8>().write_unaligned(side.copy(barriers, num * stride));
            }
        }
        plain_on(side, this, super::barrier_groups as *const (), [u64::from(count), copy as u64, 0, 0, 0, 0, 0]);
    }

    fn copy_region(
        this: This,
        f: *const (),
        dst: *const CopyLocation,
        at: [u32; 3],
        src: *const CopyLocation,
        source_box: *const [u32; 6],
        flags: u32,
    ) {
        let Some(side) = lane_side(this) else { return };
        // SAFETY: two locations and a box or null, on the recording thread.
        let (dst, src, source_box) = unsafe { (side.items(dst, 1), side.items(src, 1), side.items(source_box, 1)) };
        let a = [
            dst as u64,
            u64::from(at[0]),
            u64::from(at[1]),
            u64::from(at[2]),
            src as u64,
            source_box as u64,
            u64::from(flags),
        ];
        plain_on(side, this, f, a);
    }

    pub(super) extern "system" fn copy_texture_region(
        this: This,
        dst: *const CopyLocation,
        x: u32,
        y: u32,
        z: u32,
        src: *const CopyLocation,
        source_box: *const [u32; 6],
    ) {
        if lane_side(this).is_some_and(|side| !queues(side)) {
            return super::copy_texture_region(this, dst, x, y, z, src, source_box);
        }
        copy_region(this, super::copy_texture_region as *const (), dst, [x, y, z], src, source_box, 0);
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) extern "system" fn copy_texture_region_x(
        this: This,
        dst: *const CopyLocation,
        x: u32,
        y: u32,
        z: u32,
        src: *const CopyLocation,
        source_box: *const [u32; 6],
        flags: u32,
    ) {
        if lane_side(this).is_some_and(|side| !queues(side)) {
            return super::copy_texture_region_x(this, dst, x, y, z, src, source_box, flags);
        }
        copy_region(this, super::copy_texture_region_x as *const (), dst, [x, y, z], src, source_box, flags);
    }
}

/// The lane thunks by their methods' slots in older lists' tables ([`METHODS`]).
const LANE_METHODS: [(usize, *const ()); 53] = [
    (2, thunks::release as *const ()),
    (9, thunks::close as *const ()),
    (10, thunks::reset as *const ()),
    (12, thunks::plain::<12> as *const ()),
    (13, thunks::plain::<13> as *const ()),
    (14, thunks::plain::<14> as *const ()),
    (15, thunks::plain::<15> as *const ()),
    (16, thunks::copy_texture_region as *const ()),
    (17, thunks::plain::<17> as *const ()),
    (19, thunks::plain::<19> as *const ()),
    (20, thunks::plain::<20> as *const ()),
    (21, thunks::viewports as *const ()),
    (22, thunks::scissors as *const ()),
    (23, thunks::blend_factor as *const ()),
    (24, thunks::plain::<24> as *const ()),
    (25, thunks::plain::<25> as *const ()),
    (26, thunks::barrier as *const ()),
    (28, thunks::plain::<28> as *const ()),
    (29, thunks::plain::<29> as *const ()),
    (30, thunks::plain::<30> as *const ()),
    (32, thunks::heaps as *const ()),
    (35, thunks::compute_table as *const ()),
    (36, thunks::graphics_table as *const ()),
    (37, thunks::plain::<37> as *const ()),
    (38, thunks::plain::<38> as *const ()),
    (39, thunks::compute_constants as *const ()),
    (40, thunks::graphics_constants as *const ()),
    (41, thunks::plain::<41> as *const ()),
    (42, thunks::plain::<42> as *const ()),
    (43, thunks::compute_srv as *const ()),
    (44, thunks::graphics_srv as *const ()),
    (45, thunks::compute_uav as *const ()),
    (46, thunks::graphics_uav as *const ()),
    (47, thunks::index_buffer as *const ()),
    (48, thunks::vertex_buffers as *const ()),
    (50, thunks::targets as *const ()),
    (51, thunks::clear_dsv as *const ()),
    (52, thunks::clear_rtv as *const ()),
    (59, thunks::plain::<59> as *const ()),
    (60, thunks::plain::<60> as *const ()),
    (68, thunks::depth_bounds as *const ()),
    (69, thunks::plain::<69> as *const ()),
    (70, thunks::plain::<70> as *const ()),
    (71, thunks::plain::<71> as *const ()),
    (72, thunks::plain::<72> as *const ()),
    (78, thunks::plain::<78> as *const ()),
    (83, thunks::copy_texture_region_x as *const ()),
    (84, thunks::plain::<84> as *const ()),
    (98, thunks::plain::<98> as *const ()),
    (124, thunks::set_shading_rate as *const ()),
    (127, thunks::plain::<127> as *const ()),
    (130, thunks::plain::<130> as *const ()),
    (137, thunks::reset_x as *const ()),
];

/// Thunks for methods only newer lists have ([`NEWER_METHODS`]).
const LANE_NEWER_METHODS: [(usize, *const ()); 2] = [
    (142, thunks::plain_newer::<142> as *const ()),
    (146, thunks::barrier_groups as *const ()),
];

const fn lane_list_table(newer: bool) -> [*const (); 160] {
    let mut f = list_table(newer);
    let mut i = 0;
    while i < LANE_METHODS.len() {
        let (slot, method) = LANE_METHODS[i];
        f[if newer { newer_slot(slot) } else { slot }] = method;
        i += 1;
    }
    let mut i = 0;
    while newer && i < LANE_NEWER_METHODS.len() {
        f[LANE_NEWER_METHODS[i].0] = LANE_NEWER_METHODS[i].1;
        i += 1;
    }
    f
}

static LANE_LIST_FUNCTIONS: Table<160> = Table(lane_list_table(false));
static LANE_NEWER_LIST_FUNCTIONS: Table<160> = Table(lane_list_table(true));
