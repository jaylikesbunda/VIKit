//! The host's command allocators, shared by the lists a thread records one
//! after another in a frame.
//!
//! D3D12's rules: an allocator backs any number of lists, but only one of
//! them may be recording at a time; it may be reset only once the card
//! runs no list recorded from it; a list may be reset onto any allocator of
//! its type once it is closed, its earlier submission still running or
//! not. Its memory grows with what is recorded and is reused, not given
//! back, at its reset.
//!
//! So an allocator is taken by a thread for the frame (`crate::queue`'s
//! presents) it is taken in, and every list that thread opens in that frame
//! records from it while no other list is recording from it (a second list
//! the thread has open at the same time takes a second allocator). Each
//! list opened on it holds a [`Lease`] until its recording is done with:
//! the list is opened again (its submission has finished by then), given
//! back once its flight has landed, or dropped. When the frame has moved on
//! and every lease is back, the allocator is reset and kept for the next
//! thread that needs one. The lists the card may still run hold their
//! leases, and only those: that is what keeps an allocator from being reset
//! under them, whichever thread recorded, submitted or landed them.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;

/// The kinds of allocator: for direct lists (both host queues run them,
/// unless `LARP_COMPUTE_QUEUE=compute`, `crate::queues::compute_type`),
/// for the copy queue's, and for compute lists (the title's compute lists'
/// host lists under `LARP_COMPUTE_QUEUE=compute`).
pub(crate) const DIRECT: usize = 0;
pub(crate) const COPY: usize = 1;
pub(crate) const COMPUTE: usize = 2;
const KINDS: [D3D12_COMMAND_LIST_TYPE; 3] =
    [D3D12_COMMAND_LIST_TYPE_DIRECT, D3D12_COMMAND_LIST_TYPE_COPY, D3D12_COMMAND_LIST_TYPE_COMPUTE];

/// One allocator and what it is used for.
struct Pooled {
    allocator: ID3D12CommandAllocator,
    kind: usize,
    state: Mutex<State>,
}

// SAFETY: D3D12 allocators may be used from any thread; every use of this
// one (a list opened on it, its reset) is claimed under `state` first, so
// two threads never use it at once.
unsafe impl Send for Pooled {}
// SAFETY: as above.
unsafe impl Sync for Pooled {}

#[derive(Default)]
struct State {
    /// Leases out: lists recorded from it since its reset whose recording
    /// is not done with.
    leases: u32,
    /// One of those lists is recording.
    recording: bool,
    /// In a thread's allocators for the frame ([`Taken`]): lists may still
    /// be opened on it.
    taken: bool,
    /// The last frame a list was opened on it, for the counts.
    frame: u64,
    /// Lists recorded on it since its last reset (`LARP_ALLOCATOR_TRIM` spike check).
    lists_since_reset: u32,
}

impl Drop for Pooled {
    fn drop(&mut self) {
        COUNTS[ALIVE].fetch_sub(1, Relaxed);
    }
}

/// What a list holds of the allocator it was opened on, until its recording
/// is done with: dropped, it gives the allocator back.
pub(crate) struct Lease {
    pooled: Arc<Pooled>,
    /// The list is recording (opened and not closed yet).
    recording: AtomicBool,
}

impl Lease {
    /// The list was closed: the allocator may take another list.
    pub(crate) fn closed(&self) {
        if self.recording.swap(false, Relaxed) {
            lock(&self.pooled).recording = false;
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        let mut state = lock(&self.pooled);
        if *self.recording.get_mut() {
            state.recording = false;
        }
        state.leases -= 1;
        if state.leases == 0 && !state.taken {
            drop(state);
            free(self.pooled.clone());
        }
    }
}

fn lock(pooled: &Pooled) -> std::sync::MutexGuard<'_, State> {
    pooled.state.lock().unwrap_or_else(|e| e.into_inner())
}

/// Allocators reset, with no list recorded from them, by kind.
static FREE: Mutex<[Vec<Arc<Pooled>>; 3]> = Mutex::new([Vec::new(), Vec::new(), Vec::new()]);

