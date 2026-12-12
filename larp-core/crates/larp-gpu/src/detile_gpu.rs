//! GPU detiling of addressable, non-XOR streamed block-compressed mips.
//!
//! `LARP_GPU_DETILE` is off unless it is `1` or `verify`. With `1`, an
//! eligible mip's tiled bytes are copied into upload memory once, detiled by
//! a small compute shader into card scratch memory, and copied from there
//! into the host texture; every other mip keeps the CPU detile path. With
//! `verify`, one eligible mip in eight (bounded to 4 MiB of copyable output)
//! is also copied back after the same dispatch and compared, row by row,
//! with a scalar CPU detile of the tiled source. The comparison runs when
//! the submission has finished and logs cumulative counters.

use larp_formats::texture::{Dimension, Layout, Swizzle};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::s;
use windows::Win32::Graphics::Direct3D12::*;

use crate::hostmem::Pool;

const SHADER: &str = r#"
cbuffer Params : register(b0) {
    uint width, height, row_pitch, bpe;
    uint block_w_log2, block_h_log2, blocks_per_row, block_bytes;
    uint x0, x1, x2, x3, x4, x5, x6, x7;
    uint y0, y1, y2, y3, y4, y5, y6, y7;
};
ByteAddressBuffer tiled : register(t0);
RWByteAddressBuffer out_bytes : register(u0);
[numthreads(64, 1, 1)]
void main(uint3 id : SV_DispatchThreadID) {
    uint x = id.x, y = id.y;
    if (x >= width || y >= height) return;
    uint src = (((y >> block_h_log2) * blocks_per_row) + (x >> block_w_log2)) * block_bytes;
    src |= ((x & 1) != 0 ? x0 : 0) | ((x & 2) != 0 ? x1 : 0);
    src |= ((x & 4) != 0 ? x2 : 0) | ((x & 8) != 0 ? x3 : 0);
    src |= ((x & 16) != 0 ? x4 : 0) | ((x & 32) != 0 ? x5 : 0);
    src |= ((x & 64) != 0 ? x6 : 0) | ((x & 128) != 0 ? x7 : 0);
    src |= ((y & 1) != 0 ? y0 : 0) | ((y & 2) != 0 ? y1 : 0);
    src |= ((y & 4) != 0 ? y2 : 0) | ((y & 8) != 0 ? y3 : 0);
    src |= ((y & 16) != 0 ? y4 : 0) | ((y & 32) != 0 ? y5 : 0);
    src |= ((y & 64) != 0 ? y6 : 0) | ((y & 128) != 0 ? y7 : 0);
    uint dst = y * row_pitch + x * bpe;
    if (bpe == 8) out_bytes.Store2(dst, tiled.Load2(src));
    else out_bytes.Store4(dst, tiled.Load4(src));
}
"#;

struct Pass {
    root: ID3D12RootSignature,
    pipeline: ID3D12PipelineState,
}

// SAFETY: D3D12 root signatures and pipelines are free-threaded.
unsafe impl Send for Pass {}
// SAFETY: as above.
unsafe impl Sync for Pass {}

static PASS: OnceLock<Option<Pass>> = OnceLock::new();

/// A scratch buffer is reused only after every command holding it finishes.
const SCRATCH_BYTES: u64 = 8 * 1024 * 1024;

struct Scratch<T> {
    buffer: T,
    used: AtomicU64,
}

// SAFETY: the buffer is a free-threaded D3D12 resource in use; the tests'
// stand-in is thread-safe too. `used` is written under the pool's lock.
unsafe impl<T: Send> Send for Scratch<T> {}
// SAFETY: as above.
unsafe impl<T: Send> Sync for Scratch<T> {}

static SCRATCH: Mutex<Vec<Arc<Scratch<ID3D12Resource>>>> = Mutex::new(Vec::new());

fn output_buffer(
    bytes: u64,
    make: impl FnOnce(u64) -> Option<ID3D12Resource>,
) -> Option<(ID3D12Resource, u64, Option<Arc<Scratch<ID3D12Resource>>>)> {
    output_buffer_in(&SCRATCH, bytes, make)
}

