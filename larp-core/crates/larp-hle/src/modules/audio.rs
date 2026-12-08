//! The console's audio hardware (`AcpHal.dll`):
//!
//! * the APU heap: host memory with 32-bit device addresses;
//! * SHAPE context arrays allocated from it;
//! * the audio coprocessor's command and message queues, where every
//!   command completes at once and is acknowledged as the hardware would;
//! * the XMA decoder: enabled XMA contexts are decoded on a thread of ours
//!   into their output rings, like the hardware does.
//!
//! SHAPE's other units (rate conversion, EQ, filters, mixing through
//! flowgraphs) are not emulated, so voices that need them stay silent.
//! Mixed audio leaves through the host's WASAPI, which titles and
//! middleware reach through COM like on PC. fmod's console build sets up
//! the coprocessor inside `System_Create` and waits there for its first
//! command to be acknowledged; the title uses only XMA contexts.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::alloc::Layout;
use std::collections::{BTreeMap, VecDeque};
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, OnceLock, RwLock, RwLockReadGuard};
use std::time::{Duration, Instant};

use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

// `LARP_AUDIO_REPORT=gaps` (gaps), the title's WASAPI stream watched (dev),
// `LARP_AUDIO_LOCK` (lock). All off unless set.
mod dev;
mod gaps;
mod lock;

/// With this module's trace log (diagnostics builds): logs once a second
/// what a `Sleep(1)` takes in this process (the title's millisecond waits
/// get the same).
#[cfg(feature = "diagnostics")]
pub fn timing_probe() {
    if !tracing::enabled!(tracing::Level::TRACE) {
        return;
    }
    let _ = std::thread::Builder::new().name("larp timing probe".into()).spawn(|| {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1));
            let at = Instant::now();
            // SAFETY: plain wait.
            unsafe { windows_sys::Win32::System::Threading::Sleep(1) };
            let ms = at.elapsed().as_secs_f32() * 1000.0;
            tracing::trace!(ms, "Sleep(1): took");
        }
    });
}

const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// The APU heap.

struct Block {
    size: usize,
    apu: u32,
    layout: Layout,
}

struct Heap {
    /// By host address.
    blocks: BTreeMap<usize, Block>,
    /// Host address by device address.
    by_apu: BTreeMap<u32, usize>,
    /// Free device address ranges, start to end, merged with neighbours.
    free: BTreeMap<u32, u32>,
    /// Set by `ApuCreateHeap` or the first allocation: the heap exists.
    created: bool,
}

static HEAP: Mutex<Heap> = Mutex::new(Heap {
    blocks: BTreeMap::new(),
    by_apu: BTreeMap::new(),
    free: BTreeMap::new(),
    created: false,
});

/// Device addresses start above 0, which means "none" to titles.
const APU_BASE: u32 = 0x0001_0000;

impl Heap {
    /// First fit in the free ranges.
    fn take(&mut self, size: u32, align: u32) -> Option<u32> {
        if self.free.is_empty() && !self.created {
            self.free.insert(APU_BASE, u32::MAX);
        }
        self.created = true;
        let (start, end, apu) = self.free.iter().find_map(|(&start, &end)| {
            let apu = start.checked_next_multiple_of(align)?;
            (apu.checked_add(size)? <= end).then_some((start, end, apu))
        })?;
        self.free.remove(&start);
        if start < apu {
            self.free.insert(start, apu);
        }
        if apu + size < end {
            self.free.insert(apu + size, end);
        }
        Some(apu)
    }

    fn give_back(&mut self, mut start: u32, mut end: u32) {
        if let Some((&before, &before_end)) = self.free.range(..start).next_back()
            && before_end == start
        {
            self.free.remove(&before);
            start = before;
        }
        if let Some(after_end) = self.free.remove(&end) {
            end = after_end;
        }
        self.free.insert(start, end);
    }
}

/// Zeroed host memory and its device address.
fn heap_alloc(size: usize, align: usize) -> Option<(*mut u8, u32)> {
    // `LARP_AUDIO_LOCK=1`: whole pages, so each block's pages are its own.
    let (bytes, align) = self::lock::heap_layout(size.max(1), align.max(16));
    let layout = Layout::from_size_align(bytes, align).ok()?;
    let mut heap = lock(&HEAP);
    let apu = heap.take(u32::try_from(layout.size()).ok()?, align as u32)?;
    // SAFETY: non-zero size.
    let ptr = unsafe { std::alloc::alloc_zeroed(layout) };
    if ptr.is_null() {
        heap.give_back(apu, apu + layout.size() as u32);
        return None;
    }
    heap.blocks
        .insert(ptr as usize, Block { size, apu, layout });
    heap.by_apu.insert(apu, ptr as usize);
    drop(heap);
    self::lock::heap_block(ptr as usize, layout.size());
    // The big ones are named in the log: they are the title's audio memory
    // given out of our allocator, which the memory line counts as ours.
    if size >= 32 << 20 {
        tracing::debug!(mb = size >> 20, at = ?ptr, "audio memory: given to the title from our allocator");
    }
    Some((ptr, apu))
}

fn heap_free(ptr: *mut u8) {
    let mut heap = lock(&HEAP);
    let Some(block) = heap.blocks.remove(&(ptr as usize)) else {
        return;
    };
    heap.by_apu.remove(&block.apu);
    heap.give_back(block.apu, block.apu + block.layout.size() as u32);
    drop(heap);
    self::lock::heap_unblock(ptr as usize);
    // SAFETY: allocated by `heap_alloc` with this layout.
    unsafe { std::alloc::dealloc(ptr, block.layout) };
}

/// Sizes the heap once, before anything is allocated from it. The console
/// reserves both parts up front; we allocate per block, so the sizes only
/// decide whether the call is valid.
// shortcut: the cached and non-cached sizes are not enforced as limits;
// enforce them if a title relies on running out.
pub extern "system" fn ApuCreateHeap(cached: u32, _non_cached: u32) -> HRESULT {
    const ALREADY_ALLOCATED: HRESULT = 0x8ACA_0001_u32 as i32;
    if cached == 0 {
        return E_INVALIDARG;
    }
    let mut heap = lock(&HEAP);
    if heap.created {
        return ALREADY_ALLOCATED;
    }
    heap.created = true;
    heap.free.insert(APU_BASE, u32::MAX);
    S_OK
}

/// The host address of a device address, null outside the heap.
pub extern "system" fn ApuMapApuAddress(apu: u32) -> *mut c_void {
    heap_unmap(apu).map_or(std::ptr::null_mut(), |p| p.cast())
}

/// The device address of any byte of a heap block, 0 elsewhere.
fn heap_map(ptr: usize) -> u32 {
    let heap = lock(&HEAP);
    match heap.blocks.range(..=ptr).next_back() {
        Some((&start, block)) if ptr < start + block.size.max(1) => {
            block.apu + (ptr - start) as u32
        }
        _ => 0,
    }
}

