//! The console's audio decoder (`xapu.dll`): Opus packets in, float PCM out.
//!
//! A title connects once for one kind of processing, gets a block of memory
//! for its packets and output, and then queues per-stream commands
//! (activate, process, reset, deactivate) and dequeues one result per
//! command. We decode each command when it is queued, so its result is ready
//! at once; the order of results is the order of commands.
#![allow(non_snake_case)]
#![allow(clippy::not_unsafe_ptr_arg_deref)]

use std::alloc::Layout;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use opus_pure::OpusDecoder;

/// Mode for `LARP_OPUS`: defaults to `Pure` (`opus-pure`) when unset;
/// `lib` switches to SIMD-accelerated `libopus` (`larp-opus`, AVX2/SSE4.1/FMA);
/// `verify` runs both decoders in lockstep and reports PCM diff + speedup.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum OpusMode {
    Pure,
    Lib,
    Verify,
}

fn parse_opus_mode(raw: Option<&str>) -> OpusMode {
    match raw.map(str::trim).unwrap_or("") {
        "lib" | "LIB" | "1" | "on" | "ON" | "true" | "TRUE" => OpusMode::Lib,
        "verify" | "VERIFY" | "report" | "REPORT" => OpusMode::Verify,
        _ => OpusMode::Pure,
    }
}

fn opus_mode() -> OpusMode {
    static MODE: OnceLock<OpusMode> = OnceLock::new();
    *MODE.get_or_init(|| {
        let mode = parse_opus_mode(std::env::var("LARP_OPUS").ok().as_deref());
        if mode != OpusMode::Pure {
            tracing::info!("apu: LARP_OPUS={mode:?}");
        }
        mode
    })
}

static OPUS_PACKETS: AtomicU64 = AtomicU64::new(0);
static OPUS_LIB_NS: AtomicU64 = AtomicU64::new(0);
static OPUS_PURE_NS: AtomicU64 = AtomicU64::new(0);
static OPUS_DIFF_BITS: AtomicU64 = AtomicU64::new(0);
static OPUS_MISMATCHES: AtomicU64 = AtomicU64::new(0);

enum Decoder {
    Pure(OpusDecoder),
    Lib(larp_opus::Decoder),
    Verify { pure: OpusDecoder, lib: larp_opus::Decoder },
}

impl Decoder {
    fn new(rate: u32, channels: usize) -> Option<Self> {
        match opus_mode() {
            OpusMode::Pure => OpusDecoder::new(rate as i32, channels).ok().map(Self::Pure),
            OpusMode::Lib => larp_opus::Decoder::new(rate, channels).ok().map(Self::Lib),
            OpusMode::Verify => {
                let pure = OpusDecoder::new(rate as i32, channels).ok()?;
                let lib = larp_opus::Decoder::new(rate, channels).ok()?;
                Some(Self::Verify { pure, lib })
            }
        }
    }

    fn channels(&self) -> usize {
        match self {
            Self::Pure(d) => d.channels(),
            Self::Lib(d) => d.channels(),
            Self::Verify { lib, .. } => lib.channels(),
        }
    }

    fn reset_state(&mut self) {
        match self {
            Self::Pure(d) => {
                let _ = d.reset_state();
            }
            Self::Lib(d) => {
                let _ = d.reset_state();
            }
            Self::Verify { pure, lib } => {
                let _ = pure.reset_state();
                let _ = lib.reset_state();
            }
        }
    }