fn output_buffer_in<T: Clone>(
    scratch: &Mutex<Vec<Arc<Scratch<T>>>>,
    bytes: u64,
    make: impl FnOnce(u64) -> Option<T>,
) -> Option<(T, u64, Option<Arc<Scratch<T>>>)> {
    let len = bytes.checked_next_multiple_of(512)?;
    if len > SCRATCH_BYTES {
        return Some((make(bytes)?, 0, None));
    }
    let mut pool = scratch.lock().unwrap_or_else(|e| e.into_inner());
    // Pack in-flight work into the free part of an existing arena. The
    // high-water mark moves only under this lock; an arena returns to zero
    // only once every hold of it has gone, so no segment is reused early.
    for arena in pool.iter().filter(|a| Arc::strong_count(a) > 1) {
        let at = arena.used.load(Ordering::Relaxed);
        if at + len <= SCRATCH_BYTES {
            arena.used.store(at + len, Ordering::Relaxed);
            let result = (arena.buffer.clone(), at, Some(arena.clone()));
            let mut kept_idle = false;
            pool.retain(|a| Arc::strong_count(a) > 1 || !std::mem::replace(&mut kept_idle, true));
            return Some(result);
        }
    }
    // An idle arena has no GPU users and can start again at byte zero.
    if let Some(arena) = pool.iter().find(|a| Arc::strong_count(a) == 1) {
        let chosen = arena.clone();
        chosen.used.store(len, Ordering::Relaxed);
        let result = (chosen.buffer.clone(), 0, Some(chosen.clone()));
        pool.retain(|a| Arc::strong_count(a) > 1 || Arc::ptr_eq(a, &chosen));
        return Some(result);
    }
    drop(pool);
    let buffer = make(SCRATCH_BYTES)?;
    let arena = Arc::new(Scratch {
        buffer,
        used: AtomicU64::new(len),
    });
    let mut pool = scratch.lock().unwrap_or_else(|e| e.into_inner());
    pool.push(arena.clone());
    Some((arena.buffer.clone(), 0, Some(arena)))
}

fn pass() -> Option<&'static Pass> {
    PASS.get_or_init(|| {
        let made = make_pass();
        if let Err(e) = &made {
            tracing::warn!(error = %e, "GPU mip detile unavailable; using CPU detile");
        }
        made.ok()
    })
    .as_ref()
}

fn make_pass() -> windows::core::Result<Pass> {
    let host = crate::host::host().ok_or_else(windows::core::Error::empty)?;
    make_pass_for(&host.device)
}

fn make_pass_for(device: &ID3D12Device) -> windows::core::Result<Pass> {
    let params = [
        crate::host::root_param_constants(0, 24),
        crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_SRV, 0),
        crate::host::root_param_descriptor(D3D12_ROOT_PARAMETER_TYPE_UAV, 0),
    ];
    let root = crate::host::root_signature_from_params(device, &params)?;
    // SAFETY: the descriptions and compiled bytes live through their calls.
    unsafe {
        let code = crate::host::compile(SHADER, s!("main"), s!("cs_5_1"))?;
        let pipeline = device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(&root),
            CS: D3D12_SHADER_BYTECODE {
                pShaderBytecode: code.as_ptr().cast(),
                BytecodeLength: code.len(),
            },
            ..Default::default()
        })?;
        Ok(Pass { root, pipeline })
    }
}

/// How the switch was set. Read once: runtime behaviour does not change
/// underneath a run.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Off,
    On,
    Verify,
}

fn mode() -> Mode {
    static MODE: OnceLock<Mode> = OnceLock::new();
    *MODE.get_or_init(|| {
        match std::env::var("LARP_GPU_DETILE").as_deref().map(str::trim) {
            Ok("verify") => {
                tracing::warn!(
                    "LARP_GPU_DETILE=verify: eligible streamed BC mips are detiled by GPU compute; one output in eight \
                     (at most 4 MiB) is copied back and compared with the CPU detile"
                );
                Mode::Verify
            }
            Ok("1") => {
                tracing::warn!("LARP_GPU_DETILE=1: eligible streamed BC mips are detiled by GPU compute");
                Mode::On
            }
            Ok(v) if v.is_empty() || v == "0" || v.eq_ignore_ascii_case("off") => Mode::Off,
            Ok(v) => {
                tracing::warn!(value = v, "LARP_GPU_DETILE: not one of 1, verify, 0, off; GPU detiling is off");
                Mode::Off
            }
            Err(_) => Mode::Off,
        }
    })
}

/// Whether GPU detiling is on. Unset, empty, `0` and `off` keep every mip
/// on the exact CPU detile path; the pass is not even compiled then.
pub(crate) fn enabled() -> bool {
    mode() != Mode::Off
}