/// The host address of a device address, if a heap block holds it.
fn heap_unmap(apu: u32) -> Option<*mut u8> {
    let heap = lock(&HEAP);
    let (&start, &host) = heap.by_apu.range(..=apu).next_back()?;
    let block = &heap.blocks[&host];
    (apu < start.saturating_add(block.size.max(1) as u32))
        .then(|| (host + (apu - start) as usize) as *mut u8)
}

/// `len` bytes of title memory at a device address, if one heap block holds
/// them all.
fn heap_bytes<'a>(apu: u32, len: usize) -> Option<&'a mut [u8]> {
    let heap = lock(&HEAP);
    let (&start, &host) = heap.by_apu.range(..=apu).next_back()?;
    let offset = (apu - start) as usize;
    (offset + len <= heap.blocks[&host].size)
        // SAFETY: inside a live heap block, which the title and the audio
        // hardware share like on the console.
        .then(|| unsafe { std::slice::from_raw_parts_mut((host + offset) as *mut u8, len) })
}

pub extern "system" fn ApuAlloc(
    out: *mut *mut c_void,
    apu: *mut u32,
    size: u32,
    align: u32,
    _flags: u32,
) -> HRESULT {
    if out.is_null() || size == 0 || align < 4 || !align.is_power_of_two() {
        return E_INVALIDARG;
    }
    let Some((ptr, address)) = heap_alloc(size as usize, align as usize) else {
        return E_OUTOFMEMORY;
    };
    // SAFETY: checked non-null; optional out parameter checked below.
    unsafe {
        out.write(ptr.cast());
        if !apu.is_null() {
            apu.write(address);
        }
    }
    S_OK
}

pub extern "system" fn ApuFree(ptr: *mut c_void) {
    heap_free(ptr.cast());
}

pub extern "system" fn ApuMapVirtualAddress(ptr: *const c_void) -> u32 {
    heap_map(ptr as usize)
}

pub extern "system" fn ApuIsVirtualAddressValid(ptr: *const c_void, align: u32) -> bool {
    let apu = heap_map(ptr as usize);
    apu != 0 && (align == 0 || apu.is_multiple_of(align))
}

// SHAPE context arrays.

/// Six counts (rate conversion, EQ/compression, filter/volume, DMA, XMA,
/// PCM), then the six arrays and their device addresses.
#[repr(C, packed)]
pub struct ShapeContexts {
    counts: [u32; 6],
    arrays: [*mut c_void; 6],
    apu: [u32; 6],
}

/// Bytes per context: rate conversion, DMA and XMA as fmod clears them;
/// the others (not seen yet) get a generous upper bound.
const CONTEXT_BYTES: [usize; 6] = [32, 256, 256, 16, 64, 256];

static CONTEXTS: Mutex<Option<[usize; 6]>> = Mutex::new(None);

pub extern "system" fn AcpHalAllocateShapeContexts(contexts: *mut ShapeContexts) -> HRESULT {
    if contexts.is_null() {
        return E_INVALIDARG;
    }
    let mut allocated = lock(&CONTEXTS);
    if allocated.is_some() {
        return E_FAIL;
    }
    // SAFETY: the title passes its request; packed fields are copied out.
    let counts = unsafe { std::ptr::addr_of!((*contexts).counts).read_unaligned() };
    let mut arrays: [*mut c_void; 6] = [std::ptr::null_mut(); 6];
    let mut addresses = [0u32; 6];
    for i in 0..6 {
        if counts[i] == 0 {
            continue;
        }
        let Some((ptr, apu)) = heap_alloc(counts[i] as usize * CONTEXT_BYTES[i], 256) else {
            arrays.iter().for_each(|&p| heap_free(p.cast()));
            return E_OUTOFMEMORY;
        };
        (arrays[i], addresses[i]) = (ptr.cast(), apu);
    }
    // SAFETY: as above.
    unsafe {
        std::ptr::addr_of_mut!((*contexts).arrays).write_unaligned(arrays);
        std::ptr::addr_of_mut!((*contexts).apu).write_unaligned(addresses);
    }
    *allocated = Some(arrays.map(|p| p as usize));
    let mut xma = XMA.write().unwrap_or_else(|e| e.into_inner());
    xma.array = arrays[4] as usize;
    xma.slots = (0..counts[4]).map(|_| Slot::new()).collect();
    S_OK
}

pub extern "system" fn AcpHalReleaseShapeContexts() -> HRESULT {
    match lock(&CONTEXTS).take() {
        Some(arrays) => {
            *XMA.write().unwrap_or_else(|e| e.into_inner()) = Xma::EMPTY;
            arrays.iter().for_each(|&p| heap_free(p as *mut u8));
            S_OK
        }
        None => E_FAIL,
    }
}

// The XMA decoder.
//
// An XMA context (16 words in the shared context array) names up to two
// input buffers of 2 KiB packets, a ring of 256-byte output blocks the
// hardware fills with 16-bit PCM, and the read offset the title advances
// by command. Words and bit fields, as titles write them:
// 0: input 0 size in packets (0-11), loop count (12-19, 255 forever),
//    valid inputs (20-21), output size in blocks (22-26), write block
//    (27-31, hardware);
// 1: input 1 size (0-11), loop end subframe (12-13), loop start subframes
//    to skip (17-19), subframes to skip at the start (24-26), sample rate
//    (27-28: 24, 32, 44.1, 48 kHz), stereo (29), output writable (31);
// 2: read position in bits (0-25), error status (26-30), error (31);
// 3: loop start in bits (0-25); 4: loop end in bits (0-25), current input
//    (31); 5, 6: input addresses; 7: output address; 8: overlap buffer;
//    9: read block (0-4).
// Titles read back only the write block, "writable" and the read block,
// and take whatever lies between read and write.
// shortcut: each enabled context decodes from a cold state and the overlap
// buffer is ignored (titles copy it between consecutive contexts of one
// voice); keep decoder state there if a title's seams turn out audible.

use larp_formats::xma;

// Keeping the rings full (ported from the newer source tree's audio module,
// which credits it to another fork, where it fixed crackling at low frame
// rates): the title mixes a 5.3 ms block at a time and takes what its rings
// hold; a ring not refilled in time is a voice that drops out for a block,
// heard as a crackle. In our tree every switch is OFF unless set (unset:
// today's decoder exactly); set to `1` (or `on`) each takes the newer
// tree's default value:
// - `LARP_AUDIO_PRIORITY=1`: the decoding thread runs time critical and
//   joins the "Pro Audio" multimedia class (MMCSS).
// - `LARP_AUDIO_BUFFER_MS=<ms>` (`1`: 60; at most 500): each voice keeps
//   this much PCM decoded ahead of its ring, and a read command refills the
//   ring from it at once on the title's thread (copies only; when the
//   decoder holds the voice the read command does not wait).
// - `LARP_XMA_HOLD_MS=<ms>` (`1`: 50; at most 1000): when both inputs run
//   dry, wait this long for the title to refill one before the tail goes out
//   padded and the decoder restarts cold. The error status is set at once.
// - `LARP_XMA_REFILL=1`: a voice whose input ran out goes on when the title
//   makes an input valid again while the context stays enabled.
// - `LARP_AUDIO_REPORT=1` (or any switch above): one line every 20 s with
//   ring underruns, refills, the least decoded-ahead lead at a read, the
//   decoder's longest pass and rest, and the processors it ran on (and how
//   often on those `LARP_RECORD_SIDE=1`'s reserve keeps for the record side).
//   The decoder thread is never bound by `placement` (it is no title or frame
//   thread): it runs on all of the process's processors.