    fn decode(&mut self, packet: &[u8], max_frames: usize, pcm: &mut [f32]) -> Result<usize, String> {
        match self {
            Self::Pure(d) => d.decode(packet, max_frames, pcm).map_err(|e| format!("{e:?}")),
            Self::Lib(d) => d.decode(packet, max_frames, pcm).map_err(|e| format!("{e:?}")),
            Self::Verify { pure, lib } => {
                let t0 = std::time::Instant::now();
                let r_lib = lib.decode(packet, max_frames, pcm);
                let lib_ns = t0.elapsed().as_nanos() as u64;
                let mut ref_pcm = vec![0.0f32; pcm.len()];
                let t1 = std::time::Instant::now();
                let r_pure = pure.decode(packet, max_frames, &mut ref_pcm);
                let pure_ns = t1.elapsed().as_nanos() as u64;
                let n = OPUS_PACKETS.fetch_add(1, Ordering::Relaxed) + 1;
                OPUS_LIB_NS.fetch_add(lib_ns, Ordering::Relaxed);
                OPUS_PURE_NS.fetch_add(pure_ns, Ordering::Relaxed);
                match (&r_lib, &r_pure) {
                    (Ok(nl), Ok(np)) if nl == np => {
                        let samples = (*nl) * lib.channels();
                        let mut max_diff = 0.0f32;
                        for (&a, &b) in pcm[..samples].iter().zip(&ref_pcm[..samples]) {
                            let d = (a - b).abs();
                            if d > max_diff {
                                max_diff = d;
                            }
                        }
                        let bits = u64::from(max_diff.to_bits());
                        OPUS_DIFF_BITS.fetch_max(bits, Ordering::Relaxed);
                    }
                    (Err(_), Err(_)) => {}
                    _ => {
                        OPUS_MISMATCHES.fetch_add(1, Ordering::Relaxed);
                    }
                }
                if n.is_multiple_of(2000) {
                    let lib_us = OPUS_LIB_NS.swap(0, Ordering::Relaxed) as f64 / (2000.0 * 1000.0);
                    let pure_us = OPUS_PURE_NS.swap(0, Ordering::Relaxed) as f64 / (2000.0 * 1000.0);
                    let max_diff = f32::from_bits(OPUS_DIFF_BITS.swap(0, Ordering::Relaxed) as u32);
                    let mismatches = OPUS_MISMATCHES.swap(0, Ordering::Relaxed);
                    let speedup = if lib_us > 0.0 { pure_us / lib_us } else { 0.0 };
                    tracing::info!(
                        "opus (verify): packets={n} pure={pure_us:.2}us/pkt lib={lib_us:.2}us/pkt ({speedup:.2}x) max_abs_diff={max_diff:.6} err_mismatches={mismatches}"
                    );
                }
                r_lib.map_err(|e| format!("{e:?}"))
            }
        }
    }
}
use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::Threading::{CreateEventW, SetEvent};

use super::xasync::E_INVALIDARG;
use super::xgameruntime::{HRESULT, S_OK};
use crate::{HleModule, hle_export};

const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000E_u32 as i32;
const QUEUE_FULL: HRESULT = 0x8AC8_1000_u32 as i32;
/// No result yet, which titles poll for.
pub(crate) const PENDING_RESULTS: HRESULT = 0x8AC8_1001_u32 as i32;
const INVALID_COMMAND: HRESULT = 0x8AC8_1002_u32 as i32;
const INVALID_STREAM: HRESULT = 0x8AC8_1003_u32 as i32;
const ALREADY_ACTIVE: HRESULT = 0x8AC8_1005_u32 as i32;
const BAD_PACKET: HRESULT = 0x8AC8_1008_u32 as i32;

/// Processing kinds.
const DECODE_OPUS: u32 = 1;
const DECODE_CONVERT_OPUS: u32 = 2;
const CONVERT_PCM: u32 = 3;

const ACTIVATE: u32 = 1;
const DEACTIVATE: u32 = 2;
const PROCESS: u32 = 3;
const NOTIFY: u32 = 4;
const RESET: u32 = 5;

/// Command option: signal the connection's event when the result is ready.
const SIGNAL: u32 = 1;
const FLUSH: u32 = 2;
const RESET_DECODER: u32 = 4;
/// Connect options.
const DEINTERLEAVED_INPUT: u32 = 2;
const DEINTERLEAVED_OUTPUT: u32 = 4;
const RESULT_EVENT: u32 = 8;

/// The longest Opus packet duration at 48 kHz (120 ms).
const MAX_FRAMES: usize = 5760;

thread_local! {
    /// The decoder's output space, kept between packets.
    static SCRATCH: std::cell::Cell<Vec<f32>> = const { std::cell::Cell::new(Vec::new()) };
}

/// The thread's decoder output space, `len` samples, handed back on drop.
/// Only the frames a decode reports are read, so it is never cleared, only
/// grown (zeroed once).
struct Scratch(Vec<f32>);

impl Scratch {
    fn new(len: usize) -> Self {
        let mut v = SCRATCH.take();
        if v.len() < len { v.resize(len, 0.0); }
        Self(v)
    }
}

impl std::ops::Deref for Scratch {
    type Target = [f32];
    fn deref(&self) -> &[f32] { &self.0 }
}

impl std::ops::DerefMut for Scratch {
    fn deref_mut(&mut self) -> &mut [f32] { &mut self.0 }
}

