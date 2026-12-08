//! `LARP_PRESENT_QUEUE` (ours, off by default): the present on a queue of
//! its own, and the layer's own lists off the main graphics queue.
//!
//! Why: on D3D12 frame generation blocks the queue the swap chain presents
//! on until its work has run (`sl_dlss_g.h` `DLSSGQueueParallelismMode`:
//! "client's presenting queue is blocked until DLSSG workload execution
//! completes"; the parallel mode is Vulkan only). The swap chain was made on
//! the host's graphics queue, which carries the title's next lists, so those
//! stood behind frame generation every frame.
//!
//! Part `present`: a second direct queue owns the swap chain and runs
//! nothing but the presents. The picture (planes, UI, the area filter, the
//! layer's panel) is still put into the swap chain's buffer by the present's
//! copy on the graphics queue, as before; the hand-over is a fence: the
//! present queue waits on the graphics queue's hand fence, signalled behind
//! the frame's last list (the copy), before it presents; and the graphics
//! queue waits on the present queue's fence, signalled behind the previous
//! present, before any list of ours that writes a swap chain buffer or the
//! frame generation inputs (the tag list, the copy, the layer's own frame
//! generation lists). The buffer is handed over in the present (= common)
//! state. Since the present queue is blocked behind the previous frame's
//! frame generation, that fence also covers the frame generation inputs
//! (guide 15.1: inputs modified on a non-presenting queue only after the
//! generation consumed them).
//!
//! Part `own`: the layer's own lists sent ahead of a submission. Of them,
//! the texture events' uploads whose every texture is filled for the first
//! time (never readable by any list: made in the copy-destination state,
//! cut from heap space no flight may still read, `crate::texheap`) go to a
//! third direct queue; the graphics queue (and the compute queue) wait on
//! its fence at once, and a list of ours on the graphics queue moves the
//! textures from common to the shader-read state. Everything else stays:
//! the ray-tracing structure builds are recorded inside title lists
//! (`crate::rt`, read skinned vertices written earlier on the same list);
//! the mip handles' copies and refilled textures' uploads write textures
//! lists in the air may read through views picked from a heap (not tracked);
//! the uploads into texture objects likewise.
//!
//! Modes: unset/0 off; `report` (nothing moves: timestamps around the
//! present and inside the layer's own lists, read back late); `verify`
//! (report plus the hand-over bookkeeping as if live, must-be-zero
//! counters); `1` (live, same counters). `LARP_PRESENT_QUEUE_PARTS`:
//! `present`, `own`, or both (default).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
use std::sync::{Mutex, OnceLock};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::DXGI_SAMPLE_DESC;
use windows::core::Interface;

use super::Host;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Mode {
    Off,
    Report,
    Verify,
    Live,
}

fn name(m: Mode) -> &'static str {
    match m {
        Mode::Off => "off",
        Mode::Report => "report",
        Mode::Verify => "verify",
        Mode::Live => "1",
    }
}

/// The switch's value, read once.
pub(crate) fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let v = std::env::var("LARP_PRESENT_QUEUE").unwrap_or_default();
        let m = match v.trim() {
            "" | "0" => Mode::Off,
            "report" => Mode::Report,
            "verify" => Mode::Verify,
            "1" => Mode::Live,
            other => {
                tracing::warn!(value = other, "LARP_PRESENT_QUEUE: report, verify or 1; anything else is off");
                Mode::Off
            }
        };
        if m != Mode::Off {
            crate::stall::on_exit(at_exit);
            let (present, own) = parts();
            tracing::info!(
                mode = name(m),
                present,
                own,
                "present queue (LARP_PRESENT_QUEUE): {}",
                match m {
                    Mode::Live => "live: the parts named run on queues of their own",
                    Mode::Verify => "nothing moves; the hand-over is bookkept as if live",
                    _ => "nothing moves; the main queue's time at the present and in the layer's own lists is measured",
                }
            );
        }
        m
    })
}

/// `LARP_PRESENT_QUEUE_PARTS`: (present, own); unset: both.
fn parts() -> (bool, bool) {
    static PARTS: OnceLock<(bool, bool)> = OnceLock::new();
    *PARTS.get_or_init(|| {
        let v = std::env::var("LARP_PRESENT_QUEUE_PARTS").unwrap_or_default();
        if v.trim().is_empty() {
            return (true, true);
        }
        let mut p = (false, false);
        for part in v.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            match part {
                "present" => p.0 = true,
                "own" => p.1 = true,
                other => tracing::warn!(part = other, "LARP_PRESENT_QUEUE_PARTS: present or own; this one is left out"),
            }
        }
        p
    })
}

fn present_on() -> bool {
    mode() != Mode::Off && parts().0
}

fn own_on() -> bool {
    mode() != Mode::Off && parts().1
}