// Added 6 Dec (all off unless set):
// - `LARP_XMA_LEAD_MS=<ms>`: the same lead as `LARP_AUDIO_BUFFER_MS`, but the
//   number is always milliseconds (`1` is 1 ms, not 60); it wins when both
//   are set. Adds no latency for the listener: the lead sits behind the
//   ring the title reads at its own pace.
// - `LARP_AUDIO_DEVICE_MS=<ms>` (at most 200): a shared-mode WASAPI stream
//   the title asks with a shorter buffer is asked this long (`dev`); said
//   with what was given. Adds up to (this - the title's buffer) ms of
//   latency when the title keeps its buffer full.
// - `LARP_AUDIO_REPORT=gaps` (`gaps`), `LARP_AUDIO_LOCK=report|1` (`lock`).

struct Tuning {
    priority: bool,
    lead_ms: u32,
    hold_ms: u32,
    refill: bool,
    report: bool,
    device_ms: u32,
}

impl Tuning {
    /// Whether the decoding differs from today's (the tuned step).
    fn tuned(&self) -> bool {
        self.lead_ms > 0 || self.hold_ms > 0 || self.refill
    }
}

/// Milliseconds from a switch: 0 when unset or `0`, `default` for `1`/`on`,
/// else the number, at most `max`.
fn parse_ms(name: &str, value: Option<&str>, default: u32, max: u32) -> u32 {
    match value.map(str::trim) {
        None | Some("") | Some("0") | Some("off") => 0,
        Some("1") | Some("on") => default,
        Some(v) => match v.parse::<u32>() {
            Ok(n) => n.min(max),
            Err(_) => {
                tracing::warn!("audio: {name}={v} is not a number of milliseconds; off");
                0
            }
        },
    }
}

fn switch_on(value: Option<&str>) -> bool {
    matches!(value.map(str::trim), Some("1") | Some("on"))
}

fn tuning() -> &'static Tuning {
    static TUNING: OnceLock<Tuning> = OnceLock::new();
    TUNING.get_or_init(|| {
        let var = |name: &str| std::env::var(name).ok();
        // Plain milliseconds (no `1` = default).
        let plain_ms = |name: &str, max: u32| -> Option<u32> {
            let v = var(name)?;
            match v.trim().parse::<u32>() {
                Ok(n) => Some(n.min(max)),
                Err(_) => {
                    tracing::warn!("audio: {name}={v} is not a number of milliseconds; not used");
                    None
                }
            }
        };
        let mut tuning = Tuning {
            priority: switch_on(var("LARP_AUDIO_PRIORITY").as_deref()),
            lead_ms: plain_ms("LARP_XMA_LEAD_MS", 500).unwrap_or_else(|| {
                parse_ms("LARP_AUDIO_BUFFER_MS", var("LARP_AUDIO_BUFFER_MS").as_deref(), 60, 500)
            }),
            hold_ms: parse_ms("LARP_XMA_HOLD_MS", var("LARP_XMA_HOLD_MS").as_deref(), 50, 1000),
            refill: switch_on(var("LARP_XMA_REFILL").as_deref()),
            report: switch_on(var("LARP_AUDIO_REPORT").as_deref()) || gaps::on(),
            device_ms: plain_ms("LARP_AUDIO_DEVICE_MS", 200).unwrap_or(0),
        };
        tuning.report |= tuning.priority || tuning.tuned();
        if tuning.report {
            tracing::info!(
                priority = tuning.priority,
                buffer_ms = tuning.lead_ms,
                hold_ms = tuning.hold_ms,
                refill = tuning.refill,
                device_ms = tuning.device_ms,
                gaps = gaps::on(),
                "audio switches (LARP_AUDIO_PRIORITY, LARP_AUDIO_BUFFER_MS or LARP_XMA_LEAD_MS, LARP_XMA_HOLD_MS, \
                 LARP_XMA_REFILL, LARP_AUDIO_DEVICE_MS, LARP_AUDIO_REPORT=gaps; off unless set): a line every 20 s \
                 while voices play"
            );
        }
        tuning
    })
}

/// Samples per channel in `ms` at the context's sample rate.
fn lead_samples(context: Context, ms: u32) -> usize {
    const RATES: [usize; 4] = [24_000, 32_000, 44_100, 48_000];
    RATES[context.field(1, 27, 2) as usize] * ms as usize / 1000
}

/// Raises the calling thread for audio (`LARP_AUDIO_PRIORITY`): time
/// critical, then the "Pro Audio" multimedia class. What took effect.
fn raise_for_audio() -> &'static str {
    use windows_sys::Win32::System::Threading::{
        AvSetMmThreadCharacteristicsW, GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL,
    };
    let name: Vec<u16> = "Pro Audio".encode_utf16().chain([0]).collect();
    let mut index = 0u32;
    // SAFETY: settings of the calling thread; `name` is NUL-terminated and
    // outlives the call. The class handle lives as long as the thread.
    let (critical, mmcss) = unsafe {
        (
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL) != 0,
            !AvSetMmThreadCharacteristicsW(name.as_ptr(), &mut index).is_null(),
        )
    };
    match (mmcss, critical) {
        (true, _) => "Pro Audio (MMCSS)",
        (false, true) => "time critical (MMCSS refused)",
        (false, false) => "normal (raising refused)",
    }
}

/// The 20 s line's counts (`LARP_AUDIO_REPORT` or any audio switch).
mod tally {
    use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

    /// Read commands; of them those that left a ring empty while its
    /// context still had input (an underrun the title will hear unless the
    /// decoder refills in time); blocks a read command refilled at once
    /// (`LARP_AUDIO_BUFFER_MS`); voices resumed by a refill
    /// (`LARP_XMA_REFILL`); dry holds begun, refilled in time, timed out.
    pub(super) static READS: AtomicU64 = AtomicU64::new(0);
    pub(super) static UNDERRUNS: AtomicU64 = AtomicU64::new(0);
    pub(super) static REFILL_BLOCKS: AtomicU64 = AtomicU64::new(0);
    pub(super) static RESUMED: AtomicU64 = AtomicU64::new(0);
    pub(super) static HOLDS: AtomicU64 = AtomicU64::new(0);
    pub(super) static HOLDS_REFILLED: AtomicU64 = AtomicU64::new(0);
    pub(super) static HOLDS_TIMED_OUT: AtomicU64 = AtomicU64::new(0);
    /// The least decoded-ahead PCM at a read command, in microseconds
    /// (`u64::MAX`: none seen).
    pub(super) static LEAST_LEAD_US: AtomicU64 = AtomicU64::new(u64::MAX);
    /// The decoder's longest pass and longest rest with voices enabled (us).
    pub(super) static PASS_US: AtomicU64 = AtomicU64::new(0);
    pub(super) static REST_US: AtomicU64 = AtomicU64::new(0);
    /// Processors the decoder ran its passes on (mask), its passes, and of
    /// them those on the record side's reserved processors.
    pub(super) static RAN_ON: AtomicU64 = AtomicU64::new(0);
    pub(super) static PASSES: AtomicU64 = AtomicU64::new(0);
    pub(super) static ON_RESERVED: AtomicU64 = AtomicU64::new(0);

