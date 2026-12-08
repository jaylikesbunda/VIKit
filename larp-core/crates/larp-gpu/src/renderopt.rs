//! Render-side lock relief, ported from the newer source tree of this layer
//! (GPL-3.0-or-later, as ours; its descriptor view-table stripes and mirror,
//! and its `LARP_OPT_RELEASE_HELD`), fitted to ours. Every switch is off when
//! unset, and then each hook is one cached load and today's code runs.
//!
//! - `LARP_VIEW_STRIPES=1|verify`: the view table's record keys
//!   (`descriptor::host::HostHeap` `made`) as atomics behind [`STRIPES`]
//!   cache-line-apart locks chosen by slot index, instead of one lock over
//!   the whole vector. Every path that took the one lock takes the stripe of
//!   the one slot it reads or writes; no path takes two stripes of one heap
//!   (today's code never takes the one lock while holding it: it would
//!   deadlock on itself). `verify`: the old vector kept beside, written with
//!   every key under its own lock; 1 in 1,024 stripe releases compares the
//!   slot's key with it, and at most once a second the whole table is
//!   compared with every stripe held (taken in ascending order, from a thread
//!   holding none). Must be zero: keys that differed, a second stripe of one
//!   heap taken by a thread that held one, a key read or written under
//!   another slot's stripe.
//! - `LARP_OPT_VIEW_MIRROR=1|verify` (separate): a RAM copy of the stride
//!   table, so an unchanged stride is not written again into the card-mapped
//!   table, and a bitmap of the title slots that hold buffer views, so a
//!   making of a non-buffer view into a slot that held none skips the buffer
//!   set's lock. (Their third part, a per-slot null kind that skips making the
//!   same null again, is left out; their view-kind bits in the stride word
//!   belong to a shader change and are left out.) `verify`: 1 in 1,024 skips
//!   checked (the card-mapped dword read back; the buffer set looked at under
//!   its lock); must be zero: strides that differed, bits that differed.
//! - `LARP_OPT_RELEASE_HELD=1|verify`: (a) `queue::release_held` from a
//!   title queue call, the helper or the value watcher returns at once when
//!   another pass holds the release lock and leaves a flag; the holder runs
//!   one more pass (not forced) when it finds the flag after letting the lock
//!   go. Fence signals and the present still wait for the lock. (b) Host
//!   resources retired (`host::retire`) are let go by a reaper thread, in
//!   slices of at most [`SLICE`], instead of on the thread that buries them:
//!   only once their submission has finished, as before (a resource is handed
//!   over at `host::bury` with the number it waited for at or below the
//!   finished count, or at `host::retire` when nothing was running). The
//!   backlog is bounded ([`MOST_OBJECTS`] objects, [`MOST_BYTES`] bytes named
//!   by last references): a hand-over that would pass the bound is dropped
//!   where it is, as today. Must be zero (verify and live): resources handed
//!   over before their submission finished, a backlog past its bound.

use std::cell::Cell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{Condvar, Mutex, MutexGuard, OnceLock};
use std::time::Instant;

use windows::Win32::Graphics::Direct3D12::{D3D12_RESOURCE_DIMENSION_BUFFER, ID3D12Resource};

/// 0 off, 1 on, 2 verify (read once).
fn mode(var: &'static str, what: &'static str) -> u8 {
    let v = std::env::var(var).unwrap_or_default();
    let m = match v.trim() {
        "" | "0" | "off" => 0,
        "1" | "on" | "live" => 1,
        "verify" => 2,
        other => {
            tracing::warn!(value = other, "{var}: 1 or verify; anything else is off");
            0
        }
    };
    if m != 0 {
        tracing::info!("{what} ({var}={}); a line every 5 s and at exit", if m == 2 { "verify" } else { "1" });
        static ONCE: AtomicBool = AtomicBool::new(false);
        if !ONCE.swap(true, Relaxed) {
            crate::stall::on_exit(at_exit);
        }
    }
    m
}

/// `LARP_VIEW_STRIPES`: 0 off, 1 on, 2 verify.
pub(crate) fn view_stripes() -> u8 {
    static M: OnceLock<u8> = OnceLock::new();
    *M.get_or_init(|| mode("LARP_VIEW_STRIPES", "view table: striped locks"))
}

/// `LARP_OPT_VIEW_MIRROR`: 0 off, 1 on, 2 verify.
pub(crate) fn view_mirror() -> u8 {
    static M: OnceLock<u8> = OnceLock::new();
    *M.get_or_init(|| mode("LARP_OPT_VIEW_MIRROR", "view table: stride copy and buffer-slot bitmap"))
}