/// Queues by index in [`Side`]: the host's graphics queue, the present
/// queue, the own queue.
const MAIN: usize = 0;
const PQ: usize = 1;
const OQ: usize = 2;

// What the timestamps measure (kinds), each summed in microseconds and counted.
const K_MAIN_PRESENT: usize = 0;
const K_PQ_PRESENT: usize = 1;
const K_MAIN_BEHIND: usize = 2;
const K_MIPS: usize = 3;
const K_TEX_FRESH: usize = 4;
const K_TEX_REFILL: usize = 5;
const K_OBJECTS: usize = 6;
const K_TEX_MOVED: usize = 7;
const KINDS: usize = 8;

/// The layer's own lists that take timestamps ([`own_begin`]).
#[derive(Clone, Copy)]
pub(crate) enum Own {
    Mips,
    TexturesFresh,
    TexturesRefill,
    Objects,
    TexturesMoved,
}

impl Own {
    fn kind(self) -> usize {
        match self {
            Own::Mips => K_MIPS,
            Own::TexturesFresh => K_TEX_FRESH,
            Own::TexturesRefill => K_TEX_REFILL,
            Own::Objects => K_OBJECTS,
            Own::TexturesMoved => K_TEX_MOVED,
        }
    }
}

// Counters, since the start.
const C_FRAMES: usize = 0;
const C_PRESENTS: usize = 1;
const C_RT_BUILDS: usize = 2;
const C_RT_LISTS: usize = 3;
const C_TEX_FRESH: usize = 4;
const C_TEX_REFILL: usize = 5;
const C_MIPS: usize = 6;
const C_OBJECTS: usize = 7;
const C_TEX_MOVED: usize = 8;
const C_FG_NOT_OK: usize = 9;
const C_DROPPED: usize = 10;
const C_REMOVED: usize = 11;
// Must be zero.
const Z_PRESENT_EARLY: usize = 12;
const Z_NOT_COMMON: usize = 13;
const Z_TITLE_BEFORE_LAYER: usize = 14;
const Z_LAYER_BEFORE_INPUT: usize = 15;
const Z_CYCLE: usize = 16;
const Z_WRITE_UNWAITED: usize = 17;
const N: usize = 18;

static TOTAL: [AtomicU64; N] = [const { AtomicU64::new(0) }; N];
static SUM_US: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];
static COUNT: [AtomicU64; KINDS] = [const { AtomicU64::new(0) }; KINDS];

fn add(at: usize, n: u64) {
    TOTAL[at].fetch_add(n, Relaxed);
}

/// A must-be-zero counter rose: counted, and said the first few times.
fn broke(at: usize, what: std::fmt::Arguments) {
    add(at, 1);
    static SAID: AtomicU64 = AtomicU64::new(0);
    if SAID.fetch_add(1, Relaxed) < 16 {
        tracing::error!("present queue (LARP_PRESENT_QUEUE): must be zero, rose: {what}");
    }
}

/// Timestamp pairs in the ring.
const PAIRS: u32 = 1024;

/// The timestamps: a heap of `2 * PAIRS`, the read-back buffer they are
/// resolved into (mapped for the run), what waits to be read.
struct Stamps {
    heap: ID3D12QueryHeap,
    back: ID3D12Resource,
    at: *const u64,
    next: AtomicU64,
    pending: Mutex<VecDeque<Pending>>,
    /// Pairs taken at the present, until the present is made.
    present: Mutex<(Option<u32>, Option<u32>)>,
}

struct Pending {
    kind: usize,
    slot: u32,
    queue: usize,
    value: u64,
}

/// A list of ours for timestamps and barriers only, with the queue it went
/// to and the value of that queue's tick fence behind it.
struct Tiny {
    allocator: ID3D12CommandAllocator,
    list: ID3D12GraphicsCommandList,
    queue: usize,
    value: u64,
}

struct Side {
    /// The present queue (live, part present) and the own queue (live,
    /// part own); `MAIN` is the host's graphics queue (None here).
    queues: [Option<ID3D12CommandQueue>; 3],
    /// Signalled on the graphics queue behind the frame's last list; the
    /// present queue waits for it before presenting.
    hand: ID3D12Fence,
    hand_sent: Mutex<u64>,
    /// Signalled on the present queue behind each present (live). In
    /// verify the count of presents as if signalled.
    done: ID3D12Fence,
    done_sent: AtomicU64,
    /// The value of `done` the graphics queue was told to wait for (live),
    /// or would have been (verify).
    main_waited: AtomicU64,
    /// Signalled on the own queue behind each list of ours there.
    own: ID3D12Fence,
    own_sent: Mutex<u64>,
    /// Waited for by the graphics queue (live).
    own_waited: AtomicU64,
    /// Per queue: a fence signalled behind our tiny lists and stamped
    /// lists, and its last value.
    ticks: [ID3D12Fence; 3],
    ticks_sent: [Mutex<u64>; 3],
    freq: [u64; 3],
    tiny: Mutex<Vec<Tiny>>,
    stamps: Option<Stamps>,
    /// A swap chain buffer was taken for writing this frame and its list
    /// not yet sent ([`back_buffer_written`], [`back_buffer_sent`]).
    writing: std::sync::atomic::AtomicBool,
}