    pub(super) fn add(n: &AtomicU64, by: u64) {
        n.fetch_add(by, Relaxed);
    }
}

/// The 20 s line, from the decoder thread.
fn tally_line(active: u32) {
    use tally::*;
    let take = |n: &AtomicU64| n.swap(0, Ordering::Relaxed);
    let reads = take(&READS);
    if reads == 0 && active == 0 {
        return;
    }
    let least = LEAST_LEAD_US.swap(u64::MAX, Ordering::Relaxed);
    let reserve = super::placement::record_reserve_mask().map_or("none".to_string(), |m| format!("{m:#x}"));
    let least_lead = if least == u64::MAX { -1.0 } else { least as f64 / 1e3 };
    tracing::info!(
        voices_enabled = active,
        reads,
        underruns = take(&UNDERRUNS),
        refill_blocks_at_read = take(&REFILL_BLOCKS),
        resumed_by_refill = take(&RESUMED),
        dry_holds = take(&HOLDS),
        holds_refilled = take(&HOLDS_REFILLED),
        holds_timed_out = take(&HOLDS_TIMED_OUT),
        lead_ms = tuning().lead_ms,
        least_lead_at_read_ms = least_lead,
        longest_pass_us = take(&PASS_US),
        longest_rest_us = take(&REST_US),
        passes = take(&PASSES),
        ran_on = format_args!("{:#x}", take(&RAN_ON)),
        reserve = %reserve,
        passes_on_reserved = take(&ON_RESERVED),
        "audio (last 20 s): read commands, ring underruns (a read left a ring empty with input left), blocks \
         refilled at a read, voices resumed, dry holds, the least PCM decoded ahead at a read (-1: none kept), the \
         decoder's longest pass and rest (2000 asked), the processors it ran on and the passes on the record side's \
         reserve"
    );
}

const ENABLE_XMA: u32 = 5;
const ENABLE_XMAS: u32 = 6;
const DISABLE_XMA: u32 = 7;
const DISABLE_XMAS: u32 = 8;
const ADVANCE_XMA_READ: u32 = 18;

const BLOCK_BYTES: usize = 256;
const SAMPLES_PER_BLOCK: usize = BLOCK_BYTES / 2;
/// Error status: the input ran out.
const INPUT_INVALID: u32 = 4;

struct Voice {
    decoder: Option<xma::Decoder>,
    pcm: VecDeque<i16>,
    /// Samples per channel still to drop (start or loop subframe skips).
    skip: usize,
    ended: bool,
    /// Both inputs ran out at this time and the tail is held back (`LARP_XMA_HOLD_MS`).
    dry_since: Option<Instant>,
    trace: Trace,
}

/// What a voice did, for the debug log when it is disabled.
struct Trace {
    since: Instant,
    /// Samples per channel written to the ring.
    produced: usize,
    /// Blocks the title took (command 18), how often, and how often it
    /// found the ring less than full.
    taken: usize,
    takes: u32,
    partial_takes: u32,
    frames: u32,
    bad_frames: u32,
    /// The loudest sample written.
    peak: i16,
    /// Milliseconds after enabling when the input ran out.
    ended_ms: Option<u128>,
    /// TEMPORARY (phone audio): the stall line was written for this voice.
    stall_said: bool,
}

struct Slot {
    voice: Mutex<Option<Voice>>,
    empty_since: AtomicU64,
    empty_gap: AtomicU64,
}

impl Slot {
    fn new() -> Self {
        Slot {
            voice: Mutex::new(None),
            empty_since: AtomicU64::new(0),
            empty_gap: AtomicU64::new(0),
        }
    }
}

fn ring_empty(context: Context) -> bool {
    let size = context.field(0, 22, 5).max(1);
    context.field(1, 31, 1) == 1 && context.field(0, 27, 5) % size == context.field(9, 0, 5) % size
}

fn gap_close_if_refilled(index: u32, slot: &Slot, context: Context) {
    let since = slot.empty_since.load(Ordering::Relaxed);
    if since != 0
        && !ring_empty(context)
        && slot.empty_since.compare_exchange(since, 0, Ordering::Relaxed, Ordering::Relaxed).is_ok()
    {
        gaps::voice_refilled(index, since, slot.empty_gap.load(Ordering::Relaxed));
    }
}

struct Xma {
    /// Host address of the context array.
    array: usize,
    /// One entry per context, `Some` while enabled. Each has its own lock,
    /// so a command for one voice never waits for others to decode (the
    /// title sends them from its time-critical mixer thread).
    slots: Vec<Slot>,
}

impl Xma {
    const EMPTY: Xma = Xma {
        array: 0,
        slots: Vec::new(),
    };
}

/// A voice's PCM queue. With `LARP_AUDIO_LOCK` it is made at its full size
/// at once (the lead and four frames), and its pages counted (locked with `1`).
fn new_pcm(context: Context) -> VecDeque<i16> {
    if self::lock::mode() == self::lock::Mode::Off {
        return VecDeque::new();
    }
    let channels = context.channels();
    let samples = lead_samples(context, tuning().lead_ms.max(60)) * channels + 4 * xma::FRAME_SAMPLES * channels;
    let mut pcm = VecDeque::with_capacity(samples);
    pcm.resize(pcm.capacity(), 0);
    let (all, _) = pcm.as_slices();
    self::lock::region(self::lock::DECODE, all.as_ptr() as usize, std::mem::size_of_val(all));
    pcm.clear();
    pcm
}

/// Written only when the context arrays are allocated or released.
static XMA: RwLock<Xma> = RwLock::new(Xma::EMPTY);

fn xma() -> RwLockReadGuard<'static, Xma> {
    XMA.read().unwrap_or_else(|e| e.into_inner())
}

/// A context's words in title memory.
#[derive(Clone, Copy)]
struct Context(*mut u32);

impl Context {
    fn get(self, word: usize) -> u32 {
        // SAFETY: inside the context array; the title reads and writes it
        // concurrently, like the hardware's.
        unsafe { self.0.add(word).read_volatile() }
    }

    fn set(self, word: usize, value: u32) {
        // SAFETY: as above.
        unsafe { self.0.add(word).write_volatile(value) }
    }