impl Drop for Scratch {
    fn drop(&mut self) { SCRATCH.set(std::mem::take(&mut self.0)); }
}

#[repr(C)]
pub struct ConnectInput {
    process: u32,
    streams: u32,
    commands_per_stream: u32,
    memory: u32,
    frames_per_output: u32,
    options: u32,
}

#[repr(C)]
pub struct ConnectOutput {
    memory: *mut c_void,
    result_event: HANDLE,
}

/// What every command starts with, and what its result echoes.
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct CommandId {
    kind: u32,
    stream: u32,
    sequence: u32,
    options: u32,
    context: u64,
}

#[repr(C, packed)]
struct Activate {
    id: CommandId,
    channels: u32,
    init_length: u32,
    init: *const c_void,
    start_pitch: f32,
    processing_length: u32,
    processing: *mut c_void,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
struct Process {
    id: CommandId,
    pitch_ramp: f32,
    target_pitch: f32,
    first_frame: u32,
    frame_count: u32,
    input_length: u32,
    input: *const u8,
    output_length: u32,
    output: *mut u8,
}

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct ApuResult {
    id: CommandId,
    state: u32,
    state_data: u64,
    usec: u64,
    error: HRESULT,
    frames: u32,
    output_length: u32,
    output: *mut u8,
    pitch: f32,
    input_length: u32,
    input: *const u8,
}

// SAFETY: the raw pointers are title addresses carried through, never
// dereferenced after the result is made.
unsafe impl Send for ApuResult {}

pub struct Connection {
    memory: *mut u8,
    layout: Layout,
    event: HANDLE,
    options: u32,
    per_stream: u32,
    process: u32,
    chunk: usize,
    state: Mutex<State>,
}

struct State {
    streams: Vec<Option<Stream>>,
    /// Results not yet dequeued, per stream.
    queued: Vec<u32>,
    results: VecDeque<ApuResult>,
    commands: u32,
    dequeued: u32,
}

fn lock(c: &Connection) -> std::sync::MutexGuard<'_, State> {
    c.state.lock().unwrap_or_else(|e| e.into_inner())
}

pub extern "system" fn XApuConnect(
    input: *const ConnectInput,
    output: *mut ConnectOutput,
    handle: *mut *mut Connection,
) -> HRESULT {
    if input.is_null() || output.is_null() || handle.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: checked non-null.
    let input = unsafe { &*input };
    if !(1..=500).contains(&input.streams)
        || !(1..=16).contains(&input.commands_per_stream)
        || input.memory == 0
    {
        return E_INVALIDARG;
    }
    match (input.process, input.frames_per_output) {
        (DECODE_OPUS, 0) => {}
        (DECODE_CONVERT_OPUS | CONVERT_PCM, 256 | 480 | 512 | 960 | 1024) => {}
        (DECODE_OPUS | DECODE_CONVERT_OPUS | CONVERT_PCM, _) => return E_INVALIDARG,
        (process, _) => {
            tracing::warn!(process, "audio decoder: unknown processing kind");
            return E_NOTIMPL;
        }
    }
    let Ok(layout) = Layout::from_size_align(input.memory as usize, 16) else {
        return E_INVALIDARG;
    };
    // SAFETY: non-zero size.
    let memory = unsafe { std::alloc::alloc_zeroed(layout) };
    if memory.is_null() {
        return E_OUTOFMEMORY;
    }
    let event = if input.options & RESULT_EVENT != 0 {
        // SAFETY: plain auto-reset event, no name.
        let event = unsafe { CreateEventW(std::ptr::null(), 0, 0, std::ptr::null()) };
        if event.is_null() {
            // SAFETY: allocated above with this layout.
            unsafe { std::alloc::dealloc(memory, layout) };
            return E_OUTOFMEMORY;
        }
        event
    } else {
        std::ptr::null_mut()
    };
    let streams = input.streams as usize;
    tracing::debug!(
        streams,
        memory = input.memory,
        options = input.options,
        "audio decoder: connected"
    );
    let connection = Box::new(Connection {
        memory,
        layout,
        event,
        options: input.options,
        per_stream: input.commands_per_stream,
        process: input.process,
        chunk: input.frames_per_output as usize,
        state: Mutex::new(State {
            streams: (0..streams).map(|_| None).collect(),
            queued: vec![0; streams],
            results: VecDeque::new(),
            commands: 0,
            dequeued: 0,
        }),
    });
    // SAFETY: checked non-null.
    unsafe {
        output.write(ConnectOutput {
            memory: memory.cast(),
            result_event: event,
        });
        handle.write(Box::into_raw(connection));
    }
    S_OK
}