/// `LARP_OPT_RELEASE_HELD`: 0 off, 1 on, 2 verify.
pub(crate) fn release_held() -> u8 {
    static M: OnceLock<u8> = OnceLock::new();
    *M.get_or_init(|| mode("LARP_OPT_RELEASE_HELD", "release lock: passes that do not wait, retired resources reaped"))
}

/// Counts, zeroed at each line unless said otherwise.
#[derive(Clone, Copy)]
pub(crate) enum C {
    // -- stripes
    /// Must be zero: keys that differed from the old vector kept beside.
    MadeDiffers,
    /// Keys compared (sampled and whole-table).
    MadeCompared,
    /// Whole-table compares, and their time in ns.
    Sweeps,
    SweepNs,
    /// Must be zero: a stripe of a heap taken by a thread holding one of it.
    TwoStripes,
    /// Must be zero: a key read or written under another slot's stripe.
    WrongStripe,
    // -- mirror
    StrideWrites,
    StrideSkipped,
    BufferLockSkipped,
    /// Must be zero.
    StrideDiffers,
    BufferBitDiffers,
    MirrorChecked,
    // -- release
    /// Speculative passes that found the lock held and left it to the holder.
    Left,
    /// Extra passes a holder ran for a flag it found.
    Reruns,
    /// Flags found with the lock taken by another (that one reruns).
    HandedOn,
    /// Resources handed to the reaper; of them at once (no submission ran).
    Queued,
    QueuedAtOnce,
    /// Resources dropped where they were because the backlog was full.
    InlineOverBound,
    /// Resources the reaper let go; its slices; their ns.
    Reaped,
    Slices,
    SliceNs,
    /// Must be zero.
    ReapedUnfinished,
    BacklogOverBound,
}
const N: usize = C::BacklogOverBound as usize + 1;
static COUNTS: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static LONGEST_SLICE_NS: AtomicU64 = AtomicU64::new(0);

#[inline]
pub(crate) fn add(c: C, n: u64) {
    COUNTS[c as usize].fetch_add(n, Relaxed);
}

// ---- view table stripes ------------------------------------------------------

/// Locks a heap's record table is split into (a power of two).
pub(crate) const STRIPES: usize = 64;

#[repr(align(64))]
struct Stripe(Mutex<()>);

/// A heap's record keys behind striped locks (`LARP_VIEW_STRIPES`).
pub(crate) struct Striped {
    locks: Box<[Stripe]>,
    keys: Box<[AtomicU64]>,
    /// `verify`: the old vector, written with every key.
    shadow: Option<Mutex<Vec<u64>>>,
}

thread_local! {
    /// The striped table this thread holds a stripe of (0: none).
    static HELD: Cell<usize> = const { Cell::new(0) };
    /// Stripe releases, for the 1-in-1,024 compare.
    static RELEASES: Cell<u32> = const { Cell::new(0) };
}

/// The last whole-table compare (ms since [`epoch`]).
static SWEEP_MS: AtomicU64 = AtomicU64::new(0);

impl Striped {
    /// The table of `count` slots, all 0 (a slot that shows nothing), if
    /// the switch is on.
    pub(crate) fn new(count: usize) -> Option<Box<Self>> {
        let m = view_stripes();
        (m != 0).then(|| {
            Box::new(Striped {
                locks: (0..STRIPES).map(|_| Stripe(Mutex::new(()))).collect(),
                keys: (0..count).map(|_| AtomicU64::new(0)).collect(),
                shadow: (m == 2).then(|| Mutex::new(vec![0; count])),
            })
        })
    }

    fn stripe(&self, index: u32) -> &Mutex<()> {
        &self.locks[index as usize & (STRIPES - 1)].0
    }