    fn field(self, word: usize, shift: u32, bits: u32) -> u32 {
        (self.get(word) >> shift) & ((1 << bits) - 1)
    }

    fn set_field(self, word: usize, shift: u32, bits: u32, value: u32) {
        let mask = ((1u32 << bits) - 1) << shift;
        self.set(word, (self.get(word) & !mask) | ((value << shift) & mask));
    }

    fn channels(self) -> usize {
        1 + self.field(1, 29, 1) as usize
    }
}

impl Xma {
    fn context(&self, index: u32) -> Option<Context> {
        ((index as usize) < self.slots.len() && self.array != 0)
            .then(|| Context((self.array + index as usize * 64) as *mut u32))
    }

    fn enable(&self, index: u32) {
        let Some(context) = self.context(index) else {
            return;
        };
        let slot = &self.slots[index as usize];
        let mut voice = lock(&slot.voice);
        context.set_field(2, 26, 6, 0);
        tracing::trace!(
            index,
            words = ?(0..10).map(|w| format!("{:08x}", context.get(w))).collect::<Vec<_>>(),
            "XMA voice: enabled"
        );
        slot.empty_since.store(0, Ordering::Relaxed);
        *voice = Some(Voice {
            decoder: None,
            pcm: new_pcm(context),
            skip: context.field(1, 24, 3) as usize * xma::SUBFRAME_SAMPLES,
            ended: false,
            dry_since: None,
            trace: Trace {
                since: Instant::now(),
                produced: 0,
                taken: 0,
                takes: 0,
                partial_takes: 0,
                frames: 0,
                bad_frames: 0,
                peak: 0,
                ended_ms: None,
                stall_said: false,
            },
        });
        drop(voice);
        wake_decoder();
    }

    fn disable(&self, index: u32) {
        let Some(context) = self.context(index) else {
            return;
        };
        let Some(voice) = lock(&self.slots[index as usize].voice).take() else {
            return;
        };
        let t = &voice.trace;
        // TEMPORARY (phone audio): a voice that decoded bad frames or wrote nothing but zeros.
        {
            static SAID: AtomicU32 = AtomicU32::new(0);
            if (t.bad_frames > 0 || t.peak == 0) && SAID.fetch_add(1, Ordering::Relaxed) < 200 {
                tracing::debug!(
                    index,
                    ms = t.since.elapsed().as_millis(),
                    produced = t.produced,
                    frames = t.frames,
                    bad_frames = t.bad_frames,
                    peak = t.peak,
                    input_ended_ms = ?t.ended_ms,
                    "XMA voice: disabled with bad frames or no sound"
                );
            }
        }
        tracing::trace!(
            index,
            ms = t.since.elapsed().as_millis(),
            produced = t.produced,
            taken = t.taken * SAMPLES_PER_BLOCK / context.channels(),
            takes = t.takes,
            partial_takes = t.partial_takes,
            frames = t.frames,
            bad_frames = t.bad_frames,
            peak = t.peak,
            input_ended_ms = ?t.ended_ms,
            read_bit = context.field(2, 0, 26),
            input_bits = context.field(0, 0, 12) * xma::PACKET_BYTES as u32 * 8,
            "XMA voice: disabled"
        );
    }

    /// Moves the title's read block on, which frees output space.
    fn advance_read(&self, index: u32, blocks: u32) {
        let Some(context) = self.context(index) else {
            return;
        };
        let burst_gap = if gaps::on() { gaps::read_command() } else { 0 };
        self::lock::this_thread_stack("the title's XMA reader");
        // The decoder writes the same words.
        let slot = &self.slots[index as usize];
        let mut voice_guard = lock(&slot.voice);
        let size = context.field(0, 22, 5).max(1);
        // The count is the title's: reduced first, so the sum stays small.
        let read = (context.field(9, 0, 5) + blocks % size) % size;
        context.set_field(9, 0, 5, read);
        if blocks > 0 {
            context.set_field(1, 31, 1, 1);
            if tuning().lead_ms > 0
                && let Some(voice) = &mut *voice_guard
            {
                while let Some(write) = fill_block(context, voice) {
                    publish(context, write);
                    tally::add(&tally::REFILL_BLOCKS, 1);
                }
                let rate = lead_samples(context, 1000).max(1) as u64;
                let us = (voice.pcm.len() / context.channels()) as u64 * 1_000_000 / rate;
                tally::LEAST_LEAD_US.fetch_min(us, Ordering::Relaxed);
            }
        }
        if tuning().report {
            tally::add(&tally::READS, 1);
            if gaps::on() {
                gap_close_if_refilled(index, slot, context);
            }
            if context.field(1, 31, 1) == 1
                && context.field(0, 27, 5) % size == context.field(9, 0, 5) % size
                && context.field(2, 31, 1) == 0
            {
                tally::add(&tally::UNDERRUNS, 1);
                if gaps::on() && slot.empty_since.load(Ordering::Relaxed) == 0 {
                    slot.empty_gap.store(burst_gap, Ordering::Relaxed);
                    slot.empty_since.store(gaps::now_us(), Ordering::Relaxed);
                }
            }
        }
        if let Some(voice) = &mut *voice_guard {
            let t = &mut voice.trace;
            t.taken += blocks as usize;
            t.takes += 1;
            t.partial_takes += u32::from(blocks < size);
        }
        drop(voice_guard);
        wake_decoder();
    }

    /// Fills every enabled context's output as far as it has room.
    fn pump(&self, busy: &mut Vec<u32>) -> u32 {
        let start = Instant::now();
        busy.clear();
        busy.extend(0..self.slots.len() as u32);
        let mut active = 0u32;
        let mut first = true;
        let lead_ms = tuning().lead_ms;
        let tuned = tuning().tuned();
        let mut rounds = 0;
        let gaps_on = gaps::on();
        let mut owed = 0u32;
        while !busy.is_empty() {
            if tuned {
                if rounds == 64 {
                    break;
                }
                rounds += 1;
            }
            busy.retain(|&index| {
                let Some(context) = self.context(index) else {
                    return false;
                };
                let slot = &self.slots[index as usize];
                let mut voice = lock(&slot.voice);
                let Some(voice) = &mut *voice else {
                    return false;
                };
                active += u32::from(first);
                if gaps_on && first && context.field(1, 31, 1) == 1 {
                    let size = context.field(0, 22, 5).max(1);
                    let (write, read) = (context.field(0, 27, 5) % size, context.field(9, 0, 5) % size);
                    owed += if write == read { size } else { (read + size - write) % size };
                }
                let wrote = if tuned {
                    step_tuned(index, context, voice, lead_ms)
                } else {
                    pump(index, context, voice);
                    false
                };
                if gaps_on {
                    gap_close_if_refilled(index, slot, context);
                }
                wrote
            });
            first = false;
        }
        if gaps_on {
            gaps::PASS_OWED.store(owed, Ordering::Relaxed);
        }
        let took = start.elapsed();
        if took.as_millis() >= 4 {
            tracing::debug!(active, ms = took.as_millis(), "XMA decoding: a slow pass");
        }
        if tuning().report {
            tally::PASS_US.fetch_max(took.as_micros() as u64, Ordering::Relaxed);
        }
        active
    }
}