// SAFETY: D3D12 queues, fences, heaps and resources are free-threaded; the
// lists are used only under `tiny`'s lock; the mapped pointer is read only.
unsafe impl Send for Side {}
// SAFETY: as above.
unsafe impl Sync for Side {}

fn side(host: &Host) -> Option<&'static Side> {
    if mode() == Mode::Off {
        return None;
    }
    static SIDE: OnceLock<Option<Side>> = OnceLock::new();
    SIDE.get_or_init(|| match make(host) {
        Ok(s) => Some(s),
        Err(e) => {
            tracing::error!(error = %e, "present queue (LARP_PRESENT_QUEUE): not made; the switch does nothing");
            None
        }
    })
    .as_ref()
}

fn make(host: &Host) -> windows::core::Result<Side> {
    let device = &host.device;
    let live = mode() == Mode::Live;
    // SAFETY: plain object creation.
    unsafe {
        let queue = |on: bool| -> windows::core::Result<Option<ID3D12CommandQueue>> {
            if !on {
                return Ok(None);
            }
            let q: ID3D12CommandQueue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC {
                Type: D3D12_COMMAND_LIST_TYPE_DIRECT,
                ..Default::default()
            })?;
            Ok(Some(q))
        };
        let queues = [None, queue(live && parts().0)?, queue(live && parts().1)?];
        let fence = || device.CreateFence::<ID3D12Fence>(0, D3D12_FENCE_FLAG_NONE);
        let freq_of = |q: Option<&ID3D12CommandQueue>| q.and_then(|q| q.GetTimestampFrequency().ok()).unwrap_or(0);
        let main = &host.queues[crate::queues::GRAPHICS];
        let freq = [freq_of(Some(main)), freq_of(queues[PQ].as_ref()), freq_of(queues[OQ].as_ref())];
        let stamps = stamps(device).map_err(|e| tracing::warn!(error = %e, "present queue: no timestamps")).ok();
        tracing::info!(
            present_queue = queues[PQ].is_some(),
            own_queue = queues[OQ].is_some(),
            timestamps = stamps.is_some(),
            "present queue (LARP_PRESENT_QUEUE): queues and fences made"
        );
        Ok(Side {
            queues,
            hand: fence()?,
            hand_sent: Mutex::new(0),
            done: fence()?,
            done_sent: AtomicU64::new(0),
            main_waited: AtomicU64::new(0),
            own: fence()?,
            own_sent: Mutex::new(0),
            own_waited: AtomicU64::new(0),
            ticks: [fence()?, fence()?, fence()?],
            ticks_sent: [Mutex::new(0), Mutex::new(0), Mutex::new(0)],
            freq,
            tiny: Mutex::new(Vec::new()),
            stamps,
            writing: std::sync::atomic::AtomicBool::new(false),
        })
    }
}

fn stamps(device: &ID3D12Device) -> windows::core::Result<Stamps> {
    let count = 2 * PAIRS;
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
    // SAFETY: plain object creation; a read-back buffer may stay mapped.
    unsafe {
        device.CreateQueryHeap(&D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: count, NodeMask: 0 }, &mut heap)?;
        device.CreateCommittedResource(&readback, D3D12_HEAP_FLAG_NONE, &desc, D3D12_RESOURCE_STATE_COPY_DEST, None, &mut back)?;
        let back = back.ok_or_else(windows::core::Error::empty)?;
        back.Map(0, None, Some(&mut at))?;
        crate::hostmem::committed(crate::hostmem::Pool::Diagnostics, &readback, &back);
        Ok(Stamps {
            heap: heap.ok_or_else(windows::core::Error::empty)?,
            back,
            at: at.cast(),
            next: AtomicU64::new(0),
            pending: Mutex::new(VecDeque::new()),
            present: Mutex::new((None, None)),
        })
    }
}

impl Side {
    fn queue<'a>(&'a self, host: &'a Host, q: usize) -> Option<&'a ID3D12CommandQueue> {
        if q == MAIN { Some(&host.queues[crate::queues::GRAPHICS]) } else { self.queues[q].as_ref() }
    }

    /// Signals queue `q`'s tick fence behind what was sent to it: the value.
    fn tick(&self, host: &Host, q: usize) -> u64 {
        let mut sent = self.ticks_sent[q].lock().unwrap_or_else(|e| e.into_inner());
        let Some(queue) = self.queue(host, q) else { return *sent };
        *sent += 1;
        // SAFETY: our queue and fence.
        if let Err(e) = unsafe { queue.Signal(&self.ticks[q], *sent) } {
            tracing::warn!(error = %e, "present queue: a tick fence could not be signalled");
        }
        *sent
    }