struct ResetQueue {
    pending: Mutex<Vec<Arc<Pooled>>>,
    ready: Condvar,
}

fn async_reset_enabled(value: Option<&str>) -> bool {
    value.is_some_and(|v| matches!(v.trim().to_ascii_lowercase().as_str(), "1" | "on"))
}

fn reset_queue() -> Option<&'static Arc<ResetQueue>> {
    static QUEUE: OnceLock<Option<Arc<ResetQueue>>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        if !async_reset_enabled(std::env::var("LARP_ASYNC_ALLOC_RESET").ok().as_deref()) {
            return None;
        }
        let queue = Arc::new(ResetQueue { pending: Mutex::new(Vec::new()), ready: Condvar::new() });
        let worker = queue.clone();
        if let Err(e) = std::thread::Builder::new().name("larp-alloc-reset".into()).spawn(move || {
            loop {
                let pooled = {
                    let mut pending = worker.pending.lock().unwrap_or_else(|e| e.into_inner());
                    while pending.is_empty() {
                        pending = worker.ready.wait(pending).unwrap_or_else(|e| e.into_inner());
                    }
                    pending.pop().unwrap()
                };
                reset(&pooled);
                let kind = pooled.kind;
                FREE.lock().unwrap_or_else(|e| e.into_inner())[kind].push(pooled);
            }
        }) {
            tracing::warn!(error = %e, "allocator reset worker unavailable; resetting inline");
            return None;
        }
        tracing::info!("allocator reset worker enabled (LARP_ASYNC_ALLOC_RESET)");
        Some(queue)
    }).as_ref()
}

fn enqueue(queue: &ResetQueue, mut batch: Vec<Arc<Pooled>>) {
    if batch.is_empty() { return; }
    queue.pending.lock().unwrap_or_else(|e| e.into_inner()).append(&mut batch);
    queue.ready.notify_one();
}

#[cfg(test)]
mod reset_switch_tests {
    use super::async_reset_enabled;

    #[test]
    fn reset_defaults_off_and_requires_opt_in() {
        assert!(!async_reset_enabled(None));
        for value in ["1", " ON "] {
            assert!(async_reset_enabled(Some(value)));
        }
        for value in ["", "0", " OFF ", "false", "no", "true", "other"] {
            assert!(!async_reset_enabled(Some(value)));
        }
    }
}

thread_local! {
    static FREE_BATCH: RefCell<Option<Vec<Arc<Pooled>>>> = const { RefCell::new(None) };
}

pub(crate) fn batch_free<T>(f: impl FnOnce() -> T) -> T {
    struct Flush(bool);
    impl Drop for Flush {
        fn drop(&mut self) {
            if !self.0 { return; }
            let batch = FREE_BATCH.try_with(|batch| batch.borrow_mut().take()).ok().flatten().unwrap_or_default();
            if !batch.is_empty() {
                if let Some(queue) = reset_queue() {
                    enqueue(queue, batch);
                } else {
                    for pooled in batch {
                        push_or_trim(pooled);
                    }
                }
            }
        }
    }
    let owner = FREE_BATCH.with(|batch| {
        let mut batch = batch.borrow_mut();
        if batch.is_some() { false } else { *batch = Some(Vec::new()); true }
    });
    let _flush = Flush(owner);
    f()
}

/// Resets an allocator no lease and no thread holds and keeps it for reuse.
/// (Nothing else can reach it: no thread takes it, no list is on it.)
fn reset(pooled: &Pooled) {
    // SAFETY: every list recorded from it since its reset gave its lease
    // back: none is recording, and none the card may still run.
    if let Err(e) = unsafe { pooled.allocator.Reset() } {
        crate::host::fail(format_args!("a command allocator did not reset ({e})"));
    }
    COUNTS[RESET].fetch_add(1, Relaxed);
}