fn step_tuned(index: u32, context: Context, voice: &mut Voice, lead_ms: u32) -> bool {
    let size = context.field(0, 22, 5);
    if size == 0 {
        return false;
    }
    let t = &mut voice.trace;
    if voice.ended
        && voice.pcm.is_empty()
        && !t.stall_said
        && t.ended_ms.is_some_and(|ended| t.since.elapsed().as_millis() > ended + 1000)
    {
        t.stall_said = true;
        tracing::debug!(
            index,
            produced = t.produced,
            frames = t.frames,
            input_ended_ms = ?t.ended_ms,
            "XMA voice: input used up and still enabled 1 s later (expected 0)"
        );
    }
    let mut busy = false;
    if lead_ms > 0 {
        let want = lead_samples(context, lead_ms) * context.channels();
        for _ in 0..2 {
            if voice.pcm.len() >= want || !decode(context, voice) {
                break;
            }
            busy = true;
        }
    }
    if context.field(1, 31, 1) == 0 {
        return busy;
    }
    let mut empty_steps = 0u32;
    while voice.pcm.len() < SAMPLES_PER_BLOCK {
        let before = voice.pcm.len();
        if !decode(context, voice) {
            if voice.pcm.is_empty() || !voice.ended {
                return busy;
            }
            break;
        }
        if voice.pcm.len() == before {
            empty_steps += 1;
            if empty_steps > 16 {
                return busy;
            }
        } else {
            empty_steps = 0;
        }
    }
    let Some(write) = fill_block(context, voice) else {
        return busy;
    };
    publish(context, write);
    true
}

fn fill_block(context: Context, voice: &mut Voice) -> Option<u32> {
    let size = context.field(0, 22, 5);
    if size == 0
        || context.field(1, 31, 1) == 0
        || voice.pcm.is_empty()
        || (voice.pcm.len() < SAMPLES_PER_BLOCK && !voice.ended)
    {
        return None;
    }
    let write = context.field(0, 27, 5) % size;
    let address = context.get(7) as usize + write as usize * BLOCK_BYTES;
    let out = heap_bytes(address as u32, BLOCK_BYTES)?;
    for pair in out.as_chunks_mut::<2>().0 {
        let sample = voice.pcm.pop_front().unwrap_or(0);
        voice.trace.peak = voice.trace.peak.max(sample.saturating_abs());
        pair.copy_from_slice(&sample.to_le_bytes());
    }
    voice.trace.produced += SAMPLES_PER_BLOCK / context.channels();
    Some((write + 1) % size)
}

fn publish(context: Context, write: u32) {
    context.set_field(0, 27, 5, write);
    if write == context.field(9, 0, 5) % context.field(0, 22, 5).max(1) {
        context.set_field(1, 31, 1, 0);
    }
}

fn clear_input_invalid(context: Context) {
    if context.field(2, 26, 5) == INPUT_INVALID {
        context.set_field(2, 26, 6, 0);
    }
}

fn pump(index: u32, context: Context, voice: &mut Voice) {
    let size = context.field(0, 22, 5);
    if size == 0 {
        return;
    }
    // TEMPORARY (phone audio): the title disables a context once it has taken the samples it
    // expects (`aud_xma_voice_update`); one whose input is used up and that stays enabled was
    // given fewer than that, and its voice never finishes.
    let t = &mut voice.trace;
    if voice.ended
        && voice.pcm.is_empty()
        && !t.stall_said
        && t.ended_ms.is_some_and(|ended| t.since.elapsed().as_millis() > ended + 1000)
    {
        t.stall_said = true;
        tracing::debug!(
            index,
            produced = t.produced,
            taken = t.taken * SAMPLES_PER_BLOCK / context.channels(),
            frames = t.frames,
            bad_frames = t.bad_frames,
            input_ended_ms = ?t.ended_ms,
            read_bit = context.field(2, 0, 26),
            input_bits = context.field(0, 0, 12) * xma::PACKET_BYTES as u32 * 8,
            "XMA voice: input used up and still enabled 1 s later (expected 0)"
        );
    }
    while context.field(1, 31, 1) == 1 {
        // One decode step can leave less than a block (a switch of input buffer, a start skip
        // of whole subframes), so it is repeated until a block is there or the stream ends; a
        // tail shorter than a block still goes out. Sixteen steps without a sample give up.
        let mut empty_steps = 0u32;
        while voice.pcm.len() < SAMPLES_PER_BLOCK {
            let before = voice.pcm.len();
            if !decode(context, voice) {
                if voice.pcm.is_empty() {
                    return;
                }
                break;
            }
            if voice.pcm.len() == before {
                empty_steps += 1;
                if empty_steps > 16 {
                    return;
                }
            } else {
                empty_steps = 0;
            }
        }
        let write = context.field(0, 27, 5);
        let address = context.get(7) as usize + write as usize * BLOCK_BYTES;
        let Some(out) = heap_bytes(address as u32, BLOCK_BYTES) else {
            return;
        };
        for pair in out.as_chunks_mut::<2>().0 {
            let sample = voice.pcm.pop_front().unwrap_or(0);
            voice.trace.peak = voice.trace.peak.max(sample.saturating_abs());
            pair.copy_from_slice(&sample.to_le_bytes());
        }
        voice.trace.produced += SAMPLES_PER_BLOCK / context.channels();
        let write = (write + 1) % size;
        context.set_field(0, 27, 5, write);
        if write == context.field(9, 0, 5) {
            // Full: nothing more until the title advances its read block.
            context.set_field(1, 31, 1, 0);
        }
    }
}