    /// A list of ours recorded by `record` and run on queue `q`, tick fence
    /// signalled behind it. False if it did not run.
    fn tiny(&self, host: &Host, q: usize, record: impl FnOnce(&ID3D12GraphicsCommandList)) -> bool {
        let Some(queue) = self.queue(host, q) else { return false };
        let mut tiny = self.tiny.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a plain query.
        let done = unsafe { self.ticks[q].GetCompletedValue() };
        let i = match tiny.iter().position(|t| t.queue == q && t.value <= done && done != u64::MAX) {
            Some(i) => i,
            None => {
                // SAFETY: plain object creation.
                let made = unsafe {
                    (|| -> windows::core::Result<Tiny> {
                        let allocator: ID3D12CommandAllocator = host.device.CreateCommandAllocator(D3D12_COMMAND_LIST_TYPE_DIRECT)?;
                        let list: ID3D12GraphicsCommandList =
                            host.device.CreateCommandList(0, D3D12_COMMAND_LIST_TYPE_DIRECT, &allocator, None)?;
                        list.Close()?;
                        Ok(Tiny { allocator, list, queue: q, value: 0 })
                    })()
                };
                match made {
                    Ok(t) => {
                        tiny.push(t);
                        tiny.len() - 1
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "present queue: no list of ours");
                        return false;
                    }
                }
            }
        };
        let t = &tiny[i];
        // SAFETY: the list's last run has finished; it is closed before it runs.
        let ran = unsafe {
            (|| -> windows::core::Result<()> {
                t.allocator.Reset()?;
                t.list.Reset(&t.allocator, None)?;
                record(&t.list);
                t.list.Close()?;
                queue.ExecuteCommandLists(&[Some(t.list.cast()?)]);
                Ok(())
            })()
        };
        if let Err(e) = ran {
            tracing::warn!(error = %e, "present queue: a list of ours did not run");
            return false;
        }
        let value = self.tick(host, q);
        tiny[i].value = value;
        true
    }

    /// A timestamp pair's slot, if there is room in the ring.
    fn slot(&self) -> Option<u32> {
        let stamps = self.stamps.as_ref()?;
        if stamps.pending.lock().unwrap_or_else(|e| e.into_inner()).len() as u32 >= PAIRS - 16 {
            add(C_DROPPED, 1);
            return None;
        }
        Some((stamps.next.fetch_add(1, Relaxed) % u64::from(PAIRS)) as u32)
    }

    /// Timestamp `index` on `list`, resolved into the read-back buffer.
    fn stamp(&self, list: &ID3D12GraphicsCommandList, index: u32) {
        let Some(stamps) = &self.stamps else { return };
        // SAFETY: an open list; our heap and buffer, the index inside them.
        unsafe {
            list.EndQuery(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, index);
            list.ResolveQueryData(&stamps.heap, D3D12_QUERY_TYPE_TIMESTAMP, index, 1, &stamps.back, u64::from(index) * 8);
        }
    }

    /// A list of ours with only timestamp `index`, on queue `q`.
    fn stamp_alone(&self, host: &Host, q: usize, index: u32) -> bool {
        self.tiny(host, q, |list| self.stamp(list, index))
    }

    /// Pair `slot` of kind `kind` is complete once queue `q`'s tick fence
    /// reaches `value`.
    fn expect(&self, kind: usize, slot: u32, q: usize, value: u64) {
        if let Some(stamps) = &self.stamps {
            stamps.pending.lock().unwrap_or_else(|e| e.into_inner()).push_back(Pending { kind, slot, queue: q, value });
        }
    }

    /// Reads the pairs whose lists have run.
    fn collect(&self) {
        let Some(stamps) = &self.stamps else { return };
        let mut pending = stamps.pending.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: plain queries.
        let done: [u64; 3] = std::array::from_fn(|q| unsafe { self.ticks[q].GetCompletedValue() });
        if done.contains(&u64::MAX) {
            // The device is gone: nothing more is read.
            pending.clear();
            return;
        }
        pending.retain(|p| {
            if done[p.queue] < p.value {
                return true;
            }
            // SAFETY: the mapped buffer holds 2 * PAIRS values; both were
            // resolved by lists that have run.
            let (a, b) = unsafe { (*stamps.at.add(2 * p.slot as usize), *stamps.at.add(2 * p.slot as usize + 1)) };
            let freq = self.freq[p.queue];
            if b >= a && freq > 0 {
                let us = (u128::from(b - a) * 1_000_000 / u128::from(freq)) as u64;
                // (A pair across a removed device or a lost stamp reads
                // nonsense: more than a second is left out.)
                if us < 1_000_000 {
                    SUM_US[p.kind].fetch_add(us, Relaxed);
                    COUNT[p.kind].fetch_add(1, Relaxed);
                }
            }
            false
        });
    }
}