/// One eligible output in this many is verified in `verify` mode.
const VERIFY_EVERY: u64 = 8;
/// The most copyable output bytes one verification copies back and compares.
const VERIFY_MAX_BYTES: u64 = 4 * 1024 * 1024;

static VERIFY_TICKET: AtomicU64 = AtomicU64::new(0);
static VERIFY_SAMPLES: AtomicU64 = AtomicU64::new(0);
static VERIFY_ROWS: AtomicU64 = AtomicU64::new(0);
static VERIFY_BYTES: AtomicU64 = AtomicU64::new(0);
static VERIFY_MISMATCHES: AtomicU64 = AtomicU64::new(0);
static VERIFY_MISMATCH_ROWS: AtomicU64 = AtomicU64::new(0);
static VERIFY_PRINT: Mutex<()> = Mutex::new(());

/// What a sampled verification needs after its submission finishes.
struct Verify {
    readback: ID3D12Resource,
    data: *mut u8,
    expected: Vec<u8>,
    row_pitch: usize,
    row_bytes: usize,
    rows: usize,
    bytes: u64,
    armed: AtomicBool,
}

// SAFETY: the resource is free-threaded. The mapping is written by the GPU
// and read only after the submission that wrote it has finished; `armed`
// orders whether that copy was recorded at all.
unsafe impl Send for Verify {}
// SAFETY: as above.
unsafe impl Sync for Verify {}

impl Verify {
    fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }
}

impl Drop for Verify {
    fn drop(&mut self) {
        if !self.armed.load(Ordering::Acquire) {
            return;
        }
        let mut mismatches = 0u64;
        let mut mismatch_rows = 0u64;
        // SAFETY: `data` maps `bytes` of `readback`, and this object is
        // retired only after the submission whose copy wrote them finished.
        let gpu = unsafe { std::slice::from_raw_parts(self.data, self.bytes as usize) };
        for row in 0..self.rows {
            let gpu = &gpu[row * self.row_pitch..row * self.row_pitch + self.row_bytes];
            let cpu = &self.expected[row * self.row_bytes..(row + 1) * self.row_bytes];
            let row_mismatches = gpu.iter().zip(cpu).filter(|(a, b)| a != b).count() as u64;
            mismatches += row_mismatches;
            mismatch_rows += u64::from(row_mismatches != 0);
        }
        let compared = (self.row_bytes * self.rows) as u64;
        let _print = VERIFY_PRINT.lock().unwrap_or_else(|e| e.into_inner());
        let samples = VERIFY_SAMPLES.fetch_add(1, Ordering::Relaxed) + 1;
        let rows = VERIFY_ROWS.fetch_add(self.rows as u64, Ordering::Relaxed) + self.rows as u64;
        let bytes = VERIFY_BYTES.fetch_add(compared, Ordering::Relaxed) + compared;
        let mismatches = VERIFY_MISMATCHES.fetch_add(mismatches, Ordering::Relaxed) + mismatches;
        let mismatch_rows = VERIFY_MISMATCH_ROWS.fetch_add(mismatch_rows, Ordering::Relaxed) + mismatch_rows;
        tracing::warn!(
            "LARP_GPU_DETILE=verify: samples={samples} rows={rows} bytes={bytes} mismatches={mismatches} \
             mismatch_rows={mismatch_rows} (mismatches must be 0)"
        );
    }
}

/// The source upload, scratch output and optional verification readback
/// must live until the mip send finishes.
#[derive(Clone)]
pub(crate) struct Prepared {
    pub raw: ID3D12Resource,
    pub raw_at: u64,
    pub output: ID3D12Resource,
    output_at: u64,
    scratch: Option<Arc<Scratch<ID3D12Resource>>>,
    pub footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    params: [u32; 24],
    verify: Option<Arc<Verify>>,
}

// SAFETY: D3D12 resources are free-threaded; the source mapping is copied
// before publication, and the verification mapping is read as above.
unsafe impl Send for Prepared {}

/// What a recorded GPU upload holds until its submission finishes.
pub(crate) struct Hold {
    _raw: ID3D12Resource,
    _output: ID3D12Resource,
    _scratch: Option<Arc<Scratch<ID3D12Resource>>>,
    _verify: Option<Arc<Verify>>,
}

impl Prepared {
    pub(crate) fn hold(&self) -> Hold {
        Hold {
            _raw: self.raw.clone(),
            _output: self.output.clone(),
            _scratch: self.scratch.clone(),
            _verify: self.verify.clone(),
        }
    }
}