/// Decodes the next frame of the current input into `voice.pcm`; false
/// when there is nothing left to decode.
fn decode(context: Context, voice: &mut Voice) -> bool {
    let valid = context.field(0, 20, 2);
    if voice.ended {
        if valid == 0 || !tuning().refill {
            return false;
        }
        voice.ended = false;
        clear_input_invalid(context);
        tally::add(&tally::RESUMED, 1);
    }
    if valid != 0 && voice.dry_since.take().is_some() {
        clear_input_invalid(context);
        tally::add(&tally::HOLDS_REFILLED, 1);
    }
    let channels = context.channels();
    let mut current = context.field(4, 31, 1);
    if valid & (1 << current) == 0 {
        if valid & (1 << (1 - current)) == 0 {
            let hold = Duration::from_millis(u64::from(tuning().hold_ms));
            if !hold.is_zero() {
                let since = *voice.dry_since.get_or_insert_with(|| {
                    context.set_field(2, 26, 5, INPUT_INVALID);
                    context.set_field(2, 31, 1, 1);
                    tally::add(&tally::HOLDS, 1);
                    Instant::now()
                });
                if since.elapsed() < hold {
                    return false;
                }
                voice.dry_since = None;
                tally::add(&tally::HOLDS_TIMED_OUT, 1);
            }
            // Out of input: the overlap tail, then nothing.
            if let Some(decoder) = &mut voice.decoder {
                let mut tail = Vec::new();
                decoder.flush(&mut tail);
                voice.pcm.extend(tail);
            }
            voice.ended = true;
            voice.trace.ended_ms = Some(voice.trace.since.elapsed().as_millis());
            context.set_field(2, 26, 5, INPUT_INVALID);
            context.set_field(2, 31, 1, 1);
            return !voice.pcm.is_empty();
        }
        current = 1 - current;
        context.set_field(4, 31, 1, current);
        context.set_field(2, 0, 26, 0);
    }
    let (address, packets) = match current {
        0 => (context.get(5), context.field(0, 0, 12)),
        _ => (context.get(6), context.field(1, 0, 12)),
    };
    let Some(data) = heap_bytes(address & !0x7ff, packets as usize * xma::PACKET_BYTES) else {
        context.set_field(0, 20 + current, 1, 0);
        return true;
    };
    let mut at = context.field(2, 0, 26) as usize;
    if at < 32 {
        at = 32 + xma::packet(data, 0).map_or(0, |p| p.first_frame_bit as usize);
    }
    let Some(frame) = xma::read_frame(data, at) else {
        // This input is used up.
        context.set_field(0, 20 + current, 1, 0);
        return true;
    };
    let decoder = voice.decoder.get_or_insert_with(|| {
        const RATES: [u32; 4] = [24_000, 32_000, 44_100, 48_000];
        xma::Decoder::new(channels, RATES[context.field(1, 27, 2) as usize])
    });
    let mut pcm = Vec::with_capacity(xma::FRAME_SAMPLES * channels);
    voice.trace.frames += 1;
    if let Err(e) = decoder.decode(&frame.data, frame.bits, &mut pcm) {
        voice.trace.bad_frames += 1;
        if voice.trace.bad_frames <= 2 {
            tracing::debug!(
                at,
                bits = frame.bits,
                head = ?&frame.data[..frame.data.len().min(8)],
                %e,
                "XMA frame: did not decode"
            );
        }
    }
    let mut next = frame.next.unwrap_or(0);
    let loops = context.field(0, 12, 8);
    let loop_end = context.field(4, 0, 26) as usize;
    let ends_loop = loop_end != 0
        && (frame.start == loop_end
            || (frame.start < loop_end && frame.next.is_none_or(|n| loop_end < n)));
    // The loop start's skip belongs to the next frame: this frame's own skip is used first.
    let mut next_skip = None;
    if loops > 0 && ends_loop {
        let keep = (context.field(1, 12, 2) as usize + 1) * xma::SUBFRAME_SAMPLES * channels;
        pcm.truncate(keep);
        next = context.field(3, 0, 26) as usize;
        next_skip = Some(context.field(1, 17, 3) as usize * xma::SUBFRAME_SAMPLES);
        if loops != 255 {
            context.set_field(0, 12, 8, loops - 1);
        }
    }
    let skip = (voice.skip * channels).min(pcm.len());
    voice.skip -= skip / channels;
    voice.pcm.extend(&pcm[skip..]);
    if let Some(skip) = next_skip {
        voice.skip = skip;
    }
    if next == 0 {
        context.set_field(0, 20 + current, 1, 0);
    }
    context.set_field(2, 0, 26, next as u32);
    true
}

/// Starts the decoding thread on the first enabled voice, and has it fill
/// rings now: a voice just enabled or read from.
fn wake_decoder() {
    static DECODER: OnceLock<std::thread::Thread> = OnceLock::new();
    DECODER
        .get_or_init(|| {
            std::thread::Builder::new()
                .name("larp XMA decoder".into())
                .spawn(|| {
                    let report = tuning().report;
                    if report {
                        let priority =
                            if tuning().priority { raise_for_audio() } else { "normal (LARP_AUDIO_PRIORITY not set)" };
                        tracing::info!(
                            priority,
                            "XMA decoder thread started (not bound by placement: all of the process's processors)"
                        );
                    } else if tuning().priority {
                        raise_for_audio();
                    }
                    let reserved = super::placement::record_reserve_mask();
                    let mut said = Instant::now();
                    let mut busy = Vec::new();
                    let gaps_on = gaps::on();
                    self::lock::this_thread_stack("the XMA decoder");
                    loop {
                        let (pass_start, pass_cycles) =
                            if gaps_on { (gaps::now_us(), gaps::cycles_self()) } else { (0, 0) };
                        let active = xma().pump(&mut busy);
                        if gaps_on {
                            gaps::after_pass(pass_start, pass_cycles, active);
                        }
                        self::lock::tick();
                        if report {
                            // SAFETY: a plain query of the calling thread.
                            let cpu = unsafe { windows_sys::Win32::System::Threading::GetCurrentProcessorNumber() };
                            tally::RAN_ON.fetch_or(1u64.checked_shl(cpu).unwrap_or(0), Ordering::Relaxed);
                            tally::add(&tally::PASSES, 1);
                            if reserved.is_some_and(|m| (m as u64) >> cpu & 1 == 1) {
                                tally::add(&tally::ON_RESERVED, 1);
                            }
                            if said.elapsed() >= Duration::from_secs(20) {
                                said = Instant::now();
                                tally_line(active);
                            }
                        }
                        let rested = Instant::now();
                        // A 256-byte output block lasts 2.7 ms at 48 kHz mono.
                        std::thread::park_timeout(std::time::Duration::from_millis(2));
                        if report && active > 0 {
                            tally::REST_US.fetch_max(rested.elapsed().as_micros() as u64, Ordering::Relaxed);
                        }
                    }
                })
                .map_or_else(|_| std::thread::current(), |h| h.thread().clone())
        })
        .unpark();
}

/// Runs an XMA command; false for one this does not know.
fn xma_command(command: u32, word: impl Fn(usize) -> Option<u32>) -> bool {
    let xma = xma();
    match command {
        ENABLE_XMA => xma.enable(word(0).unwrap_or(u32::MAX)),
        DISABLE_XMA => xma.disable(word(0).unwrap_or(u32::MAX)),
        ENABLE_XMAS | DISABLE_XMAS => {
            for i in 0..xma.slots.len() as u32 {
                if word(i as usize / 32).unwrap_or(0) & (1 << (i % 32)) != 0 {
                    match command {
                        ENABLE_XMAS => xma.enable(i),
                        _ => xma.disable(i),
                    }
                }
            }
        }
        ADVANCE_XMA_READ => xma.advance_read(word(0).unwrap_or(u32::MAX), word(1).unwrap_or(0)),
        _ => return false,
    }
    true
}

// The audio coprocessor.

const LOAD_FLOWGRAPH: u32 = 1;
const REGISTER_MESSAGES: u32 = 2;
const UNREGISTER_MESSAGES: u32 = 3;