/// `LARP_ALLOCATOR_TRIM=1|verify` (off when unset): release command allocators
/// that accumulated more than `SPIKE_LISTS` lists since reset or exceed
/// `FREE_CAP` kept per kind, returning peak loading memory to the driver.
const SPIKE_LISTS: u32 = 512;
const FREE_CAP: usize = 96;
static TRIMMED_SPIKE: AtomicU64 = AtomicU64::new(0);
static TRIMMED_CAP: AtomicU64 = AtomicU64::new(0);

fn trim_mode() -> u8 {
    static MODE: OnceLock<u8> = OnceLock::new();
    *MODE.get_or_init(|| {
        let raw = std::env::var("LARP_ALLOCATOR_TRIM").ok();
        let mode = parse_trim_mode(raw.as_deref());
        if mode != 0 {
            tracing::info!(
                spike_lists = SPIKE_LISTS,
                free_cap = FREE_CAP,
                verify = mode == 2,
                "command allocators: spiked and surplus ones released (LARP_ALLOCATOR_TRIM)"
            );
        }
        mode
    })
}

fn parse_trim_mode(raw: Option<&str>) -> u8 {
    match raw.map(str::trim).unwrap_or("") {
        "1" | "on" | "ON" | "true" | "TRUE" => 1,
        "verify" | "VERIFY" | "report" | "REPORT" => 2,
        _ => 0,
    }
}

fn trim_on() -> bool {
    trim_mode() != 0
}

pub(crate) fn trim_report() {
    if trim_mode() == 0 {
        return;
    }
    let spike = TRIMMED_SPIKE.swap(0, Relaxed);
    let cap = TRIMMED_CAP.swap(0, Relaxed);
    if spike > 0 || cap > 0 {
        tracing::info!(spike, cap, "allocator_trim: released {spike} spiked + {cap} surplus allocators");
    }
}

fn push_or_trim(pooled: Arc<Pooled>) {
    if trim_on() {
        let spiked = {
            let mut s = lock(&pooled);
            let n = s.lists_since_reset;
            s.lists_since_reset = 0;
            n > SPIKE_LISTS
        };
        if spiked {
            TRIMMED_SPIKE.fetch_add(1, Relaxed);
            drop(pooled);
            return;
        }
        let kind = pooled.kind;
        let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
        if free[kind].len() >= FREE_CAP {
            drop(free);
            TRIMMED_CAP.fetch_add(1, Relaxed);
            drop(pooled);
            return;
        }
        free[kind].push(pooled);
        return;
    }
    let kind = pooled.kind;
    FREE.lock().unwrap_or_else(|e| e.into_inner())[kind].push(pooled);
}

fn free(pooled: Arc<Pooled>) {
    let queue = reset_queue();
    if queue.is_none() {
        reset(&pooled);
    }
    let mut pooled = Some(pooled);
    let _ = FREE_BATCH.try_with(|batch| {
        if let Some(batch) = batch.borrow_mut().as_mut() {
            batch.push(pooled.take().unwrap());
        }
    });
    if let Some(pooled) = pooled {
        if let Some(queue) = queue {
            enqueue(queue, vec![pooled]);
        } else {
            push_or_trim(pooled);
        }
    }
}

/// A thread's allocators for the frame, by kind.
struct Taken {
    frame: u64,
    by_kind: [Vec<Arc<Pooled>>; 3],
}

impl Taken {
    /// The frame moved on (or the thread ends): its allocators take no
    /// more lists, and those with no lease out are reset.
    fn let_go(&mut self) {
        for pooled in self.by_kind.iter_mut().flat_map(std::mem::take) {
            let mut state = lock(&pooled);
            state.taken = false;
            if state.leases == 0 {
                drop(state);
                free(pooled);
            }
        }
    }
}

impl Drop for Taken {
    fn drop(&mut self) {
        self.let_go();
    }
}

thread_local! {
    static TAKEN: RefCell<Taken> = const { RefCell::new(Taken { frame: 0, by_kind: [Vec::new(), Vec::new(), Vec::new()] }) };
}