    /// The stripe of slot `index`, taken at `site` (counted and timed by
    /// `LARP_RENDER_LOCKS=report` as the one lock is).
    pub(crate) fn lock(&self, index: u32, site: crate::renderlocks::Site) -> StripeGuard<'_> {
        let me = self as *const Self as usize;
        let verify = self.shadow.is_some();
        let before = HELD.with(Cell::get);
        if verify {
            if before == me {
                add(C::TwoStripes, 1);
            } else if before == 0 {
                self.sweep_due();
            }
        }
        let guard = crate::renderlocks::view_lock(self.stripe(index), site);
        HELD.with(|h| h.set(me));
        StripeGuard { _guard: guard, table: self, index, before }
    }

    /// `verify`: once a second, every key compared with the old vector,
    /// all stripes held (taken in ascending order by a thread that holds
    /// none; every other path holds at most one, so none waits for this
    /// one while holding a stripe it wants).
    fn sweep_due(&self) {
        let now = epoch().elapsed().as_millis() as u64;
        let last = SWEEP_MS.load(Relaxed);
        if now.saturating_sub(last) < 1_000 || SWEEP_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
            return;
        }
        let Some(shadow) = &self.shadow else { return };
        let began = Instant::now();
        let held: Vec<MutexGuard<'_, ()>> =
            self.locks.iter().map(|s| s.0.lock().unwrap_or_else(|e| e.into_inner())).collect();
        let old = shadow.lock().unwrap_or_else(|e| e.into_inner());
        let differs = self.keys.iter().zip(old.iter()).filter(|(k, o)| k.load(Relaxed) != **o).count() as u64;
        drop(old);
        drop(held);
        add(C::MadeDiffers, differs);
        add(C::MadeCompared, self.keys.len() as u64);
        add(C::Sweeps, 1);
        add(C::SweepNs, began.elapsed().as_nanos() as u64);
        if differs > 0 {
            tracing::error!(differs, "LARP_VIEW_STRIPES=verify: record keys differ from the old vector (must be zero)");
        }
    }

    /// Slot `index`'s key read with no stripe held: a hint only
    /// (`LARP_TEX_BEFORE_LOCK=1`, `descriptor::host` `HostHeap::make_ahead`).
    pub(crate) fn peek(&self, index: u32) -> Option<u64> {
        self.keys.get(index as usize).map(|k| k.load(Relaxed))
    }

    /// Slot `index`'s key, under its stripe (diagnostics readers).
    #[cfg_attr(not(feature = "diagnostics"), allow(dead_code))]
    pub(crate) fn key(&self, index: u32) -> Option<u64> {
        let _g = self.stripe(index).lock().unwrap_or_else(|e| e.into_inner());
        self.keys.get(index as usize).map(|k| k.load(Relaxed))
    }
}

/// A slot's stripe, held; its key read and written through it.
pub(crate) struct StripeGuard<'a> {
    _guard: MutexGuard<'a, ()>,
    table: &'a Striped,
    index: u32,
    before: usize,
}

impl StripeGuard<'_> {
    #[inline]
    fn check(&self, i: usize) {
        if self.table.shadow.is_some() && i & (STRIPES - 1) != self.index as usize & (STRIPES - 1) {
            add(C::WrongStripe, 1);
        }
    }

    /// Slot `i`'s key (it panics out of range, as the vector did).
    #[inline]
    pub(crate) fn get(&self, i: usize) -> u64 {
        self.check(i);
        self.table.keys[i].load(Relaxed)
    }

    #[inline]
    pub(crate) fn set(&mut self, i: usize, key: u64) {
        self.check(i);
        self.table.keys[i].store(key, Relaxed);
        if let Some(shadow) = &self.table.shadow
            && let Some(old) = shadow.lock().unwrap_or_else(|e| e.into_inner()).get_mut(i)
        {
            *old = key;
        }
    }

    /// Slot `i`'s key, the slot left 0 (`None` out of range).
    #[inline]
    pub(crate) fn take(&mut self, i: usize) -> Option<u64> {
        self.check(i);
        let key = self.table.keys.get(i)?.swap(0, Relaxed);
        if let Some(shadow) = &self.table.shadow
            && let Some(old) = shadow.lock().unwrap_or_else(|e| e.into_inner()).get_mut(i)
        {
            *old = 0;
        }
        Some(key)
    }
}

impl Drop for StripeGuard<'_> {
    fn drop(&mut self) {
        HELD.with(|h| h.set(self.before));
        let Some(shadow) = &self.table.shadow else { return };
        let n = RELEASES.with(|r| {
            let n = r.get().wrapping_add(1);
            r.set(n);
            n
        });
        if n % 1024 != 0 {
            return;
        }
        // Still under the stripe (the guard's lock goes after this).
        let i = self.index as usize;
        let Some(key) = self.table.keys.get(i).map(|k| k.load(Relaxed)) else { return };
        let old = shadow.lock().unwrap_or_else(|e| e.into_inner()).get(i).copied();
        add(C::MadeCompared, 1);
        if old != Some(key) {
            add(C::MadeDiffers, 1);
        }
    }
}