/// `queue` waits for `fence` to reach `value`, whose signal must already be
/// on its queue (`issued` the last value signalled). A wait for a value not
/// yet signalled is counted (a cycle: it could never be met if the signal
/// is behind it) and not made.
fn wait(queue: &ID3D12CommandQueue, fence: &ID3D12Fence, value: u64, issued: u64, what: &str) -> bool {
    if value > issued {
        broke(Z_CYCLE, format_args!("{what}: a wait for {value}, signalled so far {issued}; not made"));
        return false;
    }
    // SAFETY: a plain query; our queue and fence.
    unsafe {
        if fence.GetCompletedValue() >= value {
            return true;
        }
        if let Err(e) = queue.Wait(fence, value) {
            super::fail(format_args!("present queue: {what}: a queue could not be told to wait ({e})"));
        }
    }
    true
}

impl Host {
    /// The queue the swap chain is made on: the present queue with
    /// `LARP_PRESENT_QUEUE=1` and part `present`, else the graphics queue.
    pub(crate) fn swap_chain_queue(&self) -> ID3D12CommandQueue {
        if mode() == Mode::Live
            && parts().0
            && let Some(q) = side(self).and_then(|s| s.queues[PQ].clone())
        {
            tracing::info!("present queue (LARP_PRESENT_QUEUE=1): the swap chain is made on the present queue");
            return q;
        }
        self.queues[crate::queues::GRAPHICS].clone()
    }
}

fn live_present(s: &Side) -> bool {
    mode() == Mode::Live && s.queues[PQ].is_some()
}

/// A title frame comes to be presented (`Host::present`'s start).
pub(crate) fn title_frame(host: &Host) {
    if mode() == Mode::Off {
        return;
    }
    add(C_FRAMES, 1);
    if let Some(s) = side(host) {
        s.collect();
        line_due(host);
    }
}

/// Before a list of ours on the graphics queue writes a swap chain buffer
/// or frame generation's inputs: the graphics queue goes behind the last
/// present (live), or is bookkept as if (verify).
pub(crate) fn behind(host: &Host) {
    if !present_on() {
        return;
    }
    let Some(s) = side(host) else { return };
    let done = s.done_sent.load(Relaxed);
    if s.main_waited.load(Relaxed) >= done {
        return;
    }
    if live_present(s) {
        let main = &host.queues[crate::queues::GRAPHICS];
        let slot = s.slot();
        if let Some(slot) = slot {
            s.stamp_alone(host, MAIN, 2 * slot);
        }
        wait(main, &s.done, done, s.done_sent.load(Relaxed), "the graphics queue behind the last present");
        if let Some(slot) = slot
            && s.stamp_alone(host, MAIN, 2 * slot + 1)
        {
            let value = *s.ticks_sent[MAIN].lock().unwrap_or_else(|e| e.into_inner());
            s.expect(K_MAIN_BEHIND, slot, MAIN, value);
        }
    }
    s.main_waited.fetch_max(done, Relaxed);
}

/// A swap chain buffer was taken to be written by a list of ours on the
/// graphics queue (checked: the queue is behind the last present).
pub(crate) fn back_buffer_written(host: &Host) {
    if !present_on() {
        return;
    }
    let Some(s) = side(host) else { return };
    if mode() != Mode::Report && s.main_waited.load(Relaxed) < s.done_sent.load(Relaxed) {
        broke(Z_WRITE_UNWAITED, format_args!("a swap chain buffer written with the graphics queue not behind the last present"));
    }
    s.writing.store(true, Relaxed);
}

/// The state a list of ours leaves a swap chain buffer (or a texture moved
/// between queues) in at the hand-over: must be the present / common state.
pub(crate) fn handed(state: D3D12_RESOURCE_STATES) {
    if matches!(mode(), Mode::Verify | Mode::Live) && state != D3D12_RESOURCE_STATE_COMMON {
        broke(Z_NOT_COMMON, format_args!("handed over in state {:#x}, not common", state.0));
    }
}

/// The list that writes the buffer was sent.
pub(crate) fn back_buffer_sent(host: &Host) {
    if let Some(s) = side(host) {
        s.writing.store(false, Relaxed);
    }
}