const FLOWGRAPH_COMPLETED: u32 = 0x02;
const COMMAND_COMPLETED: u32 = 0x10;
const DISCONNECTED: u32 = 0x80;

/// Audio frames of 128 samples at 48 kHz.
const FRAMES_PER_SECOND: u64 = 375;

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Message {
    kind: u32,
    dropped: u32,
    usec: u32,
    data: [u8; 16],
}

struct State {
    connected: bool,
    /// Message kinds the title registered for.
    mask: u32,
    messages: VecDeque<Message>,
    /// Queue size given to `connect`.
    capacity: usize,
    /// Messages lost to a full queue since the last one queued.
    dropped: u32,
    since: Instant,
}

impl State {
    fn usec(&self) -> u64 {
        self.since.elapsed().as_micros() as u64
    }

    fn frame(&self) -> u32 {
        (self.usec() * FRAMES_PER_SECOND / 1_000_000) as u32
    }

    /// Queues a registered message; a full queue drops it and counts it in
    /// the next one that fits.
    fn post(&mut self, kind: u32, data: &[u8]) {
        if self.mask & kind == 0 {
            return;
        }
        if self.messages.len() >= self.capacity {
            self.dropped = self.dropped.saturating_add(1);
            tracing::trace!(kind, dropped = self.dropped, "audio coprocessor: message dropped");
            return;
        }
        let mut message = Message {
            kind,
            dropped: std::mem::take(&mut self.dropped),
            usec: self.usec() as u32,
            data: [0; 16],
        };
        message.data[..data.len()].copy_from_slice(data);
        self.messages.push_back(message);
    }
}

/// The interface object: its method table, then our state.
#[repr(C)]
pub struct Acp {
    vtable: &'static AcpMethods,
    state: Mutex<State>,
}

#[repr(C)]
struct AcpMethods {
    connect: extern "system" fn(*mut Acp, u32, u32) -> HRESULT,
    disconnect: extern "system" fn(*mut Acp) -> HRESULT,
    submit: extern "system" fn(*mut Acp, u32, u64, u32, *const c_void, u32) -> HRESULT,
    pop_message: extern "system" fn(*mut Acp, *mut Message) -> bool,
    message_count: extern "system" fn(*mut Acp) -> u32,
    release: extern "system" fn(*mut Acp),
}

static ACP_METHODS: AcpMethods = AcpMethods {
    connect,
    disconnect,
    submit,
    pop_message,
    message_count,
    release,
};

fn state(this: *mut Acp) -> MutexGuard<'static, State> {
    // SAFETY: title code calls methods on the object `AcpHalCreate` made,
    // which lives until `release`.
    lock(unsafe { &(*this).state })
}

extern "system" fn connect(this: *mut Acp, commands: u32, messages: u32) -> HRESULT {
    if commands == 0 {
        return E_INVALIDARG;
    }
    let mut state = state(this);
    state.connected = true;
    state.capacity = messages as usize;
    S_OK
}

extern "system" fn disconnect(this: *mut Acp) -> HRESULT {
    let mut state = state(this);
    if !state.connected {
        return E_FAIL;
    }
    state.post(DISCONNECTED, &[]);
    state.connected = false;
    S_OK
}

/// Done at once: message registrations take effect, a flowgraph completes
/// unprocessed, a command with an id is acknowledged, and its notification
/// word is set.
extern "system" fn submit(
    this: *mut Acp,
    command: u32,
    id: u64,
    _frame: u32,
    data: *const c_void,
    notification: u32,
) -> HRESULT {
    static SEEN: Mutex<u64> = Mutex::new(0);
    if command < 64 && *lock(&SEEN) & 1 << command == 0 {
        *lock(&SEEN) |= 1 << command;
        tracing::debug!(command, "audio coprocessor: first command of this kind");
    }
    let mut state = state(this);
    let word = |at: usize| -> Option<u32> {
        // SAFETY: the command's data starts with these u32 fields.
        (!data.is_null()).then(|| unsafe { data.cast::<u32>().add(at).read_unaligned() })
    };
    match command {
        REGISTER_MESSAGES => state.mask |= word(0).unwrap_or(0),
        UNREGISTER_MESSAGES => state.mask &= !word(0).unwrap_or(0),
        LOAD_FLOWGRAPH => {
            let flowgraph = word(1).unwrap_or(0);
            state.post(FLOWGRAPH_COMPLETED, &flowgraph.to_le_bytes());
        }
        _ if xma_command(command, word) => {}
        // shortcut: context updates and the other SHAPE units' commands are
        // acknowledged but not carried out; add them when a title sends
        // them (each kind is logged once above).
        _ => {}
    }
    if id != 0 {
        let mut done = [0u8; 16];
        done[..4].copy_from_slice(&command.to_le_bytes());
        done[4..12].copy_from_slice(&id.to_le_bytes());
        done[12..].copy_from_slice(&state.frame().to_le_bytes());
        state.post(COMMAND_COMPLETED, &done);
    }
    if notification != 0
        && let Some(word) = heap_unmap(notification)
    {
        // SAFETY: a u32 in a heap block, which the title reads as volatile.
        unsafe { word.cast::<u32>().write_volatile(1) };
    }
    S_OK
}

extern "system" fn pop_message(this: *mut Acp, out: *mut Message) -> bool {
    let Some(message) = state(this).messages.pop_front() else {
        return false;
    };
    if !out.is_null() {
        // SAFETY: the title passes room for one message.
        unsafe { out.write_unaligned(message) };
    }
    true
}

extern "system" fn message_count(this: *mut Acp) -> u32 {
    state(this).messages.len() as u32
}

extern "system" fn release(this: *mut Acp) {
    // SAFETY: made by `AcpHalCreate` with `Box::into_raw`; released once.
    drop(unsafe { Box::from_raw(this) });
}

pub extern "system" fn AcpHalCreate(out: *mut *mut Acp) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let acp = Box::new(Acp {
        vtable: &ACP_METHODS,
        state: Mutex::new(State {
            connected: false,
            mask: 0,
            messages: VecDeque::new(),
            capacity: 0,
            dropped: 0,
            since: Instant::now(),
        }),
    });
    // SAFETY: checked non-null.
    unsafe { out.write(Box::into_raw(acp)) };
    S_OK
}

pub(crate) fn module() -> HleModule {
    // The title's WASAPI stream is watched only for these switches (`dev`).
    if gaps::on() || self::lock::mode() != self::lock::Mode::Off || tuning().device_ms > 0 {
        dev::install();
    }
    HleModule {
        name: "audio",
        dlls: &["acphal.dll"],
        exports: vec![
            hle_export!(AcpHalAllocateShapeContexts),
            hle_export!(AcpHalReleaseShapeContexts),
            hle_export!(AcpHalCreate),
            hle_export!(ApuAlloc),
            hle_export!(ApuCreateHeap),
            hle_export!(ApuFree),
            hle_export!(ApuIsVirtualAddressValid),
            hle_export!(ApuMapApuAddress),
            hle_export!(ApuMapVirtualAddress),
        ],
    }
}