/// Opens a list on an allocator of `kind` of this thread's (`with` resets a
/// list onto it, or makes one on it): the lease it holds, and what `with`
/// gave.
fn open_with<T>(
    kind: usize,
    with: impl FnOnce(&ID3D12CommandAllocator) -> windows::core::Result<T>,
) -> windows::core::Result<(Lease, T)> {
    let frame = crate::queue::presented();
    let pooled = TAKEN
        .try_with(|taken| -> windows::core::Result<Arc<Pooled>> {
            let mut taken = taken.borrow_mut();
            if taken.frame != frame {
                taken.let_go();
                taken.frame = frame;
            }
            let found = taken.by_kind[kind].iter().find(|p| claim(p, frame)).cloned();
            match found {
                Some(p) => Ok(p),
                None => {
                    let p = take(kind, true)?;
                    claim(&p, frame);
                    taken.by_kind[kind].push(p.clone());
                    Ok(p)
                }
            }
        })
        .unwrap_or_else(|_| {
            // The thread is ending: one allocator for this list alone.
            let p = take(kind, false)?;
            claim(&p, frame);
            Ok(p)
        })?;
    let lease = Lease { pooled, recording: AtomicBool::new(true) };
    COUNTS[LISTS].fetch_add(1, Relaxed);
    let made = with(&lease.pooled.allocator)?;
    Ok((lease, made))
}

/// Claims `pooled` for a list to record on, if none is recording on it.
fn claim(pooled: &Pooled, frame: u64) -> bool {
    let mut state = lock(pooled);
    if state.recording {
        return false;
    }
    state.recording = true;
    state.leases += 1;
    state.lists_since_reset = state.lists_since_reset.saturating_add(1);
    if state.frame != frame {
        state.frame = frame;
        COUNTS[USED].fetch_add(1, Relaxed);
    }
    true
}

/// A reset allocator of `kind`, kept or made, taken by a thread (`taken`)
/// or by one list alone.
fn take(kind: usize, taken: bool) -> windows::core::Result<Arc<Pooled>> {
    let kept = FREE.lock().unwrap_or_else(|e| e.into_inner())[kind].pop();
    let kept = kept.or_else(|| {
        let queue = reset_queue()?;
        let pending = {
            let mut pending = queue.pending.lock().unwrap_or_else(|e| e.into_inner());
            pending.iter().rposition(|p| p.kind == kind).map(|i| pending.swap_remove(i))
        };
        pending.inspect(|p| reset(p))
    });
    let pooled = match kept {
        Some(p) => p,
        None => {
            let Some(host) = crate::host::host() else {
                return Err(windows::core::Error::empty());
            };
            crate::made::at(match kind { COPY => "copy command allocator", COMPUTE => "compute command allocator", _ => "command allocator" }, 0);
            // SAFETY: plain object creation.
            let allocator: ID3D12CommandAllocator = unsafe { host.device.CreateCommandAllocator(KINDS[kind]) }?;
            COUNTS[ALIVE].fetch_add(1, Relaxed);
            MADE.fetch_add(1, Relaxed);
            Arc::new(Pooled { allocator, kind, state: Mutex::default() })
        }
    };
    lock(&pooled).taken = taken;
    Ok(pooled)
}

/// Opens the closed list `list`, of `kind`, for recording on one of this
/// thread's allocators: the lease it holds until its recording is done
/// with. The list's earlier submission need not have finished.
pub(crate) fn open(kind: usize, list: &ID3D12GraphicsCommandList) -> windows::core::Result<Lease> {
    // SAFETY: a closed list of ours, onto an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { list.Reset(allocator, None) }).map(|(lease, ())| lease)
}

/// A new list of `kind`, open for recording on one of this thread's
/// allocators, and its lease.
pub(crate) fn create(kind: usize, device: &ID3D12Device) -> windows::core::Result<(Lease, ID3D12GraphicsCommandList)> {
    // SAFETY: plain object creation, on an allocator of its type no other
    // list is recording on.
    open_with(kind, |allocator| unsafe { device.CreateCommandList(0, KINDS[kind], allocator, None) })
}