// ---- view mirror ---------------------------------------------------------------

/// `LARP_OPT_VIEW_MIRROR` state of a view heap.
pub(crate) struct Mirror {
    /// The stride table's words as last written (RAM).
    strides: Box<[std::sync::atomic::AtomicU32]>,
    /// Title slots in the buffer set, a bit each.
    buffers: Box<[AtomicU64]>,
    verify: bool,
}

thread_local! {
    static MIRROR_SKIPS: Cell<u32> = const { Cell::new(0) };
}

fn sampled() -> bool {
    MIRROR_SKIPS.with(|s| {
        let n = s.get().wrapping_add(1);
        s.set(n);
        n % 1024 == 0
    })
}

impl Mirror {
    /// For a view heap of `slots` title slots and a stride table of
    /// `words` dwords (zeroed at its making), if the switch is on.
    pub(crate) fn new(slots: usize, words: usize) -> Option<Box<Self>> {
        let m = view_mirror();
        (m != 0).then(|| {
            Box::new(Mirror {
                strides: (0..words).map(|_| std::sync::atomic::AtomicU32::new(0)).collect(),
                buffers: (0..slots.div_ceil(64)).map(|_| AtomicU64::new(0)).collect(),
                verify: m == 2,
            })
        })
    }

    /// Whether the stride word `index` must be written with `value`
    /// (noted as written). `mapped`: the card-mapped word, read back only
    /// for a sampled check in `verify`. Called under the slot's lock.
    pub(crate) fn stride_changes(&self, index: u32, value: u32, mapped: *const u32) -> bool {
        let Some(held) = self.strides.get(index as usize) else { return true };
        if held.swap(value, Relaxed) != value {
            add(C::StrideWrites, 1);
            return true;
        }
        add(C::StrideSkipped, 1);
        if self.verify && sampled() {
            add(C::MirrorChecked, 1);
            // SAFETY: the word of the mapping the caller would have written.
            if unsafe { mapped.read_volatile() } != value {
                add(C::StrideDiffers, 1);
            }
        }
        false
    }

    /// Whether slot `index` is in the buffer set (by the bitmap).
    pub(crate) fn is_buffer(&self, index: u32) -> bool {
        self.buffers.get(index as usize >> 6).is_some_and(|w| w.load(Relaxed) & 1 << (index & 63) != 0)
    }

    /// The bitmap follows the buffer set (called under its lock).
    pub(crate) fn set_buffer(&self, index: u32, on: bool) {
        if let Some(w) = self.buffers.get(index as usize >> 6) {
            if on {
                w.fetch_or(1 << (index & 63), Relaxed);
            } else {
                w.fetch_and(!(1 << (index & 63)), Relaxed);
            }
        }
    }

    /// A buffer-set lock skipped for slot `index`; `verify`: sampled, the
    /// set asked under its lock by `in_set`.
    pub(crate) fn skipped(&self, in_set: impl FnOnce() -> bool) {
        add(C::BufferLockSkipped, 1);
        if self.verify && sampled() {
            add(C::MirrorChecked, 1);
            if in_set() {
                add(C::BufferBitDiffers, 1);
            }
        }
    }
}

// ---- release: the reaper -------------------------------------------------------

/// The reaper's backlog bound: objects (about six frames of the measured
/// 2,634 drops a frame) and bytes named by last references (an estimate).
pub(crate) const MOST_OBJECTS: usize = 16_384;
pub(crate) const MOST_BYTES: u64 = 64 << 20;
/// Objects the reaper lets go between looks at its backlog.
pub(crate) const SLICE: usize = 256;

/// A host resource to let go. D3D12 objects are free-threaded: their last
/// release may run on any thread.
struct Reaped(ID3D12Resource, u64);
// SAFETY: as above; nothing else is in it.
unsafe impl Send for Reaped {}

struct Backlog {
    items: Vec<Reaped>,
    bytes: u64,
}
static BACKLOG: Mutex<Backlog> = Mutex::new(Backlog { items: Vec::new(), bytes: 0 });
static WAKE: Condvar = Condvar::new();
static PEAK: [AtomicU64; 2] = [const { AtomicU64::new(0) }; 2];

/// Bytes the release of `r` frees if it is the last reference (an
/// estimate for textures: 4 bytes a texel, a third more with levels).
fn last_bytes(r: &ID3D12Resource) -> u64 {
    if crate::host::references(r) != 1 {
        return 0;
    }
    // SAFETY: a live resource.
    let d = unsafe { r.GetDesc() };
    if d.Dimension == D3D12_RESOURCE_DIMENSION_BUFFER {
        return d.Width;
    }
    let texels = d.Width * u64::from(d.Height) * u64::from(d.DepthOrArraySize);
    texels * 4 * if d.MipLevels > 1 { 4 } else { 3 } / 3
}