/// Right before the swap chain's `Present`: the main queue's timestamp;
/// live, the present queue goes behind everything sent to the graphics
/// queue so far (the frame's last list is the copy into the buffer), with
/// its own timestamp.
pub(crate) fn before_present(host: &Host) {
    if !present_on() {
        return;
    }
    let Some(s) = side(host) else { return };
    add(C_PRESENTS, 1);
    if mode() != Mode::Report {
        if s.writing.load(Relaxed) {
            broke(Z_PRESENT_EARLY, format_args!("a present before the list that writes its buffer was sent"));
        }
        // The buffer leaves the graphics queue in the present (common)
        // state: every path that writes it ends there (`Host::present`,
        // `crate::dlssfg`); a path that did not would leave `writing` set.
    }
    let main_slot = s.slot();
    if let Some(slot) = main_slot {
        s.stamp_alone(host, MAIN, 2 * slot);
    }
    let mut pq_slot = None;
    if live_present(s) {
        let main = &host.queues[crate::queues::GRAPHICS];
        let value = {
            let mut sent = s.hand_sent.lock().unwrap_or_else(|e| e.into_inner());
            *sent += 1;
            // SAFETY: our queue and fence.
            if let Err(e) = unsafe { main.Signal(&s.hand, *sent) } {
                super::fail(format_args!("present queue: the hand fence could not be signalled ({e})"));
            }
            *sent
        };
        if let Some(pq) = &s.queues[PQ] {
            wait(pq, &s.hand, value, value, "the present queue behind the frame's last list");
            pq_slot = s.slot();
            if let Some(slot) = pq_slot {
                s.stamp_alone(host, PQ, 2 * slot);
            }
        }
    }
    if let Some(stamps) = &s.stamps {
        *stamps.present.lock().unwrap_or_else(|e| e.into_inner()) = (main_slot, pq_slot);
    }
}

/// Right after the swap chain's `Present`: the timestamps behind it (where
/// frame generation blocks the presenting queue, they run once it has
/// finished); live, the present queue's fence behind it.
pub(crate) fn after_present(host: &Host) {
    if !present_on() {
        return;
    }
    let Some(s) = side(host) else { return };
    let (main_slot, pq_slot) =
        s.stamps.as_ref().map_or((None, None), |st| std::mem::take(&mut *st.present.lock().unwrap_or_else(|e| e.into_inner())));
    if let Some(slot) = main_slot
        && s.stamp_alone(host, MAIN, 2 * slot + 1)
    {
        let value = *s.ticks_sent[MAIN].lock().unwrap_or_else(|e| e.into_inner());
        s.expect(K_MAIN_PRESENT, slot, MAIN, value);
    }
    if live_present(s) {
        if let Some(slot) = pq_slot
            && s.stamp_alone(host, PQ, 2 * slot + 1)
        {
            let value = *s.ticks_sent[PQ].lock().unwrap_or_else(|e| e.into_inner());
            s.expect(K_PQ_PRESENT, slot, PQ, value);
        }
        if let Some(pq) = &s.queues[PQ] {
            let value = s.done_sent.load(Relaxed) + 1;
            // SAFETY: our queue and fence.
            if let Err(e) = unsafe { pq.Signal(&s.done, value) } {
                super::fail(format_args!("present queue: its fence could not be signalled ({e})"));
            }
            s.done_sent.store(value, Relaxed);
        }
    } else if mode() == Mode::Verify {
        // As if signalled on the present queue.
        s.done_sent.fetch_add(1, Relaxed);
    }
}

/// Before the swap chain's buffers are made again: the present queue has
/// run every present (live; bounded, a removed device never signals).
pub(crate) fn idle(host: &Host) {
    let Some(s) = side(host) else { return };
    if !live_present(s) {
        return;
    }
    let until = std::time::Instant::now() + std::time::Duration::from_secs(2);
    let want = s.done_sent.load(Relaxed);
    // SAFETY: our fence.
    while unsafe { s.done.GetCompletedValue() } < want && std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_micros(200));
    }
}

/// DLSS-G's status at a present (0 fine).
pub(crate) fn fg_status(status: u32) {
    if mode() != Mode::Off && status != 0 {
        add(C_FG_NOT_OK, 1);
    }
}

/// `crate::rt`: `builds` structure builds recorded into a title list.
pub(crate) fn rt_builds(builds: usize) {
    if own_on() {
        add(C_RT_BUILDS, builds as u64);
        add(C_RT_LISTS, 1);
    }
}

/// Before a list of the layer's own (`kind`) is recorded into: its first
/// timestamp, and the pair's slot.
pub(crate) fn own_begin(host: &Host, list: &ID3D12GraphicsCommandList, kind: Own) -> Option<u32> {
    if !own_on() {
        return None;
    }
    add(
        match kind {
            Own::Mips => C_MIPS,
            Own::TexturesFresh => C_TEX_FRESH,
            Own::TexturesRefill => C_TEX_REFILL,
            Own::Objects => C_OBJECTS,
            Own::TexturesMoved => C_TEX_MOVED,
        },
        1,
    );
    let s = side(host)?;
    let slot = s.slot()?;
    s.stamp(list, 2 * slot);
    Some(slot)
}