/// A new list of `kind`, closed, on no allocator ([`open`] opens it).
pub(crate) fn closed_list(kind: usize, device: &ID3D12Device) -> windows::core::Result<ID3D12GraphicsCommandList> {
    use windows::core::Interface;
    // SAFETY: plain object creation.
    unsafe { device.cast::<ID3D12Device4>()?.CreateCommandList1(0, KINDS[kind], D3D12_COMMAND_LIST_FLAG_NONE) }
}

const USED: usize = 0;
const RESET: usize = 1;
const LISTS: usize = 2;
const SKIPPED: usize = 3;
const ALIVE: usize = 4;
/// Since the last report: allocators a list was opened on in a frame
/// (counted once a frame each), allocator resets, lists opened on them,
/// host lists a submission did not send as they held nothing
/// ([`skipped`]); and allocators alive.
static COUNTS: [AtomicU64; 5] = [const { AtomicU64::new(0) }; 5];
/// Allocators made since the start (`crate::ramkeep`: makes after a trim).
static MADE: AtomicU64 = AtomicU64::new(0);

/// For `crate::ramacct` and `crate::ramkeep`: allocators alive, of them
/// reset and free, and made since the start (the free list's lock, for its
/// lengths).
pub(crate) fn ram_figures() -> [u64; 3] {
    let free = FREE.lock().unwrap_or_else(|e| e.into_inner()).iter().map(Vec::len).sum::<usize>();
    [COUNTS[ALIVE].load(Relaxed), free as u64, MADE.load(Relaxed)]
}

/// `LARP_RAM_TRIM=1` (`crate::ramkeep`): of the reset and free allocators,
/// all but the last `keep` of each kind are released (taken out under the
/// free list's lock, released outside it; no list is on them and the card
/// runs none recorded from them). Returns how many were released.
pub(crate) fn ram_trim_free(keep: usize) -> u64 {
    let gone: Vec<Arc<Pooled>> = {
        let mut free = FREE.lock().unwrap_or_else(|e| e.into_inner());
        free.iter_mut().flat_map(|v| {
            let cut = v.len().saturating_sub(keep);
            v.drain(..cut).collect::<Vec<_>>()
        }).collect()
    };
    let n = gone.len() as u64;
    drop(gone);
    n
}

/// A submission did not send a host list: it was given back with nothing
/// recorded since (a title list submitted again with no reset).
pub(crate) fn skipped() {
    COUNTS[SKIPPED].fetch_add(1, Relaxed);
}

/// Since the last report (diagnostics): untouched host lists skipped without
/// submission (no work or barriers).
#[cfg(feature = "diagnostics")]
static UNTOUCHED: AtomicU64 = AtomicU64::new(0);

/// An untouched host list was skipped without submission (diagnostics).
#[cfg(feature = "diagnostics")]
pub(crate) fn skipped_untouched() {
    UNTOUCHED.fetch_add(1, Relaxed);
}

/// The report's line, per frame (every build, beside the host objects
/// made).
pub(crate) fn log(frames: f64) {
    let [used, reset, lists, skipped] = [USED, RESET, LISTS, SKIPPED].map(|i| COUNTS[i].swap(0, Relaxed));
    let free = FREE.lock().unwrap_or_else(|e| e.into_inner()).iter().map(Vec::len).sum::<usize>();
    #[cfg(feature = "diagnostics")]
    let untouched = format!(
        "; host lists skipped as untouched (no work or barriers) {:.1}",
        UNTOUCHED.swap(0, Relaxed) as f64 / frames
    );
    #[cfg(not(feature = "diagnostics"))]
    let untouched = "";
    tracing::debug!(
        "command allocators a frame: {:.1} recorded into, {:.1} lists opened on them ({:.1} an allocator), {:.1} reset; \
         {} alive, {free} of them reset and free; host lists not sent as they held nothing {:.1}{untouched}",
        used as f64 / frames,
        lists as f64 / frames,
        lists as f64 / used.max(1) as f64,
        reset as f64 / frames,
        COUNTS[ALIVE].load(Relaxed),
        skipped as f64 / frames,
    );
}