pub(crate) fn prepare(
    layout: &Layout,
    mip: u32,
    source: &[u8],
    mut footprint: D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    output_bytes: u64,
) -> Option<Prepared> {
    if !enabled()
        || !supports(layout, mip)
        || pass().is_none()
        || source.len() > u32::MAX as usize
        || output_bytes > u64::from(u32::MAX)
    {
        return None;
    }
    let host = crate::host::host()?;
    let params = parameters(layout, mip, footprint.Footprint.RowPitch)?;
    let (output, output_at, scratch) = output_buffer(output_bytes, |size| host.uav_buffer(Pool::Streamed, size))?;
    let (raw, raw_at, data) = crate::texevents::upload_memory(source.len() as u64)?;
    // SAFETY: upload_memory maps at least source.len() writable bytes at data.
    unsafe { std::ptr::copy_nonoverlapping(source.as_ptr(), data, source.len()) };
    footprint.Offset = output_at;
    let verify = verify_prepare(layout, mip, source, &footprint, output_bytes);
    Some(Prepared {
        raw,
        raw_at,
        output,
        output_at,
        scratch,
        footprint,
        params,
        verify,
    })
}

fn verify_prepare(
    layout: &Layout,
    mip: u32,
    source: &[u8],
    footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT,
    output_bytes: u64,
) -> Option<Arc<Verify>> {
    if mode() != Mode::Verify || output_bytes > VERIFY_MAX_BYTES {
        return None;
    }
    if VERIFY_TICKET.fetch_add(1, Ordering::Relaxed) % VERIFY_EVERY != 0 {
        return None;
    }
    let m = layout.mips.get(mip as usize)?;
    let row_bytes = m.width as usize * layout.desc.element_bytes as usize;
    let expected = reference_detile(layout, mip, source)?;
    let host = crate::host::host()?;
    let (readback, data) = host.shared_buffer(Pool::ReadBack, output_bytes)?;
    crate::host::name(&readback, || "GPU mip detile verify readback".into());
    Some(Arc::new(Verify {
        readback,
        data,
        expected,
        row_pitch: footprint.Footprint.RowPitch as usize,
        row_bytes,
        rows: m.height as usize,
        bytes: output_bytes,
        armed: AtomicBool::new(false),
    }))
}

/// A scalar CPU detile of one piece-local tiled mip, tight rows. This is
/// deliberately independent of the shader's precombined coordinate bits:
/// every element's address is asked of the layout library directly.
fn reference_detile(layout: &Layout, mip: u32, source: &[u8]) -> Option<Vec<u8>> {
    let m = layout.mips.get(mip as usize)?;
    let bpe = layout.desc.element_bytes as usize;
    let row_bytes = m.width as usize * bpe;
    let mut out = vec![0u8; row_bytes.checked_mul(m.height as usize)?];
    let base = layout.offset(mip, 0, 0, 0).ok()?;
    for y in 0..m.height {
        for x in 0..m.width {
            let at = layout.offset(mip, x, y, 0).ok()?.checked_sub(base)?;
            let at = usize::try_from(at).ok()?;
            let from = source.get(at..at.checked_add(bpe)?)?;
            let dst = y as usize * row_bytes + x as usize * bpe;
            out[dst..dst + bpe].copy_from_slice(from);
        }
    }
    Some(out)
}

fn parameters(layout: &Layout, mip: u32, row_pitch: u32) -> Option<[u32; 24]> {
    if !supports(layout, mip) {
        return None;
    }
    let m = &layout.mips[mip as usize];
    let base = layout.offset(mip, 0, 0, 0).ok()?;
    let mut params = [0u32; 24];
    params[..8].copy_from_slice(&[
        m.width,
        m.height,
        row_pitch,
        layout.desc.element_bytes,
        layout.block[0].trailing_zeros(),
        layout.block[1].trailing_zeros(),
        m.pitch / layout.block[0],
        layout.alignment.try_into().ok()?,
    ]);
    for bit in 0..8 {
        let x = 1 << bit;
        if x < m.width.min(layout.block[0]) {
            params[8 + bit] = (layout.offset(mip, x, 0, 0).ok()? - base).try_into().ok()?;
        }
        if x < m.height.min(layout.block[1]) {
            params[16 + bit] = (layout.offset(mip, 0, x, 0).ok()? - base).try_into().ok()?;
        }
    }
    Some(params)
}