fn reaper_started() -> bool {
    static STARTED: OnceLock<bool> = OnceLock::new();
    *STARTED.get_or_init(|| {
        std::thread::Builder::new()
            .name("larp-reaper".into())
            .spawn(reaper)
            .inspect_err(|e| tracing::warn!(error = %e, "LARP_OPT_RELEASE_HELD: no reaper thread; retired resources go as before"))
            .is_ok()
    })
}

fn reaper() {
    // Below the title's threads and ours that it waits for.
    // SAFETY: a plain call on our own thread.
    unsafe {
        use windows::Win32::System::Threading::*;
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
    }
    loop {
        let slice: Vec<Reaped> = {
            let mut b = BACKLOG.lock().unwrap_or_else(|e| e.into_inner());
            while b.items.is_empty() {
                b = WAKE.wait(b).unwrap_or_else(|e| e.into_inner());
            }
            let at = b.items.len().saturating_sub(SLICE);
            let slice = b.items.split_off(at);
            b.bytes = b.bytes.saturating_sub(slice.iter().map(|r| r.1).sum());
            slice
        };
        let n = slice.len() as u64;
        let began = Instant::now();
        if crate::hoststall::on() {
            // `LARP_HOST_STALL`: each release of the slice timed.
            crate::hoststall::set_role(crate::hoststall::C_REAPER);
            crate::hoststall::reaper_slice();
            for r in slice {
                let _t = crate::hoststall::begin(crate::hoststall::Kind::ReaperRelease, r.1);
                drop(r);
            }
        } else {
            drop(slice);
        }
        let ns = began.elapsed().as_nanos() as u64;
        add(C::Reaped, n);
        add(C::Slices, 1);
        add(C::SliceNs, ns);
        LONGEST_SLICE_NS.fetch_max(ns, Relaxed);
        maybe_line();
        std::thread::yield_now();
    }
}

/// Hands `resources` (whose submissions, the highest `waited`, have
/// finished: `finished`) to the reaper; what the bound or a missing reaper
/// refuses is given back to be dropped where it is. `at_once`: retired
/// with nothing running.
pub(crate) fn reap(resources: Vec<ID3D12Resource>, waited: u64, at_once: bool) -> Vec<ID3D12Resource> {
    if resources.is_empty() || !reaper_started() {
        return resources;
    }
    // The fence rule: nothing goes before the card has finished with it.
    if waited > crate::host::finished() {
        add(C::ReapedUnfinished, resources.len() as u64);
        tracing::error!(waited, "LARP_OPT_RELEASE_HELD: resources handed over before their submission finished (must be zero); dropped where they are, as without the switch");
        return resources;
    }
    let items: Vec<Reaped> = resources
        .into_iter()
        .map(|r| {
            let b = last_bytes(&r);
            Reaped(r, b)
        })
        .collect();
    let bytes: u64 = items.iter().map(|r| r.1).sum();
    let n = items.len();
    let mut b = BACKLOG.lock().unwrap_or_else(|e| e.into_inner());
    if b.items.len() + n > MOST_OBJECTS || b.bytes + bytes > MOST_BYTES {
        drop(b);
        add(C::InlineOverBound, n as u64);
        return items.into_iter().map(|r| r.0).collect();
    }
    b.items.extend(items);
    b.bytes += bytes;
    let (now_n, now_b) = (b.items.len() as u64, b.bytes);
    drop(b);
    WAKE.notify_one();
    PEAK[0].fetch_max(now_n, Relaxed);
    PEAK[1].fetch_max(now_b, Relaxed);
    if now_n > MOST_OBJECTS as u64 || now_b > MOST_BYTES {
        add(C::BacklogOverBound, 1);
    }
    add(C::Queued, n as u64);
    if at_once {
        add(C::QueuedAtOnce, n as u64);
    }
    Vec::new()
}

/// `T` as a host resource, if it is one (the reaper takes only those).
pub(crate) fn as_resource<T: 'static>(object: T) -> Result<ID3D12Resource, T> {
    let mut slot = Some(object);
    if let Some(r) =
        (&mut slot as &mut dyn std::any::Any).downcast_mut::<Option<ID3D12Resource>>().and_then(Option::take)
    {
        return Ok(r);
    }
    // Not a resource: the slot was not touched.
    match slot {
        Some(object) => Err(object),
        None => unreachable!("only a resource is taken"),
    }
}