/// Before the list's close: its last timestamp.
pub(crate) fn own_end(host: &Host, list: &ID3D12GraphicsCommandList, slot: Option<u32>) {
    if let (Some(slot), Some(s)) = (slot, side(host)) {
        s.stamp(list, 2 * slot + 1);
    }
}

/// The list went to the graphics queue (or, `moved`, to the own queue).
pub(crate) fn own_sent(host: &Host, slot: Option<u32>, kind: Own, moved: bool) {
    let (Some(slot), Some(s)) = (slot, side(host)) else { return };
    let q = if moved { OQ } else { MAIN };
    let value = s.tick(host, q);
    s.expect(kind.kind(), slot, q, value);
}

/// Whether the texture events' uploads of a drain whose every texture is
/// filled for the first time go to the own queue (live, part own).
pub(crate) fn own_moves(host: &Host) -> bool {
    mode() == Mode::Live && parts().1 && side(host).is_some_and(|s| s.queues[OQ].is_some())
}

/// Sends `list` (closed; the drain's uploads, every texture left in the
/// common state) to the own queue; the graphics and compute queues go
/// behind it, and a list of ours on the graphics queue moves `textures`
/// from common to `read`. `refilled`: a texture of the list was readable
/// before (must not be: counted, and the list runs on the graphics queue,
/// followed by the same list of ours). Only called where [`own_moves`].
pub(crate) fn own_send(host: &Host, list: &ID3D12GraphicsCommandList, textures: &[&ID3D12Resource], read: D3D12_RESOURCE_STATES, refilled: bool) {
    let main = &host.queues[crate::queues::GRAPHICS];
    let barriers: Vec<D3D12_RESOURCE_BARRIER> =
        textures.iter().map(|t| super::transition(t, D3D12_RESOURCE_STATE_COMMON, read)).collect();
    let settle = |s: &Side| {
        // The textures from common (the hand-over) to the state they rest in.
        if !barriers.is_empty()
            && !s.tiny(host, MAIN, |l| {
                // SAFETY: an open list of ours; the textures are in the
                // common state once the list before it on the queue has run.
                unsafe { l.ResourceBarrier(&barriers) }
            })
        {
            super::fail(format_args!("present queue: the textures uploaded could not be given their state on the graphics queue"));
        }
    };
    let (Some(s), false) = (side(host), refilled) else {
        if refilled {
            broke(Z_LAYER_BEFORE_INPUT, format_args!("uploads into a texture readable before were to go to the own queue; sent on the graphics queue"));
        }
        // SAFETY: a closed list and our queue.
        if let Err(e) = unsafe { list.cast::<ID3D12CommandList>().map(|l| main.ExecuteCommandLists(&[Some(l)])) } {
            super::fail(format_args!("present queue: a list of uploads could not be sent ({e})"));
        }
        if let Some(s) = side(host) {
            settle(s);
        }
        return;
    };
    let Some(oq) = &s.queues[OQ] else {
        // (Not reached: `own_moves` asked for the queue.)
        super::fail(format_args!("present queue: no own queue for a list made for it"));
    };
    let value = {
        let mut sent = s.own_sent.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: a closed list and our queue and fence.
        let ran = unsafe {
            (|| -> windows::core::Result<()> {
                oq.ExecuteCommandLists(&[Some(list.cast()?)]);
                oq.Signal(&s.own, *sent + 1)
            })()
        };
        if let Err(e) = ran {
            super::fail(format_args!("present queue: the own queue's list could not be sent ({e})"));
        }
        *sent += 1;
        *sent
    };
    wait(main, &s.own, value, value, "the graphics queue behind the own queue");
    s.own_waited.fetch_max(value, Relaxed);
    wait(&host.queues[crate::queues::COMPUTE], &s.own, value, value, "the compute queue behind the own queue");
    handed(D3D12_RESOURCE_STATE_COMMON);
    settle(s);
}

/// A title submission's lists go to host queue `queue`: on the graphics
/// queue every list of the own queue must be waited for (live).
pub(crate) fn title_send(host: &Host, queue: usize) {
    if mode() != Mode::Live || queue != crate::queues::GRAPHICS || !parts().1 {
        return;
    }
    let Some(s) = side(host) else { return };
    let sent = *s.own_sent.lock().unwrap_or_else(|e| e.into_inner());
    if s.own_waited.load(Relaxed) < sent {
        broke(Z_TITLE_BEFORE_LAYER, format_args!("a title submission sent with a list of the own queue not waited for"));
    }
}