/// Records one dispatch and leaves its output ready for CopyTextureRegion.
/// prepare() established the pipeline and valid resource sizes first.
///
/// # Safety
///
/// The caller must provide an open graphics command list and keep `prepared`'s
/// resources alive until the GPU finishes executing the submission.
pub(crate) unsafe fn record(list: &ID3D12GraphicsCommandList, prepared: &Prepared) {
    let Some(pass) = pass() else { return };
    // SAFETY: the caller owns an open list and live resources.
    unsafe { record_with(pass, list, prepared) };
}

// SAFETY: caller supplies an open list and keeps prepared resources alive through execution.
unsafe fn record_with(pass: &Pass, list: &ID3D12GraphicsCommandList, prepared: &Prepared) {
    // SAFETY: the list is open, the resources live through the submission, and
    // prepare established row, source, and output bounds.
    unsafe {
        list.ResourceBarrier(&[crate::host::transition(
            &prepared.output,
            D3D12_RESOURCE_STATE_COMMON,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
        )]);
        list.SetComputeRootSignature(&pass.root);
        list.SetPipelineState(&pass.pipeline);
        list.SetComputeRoot32BitConstants(0, 24, prepared.params.as_ptr().cast(), 0);
        list.SetComputeRootShaderResourceView(1, prepared.raw.GetGPUVirtualAddress() + prepared.raw_at);
        list.SetComputeRootUnorderedAccessView(2, prepared.output.GetGPUVirtualAddress() + prepared.output_at);
        list.Dispatch(prepared.params[0].div_ceil(64), prepared.params[1], 1);
        list.ResourceBarrier(&[crate::host::transition(
            &prepared.output,
            D3D12_RESOURCE_STATE_UNORDERED_ACCESS,
            D3D12_RESOURCE_STATE_COPY_SOURCE,
        )]);
    }
}

/// Records a sampled output's copy into its readback buffer, if it has one.
///
/// # Safety
///
/// As [`record`]: an open list, and resources kept alive through execution.
pub(crate) unsafe fn record_verify(list: &ID3D12GraphicsCommandList, prepared: &Prepared) {
    let Some(verify) = &prepared.verify else { return };
    // SAFETY: the list is open; source and destination ranges were sized in
    // prepare, and the hold keeps both resources alive through execution.
    unsafe {
        list.CopyBufferRegion(&verify.readback, 0, &prepared.output, prepared.output_at, verify.bytes);
    }
    verify.arm();
}

/// Only layouts whose addresses the format library can calculate are eligible.
/// The caller retains the CPU detile path for every other layout.
pub(crate) fn supports(layout: &Layout, mip: u32) -> bool {
    let d = &layout.desc;
    let Some(m) = layout.mips.get(mip as usize) else {
        return false;
    };
    d.dimension == Dimension::Tex2d
        && d.depth == 1
        && !layout.thick
        && d.samples == 1
        && d.block == 4
        && matches!(d.element_bytes, 8 | 16)
        && d.swizzle != Swizzle::LINEAR
        && !d.swizzle.xor()
        && layout.addressable()
        && m.tail.is_none()
        && u64::from(m.width) * u64::from(m.height) * u64::from(d.element_bytes) >= 64 * 1024
        && u64::from(m.pitch) * u64::from(m.rows) * u64::from(d.element_bytes) >= 64 * 1024
}

#[cfg(test)]
mod tests {
    use super::*;
    use larp_formats::texture::Desc;

    #[test]
    fn scratch_pool_prunes_completed_arenas() {
        let pool = Mutex::new(Vec::new());
        let make = |size| Some(Arc::new(vec![0u8; size as usize]));
        let reserve = |size| output_buffer_in(&pool, size, make).unwrap();
        let mut holds = Vec::new();
        for _ in 0..3 {
            holds.push(reserve(SCRATCH_BYTES).2.unwrap());
        }
        assert_eq!(pool.lock().unwrap().len(), 3);
        holds.truncate(1);
        let (_, at, reused) = reserve(512);
        assert_eq!(at, 0);
        let reused = reused.unwrap();
        assert_eq!(pool.lock().unwrap().len(), 2);

        let extras: Vec<_> = (0..2).map(|_| reserve(SCRATCH_BYTES).2.unwrap()).collect();
        drop(extras);
        let (_, at, packed) = reserve(512);
        assert_eq!(at, 512);
        assert!(Arc::ptr_eq(&reused, &packed.unwrap()));
        let pool = pool.lock().unwrap();
        assert_eq!(pool.len(), 3);
        assert!(pool.iter().filter(|a| Arc::strong_count(a) == 1).count() <= 1);
    }