// ---- the line --------------------------------------------------------------------

fn epoch() -> Instant {
    static AT: OnceLock<Instant> = OnceLock::new();
    *AT.get_or_init(Instant::now)
}

static LINE_MS: AtomicU64 = AtomicU64::new(0);
static LINE_FRAME: AtomicU64 = AtomicU64::new(0);

/// Whether any of the three switches is on.
pub(crate) fn any() -> bool {
    view_stripes() != 0 || view_mirror() != 0 || release_held() != 0
}

/// A line if 5 s have passed (any hook may call it).
pub(crate) fn maybe_line() {
    let now = epoch().elapsed().as_millis() as u64;
    let last = LINE_MS.load(Relaxed);
    if now.saturating_sub(last) >= 5_000 && LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_ok() {
        line("the last 5 s");
    }
}

fn at_exit() {
    line("at exit, since the last line");
    tracing::info!(
        "render opt: at exit: reaper backlog peak {} objects, {:.1} MB named by last references (bounds {} and {} MB)",
        PEAK[0].load(Relaxed),
        PEAK[1].load(Relaxed) as f64 / 1048576.0,
        MOST_OBJECTS,
        MOST_BYTES >> 20
    );
}

fn line(when: &str) {
    let frame = crate::frame::current();
    let frames = frame.saturating_sub(LINE_FRAME.swap(frame, Relaxed)).max(1) as f64;
    let c: [u64; N] = std::array::from_fn(|i| COUNTS[i].swap(0, Relaxed));
    let per = |x: C| c[x as usize] as f64 / frames;
    let longest = LONGEST_SLICE_NS.swap(0, Relaxed);
    let (now_n, now_b) = {
        let b = BACKLOG.lock().unwrap_or_else(|e| e.into_inner());
        (b.items.len(), b.bytes)
    };
    let must = c[C::MadeDiffers as usize]
        + c[C::TwoStripes as usize]
        + c[C::WrongStripe as usize]
        + c[C::StrideDiffers as usize]
        + c[C::BufferBitDiffers as usize]
        + c[C::ReapedUnfinished as usize]
        + c[C::BacklogOverBound as usize];
    tracing::info!(
        "render opt per frame, {when} ({frames:.0} frames): STRIPES {} keys compared, differed {} (must be 0), second stripe \
         taken {} (must be 0), wrong stripe {} (must be 0), {} whole-table compares {:.3} ms; MIRROR stride writes {:.1}, \
         unchanged skipped {:.1}, buffer-set locks skipped {:.1}, checked {}, strides differed {} (must be 0), bits differed \
         {} (must be 0); RELEASE passes left to the holder {:.2}, reruns {:.2}, flags handed on {:.2}; reaper queued {:.1} \
         ({:.1} at once), dropped inline over the bound {:.1}, reaped {:.1} in {:.2} slices ({:.3} ms, longest slice {:.3} ms), \
         backlog now {now_n} objects {:.1} MB, peak {} objects {:.1} MB (bounds {} / {} MB); handed over unfinished {} (must \
         be 0), backlog over bound {} (must be 0); must-be-zero total {must}",
        c[C::MadeCompared as usize],
        c[C::MadeDiffers as usize],
        c[C::TwoStripes as usize],
        c[C::WrongStripe as usize],
        c[C::Sweeps as usize],
        c[C::SweepNs as usize] as f64 / 1e6,
        per(C::StrideWrites),
        per(C::StrideSkipped),
        per(C::BufferLockSkipped),
        c[C::MirrorChecked as usize],
        c[C::StrideDiffers as usize],
        c[C::BufferBitDiffers as usize],
        per(C::Left),
        per(C::Reruns),
        per(C::HandedOn),
        per(C::Queued),
        per(C::QueuedAtOnce),
        per(C::InlineOverBound),
        per(C::Reaped),
        per(C::Slices),
        c[C::SliceNs as usize] as f64 / 1e6 / frames,
        longest as f64 / 1e6,
        now_b as f64 / 1048576.0,
        PEAK[0].load(Relaxed),
        PEAK[1].load(Relaxed) as f64 / 1048576.0,
        MOST_OBJECTS,
        MOST_BYTES >> 20,
        c[C::ReapedUnfinished as usize],
        c[C::BacklogOverBound as usize],
    );
}