/// The interval's line every 5 s.
fn line_due(host: &Host) {
    static LINE_MS: AtomicU64 = AtomicU64::new(0);
    static SHOWN: Mutex<Option<([u64; N], [u64; KINDS], [u64; KINDS], u64)>> = Mutex::new(None);
    let now = super::now_ms();
    let last = LINE_MS.load(Relaxed);
    if now < last + 5_000 || LINE_MS.compare_exchange(last, now, Relaxed, Relaxed).is_err() {
        return;
    }
    let total: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    let sums: [u64; KINDS] = std::array::from_fn(|i| SUM_US[i].load(Relaxed));
    let counts: [u64; KINDS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    let (d, ds, dc, secs) = {
        let mut shown = SHOWN.lock().unwrap_or_else(|e| e.into_inner());
        let (t0, s0, c0, at) = shown.unwrap_or(([0; N], [0; KINDS], [0; KINDS], now));
        *shown = Some((total, sums, counts, now));
        (
            std::array::from_fn(|i| total[i] - t0[i]),
            std::array::from_fn(|i| sums[i] - s0[i]),
            std::array::from_fn(|i| counts[i] - c0[i]),
            now.saturating_sub(at) as f64 / 1e3,
        )
    };
    say(host, &d, &ds, &dc, &format!("last {secs:.0} s"));
}

fn at_exit() {
    let Some(host) = crate::host::host() else { return };
    if let Some(s) = side(host) {
        s.collect();
    }
    let total: [u64; N] = std::array::from_fn(|i| TOTAL[i].load(Relaxed));
    let sums: [u64; KINDS] = std::array::from_fn(|i| SUM_US[i].load(Relaxed));
    let counts: [u64; KINDS] = std::array::from_fn(|i| COUNT[i].load(Relaxed));
    say(host, &total, &sums, &counts, "summary since start (at exit)");
}

fn say(host: &Host, d: &[u64; N], sums: &[u64; KINDS], counts: &[u64; KINDS], when: &str) {
    let frames = d[C_FRAMES].max(1) as f64;
    let per = |n: u64| n as f64 / frames;
    let ms = |k: usize| sums[k] as f64 / 1e3 / frames;
    // SAFETY: a plain query.
    let removed = unsafe { host.device.GetDeviceRemovedReason() }.err().map(|e| format!("{:#x}", e.code().0)).unwrap_or_else(|| "no".into());
    if removed != "no" {
        add(C_REMOVED, 1);
    }
    let (present, own) = parts();
    let got_back = ms(K_PQ_PRESENT) - ms(K_MAIN_PRESENT) - ms(K_MAIN_BEHIND);
    tracing::info!(
        "present queue (LARP_PRESENT_QUEUE={} parts={}{}) {when}: frames={} presents={}; main queue held at the present \
         ms_per_frame={:.3} (stamped {}); present queue held at the present ms_per_frame={:.3} (stamped {}); main queue \
         at its wait for the present queue ms_per_frame={:.3} (stamped {}); main_got_back_ms_per_frame={:.3}; the \
         layer's own lists on the main queue ms_per_frame: mip_copies={:.3} ({} lists) texture_uploads_first_fill={:.3} \
         ({}, movable) texture_uploads_refill={:.3} ({}, stay) object_uploads={:.3} ({}, stay); ray-tracing builds \
         {:.1} a frame in {:.2} title lists a frame (stay: inside title lists; card time in the card-times line); own \
         queue: texture_uploads_moved={:.3} ms_per_frame ({} lists) = own_ms_got_back_per_frame; \
         dlssg_status_not_ok_presents={} stamps_dropped={} device_removed={removed}; must be zero: \
         present_before_frame_end={} not_common_at_boundary={} title_before_layer={} layer_before_input={} \
         wait_cycles={} write_before_present_done={}",
        name(mode()),
        if present { "present" } else { "" },
        if own { if present { ",own" } else { "own" } } else { "" },
        d[C_FRAMES],
        d[C_PRESENTS],
        ms(K_MAIN_PRESENT),
        counts[K_MAIN_PRESENT],
        ms(K_PQ_PRESENT),
        counts[K_PQ_PRESENT],
        ms(K_MAIN_BEHIND),
        counts[K_MAIN_BEHIND],
        if mode() == Mode::Live { got_back } else { 0.0 },
        ms(K_MIPS),
        d[C_MIPS],
        ms(K_TEX_FRESH),
        d[C_TEX_FRESH],
        ms(K_TEX_REFILL),
        d[C_TEX_REFILL],
        ms(K_OBJECTS),
        d[C_OBJECTS],
        per(d[C_RT_BUILDS]),
        per(d[C_RT_LISTS]),
        ms(K_TEX_MOVED),
        d[C_TEX_MOVED],
        d[C_FG_NOT_OK],
        d[C_DROPPED],
        d[Z_PRESENT_EARLY],
        d[Z_NOT_COMMON],
        d[Z_TITLE_BEFORE_LAYER],
        d[Z_LAYER_BEFORE_INPUT],
        d[Z_CYCLE],
        d[Z_WRITE_UNWAITED],
    );
}