    fn layout(swizzle: Swizzle, dimension: Dimension, width: u32, height: u32, depth: u32) -> Layout {
        layout_with(swizzle, dimension, width, height, depth, 16, 1)
    }

    fn layout_with(
        swizzle: Swizzle,
        dimension: Dimension,
        width: u32,
        height: u32,
        depth: u32,
        element_bytes: u32,
        mips: u32,
    ) -> Layout {
        Layout::new(&Desc {
            dimension,
            width,
            height,
            depth,
            mips,
            element_bytes,
            block: 4,
            samples: 1,
            swizzle,
        })
        .expect("valid test layout")
    }

    #[test]
    fn detile_shader_compiles() {
        let code = crate::host::compile(SHADER, s!("main"), s!("cs_5_1")).expect("detile shader");
        assert!(!code.is_empty());
    }

    #[test]
    fn supports_only_addressable_large_2d_bc_mips() {
        use Dimension::{Tex2d, Tex3d};
        assert!(supports(&layout(Swizzle::SW_64KB_S, Tex2d, 512, 512, 1), 0));
        for (swizzle, dimension, width, depth, mip) in [
            (Swizzle::SW_64KB_S_X, Tex2d, 512, 1, 0),
            (Swizzle::LINEAR, Tex2d, 512, 1, 0),
            (Swizzle::SW_64KB_S, Tex3d, 512, 8, 0),
            (Swizzle::SW_64KB_S, Tex2d, 64, 1, 0),
            (Swizzle::SW_64KB_S, Tex2d, 512, 1, 1),
        ] {
            assert!(!supports(&layout(swizzle, dimension, width, width, depth), mip));
        }
    }

    #[test]
    fn shader_addresses_match_layout_across_swizzles_and_mips() {
        for swizzle in [
            Swizzle::SW_256B_S,
            Swizzle::SW_256B_D,
            Swizzle::SW_4KB_S,
            Swizzle::SW_4KB_D,
            Swizzle::SW_64KB_S,
            Swizzle::SW_64KB_D,
        ] {
            for bpe in [8, 16] {
                let layout = layout_with(swizzle, Dimension::Tex2d, 2048, 1536, 1, bpe, 4);
                for mip in 0..layout.desc.mips {
                    if !supports(&layout, mip) {
                        continue;
                    }
                    let m = &layout.mips[mip as usize];
                    let p = parameters(&layout, mip, 0).expect("shader parameters");
                    let base = layout.offset(mip, 0, 0, 0).expect("base");
                    for y in 0..m.height {
                        for x in 0..m.width {
                            let mut offset = ((y >> p[5]) * p[6] + (x >> p[4])) * p[7];
                            for bit in 0..8 {
                                if x & (1 << bit) != 0 {
                                    offset |= p[8 + bit]
                                }
                                if y & (1 << bit) != 0 {
                                    offset |= p[16 + bit]
                                }
                            }
                            assert_eq!(
                                u64::from(offset),
                                layout.offset(mip, x, y, 0).unwrap() - base,
                                "swizzle {:?} {bpe}B mip {mip} ({x},{y})",
                                swizzle
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn reference_detile_matches_the_layout_on_piece_local_sources() {
        let layout = layout_with(Swizzle::SW_64KB_S, Dimension::Tex2d, 1024, 768, 1, 16, 3);
        let mut tiled = vec![0u8; layout.size as usize];
        for (i, byte) in tiled.iter_mut().enumerate() {
            *byte = (i * 31 + 7) as u8;
        }
        for mip in 0..layout.desc.mips {
            if !supports(&layout, mip) {
                continue;
            }
            let m = &layout.mips[mip as usize];
            let bpe = layout.desc.element_bytes as usize;
            let start = m.offset as usize;
            let end = start + (m.pitch * m.rows) as usize * bpe;
            let expected = reference_detile(&layout, mip, &tiled[start..end]).unwrap();
            let row_bytes = m.width as usize * bpe;
            let mut plain = vec![0u8; row_bytes * m.height as usize];
            layout.detile(&tiled, mip, 0, &mut plain, row_bytes, 0).unwrap();
            assert_eq!(expected, plain, "mip {mip}");
        }
    }
}