pub extern "system" fn XApuDisconnect(handle: *mut Connection) -> HRESULT {
    if handle.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: made by `XApuConnect`; disconnected once.
    let connection = unsafe { Box::from_raw(handle) };
    if !connection.event.is_null() {
        // SAFETY: our event.
        unsafe { CloseHandle(connection.event) };
    }
    // SAFETY: allocated in `XApuConnect` with this layout.
    unsafe { std::alloc::dealloc(connection.memory, connection.layout) };
    S_OK
}

pub extern "system" fn XApuEnqueueCommand(
    handle: *mut Connection,
    command: *const CommandId,
    total: *mut u32,
) -> HRESULT {
    if handle.is_null() || command.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a connection from `XApuConnect`; every command starts with an id.
    let (connection, id) = unsafe { (&*handle, command.read_unaligned()) };
    let mut state = lock(connection);
    let stream = id.stream as usize;
    if stream >= state.streams.len() {
        return INVALID_STREAM;
    }
    if state.queued[stream] >= connection.per_stream {
        return QUEUE_FULL;
    }
    let mut result = ApuResult {
        id,
        state: 0,
        state_data: 0,
        usec: 0,
        error: S_OK,
        frames: 0,
        output_length: 0,
        output: std::ptr::null_mut(),
        pitch: 1.0,
        input_length: 0,
        input: std::ptr::null(),
    };
    let slot = &mut state.streams[stream];
    match id.kind {
        ACTIVATE => {
            // SAFETY: an activate command is this struct.
            let activate = unsafe { command.cast::<Activate>().read_unaligned() };
            let (channels, pitch) = (activate.channels, activate.start_pitch);
            tracing::trace!(stream, channels, "Opus stream: activated");
            result.error = if slot.is_some() {
                ALREADY_ACTIVE
            } else {
                match Stream::new(connection.process, channels, pitch) {
                    Some(d) => {
                        *slot = Some(d);
                        S_OK
                    }
                    _ => {
                        odd("Opus stream: activation refused", stream, format_args!("channels={channels}"));
                        E_INVALIDARG
                    }
                }
            };
        }
        DEACTIVATE => *slot = None,
        RESET => {
            if let Some(s) = slot {
                s.reset(id.options & RESET_DECODER != 0);
            }
        }
        NOTIFY => {}
        PROCESS => {
            // SAFETY: a process command is this struct.
            let command = unsafe { command.cast::<Process>().read_unaligned() };
            match slot {
                Some(Stream { decoder: Some(d), converter: None }) => process(d, connection.options, &command, &mut result),
                Some(s) => s.convert(connection, &command, &mut result),
                None => {
                    odd("Opus stream: packet for a stream not active", stream, format_args!(""));
                    result.error = INVALID_STREAM;
                }
            }
        }
        _ => return INVALID_COMMAND,
    }
    state.queued[stream] += 1;
    state.commands = state.commands.wrapping_add(1);
    state.results.push_back(result);
    if !total.is_null() {
        // SAFETY: optional out parameter.
        unsafe { total.write(state.commands) };
    }
    if id.options & SIGNAL != 0 && !connection.event.is_null() {
        // SAFETY: our event.
        unsafe { SetEvent(connection.event) };
    }
    S_OK
}

struct Stream {
    decoder: Option<Decoder>,
    converter: Option<Converter>,
}

impl Stream {
    fn new(process: u32, channels: u32, pitch: f32) -> Option<Self> {
        if !(1..=2).contains(&channels) { return None; }
        let channels = channels as usize;
        let decoder = if process == CONVERT_PCM { None } else { Some(Decoder::new(48_000, channels)?) };
        let converter = (process != DECODE_OPUS).then(|| Converter::new(channels, pitch));
        Some(Self { decoder, converter })
    }

    fn reset(&mut self, decoder_only: bool) {
        if let Some(d) = &mut self.decoder { let _ = d.reset_state(); }
        if !decoder_only && let Some(c) = &mut self.converter { c.reset(); }
    }

    fn convert(&mut self, connection: &Connection, command: &Process, result: &mut ApuResult) {
        let Some(converter) = &mut self.converter else { result.error = INVALID_STREAM; return };
        let channels = converter.channels;
        let (input, input_length, output, output_length) = (command.input, command.input_length, command.output, command.output_length);
        (result.input, result.input_length, result.output) = (input, input_length, output);
        if input.is_null() || output.is_null() { result.error = E_INVALIDARG; return; }
        // SAFETY: the supplied input remains valid for this command.
        let bytes = unsafe { std::slice::from_raw_parts(input, input_length as usize) };
        let frames: Vec<f32> = match &mut self.decoder {
            Some(decoder) => {
                let mut pcm = Scratch::new(MAX_FRAMES * channels);
                let Ok(decoded) = decoder.decode(bytes, MAX_FRAMES, &mut pcm[..MAX_FRAMES * channels]) else { result.error = BAD_PACKET; return };
                let first = (command.first_frame as usize).min(decoded);
                let count = (decoded - first).min(command.frame_count as usize);
                pcm[first * channels..(first + count) * channels].to_vec()
            }
            None => {
                let samples: Vec<f32> = bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect();
                let count = samples.len() / channels;
                if connection.options & DEINTERLEAVED_INPUT != 0 && channels == 2 {
                    (0..count).flat_map(|i| [samples[i], samples[count + i]]).collect()
                } else { samples[..count * channels].to_vec() }
            }
        };
        let before = converter.input.len() / channels;
        converter.input.extend_from_slice(&frames);
        let used = converter.run(command.target_pitch, command.pitch_ramp).min(before + frames.len() / channels);
        let chunk = connection.chunk;
        let planar = connection.options & DEINTERLEAVED_OUTPUT != 0 && channels == 2;
        let ready = converter.output.len() / channels;
        let mut give = if ready >= chunk { chunk } else if command.id.options & FLUSH != 0 { ready } else { 0 };
        let room = output_length as usize / 4;
        give = give.min(if planar { room.saturating_sub(chunk).min(chunk) } else { room / channels });
        let out: Vec<f32> = converter.output.drain(..give * channels).collect();
        // SAFETY: each byte offset is bounded by the supplied output length.
        let write = |at: usize, v: f32| unsafe { output.add(at * 4).cast::<[u8; 4]>().write_unaligned(v.to_le_bytes()) };
        for i in 0..give {
            if planar { write(i, out[2 * i]); write(chunk + i, out[2 * i + 1]); }
            else { for c in 0..channels { write(i * channels + c, out[i * channels + c]); } }
        }
        let left = converter.output.len() / channels;
        result.frames = give as u32;
        result.output_length = match (give, planar) { (0, _) => 0, (_, true) => ((chunk + give) * 4) as u32, _ => (give * channels * 4) as u32 };
        result.pitch = converter.pitch;
        result.state = u32::from(give > 0) | if left >= chunk { 4 } else { 2 };
        let kept = (converter.input.len() / channels) as u64;
        result.state_data = (left as u64).min(0xffff) | (used as u64).min(0xffff) << 16 | kept.min(0xffff) << 48;
    }
}

struct Converter {
    channels: usize,
    start_pitch: f32,
    pitch: f32,
    input: Vec<f32>,
    pos: f64,
    output: VecDeque<f32>,
}

impl Converter {
    fn new(channels: usize, pitch: f32) -> Self {
        let pitch = if pitch.is_finite() { pitch.clamp(0.125, 8.0) } else { 1.0 };
        Self { channels, start_pitch: pitch, pitch, input: Vec::new(), pos: 0.0, output: VecDeque::new() }
    }
    fn reset(&mut self) { *self = Self::new(self.channels, self.start_pitch); }
    fn run(&mut self, target: f32, ramp: f32) -> usize {
        let channels = self.channels;
        let frames = self.input.len() / channels;
        let target = if target.is_finite() { target.clamp(0.125, 8.0) } else { self.pitch };
        let ramp = ramp.abs();
        while (self.pos as usize) + 1 < frames {
            let i = self.pos as usize;
            let t = (self.pos - i as f64) as f32;
            for c in 0..channels {
                let (a, b) = (self.input[i * channels + c], self.input[(i + 1) * channels + c]);
                self.output.push_back(a + (b - a) * t);
            }
            self.pos += f64::from(self.pitch);
            self.pitch = if ramp == 0.0 { target } else if self.pitch < target {
                (self.pitch + ramp).min(target)
            } else { (self.pitch - ramp).max(target) };
        }
        let used = (self.pos as usize).min(frames);
        self.input.drain(..used * channels);
        self.pos -= used as f64;
        used
    }
}

/// Decodes one packet into the command's output buffer, keeping the frames
/// from `first_frame` on, at most `frame_count` of them.
fn process(decoder: &mut Decoder, options: u32, command: &Process, result: &mut ApuResult) {
    let channels = decoder.channels();
    let (input, input_length) = (command.input, command.input_length);
    let (output, output_length) = (command.output, command.output_length);
    result.input = input;
    result.input_length = input_length;
    result.output = output;
    if input.is_null() || output.is_null() || input_length == 0 {
        result.error = E_INVALIDARG;
        return;
    }
    // SAFETY: the title's packet in its connection memory.
    let packet = unsafe { std::slice::from_raw_parts(input, input_length as usize) };
    let mut pcm = Scratch::new(MAX_FRAMES * channels);
    let decoded = match decoder.decode(packet, MAX_FRAMES, &mut pcm[..MAX_FRAMES * channels]) {
        Ok(n) => n,
        Err(e) => {
            odd("Opus stream: packet did not decode", command.id.stream as usize, format_args!("bytes={input_length} {e:?}"));
            result.error = BAD_PACKET;
            return;
        }
    };
    let first = (command.first_frame as usize).min(decoded);
    let frames = (decoded - first)
        .min(command.frame_count as usize)
        .min(output_length as usize / (4 * channels));
    let kept = &pcm[first * channels..(first + frames) * channels];
    // SAFETY: each byte offset is within the supplied output buffer.
    let write = |at: usize, v: f32| unsafe { output.add(at * 4).cast::<[u8; 4]>().write_unaligned(v.to_le_bytes()) };
    if options & DEINTERLEAVED_OUTPUT != 0 && channels == 2 {
        for (i, frame) in kept.as_chunks::<2>().0.iter().enumerate() {
            write(i, frame[0]);
            write(frames + i, frame[1]);
        }
    } else {
        for (i, &sample) in kept.iter().enumerate() { write(i, sample); }
    }
    result.frames = frames as u32;
    result.output_length = (frames * channels * 4) as u32;
    if frames == 0 {
        odd(
            "Opus stream: packet gave no frames",
            command.id.stream as usize,
            format_args!(
                "decoded={decoded} first_frame={} frame_count={} output_bytes={output_length}",
                { command.first_frame },
                { command.frame_count }
            ),
        );
    }
}

/// TEMPORARY (phone audio): the first few of each kind of Opus command that gives the title no
/// sound, which the title is otherwise told only by a result's error or length.
fn odd(what: &'static str, stream: usize, detail: std::fmt::Arguments) {
    static SAID: Mutex<Vec<(&'static str, u32)>> = Mutex::new(Vec::new());
    let mut said = SAID.lock().unwrap_or_else(|e| e.into_inner());
    let count = match said.iter_mut().find(|(w, _)| *w == what) {
        Some((_, n)) => n,
        None => {
            said.push((what, 0));
            &mut said.last_mut().expect("pushed").1
        }
    };
    *count += 1;
    if *count <= 20 || count.is_power_of_two() {
        tracing::debug!(stream, count = *count, "{what}: {detail}");
    }
}

pub extern "system" fn XApuDequeueResult(handle: *mut Connection, out: *mut ApuResult) -> HRESULT {
    if handle.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a connection from `XApuConnect`.
    let mut state = lock(unsafe { &*handle });
    let Some(result) = state.results.pop_front() else {
        return PENDING_RESULTS;
    };
    let stream = result.id.stream as usize;
    state.queued[stream] -= 1;
    state.dequeued = state.dequeued.wrapping_add(1);
    // SAFETY: the title passes room for one result.
    unsafe { out.write_unaligned(result) };
    S_OK
}

pub extern "system" fn XApuGetResultCount(handle: *mut Connection, total: *mut u32) -> u32 {
    if handle.is_null() {
        return 0;
    }
    // SAFETY: a connection from `XApuConnect`.
    let state = lock(unsafe { &*handle });
    if !total.is_null() {
        // SAFETY: optional out parameter.
        unsafe { total.write(state.dequeued) };
    }
    state.results.len() as u32
}

pub(crate) fn module() -> HleModule {
    HleModule {
        name: "apu",
        dlls: &["xapu.dll"],
        exports: vec![
            hle_export!(XApuConnect),
            hle_export!(XApuDisconnect),
            hle_export!(XApuEnqueueCommand),
            hle_export!(XApuDequeueResult),
            hle_export!(XApuGetResultCount),
        ],
    }
}
